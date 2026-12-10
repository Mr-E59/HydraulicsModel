/*
 * epanet-bench: times EPANET's hydraulic run for one case (M9), as the
 * oracle runs it (EN_open, the --set overrides, quality off, EN_openH,
 * EN_initH(EN_NOSAVE), then EN_runH/EN_nextH to the end), without writing
 * anything. Built from the same pinned library and flags as epanet-oracle.
 *
 *   epanet-bench --inp FILE [--set KEY=VALUE]...
 *
 * Prints one JSON object: open_s (EN_open), setup_s (EN_openH + EN_initH),
 * run_s (the step loop), steps, iterations (sum of trials), last_code,
 * peak_rss_kb (VmHWM from /proc/self/status: getrusage's ru_maxrss is
 * not used because Linux carries it over from the parent across exec).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "epanet2_2.h"
#include "types.h"

static double now(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec * 1e-9;
}

/* Peak resident set size of this process in kB (VmHWM), 0 if unknown. */
static long peak_rss_kb(void)
{
    FILE *f = fopen("/proc/self/status", "r");
    char line[256];
    long kb = 0;
    if (!f) return 0;
    while (fgets(line, sizeof line, f))
        if (!strncmp(line, "VmHWM:", 6)) { kb = atol(line + 6); break; }
    fclose(f);
    return kb;
}

static const struct { const char *key; int time; int code; } KEYS[] = {
    {"DURATION", 1, EN_DURATION}, {"HYDSTEP", 1, EN_HYDSTEP}, {"QUALSTEP", 1, EN_QUALSTEP},
    {"PATTERNSTEP", 1, EN_PATTERNSTEP}, {"PATTERNSTART", 1, EN_PATTERNSTART},
    {"REPORTSTEP", 1, EN_REPORTSTEP}, {"REPORTSTART", 1, EN_REPORTSTART},
    {"RULESTEP", 1, EN_RULESTEP}, {"STARTTIME", 1, EN_STARTTIME},
};

int main(int argc, char **argv)
{
    const char *inp = NULL, *sets[64];
    int nsets = 0;
    for (int a = 1; a < argc; a++) {
        if (!strcmp(argv[a], "--inp") && a + 1 < argc) inp = argv[++a];
        else if (!strcmp(argv[a], "--set") && a + 1 < argc && nsets < 64) sets[nsets++] = argv[++a];
        else { fprintf(stderr, "usage: epanet-bench --inp FILE [--set KEY=VALUE]...\n"); return 1; }
    }
    if (!inp) { fprintf(stderr, "--inp is required\n"); return 1; }

    EN_Project ph;
    EN_createproject(&ph);
    double t0 = now();
    int err = EN_open(ph, inp, "/dev/null", "");
    double t1 = now();
    if (err > 100) { fprintf(stderr, "EN_open: %d\n", err); return 2; }
    for (int i = 0; i < nsets; i++) {
        const char *eq = strchr(sets[i], '=');
        int found = 0;
        for (size_t k = 0; eq && k < sizeof KEYS / sizeof KEYS[0]; k++) {
            if (strlen(KEYS[k].key) == (size_t)(eq - sets[i]) && !strncmp(KEYS[k].key, sets[i], eq - sets[i])) {
                EN_settimeparam(ph, KEYS[k].code, (long)atof(eq + 1));
                found = 1;
            }
        }
        if (!found) { fprintf(stderr, "bad --set %s\n", sets[i]); return 1; }
    }
    EN_setqualtype(ph, EN_NONE, "", "", "");

    double t2 = now();
    err = EN_openH(ph);
    if (!err) err = EN_initH(ph, EN_NOSAVE);
    double t3 = now();
    if (err) { fprintf(stderr, "EN_openH/EN_initH: %d\n", err); return 2; }

    Project *pr = (Project *)ph;
    long t, tstep = 0, steps = 0, iters = 0;
    int last = 0;
    do {
        int e = EN_runH(ph, &t);
        iters += pr->hydraul.Iterations;
        int ne = EN_nextH(ph, &tstep);
        if (e) last = e;
        if (ne) last = ne;
        steps++;
        if (e > 100 || ne > 100) break;
    } while (tstep > 0);
    double t4 = now();
    EN_closeH(ph);

    printf("{\"open_s\":%.6f,\"setup_s\":%.6f,\"run_s\":%.6f,\"steps\":%ld,\"iterations\":%ld,"
           "\"last_code\":%d,\"peak_rss_kb\":%ld}\n",
           t1 - t0, t3 - t2, t4 - t3, steps, iters, last, peak_rss_kb());
    EN_close(ph);
    EN_deleteproject(ph);
    return 0;
}
