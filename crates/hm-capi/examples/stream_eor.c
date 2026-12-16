/*
 * stream_eor: receive every step of a run through the hm C API and rebuild
 * the .eor dump's run hash from the Arrow arrays (M12 gate).
 *
 *   stream_eor INP [--set K=V]... [--commands LOG] [--full OUT] [--poll]
 *
 * Subscribes to every field of every element (record delivery, internal
 * units) and reads each snapshot on a callback thread (or, with --poll,
 * with hm_sub_next on a thread of its own). From the exported tables it
 * hashes the 15 step arrays exactly as oracle/src/oracle.c does
 * (FNV-1a over 64-bit little-endian words), chains the step hashes, and
 * prints "STEPS RUNHASH LASTCODE", the manifest's figures. With --full it
 * also writes each step's arrays, concatenated, as the .eor "full" level
 * holds them. With --commands it applies a resolved command log
 * (docs/COMMANDS.md) through hm_command before each step.
 * The session's own run hash (hm_run_hash) must agree; it is printed too.
 */
#include <inttypes.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "hm.h"

static uint64_t hash_bytes(uint64_t h, const void* data, size_t n) {
  const unsigned char* p = (const unsigned char*)data;
  size_t i = 0;
  for (; i + 8 <= n; i += 8) {
    uint64_t w;
    memcpy(&w, p + i, 8);
    h ^= w;
    h *= 0x100000001b3ULL;
  }
  if (i < n) {
    uint64_t w = 0;
    memcpy(&w, p + i, n - i);
    h ^= w;
    h *= 0x100000001b3ULL;
  }
  return h;
}
#define FNV_INIT 0xcbf29ce484222325ULL

static void die(const char* what) {
  fprintf(stderr, "stream_eor: %s: %s\n", what, hm_last_error());
  exit(2);
}

/* A child column of a struct array, by name. */
static int child(const struct ArrowSchema* s, const char* name) {
  for (int64_t i = 0; i < s->n_children; i++)
    if (!strcmp(s->children[i]->name, name)) return (int)i;
  fprintf(stderr, "stream_eor: no column %s\n", name);
  exit(2);
}

/* Bytes of a primitive child (its values buffer, from its offset). */
static const unsigned char* values(const struct ArrowArray* a, const struct ArrowSchema* s, size_t* n) {
  size_t w = !strcmp(s->format, "C") ? 1 : 8; /* uint8 or 8-byte types */
  *n = (size_t)a->length * w;
  return (const unsigned char*)a->buffers[1] + (size_t)a->offset * w;
}

typedef struct {
  struct ArrowArray a;
  struct ArrowSchema s;
} table;

static void get(const hm_snapshot* snap, const char* name, table* t) {
  if (hm_snapshot_table(snap, name, &t->a, &t->s) != 0) die(name);
}

static void put(table* t) {
  t->a.release(&t->a);
  t->s.release(&t->s);
}

typedef struct {
  uint32_t steps;
  uint64_t run_hash;
  int32_t last_code;
  FILE* full;
  unsigned char* buf;
  size_t len, cap;
  pthread_mutex_t lock;
} state;

static void add(state* st, uint64_t* hs, int* k, const void* p, size_t n) {
  hs[(*k)++] = hash_bytes(FNV_INIT, p, n);
  if (st->full) {
    if (st->len + n > st->cap) {
      st->cap = (st->len + n) * 2 + 4096;
      st->buf = realloc(st->buf, st->cap);
    }
    memcpy(st->buf + st->len, p, n);
    st->len += n;
  }
}

/* One column of a table (a primitive child, or the values of a list child). */
static void col(state* st, uint64_t* hs, int* k, table* t, const char* name) {
  int i = child(&t->s, name);
  const struct ArrowArray* a = t->a.children[i];
  const struct ArrowSchema* s = t->s.children[i];
  if (s->format[0] == '+') { /* fixed-size list: its values child */
    a = a->children[0];
    s = s->children[0];
  }
  size_t n;
  const unsigned char* v = values(a, s, &n);
  add(st, hs, k, v, n);
}

/* Several one-row scalar columns, as one array. */
static void scalars(state* st, uint64_t* hs, int* k, table* t, const char** names, int count) {
  unsigned char b[8 * 8];
  for (int j = 0; j < count; j++) {
    int i = child(&t->s, names[j]);
    size_t n;
    const unsigned char* v = values(t->a.children[i], t->s.children[i], &n);
    memcpy(b + 8 * j, v, 8);
  }
  add(st, hs, k, b, 8 * (size_t)count);
}

static void on_snapshot(void* user, const hm_snapshot* snap) {
  state* st = (state*)user;
  hm_snapshot_info info;
  if (hm_snapshot_get_info(snap, &info) != 0) die("info");
  static const char* ints[] = {"Htime", "Iterations", "DeficientNodes"};
  static const char* solver[] = {"RelativeError", "MaxHeadError", "MaxFlowChange", "DemandReduction",
                                 "LeakageLoss", "RelaxFactor", "Dsystem", "Emax"};
  static const char* balance[] = {"totalInflow", "totalOutflow", "consumerDemand", "emitterDemand",
                                  "leakageDemand", "deficitDemand", "storageDemand", "ratio"};
  table sc, nodes, links, lt, tanks, pumps;
  get(snap, "scalars", &sc);
  get(snap, "nodes", &nodes);
  get(snap, "links", &links);
  get(snap, "links_tanks", &lt);
  get(snap, "tanks", &tanks);
  get(snap, "pumps", &pumps);
  uint64_t hs[15];
  int k = 0;
  pthread_mutex_lock(&st->lock);
  st->len = 0;
  scalars(st, hs, &k, &sc, ints, 3);
  scalars(st, hs, &k, &sc, solver, 8);
  scalars(st, hs, &k, &sc, balance, 8);
  col(st, hs, &k, &nodes, "head");
  col(st, hs, &k, &nodes, "demand");
  col(st, hs, &k, &nodes, "demand_full");
  col(st, hs, &k, &nodes, "demand_delivered");
  col(st, hs, &k, &nodes, "emitter_flow");
  col(st, hs, &k, &nodes, "leakage_flow");
  col(st, hs, &k, &links, "flow");
  col(st, hs, &k, &links, "setting");
  col(st, hs, &k, &links, "status");
  col(st, hs, &k, &lt, "old_status");
  col(st, hs, &k, &tanks, "tank_volume");
  col(st, hs, &k, &pumps, "energy");
  uint64_t sh = FNV_INIT;
  for (int j = 0; j < 15; j++) sh = hash_bytes(sh, &hs[j], 8);
  st->run_hash = hash_bytes(st->run_hash, &sh, 8);
  st->steps++;
  if (info.code) st->last_code = info.code;
  if (st->full) fwrite(st->buf, 1, st->len, st->full);
  pthread_mutex_unlock(&st->lock);
  put(&sc), put(&nodes), put(&links), put(&lt), put(&tanks), put(&pumps);
}

typedef struct {
  hm_subscription* sub;
  state* st;
} poller;

static void* poll_thread(void* p) {
  poller* q = (poller*)p;
  hm_snapshot* snap;
  int r;
  while ((r = hm_sub_next(q->sub, -1, &snap)) == 1) {
    on_snapshot(q->st, snap);
    hm_snapshot_release(snap);
  }
  if (r < 0) die("hm_sub_next");
  return NULL;
}

int main(int argc, char** argv) {
  if (argc < 2) {
    fprintf(stderr, "usage: stream_eor INP [--set K=V]... [--commands LOG] [--full OUT] [--poll]\n");
    return 1;
  }
  char settings[4096] = "";
  const char *cmds = NULL, *full = NULL;
  int poll = 0;
  for (int i = 2; i < argc; i++) {
    if (!strcmp(argv[i], "--set") && i + 1 < argc) {
      strncat(settings, argv[++i], sizeof settings - strlen(settings) - 2);
      strcat(settings, "\n");
    } else if (!strcmp(argv[i], "--commands") && i + 1 < argc) cmds = argv[++i];
    else if (!strcmp(argv[i], "--full") && i + 1 < argc) full = argv[++i];
    else if (!strcmp(argv[i], "--poll")) poll = 1;
    else return 1;
  }
  hm_session* s;
  if (hm_open_file(argv[1], settings, 0, 1, &s) != 0) die("hm_open_file");
  if (hm_open_error(s)) {
    printf("0 %016" PRIx64 " %d\n", (uint64_t)FNV_INIT, hm_open_error(s));
    hm_close(s);
    return 0;
  }
  state st = {0, FNV_INIT, 0, NULL, NULL, 0, 0, PTHREAD_MUTEX_INITIALIZER};
  if (full && !(st.full = fopen(full, "wb"))) return 2;
  hm_subscription* sub;
  /* the dump's values are the engine's: internal units; a command log
   * holds model-unit values */
  if (hm_set_units(s, "model", NULL) != 0) die("hm_set_units");
  if (hm_subscribe(s, "{\"units\": \"internal\", \"delivery\": \"record\", \"slots\": 16, \"events\": false}", &sub) != 0)
    die("hm_subscribe");
  pthread_t th;
  poller q = {sub, &st};
  if (poll) pthread_create(&th, NULL, poll_thread, &q);
  else if (hm_sub_set_callback(sub, on_snapshot, &st) != 0) die("hm_sub_set_callback");

  /* the command log: "STEP TIME CLIENT KIND ARGS..." lines */
  FILE* cf = cmds ? fopen(cmds, "r") : NULL;
  if (cmds && !cf) return 2;
  char line[1024];
  int have = 0;
  unsigned long long cstep = 0;
  long long ct = 0;
  unsigned cl = 0;
  int coff = 0;
  uint64_t step = 0;
  for (;;) {
    while (cf) {
      if (!have) {
        if (!fgets(line, sizeof line, cf)) {
          fclose(cf);
          cf = NULL;
          break;
        }
        if (line[0] == '#' || line[0] == '\n') continue;
        if (sscanf(line, "%llu %lld %u %n", &cstep, &ct, &cl, &coff) < 3) return 1;
        line[strcspn(line, "\n")] = 0;
        have = 1;
      }
      if (cstep != step) break;
      if (ct != hm_time(s)) {
        fprintf(stderr, "stream_eor: command for t=%lld at t=%" PRId64 "\n", ct, hm_time(s));
        return 2;
      }
      if (hm_command(s, line + coff, cl) < 0) die("hm_command");
      have = 0;
    }
    int r = hm_step(s, NULL);
    if (r < 0) die("hm_step");
    if (r == 0) break;
    step++;
  }
  uint32_t n;
  uint64_t h;
  int32_t lc;
  if (hm_run_hash(s, &n, &h, &lc) != 0) die("hm_run_hash");
  /* closing the session ends every stream (also after a run that stopped
   * on an error); then the reader finishes and the handle is freed */
  hm_close(s);
  if (poll) pthread_join(th, NULL);
  if (hm_unsubscribe(NULL, sub) != 0) die("hm_unsubscribe");
  if (st.full) fclose(st.full);
  printf("%u %016" PRIx64 " %d\n", st.steps, st.run_hash, st.last_code);
  printf("session: %u %016" PRIx64 " %d\n", n, h, lc);
  return 0;
}
