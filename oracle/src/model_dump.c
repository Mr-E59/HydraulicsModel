/*
 * Model dump for epanet-oracle (--level model): the network exactly as EPANET
 * holds it, written as JSON with every double as its 64-bit pattern in hex
 * (16 lowercase digits), so the Rust importer can be compared bit for bit.
 *
 * Included by oracle.c. Read-only: it never changes the project.
 *
 * Layout (docs/MODEL_DUMP.md):
 *   { "format": "epanet-oracle-model", "format_version": 1, ...header...,
 *     "stages": [ {"stage": "open", ...}, {"stage": "openh", ...}, {"stage": "inith", ...} ] }
 * Every stage holds a full network snapshot; "openh" adds the sparse matrix
 * structures and adjacency lists, "inith" the initial hydraulic state.
 * Arrays are 0-based in the JSON; element k is EPANET's index k+1. Index
 * values (node, link, pattern, curve) are EPANET's 1-based indexes, 0 = none.
 */

/* ------------------------------------------------------------- writer */
static FILE *MJ;
static int MJ_first = 1;    /* no comma needed before the next item */

static void mj_raw(const char *s) { fputs(s, MJ); }
static void mj_sep(void) { if (!MJ_first) fputc(',', MJ); MJ_first = 0; }
static void mj_key(const char *k) { mj_sep(); fprintf(MJ, "\"%s\":", k); MJ_first = 1; }
static void mj_open(char c) { fputc(c, MJ); MJ_first = 1; }
static void mj_close(char c) { fputc(c, MJ); MJ_first = 0; }
static void mj_okey(const char *k) { mj_key(k); mj_open('{'); }
static void mj_akey(const char *k) { mj_key(k); mj_open('['); }

static void mj_strv(const char *s)
{
    mj_sep();
    fputc('"', MJ);
    for (; s && *s; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') { fputc('\\', MJ); fputc(c, MJ); }
        else if (c < 0x20) fprintf(MJ, "\\u%04x", c);
        else fputc(c, MJ);
    }
    fputc('"', MJ);
}
static void mj_intv(long long v) { mj_sep(); fprintf(MJ, "%lld", v); }
static void mj_dblv(double d)
{
    uint64_t b; memcpy(&b, &d, 8);
    mj_sep(); fprintf(MJ, "\"%016llx\"", (unsigned long long)b);
}
static void mj_str(const char *k, const char *s) { mj_key(k); mj_strv(s); }
static void mj_int(const char *k, long long v) { mj_key(k); mj_intv(v); }
static void mj_dbl(const char *k, double d) { mj_key(k); mj_dblv(d); }

/* Column helpers: one JSON array per field, over EPANET's 1-based arrays. */
#define COL_D(key, n, expr) do { int i_; mj_akey(key); for (i_ = 1; i_ <= (n); i_++) { int i = i_; (void)i; mj_dblv(expr); } mj_close(']'); } while (0)
#define COL_I(key, n, expr) do { int i_; mj_akey(key); for (i_ = 1; i_ <= (n); i_++) { int i = i_; (void)i; mj_intv((long long)(expr)); } mj_close(']'); } while (0)
#define COL_S(key, n, expr) do { int i_; mj_akey(key); for (i_ = 1; i_ <= (n); i_++) { int i = i_; (void)i; mj_strv(expr); } mj_close(']'); } while (0)

/* ------------------------------------------------------------ network */
static void md_counts(Network *net)
{
    mj_okey("counts");
    mj_int("nodes", net->Nnodes); mj_int("tanks", net->Ntanks); mj_int("junctions", net->Njuncs);
    mj_int("links", net->Nlinks); mj_int("pipes", net->Npipes); mj_int("pumps", net->Npumps);
    mj_int("valves", net->Nvalves); mj_int("controls", net->Ncontrols); mj_int("rules", net->Nrules);
    mj_int("patterns", net->Npats); mj_int("curves", net->Ncurves);
    mj_close('}');
}

static void md_nodes(Network *net)
{
    int n = net->Nnodes;
    mj_okey("nodes");
    COL_S("id", n, net->Node[i].ID);
    COL_I("type", n, net->Node[i].Type);
    COL_D("el", n, net->Node[i].El);
    COL_D("x", n, net->Node[i].X);
    COL_D("y", n, net->Node[i].Y);
    COL_D("c0", n, net->Node[i].C0);
    COL_D("ke", n, net->Node[i].Ke);
    COL_S("tag", n, net->Node[i].Tag ? net->Node[i].Tag : "");
    /* demand lists in list order, flattened: demand_start[i]..demand_start[i+1] */
    {
        int i, k = 0; Pdemand d;
        mj_akey("demand_start");
        for (i = 1; i <= n; i++) { mj_intv(k); for (d = net->Node[i].D; d; d = d->next) k++; }
        mj_intv(k);
        mj_close(']');
        mj_akey("demand_base");
        for (i = 1; i <= n; i++) for (d = net->Node[i].D; d; d = d->next) mj_dblv(d->Base);
        mj_close(']');
        mj_akey("demand_pat");
        for (i = 1; i <= n; i++) for (d = net->Node[i].D; d; d = d->next) mj_intv(d->Pat);
        mj_close(']');
        mj_akey("demand_name");
        for (i = 1; i <= n; i++) for (d = net->Node[i].D; d; d = d->next) mj_strv(d->Name ? d->Name : "");
        mj_close(']');
    }
    /* quality sources: -1 = none */
    COL_I("source_type", n, net->Node[i].S ? (int)net->Node[i].S->Type : -1);
    COL_D("source_c0", n, net->Node[i].S ? net->Node[i].S->C0 : 0.0);
    COL_I("source_pat", n, net->Node[i].S ? net->Node[i].S->Pat : 0);
    mj_close('}');
}

static void md_links(Network *net)
{
    int n = net->Nlinks;
    mj_okey("links");
    COL_S("id", n, net->Link[i].ID);
    COL_I("type", n, net->Link[i].Type);
    COL_I("n1", n, net->Link[i].N1);
    COL_I("n2", n, net->Link[i].N2);
    COL_D("diam", n, net->Link[i].Diam);
    COL_D("len", n, net->Link[i].Len);
    COL_D("kc", n, net->Link[i].Kc);
    COL_D("km", n, net->Link[i].Km);
    COL_D("kb", n, net->Link[i].Kb);
    COL_D("kw", n, net->Link[i].Kw);
    COL_D("r", n, net->Link[i].R);
    COL_D("rc", n, net->Link[i].Rc);
    COL_D("leak_area", n, net->Link[i].LeakArea);
    COL_D("leak_expan", n, net->Link[i].LeakExpan);
    COL_I("init_status", n, net->Link[i].InitStatus);
    COL_D("init_setting", n, net->Link[i].InitSetting);
    COL_S("tag", n, net->Link[i].Tag ? net->Link[i].Tag : "");
    mj_close('}');
}

static void md_tanks(Network *net)
{
    int n = net->Ntanks;
    mj_okey("tanks");
    COL_I("node", n, net->Tank[i].Node);
    COL_D("a", n, net->Tank[i].A);
    COL_D("hmin", n, net->Tank[i].Hmin);
    COL_D("hmax", n, net->Tank[i].Hmax);
    COL_D("h0", n, net->Tank[i].H0);
    COL_D("vmin", n, net->Tank[i].Vmin);
    COL_D("vmax", n, net->Tank[i].Vmax);
    COL_D("v0", n, net->Tank[i].V0);
    COL_D("kb", n, net->Tank[i].Kb);
    COL_D("v", n, net->Tank[i].V);
    COL_I("pat", n, net->Tank[i].Pat);
    COL_I("vcurve", n, net->Tank[i].Vcurve);
    COL_I("mix_model", n, net->Tank[i].MixModel);
    COL_D("v1frac", n, net->Tank[i].V1frac);
    COL_I("can_overflow", n, net->Tank[i].CanOverflow);
    mj_close('}');
}

static void md_pumps(Network *net)
{
    int n = net->Npumps;
    mj_okey("pumps");
    COL_I("link", n, net->Pump[i].Link);
    COL_I("ptype", n, net->Pump[i].Ptype);
    COL_D("q0", n, net->Pump[i].Q0);
    COL_D("qmax", n, net->Pump[i].Qmax);
    COL_D("hmax", n, net->Pump[i].Hmax);
    COL_D("h0", n, net->Pump[i].H0);
    COL_D("r", n, net->Pump[i].R);
    COL_D("n", n, net->Pump[i].N);
    COL_I("hcurve", n, net->Pump[i].Hcurve);
    COL_I("ecurve", n, net->Pump[i].Ecurve);
    COL_I("upat", n, net->Pump[i].Upat);
    COL_I("epat", n, net->Pump[i].Epat);
    COL_D("ecost", n, net->Pump[i].Ecost);
    mj_close('}');
    mj_okey("valves");
    COL_I("link", net->Nvalves, net->Valve[i].Link);
    COL_I("curve", net->Nvalves, net->Valve[i].Curve);
    mj_close('}');
}

static void md_patterns_curves(Network *net)
{
    int i, k;
    mj_akey("patterns");
    for (i = 1; i <= net->Npats; i++) {
        Spattern *p = &net->Pattern[i];
        mj_sep(); mj_open('{');
        mj_str("id", p->ID);
        mj_akey("f"); for (k = 0; k < p->Length; k++) mj_dblv(p->F[k]); mj_close(']');
        mj_close('}');
    }
    mj_close(']');
    mj_akey("curves");
    for (i = 1; i <= net->Ncurves; i++) {
        Scurve *c = &net->Curve[i];
        mj_sep(); mj_open('{');
        mj_str("id", c->ID);
        mj_int("type", c->Type);
        mj_akey("x"); for (k = 0; k < c->Npts; k++) mj_dblv(c->X[k]); mj_close(']');
        mj_akey("y"); for (k = 0; k < c->Npts; k++) mj_dblv(c->Y[k]); mj_close(']');
        mj_close('}');
    }
    mj_close(']');
}

static void md_controls_rules(Network *net)
{
    int n = net->Ncontrols, i;
    mj_okey("controls");
    COL_I("link", n, net->Control[i].Link);
    COL_I("node", n, net->Control[i].Node);
    COL_I("time", n, net->Control[i].Time);
    COL_D("grade", n, net->Control[i].Grade);
    COL_D("setting", n, net->Control[i].Setting);
    COL_I("status", n, net->Control[i].Status);
    COL_I("type", n, net->Control[i].Type);
    COL_I("enabled", n, net->Control[i].isEnabled);
    mj_close('}');
    mj_akey("rules");
    for (i = 1; i <= net->Nrules; i++) {
        Srule *r = &net->Rule[i];
        Spremise *p; Saction *a; int pass;
        mj_sep(); mj_open('{');
        mj_str("label", r->label);
        mj_dbl("priority", r->priority);
        mj_int("enabled", r->isEnabled);
        mj_akey("premises");
        for (p = r->Premises; p; p = p->next) {
            mj_sep(); mj_open('{');
            mj_int("logop", p->logop); mj_int("object", p->object); mj_int("index", p->index);
            mj_int("variable", p->variable); mj_int("relop", p->relop); mj_int("status", p->status);
            mj_dbl("value", p->value);
            mj_close('}');
        }
        mj_close(']');
        for (pass = 0; pass < 2; pass++) {
            mj_akey(pass ? "else" : "then");
            for (a = pass ? r->ElseActions : r->ThenActions; a; a = a->next) {
                mj_sep(); mj_open('{');
                mj_int("link", a->link); mj_int("status", a->status); mj_dbl("setting", a->setting);
                mj_close('}');
            }
            mj_close(']');
        }
        mj_close('}');
    }
    mj_close(']');
}

static void md_options(Project *pr)
{
    Hydraul *h = &pr->hydraul; Times *t = &pr->times; Quality *q = &pr->quality; Parser *ps = &pr->parser;
    int i;
    mj_okey("times");
    mj_int("tstart", t->Tstart); mj_int("hstep", t->Hstep); mj_int("pstep", t->Pstep);
    mj_int("pstart", t->Pstart); mj_int("rstep", t->Rstep); mj_int("rstart", t->Rstart);
    mj_int("rtime", t->Rtime); mj_int("htime", t->Htime); mj_int("hydstep", t->Hydstep);
    mj_int("qstep", t->Qstep); mj_int("qtime", t->Qtime); mj_int("rulestep", t->Rulestep);
    mj_int("dur", t->Dur);
    mj_close('}');
    mj_okey("hydraul");
    mj_dbl("htol", h->Htol); mj_dbl("qtol", h->Qtol); mj_dbl("rqtol", h->RQtol);
    mj_dbl("hexp", h->Hexp); mj_dbl("qexp", h->Qexp); mj_dbl("pexp", h->Pexp);
    mj_dbl("pmin", h->Pmin); mj_dbl("preq", h->Preq); mj_dbl("dmult", h->Dmult);
    mj_dbl("hacc", h->Hacc); mj_dbl("flow_change_limit", h->FlowChangeLimit);
    mj_dbl("head_error_limit", h->HeadErrorLimit); mj_dbl("damp_limit", h->DampLimit);
    mj_dbl("viscos", h->Viscos); mj_dbl("spgrav", h->SpGrav); mj_dbl("epump", h->Epump);
    mj_dbl("ecost", h->Ecost); mj_dbl("dcost", h->Dcost);
    mj_int("def_pat", h->DefPat); mj_int("epat", h->Epat); mj_int("demand_model", h->DemandModel);
    mj_int("formflag", h->Formflag); mj_int("emit_back_flag", h->EmitBackFlag);
    mj_int("max_iter", h->MaxIter); mj_int("extra_iter", h->ExtraIter);
    mj_int("check_freq", h->CheckFreq); mj_int("max_check", h->MaxCheck);
    mj_close('}');
    mj_okey("quality");
    mj_int("qualflag", q->Qualflag); mj_int("trace_node", q->TraceNode);
    mj_str("chem_name", q->ChemName); mj_str("chem_units", q->ChemUnits);
    mj_dbl("ctol", q->Ctol); mj_dbl("diffus", q->Diffus); mj_dbl("rfactor", q->Rfactor);
    mj_dbl("bulk_order", q->BulkOrder); mj_dbl("wall_order", q->WallOrder); mj_dbl("tank_order", q->TankOrder);
    mj_dbl("kbulk", q->Kbulk); mj_dbl("kwall", q->Kwall); mj_dbl("climit", q->Climit);
    mj_close('}');
    /* Report status flag: with Status YES/FULL, writehydstat() updates
       OldStatus, which is exported state (docs/EPANET_ISSUES.md). */
    mj_okey("report");
    mj_int("statflag", pr->report.Statflag);
    mj_close('}');
    mj_okey("units");
    mj_int("unitsflag", ps->Unitsflag); mj_int("flowflag", ps->Flowflag); mj_int("pressflag", ps->Pressflag);
    mj_akey("ucf"); for (i = 0; i < MAXVAR; i++) mj_dblv(pr->Ucf[i]); mj_close(']');
    mj_close('}');
}

static void md_network(Project *pr)
{
    Network *net = &pr->network;
    md_counts(net);
    md_nodes(net);
    md_links(net);
    md_tanks(net);
    md_pumps(net);
    md_patterns_curves(net);
    md_controls_rules(net);
    md_options(pr);
}

/* Sparse structures and adjacency lists, built by EN_openH (createsparse). */
static void md_sparse(Project *pr)
{
    Network *net = &pr->network; Smatrix *sm = &pr->hydraul.smatrix;
    int nn = net->Nnodes, nj = net->Njuncs, i, k;
    Padjlist a;
    mj_okey("sparse");
    mj_int("ncoeffs", sm->Ncoeffs);
    COL_I("order", nn, sm->Order[i]);
    COL_I("row", nn, sm->Row[i]);
    COL_I("ndx", net->Nlinks, sm->Ndx[i]);
    COL_I("xlnz", nj + 1, sm->XLNZ[i]);
    mj_akey("nzsub"); for (k = 1; k < sm->XLNZ[nj + 1]; k++) mj_intv(sm->NZSUB[k]); mj_close(']');
    mj_akey("lnz"); for (k = 1; k < sm->XLNZ[nj + 1]; k++) mj_intv(sm->LNZ[k]); mj_close(']');
    mj_close('}');
    /* adjacency lists in list order, CSR-flattened */
    mj_okey("adjacency");
    k = 0;
    mj_akey("start");
    for (i = 1; i <= nn; i++) { mj_intv(k); for (a = net->Adjlist[i]; a; a = a->next) k++; }
    mj_intv(k);
    mj_close(']');
    mj_akey("node"); for (i = 1; i <= nn; i++) for (a = net->Adjlist[i]; a; a = a->next) mj_intv(a->node); mj_close(']');
    mj_akey("link"); for (i = 1; i <= nn; i++) for (a = net->Adjlist[i]; a; a = a->next) mj_intv(a->link); mj_close(']');
    mj_close('}');
}

/* Initial hydraulic state set by EN_initH (inithyd, openleakage). */
static void md_initial_state(Project *pr)
{
    Network *net = &pr->network; Hydraul *h = &pr->hydraul;
    int nn = net->Nnodes, nl = net->Nlinks;
    mj_okey("state");
    COL_D("node_head", nn, h->NodeHead[i]);
    COL_D("node_demand", nn, h->NodeDemand[i]);
    COL_D("demand_flow", nn, h->DemandFlow[i]);
    COL_D("emitter_flow", nn, h->EmitterFlow[i]);
    COL_D("leakage_flow", nn, h->LeakageFlow[i]);
    COL_D("link_flow", nl, h->LinkFlow[i]);
    COL_D("link_setting", nl, h->LinkSetting[i]);
    COL_I("link_status", nl, h->LinkStatus[i]);
    COL_I("old_status", nl + net->Ntanks, h->OldStatus[i]);
    mj_int("has_leakage", h->HasLeakage);
    /* Leakage[] has Njuncs + 1 entries (create_leakage_objects) */
    if (h->HasLeakage && h->Leakage) {
        COL_D("leak_cfa", net->Njuncs, h->Leakage[i].cfa);
        COL_D("leak_cva", net->Njuncs, h->Leakage[i].cva);
        COL_D("leak_qfa", net->Njuncs, h->Leakage[i].qfa);
        COL_D("leak_qva", net->Njuncs, h->Leakage[i].qva);
    }
    mj_close('}');
}

static void md_stage(Project *pr, const char *name, int sparse, int state)
{
    mj_sep(); mj_open('{');
    mj_str("stage", name);
    md_network(pr);
    if (sparse) md_sparse(pr);
    if (state) md_initial_state(pr);
    mj_close('}');
}

/* Write the model dump: each stage is snapshotted before the next one runs,
   in the same order as a case run (open + settings + quality off -> openH ->
   initH). The open/setting errors come from main(); openh/inith errors are
   written after the stages. Returns 0, or 2 if the file cannot be written. */
static int model_dump(EN_Project ph, const char *path, const char *casename, const char *inp,
                      const char *sha, const char *setjson, int openerr, int seterr)
{
    Project *pr = (Project *)ph;
    int herr = 0, ierr = 0;
    MJ = fopen(path, "wb");
    if (!MJ) { perror(path); return 2; }
    mj_open('{');
    mj_str("format", "epanet-oracle-model");
    mj_int("format_version", 1);
    mj_str("case", casename); mj_str("input", inp); mj_str("input_sha256", sha);
    mj_key("settings"); mj_raw(setjson); MJ_first = 0;
    mj_str("epanet_commit", EPANET_COMMIT); mj_str("variant", ORACLE_VARIANT);
    mj_okey("build");
    { char cc[128]; snprintf(cc, sizeof cc, "gcc %s", __VERSION__); mj_str("cc", cc); }
    mj_str("cflags", ORACLE_CFLAGS); mj_str("glibc", gnu_get_libc_version());
    mj_close('}');
    mj_int("open_error", openerr);
    mj_int("setting_error", seterr);
    mj_akey("stages");
    if (openerr <= 100) {
        md_stage(pr, "open", 0, 0);
        herr = EN_openH(ph);
        if (!herr) {
            md_stage(pr, "openh", 1, 0);
            ierr = EN_initH(ph, EN_NOSAVE);
            if (!ierr) md_stage(pr, "inith", 1, 1);
        }
    }
    mj_close(']');
    mj_int("openh_error", herr);
    mj_int("inith_error", ierr);
    mj_close('}');
    fputc('\n', MJ);
    if (fclose(MJ) != 0) { perror(path); return 2; }
    return 0;
}
