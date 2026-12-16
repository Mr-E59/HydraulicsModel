/*
 * epanet-oracle: reference-state dumper for the pinned EPANET C build.
 *
 * Runs one hydraulic simulation case and writes, for every hydraulic step,
 * a hash of every solver-state array (level "hashes"), optionally the full
 * arrays for a step range (level "full"), and optionally the arrays inside
 * every Newton iteration for that range (level "iter", instrumented build
 * only). The binary format is specified in docs/ORACLE_FORMAT.md.
 *
 * The oracle only READS solver state; it never changes it.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <gnu/libc-version.h>

#include "epanet2_2.h"
#include "types.h"
#include "funcs.h"

#define FORMAT_VERSION 1

#ifndef ORACLE_CFLAGS
#define ORACLE_CFLAGS "unknown"
#endif
#ifndef ORACLE_VARIANT
#define ORACLE_VARIANT "pristine"
#endif
#ifndef EPANET_COMMIT
#define EPANET_COMMIT "unknown"
#endif

/* ------------------------------------------------------------------ hash */
/* FNV-1a style over little-endian 64-bit words; a trailing partial word is
   zero-padded. Must match tools/oracle-format (Rust). */
static uint64_t hash_init(void) { return 0xcbf29ce484222325ULL; }
static uint64_t hash_bytes(uint64_t h, const void *data, size_t n)
{
    const unsigned char *p = (const unsigned char *)data;
    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        uint64_t w; memcpy(&w, p + i, 8);
        h ^= w; h *= 0x100000001b3ULL;
    }
    if (i < n) {
        uint64_t w = 0; memcpy(&w, p + i, n - i);
        h ^= w; h *= 0x100000001b3ULL;
    }
    return h;
}

/* ---------------------------------------------------------------- output */
static FILE *OUT;
static void put(const void *p, size_t n) { if (fwrite(p, 1, n, OUT) != n) { perror("write"); exit(2); } }
static void put_u8(uint8_t v) { put(&v, 1); }
static void put_u32(uint32_t v) { put(&v, 4); }
static void put_i32(int32_t v) { put(&v, 4); }
static void put_i64(int64_t v) { put(&v, 8); }
static void put_u64(uint64_t v) { put(&v, 8); }

/* -------------------------------------------------------------- arrays */
/* Every array is exported as a contiguous buffer of f64 or u8 values,
   1-based EPANET arrays starting at index 1 (index 0 is not exported). */
enum { DT_F64 = 0, DT_U8 = 1, DT_I64 = 2 };
typedef struct { const char *name; const char *kind; int dtype; size_t len; } ArrSpec;

#define MAXARR 32
static ArrSpec STEP_ARR[MAXARR]; static int NSTEP_ARR = 0;
static ArrSpec ITER_ARR[MAXARR]; static int NITER_ARR = 0;

static double *fbuf; static uint8_t *bbuf; static size_t bufcap;

static void ensure_buf(size_t n)
{
    if (n > bufcap) {
        free(fbuf); free(bbuf);
        fbuf = (double *)malloc(n * sizeof(double)); bbuf = (uint8_t *)malloc(n);
        bufcap = n;
    }
}

static void add_spec(ArrSpec *a, int *n, const char *name, const char *kind, int dt, size_t len)
{
    a[*n].name = name; a[*n].kind = kind; a[*n].dtype = dt; a[*n].len = len; (*n)++;
}

/* Fill the buffer for step-array k; returns pointer and byte size. */
static const void *step_array(Project *pr, int k, size_t *bytes)
{
    Network *net = &pr->network; Hydraul *hyd = &pr->hydraul; Times *tm = &pr->times;
    int nn = net->Nnodes, nl = net->Nlinks, nt = net->Ntanks, np = net->Npumps, i;
    const char *nm = STEP_ARR[k].name;
    size_t len = STEP_ARR[k].len;
    ensure_buf(len + 16);
#define NODEARR(field) if (!strcmp(nm, #field)) { for (i = 1; i <= nn; i++) fbuf[i-1] = hyd->field[i]; *bytes = len * 8; return fbuf; }
#define LINKARR(field) if (!strcmp(nm, #field)) { for (i = 1; i <= nl; i++) fbuf[i-1] = hyd->field[i]; *bytes = len * 8; return fbuf; }
    NODEARR(NodeHead) NODEARR(NodeDemand) NODEARR(FullDemand) NODEARR(DemandFlow)
    NODEARR(EmitterFlow) NODEARR(LeakageFlow)
    LINKARR(LinkFlow) LINKARR(LinkSetting)
    if (!strcmp(nm, "LinkStatus")) { for (i = 1; i <= nl; i++) bbuf[i-1] = (uint8_t)hyd->LinkStatus[i]; *bytes = len; return bbuf; }
    if (!strcmp(nm, "OldStatus"))  { for (i = 1; i <= nl + nt; i++) bbuf[i-1] = (uint8_t)hyd->OldStatus[i]; *bytes = len; return bbuf; }
    if (!strcmp(nm, "TankVolume")) { for (i = 1; i <= nt; i++) fbuf[i-1] = net->Tank[i].V; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "PumpEnergy")) {
        for (i = 1; i <= np; i++) {
            Senergy *e = &net->Pump[i].Energy; double *d = fbuf + 8 * (i - 1);
            d[0] = e->TimeOnLine; d[1] = e->Efficiency; d[2] = e->KwHrsPerFlow; d[3] = e->KwHrs;
            d[4] = e->MaxKwatts; d[5] = e->TotalCost; d[6] = e->CurrentPower; d[7] = e->CurrentEffic;
        }
        *bytes = len * 8; return fbuf;
    }
    if (!strcmp(nm, "SolverScalars")) {
        fbuf[0] = hyd->RelativeError; fbuf[1] = hyd->MaxHeadError; fbuf[2] = hyd->MaxFlowChange;
        fbuf[3] = hyd->DemandReduction; fbuf[4] = hyd->LeakageLoss; fbuf[5] = hyd->RelaxFactor;
        fbuf[6] = hyd->Dsystem; fbuf[7] = hyd->Emax;
        *bytes = len * 8; return fbuf;
    }
    if (!strcmp(nm, "FlowBalance")) {
        SflowBalance *b = &hyd->FlowBalance;
        fbuf[0] = b->totalInflow; fbuf[1] = b->totalOutflow; fbuf[2] = b->consumerDemand; fbuf[3] = b->emitterDemand;
        fbuf[4] = b->leakageDemand; fbuf[5] = b->deficitDemand; fbuf[6] = b->storageDemand; fbuf[7] = b->ratio;
        *bytes = len * 8; return fbuf;
    }
    if (!strcmp(nm, "IntScalars")) {
        int64_t *v = (int64_t *)fbuf;
        v[0] = tm->Htime; v[1] = hyd->Iterations; v[2] = hyd->DeficientNodes;
        *bytes = len * 8; return fbuf;
    }
    fprintf(stderr, "internal: unknown step array %s\n", nm); exit(3);
}

static const void *iter_array(Project *pr, int k, size_t *bytes)
{
    Network *net = &pr->network; Hydraul *hyd = &pr->hydraul; Smatrix *sm = &hyd->smatrix;
    int nn = net->Nnodes, nl = net->Nlinks, nj = net->Njuncs, i;
    const char *nm = ITER_ARR[k].name;
    size_t len = ITER_ARR[k].len;
    ensure_buf(len + 16);
    if (!strcmp(nm, "P"))  { for (i = 1; i <= nl; i++) fbuf[i-1] = hyd->P[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "Y"))  { for (i = 1; i <= nl; i++) fbuf[i-1] = hyd->Y[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "Aii")) { for (i = 1; i <= nj; i++) fbuf[i-1] = sm->Aii[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "Aij")) { for (i = 1; i <= sm->Ncoeffs; i++) fbuf[i-1] = sm->Aij[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "F"))   { for (i = 1; i <= nj; i++) fbuf[i-1] = sm->F[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "Xflow")) { for (i = 1; i <= nn; i++) fbuf[i-1] = hyd->Xflow[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "LinkFlow")) { for (i = 1; i <= nl; i++) fbuf[i-1] = hyd->LinkFlow[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "NodeHead")) { for (i = 1; i <= nn; i++) fbuf[i-1] = hyd->NodeHead[i]; *bytes = len * 8; return fbuf; }
    if (!strcmp(nm, "LinkStatus")) { for (i = 1; i <= nl; i++) bbuf[i-1] = (uint8_t)hyd->LinkStatus[i]; *bytes = len; return bbuf; }
    fprintf(stderr, "internal: unknown iter array %s\n", nm); exit(3);
}

/* ----------------------------------------------------------- iteration */
static int LEVEL_ITER = 0, CUR_STEP = 0, FROM_STEP = 0, TO_STEP = -1;
static int in_range(int s) { return s >= FROM_STEP && (TO_STEP < 0 || s <= TO_STEP); }

#ifdef ORACLE_INSTRUMENTED
extern void (*epanet_oracle_iter_hook)(void *pr, int stage, int iter, int errcode);
#endif

#ifdef ORACLE_INSTRUMENTED
static void iter_hook(void *vpr, int stage, int iter, int errcode)
{
    Project *pr = (Project *)vpr;
    if (!in_range(CUR_STEP)) return;
    put_u8('I'); put_u32((uint32_t)CUR_STEP); put_i32(iter); put_u8((uint8_t)stage); put_i32(errcode);
    for (int k = 0; k < NITER_ARR; k++) {
        size_t b; const void *p = iter_array(pr, k, &b);
        put_u64(hash_bytes(hash_init(), p, b));
        put(p, b);
    }
}
#endif

/* ------------------------------------------------------------ settings */
typedef struct { const char *name; int isTime; int code; } SetKey;
static const SetKey KEYS[] = {
    {"DURATION", 1, EN_DURATION}, {"HYDSTEP", 1, EN_HYDSTEP}, {"QUALSTEP", 1, EN_QUALSTEP},
    {"PATTERNSTEP", 1, EN_PATTERNSTEP}, {"PATTERNSTART", 1, EN_PATTERNSTART},
    {"REPORTSTEP", 1, EN_REPORTSTEP}, {"REPORTSTART", 1, EN_REPORTSTART},
    {"RULESTEP", 1, EN_RULESTEP}, {"STARTTIME", 1, EN_STARTTIME},
    {"TRIALS", 0, EN_TRIALS}, {"ACCURACY", 0, EN_ACCURACY}, {"TOLERANCE", 0, EN_TOLERANCE},
    {"EMITEXPON", 0, EN_EMITEXPON}, {"DEMANDMULT", 0, EN_DEMANDMULT}, {"HEADERROR", 0, EN_HEADERROR},
    {"FLOWCHANGE", 0, EN_FLOWCHANGE}, {"CHECKFREQ", 0, EN_CHECKFREQ}, {"MAXCHECK", 0, EN_MAXCHECK},
    {"DAMPLIMIT", 0, EN_DAMPLIMIT}, {"SP_GRAVITY", 0, EN_SP_GRAVITY}, {"SP_VISCOS", 0, EN_SP_VISCOS},
    {"UNBALANCED", 0, EN_UNBALANCED},
    {NULL, 0, 0}
};

static int apply_setting(EN_Project ph, const char *kv, char *json, size_t jcap)
{
    char key[64]; const char *eq = strchr(kv, '=');
    if (!eq || (size_t)(eq - kv) >= sizeof key) return -1;
    memcpy(key, kv, eq - kv); key[eq - kv] = 0;
    double val = atof(eq + 1);
    for (const SetKey *k = KEYS; k->name; k++) if (!strcmp(k->name, key)) {
        int e = k->isTime ? EN_settimeparam(ph, k->code, (long)val) : EN_setoption(ph, k->code, val);
        size_t l = strlen(json);
        snprintf(json + l, jcap - l, "%s\"%s\":%s", l > 1 ? "," : "", key, eq + 1);
        return e;
    }
    return -2;
}

/* ---------------------------------------------------------------- json */
static void json_str(char *dst, size_t cap, const char *s)
{
    size_t o = 0; dst[o++] = '"';
    for (; *s && o + 7 < cap; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') { dst[o++] = '\\'; dst[o++] = c; }
        else if (c < 0x20) o += snprintf(dst + o, cap - o, "\\u%04x", c);
        else dst[o++] = c;
    }
    dst[o++] = '"'; dst[o] = 0;
}

#include "model_dump.c"

/* -------------------------------------------------------------- values */
/* --values FILE (M12): after every EN_runH, the toolkit's own getters, as
   f64 little-endian, in this order: for every node EN_HEAD, EN_PRESSURE,
   EN_DEMAND, EN_FULLDEMAND, EN_DEMANDFLOW, EN_EMITTERFLOW, EN_LEAKAGEFLOW
   (7 arrays of Nnodes); EN_TANKVOLUME of every tank and reservoir
   (Ntanks); for every link EN_FLOW, EN_VELOCITY, EN_HEADLOSS, EN_SETTING
   (4 arrays of Nlinks). The getters only read; hm's "model" units must
   give the same values bit for bit. */
static FILE *VALUES;
static void write_values(EN_Project ph)
{
    Project *pr = (Project *)ph;
    int nn = pr->network.Nnodes, nl = pr->network.Nlinks, nj = pr->network.Njuncs;
    static const int NODEP[] = {EN_HEAD, EN_PRESSURE, EN_DEMAND, EN_FULLDEMAND, EN_DEMANDFLOW, EN_EMITTERFLOW, EN_LEAKAGEFLOW};
    static const int LINKP[] = {EN_FLOW, EN_VELOCITY, EN_HEADLOSS, EN_SETTING};
    double v;
    for (int k = 0; k < 7; k++)
        for (int i = 1; i <= nn; i++) { v = 0; EN_getnodevalue(ph, i, NODEP[k], &v); fwrite(&v, 8, 1, VALUES); }
    for (int i = nj + 1; i <= nn; i++) { v = 0; EN_getnodevalue(ph, i, EN_TANKVOLUME, &v); fwrite(&v, 8, 1, VALUES); }
    for (int k = 0; k < 4; k++)
        for (int i = 1; i <= nl; i++) { v = 0; EN_getlinkvalue(ph, i, LINKP[k], &v); fwrite(&v, 8, 1, VALUES); }
}

/* ------------------------------------------------------------ commands */
/* --commands LOG (M11, docs/COMMANDS.md): an hm command log. Each line
   "STEP TIME CLIENT KIND ID [INDEX] VALUE [VALUE]" is applied through the
   EPANET toolkit after EN_nextH and before the EN_runH of step STEP (step 0:
   after EN_initH), exactly where a toolkit user would call EN_set*. TIME
   must equal the hydraulic time then. The code of every call is written to
   --command-codes FILE, one line per command. */
typedef struct { long step, t; char kind[32], id[64], a[64], b[64], c[64]; int nf; } Cmd;
static Cmd *CMDS; static int NCMDS, NEXTCMD;
static FILE *CODES;

static void load_commands(const char *path)
{
    FILE *f = fopen(path, "r");
    if (!f) { perror(path); exit(2); }
    char line[1024]; int cap = 0;
    while (fgets(line, sizeof line, f)) {
        char *p = line; while (*p == ' ' || *p == '\t') p++;
        if (*p == '#' || *p == '\n' || *p == '\r' || *p == 0) continue;
        Cmd c; memset(&c, 0, sizeof c); long client;
        int n = sscanf(p, "%ld %ld %ld %31s %63s %63s %63s %63s", &c.step, &c.t, &client, c.kind, c.id, c.a, c.b, c.c);
        if (n < 6) { fprintf(stderr, "bad command line: %s", line); exit(1); }
        c.nf = n - 5;
        if (NCMDS == cap) { cap = cap ? 2 * cap : 64; CMDS = (Cmd *)realloc(CMDS, cap * sizeof(Cmd)); }
        CMDS[NCMDS++] = c;
    }
    fclose(f);
}

static int find_pattern(EN_Project ph, const char *id, int *idx)
{
    if (!strcmp(id, "*")) { *idx = 0; return 0; }
    return EN_getpatternindex(ph, id, idx);
}

/* Apply the commands of `step`; exits if a command's time is wrong. */
static void apply_commands(EN_Project ph, int step)
{
    Project *pr = (Project *)ph;
    while (NEXTCMD < NCMDS && CMDS[NEXTCMD].step == step) {
        Cmd *c = &CMDS[NEXTCMD++];
        if (c->t != pr->times.Htime) {
            fprintf(stderr, "command for step %ld at t=%ld, but the time is %ld\n", c->step, c->t, pr->times.Htime);
            exit(1);
        }
        int e = 0, i = 0, j = 0;
        if (!strcmp(c->kind, "link_status") || !strcmp(c->kind, "link_setting")) {
            e = EN_getlinkindex(ph, c->id, &i);
            if (!e) e = EN_setlinkvalue(ph, i, !strcmp(c->kind, "link_status") ? EN_STATUS : EN_SETTING, strtod(c->a, NULL));
        } else if (!strcmp(c->kind, "base_demand")) {
            e = EN_getnodeindex(ph, c->id, &i);
            if (!e) e = EN_setbasedemand(ph, i, atoi(c->a), strtod(c->b, NULL));
        } else if (!strcmp(c->kind, "demand_pattern")) {
            e = EN_getnodeindex(ph, c->id, &i);
            if (!e) e = find_pattern(ph, c->a, &j);
            if (!e) e = EN_setnodevalue(ph, i, EN_PATTERN, (double)j);
        } else if (!strcmp(c->kind, "tank_level") || !strcmp(c->kind, "emitter")) {
            e = EN_getnodeindex(ph, c->id, &i);
            if (!e) e = EN_setnodevalue(ph, i, c->kind[0] == 't' ? EN_TANKLEVEL : EN_EMITTER, strtod(c->a, NULL));
        } else if (!strcmp(c->kind, "pattern_value")) {
            e = find_pattern(ph, c->id, &i);
            if (!e) e = EN_setpatternvalue(ph, i, atoi(c->a), strtod(c->b, NULL));
        } else if (!strcmp(c->kind, "curve_value")) {
            e = EN_getcurveindex(ph, c->id, &i);
            if (!e) e = EN_setcurvevalue(ph, i, atoi(c->a), strtod(c->b, NULL), strtod(c->c, NULL));
        } else { fprintf(stderr, "unknown command %s\n", c->kind); exit(1); }
        if (CODES) fprintf(CODES, "%d\n", e);
    }
}

static void usage(void)
{
    fprintf(stderr,
      "usage: epanet-oracle --inp FILE --out FILE [--case NAME] [--input-sha256 HEX]\n"
      "                     [--set KEY=VALUE]... [--keep-quality]\n"
      "                     [--level hashes|full|iter|model] [--from-step N] [--to-step N]\n"
      "                     [--epanet-files PREFIX] [--commands LOG [--command-codes FILE]] [--values FILE]\n"
      "  --commands applies an hm command log through EN_set* between EN_nextH and EN_runH (M11)\n"
      "  --values FILE writes the toolkit's EN_get* values after every EN_runH (M12)\n"
      "  --epanet-files also writes EPANET's own PREFIX.rpt and PREFIX.out (M10)\n"
      "  --level model writes JSON (docs/MODEL_DUMP.md) instead of a .eor dump\n");
    exit(1);
}

int main(int argc, char **argv)
{
    const char *inp = NULL, *out = NULL, *casename = "", *sha = "";
    const char *sets[64]; int nsets = 0, keepq = 0, level = 0;
    const char *files = NULL;   /* --epanet-files PREFIX */
    for (int a = 1; a < argc; a++) {
        if (!strcmp(argv[a], "--inp") && a + 1 < argc) inp = argv[++a];
        else if (!strcmp(argv[a], "--out") && a + 1 < argc) out = argv[++a];
        else if (!strcmp(argv[a], "--case") && a + 1 < argc) casename = argv[++a];
        else if (!strcmp(argv[a], "--input-sha256") && a + 1 < argc) sha = argv[++a];
        else if (!strcmp(argv[a], "--set") && a + 1 < argc && nsets < 64) sets[nsets++] = argv[++a];
        else if (!strcmp(argv[a], "--keep-quality")) keepq = 1;
        else if (!strcmp(argv[a], "--level") && a + 1 < argc) {
            a++; level = !strcmp(argv[a], "hashes") ? 0 : !strcmp(argv[a], "full") ? 1 : !strcmp(argv[a], "iter") ? 2 : !strcmp(argv[a], "model") ? 3 : -1;
            if (level < 0) usage();
        }
        else if (!strcmp(argv[a], "--from-step") && a + 1 < argc) FROM_STEP = atoi(argv[++a]);
        else if (!strcmp(argv[a], "--to-step") && a + 1 < argc) TO_STEP = atoi(argv[++a]);
        else if (!strcmp(argv[a], "--epanet-files") && a + 1 < argc) files = argv[++a];
        else if (!strcmp(argv[a], "--commands") && a + 1 < argc) load_commands(argv[++a]);
        else if (!strcmp(argv[a], "--values") && a + 1 < argc) {
            VALUES = fopen(argv[++a], "wb"); if (!VALUES) { perror(argv[a]); return 2; }
        }
        else if (!strcmp(argv[a], "--command-codes") && a + 1 < argc) {
            CODES = fopen(argv[++a], "w"); if (!CODES) { perror(argv[a]); return 2; }
        }
        else usage();
    }
    if (!inp || !out) usage();
    if (level == 2 && strcmp(ORACLE_VARIANT, "instrumented")) {
        fprintf(stderr, "--level iter needs the instrumented build (epanet-oracle-iter)\n"); return 1;
    }
    if (level != 3) { OUT = fopen(out, "wb"); if (!OUT) { perror(out); return 2; } }

    EN_Project ph; EN_createproject(&ph);
    /* With --epanet-files, EPANET writes its report and binary output files
     * as EN_runproject would: EN_open with both files, hydraulics saved
     * (EN_SAVE), then EN_closeH, EN_saveH and EN_report after the loop.
     * The solver runs exactly as without them (EN_SAVE only adds savehyd). */
    char rptname[1024] = "/dev/null", outname[1024] = "";
    if (files) {
        snprintf(rptname, sizeof rptname, "%s.rpt", files);
        snprintf(outname, sizeof outname, "%s.out", files);
    }
    int openerr = EN_open(ph, inp, rptname, outname);
    Project *pr = (Project *)ph;
    Network *net = &pr->network;

    char setjson[4096] = "{";
    int seterr = 0;
    if (openerr <= 100) {
        for (int i = 0; i < nsets; i++) {
            int e = apply_setting(ph, sets[i], setjson, sizeof setjson);
            if (e == -1 || e == -2) { fprintf(stderr, "bad --set %s\n", sets[i]); return 1; }
            if (e > 0 && !seterr) seterr = e;
        }
        if (!keepq) EN_setqualtype(ph, EN_NONE, "", "", "");
    }
    strncat(setjson, "}", sizeof setjson - strlen(setjson) - 1);

    if (level == 3) {
        int r = model_dump(ph, out, casename, inp, sha, setjson, openerr, seterr);
        EN_close(ph); EN_deleteproject(ph);
        return r;
    }

    /* Register arrays */
    int nn = net->Nnodes, nl = net->Nlinks, nt = net->Ntanks, np = net->Npumps, nj = net->Njuncs;
    add_spec(STEP_ARR, &NSTEP_ARR, "IntScalars", "scalar", DT_I64, 3);
    add_spec(STEP_ARR, &NSTEP_ARR, "SolverScalars", "scalar", DT_F64, 8);
    add_spec(STEP_ARR, &NSTEP_ARR, "FlowBalance", "scalar", DT_F64, 8);
    add_spec(STEP_ARR, &NSTEP_ARR, "NodeHead", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "NodeDemand", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "FullDemand", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "DemandFlow", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "EmitterFlow", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "LeakageFlow", "node", DT_F64, nn);
    add_spec(STEP_ARR, &NSTEP_ARR, "LinkFlow", "link", DT_F64, nl);
    add_spec(STEP_ARR, &NSTEP_ARR, "LinkSetting", "link", DT_F64, nl);
    add_spec(STEP_ARR, &NSTEP_ARR, "LinkStatus", "link", DT_U8, nl);
    add_spec(STEP_ARR, &NSTEP_ARR, "OldStatus", "link+tank", DT_U8, nl + nt);
    add_spec(STEP_ARR, &NSTEP_ARR, "TankVolume", "tank", DT_F64, nt);
    add_spec(STEP_ARR, &NSTEP_ARR, "PumpEnergy", "pump*8", DT_F64, (size_t)np * 8);

    /* Open hydraulics now so the sparse structure (Ncoeffs) exists */
    int herr = 0;
    if (openerr <= 100) { herr = EN_openH(ph); if (!herr) herr = EN_initH(ph, files ? EN_SAVE : EN_NOSAVE); }
    int ncoef = (openerr <= 100 && !herr) ? pr->hydraul.smatrix.Ncoeffs : 0;
    if (level == 2) {
        add_spec(ITER_ARR, &NITER_ARR, "P", "link", DT_F64, nl);
        add_spec(ITER_ARR, &NITER_ARR, "Y", "link", DT_F64, nl);
        add_spec(ITER_ARR, &NITER_ARR, "Aii", "matrow", DT_F64, nj);
        add_spec(ITER_ARR, &NITER_ARR, "Aij", "coeff", DT_F64, ncoef);
        add_spec(ITER_ARR, &NITER_ARR, "F", "matrow", DT_F64, nj);
        add_spec(ITER_ARR, &NITER_ARR, "Xflow", "node", DT_F64, nn);
        add_spec(ITER_ARR, &NITER_ARR, "LinkFlow", "link", DT_F64, nl);
        add_spec(ITER_ARR, &NITER_ARR, "NodeHead", "node", DT_F64, nn);
        add_spec(ITER_ARR, &NITER_ARR, "LinkStatus", "link", DT_U8, nl);
    }

    /* ---- header JSON ---- */
    size_t cap = 1 << 20; size_t idcap = 64 + (size_t)(nn + nl) * 80;
    char *hdr = (char *)malloc(cap + idcap); size_t o = 0;
    char tmp[1024];
    const char *dtn[] = {"f64", "u8", "i64"};
    o += snprintf(hdr + o, cap - o, "{\"format\":\"epanet-oracle\",\"format_version\":%d,", FORMAT_VERSION);
    json_str(tmp, sizeof tmp, casename); o += snprintf(hdr + o, cap - o, "\"case\":%s,", tmp);
    json_str(tmp, sizeof tmp, inp); o += snprintf(hdr + o, cap - o, "\"input\":%s,", tmp);
    json_str(tmp, sizeof tmp, sha); o += snprintf(hdr + o, cap - o, "\"input_sha256\":%s,", tmp);
    o += snprintf(hdr + o, cap - o, "\"settings\":%s,\"force_no_quality\":%s,", setjson, keepq ? "false" : "true");
    o += snprintf(hdr + o, cap - o, "\"epanet_commit\":\"%s\",\"variant\":\"%s\",", EPANET_COMMIT, ORACLE_VARIANT);
    json_str(tmp, sizeof tmp, ORACLE_CFLAGS);
    o += snprintf(hdr + o, cap - o, "\"build\":{\"cc\":\"gcc %s\",\"cflags\":%s,\"glibc\":\"%s\"},", __VERSION__, tmp, gnu_get_libc_version());
    o += snprintf(hdr + o, cap - o, "\"open_error\":%d,\"setting_error\":%d,\"openh_error\":%d,", openerr, seterr, herr);
    o += snprintf(hdr + o, cap - o, "\"level\":\"%s\",\"from_step\":%d,\"to_step\":%d,", level == 0 ? "hashes" : level == 1 ? "full" : "iter", FROM_STEP, TO_STEP);
    o += snprintf(hdr + o, cap - o, "\"counts\":{\"nodes\":%d,\"links\":%d,\"junctions\":%d,\"tanks\":%d,\"pumps\":%d,\"coeffs\":%d},", nn, nl, nj, nt, np, ncoef);
    o += snprintf(hdr + o, cap - o, "\"step_arrays\":[");
    for (int k = 0; k < NSTEP_ARR; k++) o += snprintf(hdr + o, cap - o, "%s{\"name\":\"%s\",\"kind\":\"%s\",\"dtype\":\"%s\",\"len\":%zu}", k ? "," : "", STEP_ARR[k].name, STEP_ARR[k].kind, dtn[STEP_ARR[k].dtype], STEP_ARR[k].len);
    o += snprintf(hdr + o, cap - o, "],\"iter_arrays\":[");
    for (int k = 0; k < NITER_ARR; k++) o += snprintf(hdr + o, cap - o, "%s{\"name\":\"%s\",\"kind\":\"%s\",\"dtype\":\"%s\",\"len\":%zu}", k ? "," : "", ITER_ARR[k].name, ITER_ARR[k].kind, dtn[ITER_ARR[k].dtype], ITER_ARR[k].len);
    o += snprintf(hdr + o, cap - o, "],\"node_ids\":[");
    for (int i = 1; openerr <= 100 && i <= nn; i++) { char id[EN_MAXID + 1]; EN_getnodeid(ph, i, id); json_str(tmp, sizeof tmp, id); o += snprintf(hdr + o, cap + idcap - o, "%s%s", i > 1 ? "," : "", tmp); }
    o += snprintf(hdr + o, cap + idcap - o, "],\"link_ids\":[");
    for (int i = 1; openerr <= 100 && i <= nl; i++) { char id[EN_MAXID + 1]; EN_getlinkid(ph, i, id); json_str(tmp, sizeof tmp, id); o += snprintf(hdr + o, cap + idcap - o, "%s%s", i > 1 ? "," : "", tmp); }
    o += snprintf(hdr + o, cap + idcap - o, "]}");
    put("EPORACL1", 8); put_u32((uint32_t)o); put(hdr, o);
    free(hdr);

    if (openerr > 100 || herr) {
        put_u8('X'); put_i32(openerr > 100 ? openerr : herr);
        put_u8('E'); put_u32(0); put_u64(hash_init()); put_i32(openerr > 100 ? openerr : herr);
        fclose(OUT);
        EN_close(ph); EN_deleteproject(ph);   /* flushes the report file */
        return 0;
    }

#ifdef ORACLE_INSTRUMENTED
    if (level == 2) epanet_oracle_iter_hook = iter_hook;
#endif

    /* ---- time loop ---- */
    uint64_t runhash = hash_init();
    long t, tstep = 0; int step = 0, lasterr = 0;
    uint64_t *hs = (uint64_t *)malloc(sizeof(uint64_t) * NSTEP_ARR);
    do {
        CUR_STEP = step;
        apply_commands(ph, step);
        int e = EN_runH(ph, &t);
        if (e) lasterr = e;
        if (VALUES) write_values(ph);
        /* capture hashes (and full arrays if in range) BEFORE nextH changes tanks */
        uint64_t stephash = hash_init();
        int full = (level >= 1 && in_range(step));
        /* full arrays are buffered into a temp file-sized block */
        size_t fullcap = 0, fulllen = 0; unsigned char *fullbuf = NULL;
        for (int k = 0; k < NSTEP_ARR; k++) {
            size_t b; const void *p = step_array(pr, k, &b);
            hs[k] = hash_bytes(hash_init(), p, b);
            stephash = hash_bytes(stephash, &hs[k], 8);
            if (full) {
                if (fulllen + b > fullcap) { fullcap = (fulllen + b) * 2 + 1024; fullbuf = realloc(fullbuf, fullcap); }
                memcpy(fullbuf + fulllen, p, b); fulllen += b;
            }
        }
        int ne = EN_nextH(ph, &tstep);
        if (ne) lasterr = ne;
        put_u8(full ? 'F' : 'S');
        put_u32((uint32_t)step); put_i64(t); put_i64(tstep); put_i32(e); put_i32(ne);
        for (int k = 0; k < NSTEP_ARR; k++) put_u64(hs[k]);
        put_u64(stephash);
        if (full) put(fullbuf, fulllen);
        free(fullbuf);
        runhash = hash_bytes(runhash, &stephash, 8);
        step++;
        if (e > 100 || ne > 100) break;
    } while (tstep > 0);
    EN_closeH(ph);
    if (files && lasterr <= 100) {
        int se = EN_saveH(ph);
        if (!se) EN_report(ph);
    }
    put_u8('E'); put_u32((uint32_t)step); put_u64(runhash); put_i32(lasterr);
    fclose(OUT);
    if (CODES) fclose(CODES);
    if (VALUES) fclose(VALUES);
    if (NEXTCMD < NCMDS) {
        fprintf(stderr, "%d commands after the last step were not applied\n", NCMDS - NEXTCMD); return 1;
    }
    printf("%s: %d steps, run hash %016llx, last code %d\n", casename[0] ? casename : inp, step, (unsigned long long)runhash, lasterr);
    EN_close(ph); EN_deleteproject(ph);
    return 0;
}
