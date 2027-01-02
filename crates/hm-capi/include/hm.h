/*
 * hm.h: the C API of the hm hydraulic engine (docs/BINDINGS.md, M12).
 *
 * A session runs one model: open, step or run, pause, apply commands
 * (EPANET EN_set* equivalents, between steps only), save and restore the
 * state. Subscriptions copy chosen results into preallocated ring slots at
 * each step; a reader (any thread) takes snapshots and exports them as
 * Arrow C Data Interface structs (one struct array per table) or through
 * the Arrow C Stream Interface. f64 columns point into the ring slot: no
 * copy; the slot stays held until the array's release callback runs.
 *
 * Conventions: functions return 0 (or a count, or a flag) on success and
 * -1 on error; hm_last_error() then gives a message (thread-local). A
 * session is used from one thread at a time; hm_pause and the subscription
 * functions may be called from any thread while it is open.
 *
 * Link with libhm_capi (cdylib or staticlib; for the static library also
 * -lpthread -ldl -lm).
 */
#ifndef HM_H
#define HM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- Arrow C Data and C Stream Interface (from the Arrow specification) ---- */
#ifndef ARROW_C_DATA_INTERFACE
#define ARROW_C_DATA_INTERFACE
#define ARROW_FLAG_DICTIONARY_ORDERED 1
#define ARROW_FLAG_NULLABLE 2
#define ARROW_FLAG_MAP_KEYS_SORTED 4
struct ArrowSchema {
  const char* format;
  const char* name;
  const char* metadata;
  int64_t flags;
  int64_t n_children;
  struct ArrowSchema** children;
  struct ArrowSchema* dictionary;
  void (*release)(struct ArrowSchema*);
  void* private_data;
};
struct ArrowArray {
  int64_t length;
  int64_t null_count;
  int64_t offset;
  int64_t n_buffers;
  int64_t n_children;
  const void** buffers;
  struct ArrowArray** children;
  struct ArrowArray* dictionary;
  void (*release)(struct ArrowArray*);
  void* private_data;
};
#endif
#ifndef ARROW_C_STREAM_INTERFACE
#define ARROW_C_STREAM_INTERFACE
struct ArrowArrayStream {
  int (*get_schema)(struct ArrowArrayStream*, struct ArrowSchema* out);
  int (*get_next)(struct ArrowArrayStream*, struct ArrowArray* out);
  const char* (*get_last_error)(struct ArrowArrayStream*);
  void (*release)(struct ArrowArrayStream*);
  void* private_data;
};
#endif

/* ---- handles ---- */
typedef struct HmSession hm_session;
typedef struct HmSubscription hm_subscription;
typedef struct HmSnapshot hm_snapshot;

typedef struct {
  uint64_t step;  /* step number, 0 = first */
  int64_t t;      /* solved time (s) */
  int64_t tstep;  /* time step EN_nextH returned (0 at the end) */
  int32_t code;   /* EN_runH's code */
} hm_step_info;

typedef struct {
  uint64_t step;
  int64_t t;
  int64_t tstep;
  int32_t code;
  uint8_t phase;          /* 0 after run_h (the solved step), 1 after next_h */
  uint64_t seq;           /* snapshot number within the subscription */
  uint64_t skipped;       /* boundaries missed just before it (display mode) */
  uint32_t events;        /* run events carried (the "events" table) */
  uint32_t events_dropped;
} hm_snapshot_info;

/* ---- library ---- */
const char* hm_version(void);
const char* hm_last_error(void);

/* ---- sessions ---- */
/* inp: .inp text of len bytes. settings: NULL or "KEY=VALUE" lines (as
 * hm dump --set). mode: 0 = D0, 1 = portable. track_hash != 0 keeps the
 * .eor run hash (hm_run_hash). An input or set-up error still opens a
 * session without steps: check hm_open_error. */
int hm_open(const uint8_t* inp, size_t len, const char* settings, int mode, int track_hash, hm_session** out);
int hm_open_file(const char* path, const char* settings, int mode, int track_hash, hm_session** out);
int hm_open_error(hm_session* s);          /* EPANET's code, or 0 */
void hm_close(hm_session* s);

/* hm_step: 1 = a step ran, 0 = the run is over. hm_run: 0 ended, 1 paused,
 * 2 reached `until` (s; < 0: none). When the run ends, both return only
 * after every subscription callback has delivered everything.
 * Both fail (-1) if a record subscription stalled: all its ring slots held
 * by snapshots kept by a reader that waits for the next one (or that runs
 * on this thread), for more than a second; the step itself ran, that
 * subscription lost its snapshot, and hm_last_error() explains. */
int hm_step(hm_session* s, hm_step_info* info);
int hm_run(hm_session* s, int64_t until);
void hm_pause(const hm_session* s);             /* stop hm_run at the next step boundary; any thread */
/* End every stream and wait until each callback has delivered the snapshots
 * left in its ring. Not from a callback. */
int hm_close_streams(hm_session* s);
/* The next warning, or NULL: after hm_open, that the input asks for a
 * water-quality analysis (hm runs hydraulics only); later e.g. a display
 * subscription whose slots are all held by kept snapshots. Valid until the
 * next call. */
const char* hm_warning(hm_session* s);
int64_t hm_time(hm_session* s);
int64_t hm_step_index(hm_session* s);           /* steps run so far (also across a restore) */
int hm_is_done(hm_session* s);                  /* 1 once the run is over */
int hm_run_hash(hm_session* s, uint32_t* steps, uint64_t* hash, int32_t* last_code);

/* Units of the session's interfaces (docs/INTEGRATION.md §5a): units is
 * "metric" (the default), "model" or "internal"; flow_units (metric only,
 * NULL for L/s) "LPS", "LPM", "MLD", "CMH", "CMD" or "CMS". They apply to
 * later subscriptions that do not name units, and to command values. */
int hm_set_units(hm_session* s, const char* units, const char* flow_units);
/* A command between steps: "KIND ID [INDEX] VALUE [VALUE]" (docs/COMMANDS.md),
 * e.g. "link_status P1 0", values in the session's units (metric by
 * default); converted to the model's units and logged as applied.
 * Returns EPANET's code (0 = applied and logged). */
int hm_command(hm_session* s, const char* line, uint32_t client);
/* Copy-out functions set *len; they fail if cap < *len (call again). */
int hm_command_log(hm_session* s, uint8_t* buf, size_t cap, size_t* len);
int hm_save_state(hm_session* s, uint8_t* buf, size_t cap, size_t* len);
int hm_restore_state(hm_session* s, const uint8_t* buf, size_t len);

/* ---- subscriptions ---- */
/* spec: JSON (docs/BINDINGS.md), NULL or "" for every field of every element,
 * in the session's units (metric unless hm_set_units chose others). */
int hm_subscribe(hm_session* s, const char* spec, hm_subscription** out);
int hm_unsubscribe(hm_session* s, hm_subscription* sub); /* s may be NULL after hm_close */
int hm_sub_next(hm_subscription* sub, int64_t timeout_ms, hm_snapshot** out); /* 1 got one, 0 none */
int hm_sub_closed(hm_subscription* sub);
int hm_sub_tables(hm_subscription* sub);
const char* hm_sub_table_name(hm_subscription* sub, int i);
/* name: "nodes", "links" or "codes". */
int hm_sub_catalog(hm_subscription* sub, const char* name, struct ArrowArray* array, struct ArrowSchema* schema);
/* One table as a stream of struct arrays, one per snapshot (blocks for the next). */
int hm_sub_stream(hm_subscription* sub, const char* table, struct ArrowArrayStream* out);
/* Called on a reader thread for every snapshot; the snapshot is released
 * when the callback returns. `user` must be usable from that thread. A
 * callback may call hm_pause, and functions on subscriptions and
 * snapshots, but no other session function. */
typedef void (*hm_snapshot_callback)(void* user, const hm_snapshot* snap);
int hm_sub_set_callback(hm_subscription* sub, hm_snapshot_callback cb, void* user);

/* ---- snapshots ---- */
int hm_snapshot_get_info(const hm_snapshot* snap, hm_snapshot_info* info);
/* table: "nodes", "links", "tanks", "links_tanks", "pumps", "scalars", "steps", "events".
 * schema may be NULL: only the array is exported (a table's schema is the
 * same for every snapshot of a subscription, so keep it from the first call). */
int hm_snapshot_table(const hm_snapshot* snap, const char* table, struct ArrowArray* array, struct ArrowSchema* schema);
void hm_snapshot_release(hm_snapshot* snap); /* only snapshots from hm_sub_next */

#ifdef __cplusplus
}
#endif
#endif
