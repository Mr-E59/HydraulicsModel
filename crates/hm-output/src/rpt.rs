//! The text report (`.rpt`): a port of the parts of EPANET's `report.c`
//! (and the report writes in `project.c`, `epanet.c`, `validate.c`) that a
//! hydraulics-only run uses, in the order `EN_open`, `EN_openH`,
//! `EN_initH`, the run, `EN_saveH`, `EN_report` write them.
//!
//! [`Report`] holds the page and line counters (`PageNum`, `LineNum`).
//! During the run it is the solver's [`RunLog`]: each [`Event`] becomes
//! the text EPANET writes at that point, under the same `[REPORT]` gates.
//! The date and time EPANET prints (the first page header, "Analysis
//! begun", "Analysis ended") come from the caller.

#![allow(clippy::too_many_arguments, clippy::needless_range_loop)]

use crate::cfmt::{clocktime, e as fe, f as ff, ljust, rjust, trunc};
use crate::errors::geterrmsg;
use crate::out::{MAGIC, pump_energy_stats};
use hm_core::model::field::*;
use hm_core::model::{
    ControlType, DemandModel, FlowUnits, HeadLoss, LinkType, Model, PressureUnits, QualityType, Status, UnitSystem,
};
use hm_core::prepare::Prepared;
use hm_core::solver::{Event, RunLog, Warning};
use hm_core::state::State;
use std::cell::RefCell;
use std::io::{self, Read, Seek, SeekFrom, Write};

const VISCOS: f64 = 1.1e-5;
const DIFFUS: f64 = 1.3e-8;
const BIG: f64 = 1.0e10;
const MAXCOUNT: usize = 10;
const TITLELEN: usize = 79;

const LOGO: [&str; 6] = [
    "******************************************************************",
    "*                           E P A N E T                          *",
    "*                   Hydraulic and Water Quality                  *",
    "*                   Analysis for Pipe Networks                   *",
    "*                          Version 2.3.06                        *",
    "******************************************************************",
];

const NODE_TXT: [&str; 3] = ["Junction", "Reservoir", "Tank"];
const LINK_TXT: [&str; 10] = ["CV", "Pipe", "Pump", "PRV", "PSV", "PBV", "FCV", "TCV", "GPV", "PCV"];
const STAT_TXT: [&str; 11] = [
    "closed because cannot deliver head",
    "temporarily closed",
    "closed",
    "open",
    "active",
    "open but exceeds maximum flow",
    "open but cannot deliver flow",
    "open but cannot deliver pressure",
    "filling",
    "emptying",
    "overflowing",
];
const FLDNAME: [&str; 15] = [
    "Elevation",
    "Demand",
    "Head",
    "Pressure",
    "Quality",
    "Length",
    "Diameter",
    "Flow",
    "Velocity",
    "Headloss",
    "Quality",
    "State",
    "Setting",
    "Reaction",
    "F-Factor",
];
const TSTAT_TXT: [&str; 5] = ["NONE", "AVERAGE", "MINIMUM", "MAXIMUM", "RANGE"];

fn link_txt(k: LinkType) -> &'static str {
    LINK_TXT[k.code() as usize]
}

fn stat_txt(s: Status) -> &'static str {
    STAT_TXT[s.code() as usize]
}

/// `RptFlowUnitsTxt`.
fn flow_units(f: FlowUnits) -> &'static str {
    ["cfs", "gpm", "mgd", "Imgd", "a-f/d", "L/s", "Lpm", "ML/d", "m3/h", "m3/d", "m3/s"][f.code() as usize]
}

/// The units text of each report field, as `initunits` sets it.
fn field_units(m: &Model) -> Vec<String> {
    let mut u = vec![String::new(); MAXVAR];
    let fl = flow_units(m.units.flow).to_string();
    let si = m.units.system == UnitSystem::Si;
    u[DEMAND] = fl.clone();
    u[FLOW] = fl;
    for (i, us, s) in [
        (ELEV, "ft", "m"),
        (HEAD, "ft", "m"),
        (LENGTH, "ft", "m"),
        (DIAM, "in", "mm"),
        (VELOCITY, "fps", "m/s"),
        (HEADLOSS, "/1000ft", "/1000m"),
        (POWER, "hp", "kw"),
    ] {
        u[i] = (if si { s } else { us }).into();
    }
    u[PRESSURE] = match m.units.pressure {
        PressureUnits::Psi => "PSI",
        PressureUnits::Kpa => "KPA",
        PressureUnits::Meters => "METERS",
        PressureUnits::Bar => "BAR",
        _ => "FEET",
    }
    .into();
    u[QUALITY] = m.report.quality_units.clone();
    u[TIME] = (if m.times.hstep < 1800 { "min" } else { "hrs" }).into();
    u
}

fn getnodetype(m: &Model, i: usize) -> usize {
    let nj = m.njuncs();
    if i < nj {
        0
    } else if m.tanks.a[i - nj] == 0.0 {
        1
    } else {
        2
    }
}

/// `fillstr(s, ch, n)`: `n + 1` copies of `ch`.
fn fillstr(ch: char, n: usize) -> String {
    std::iter::repeat_n(ch, n + 1).collect()
}

/// The report file's writer state.
struct Inner<W: Write> {
    w: W,
    len: u64,
    page_size: i64,
    page_num: i64,
    line_num: i64,
    title0: Vec<u8>,
    statflag: u8,
    messages: bool,
    units: Vec<String>,
    err: Option<io::Error>,
}

impl<W: Write> Inner<W> {
    fn raw(&mut self, b: &[u8]) {
        if self.err.is_none() {
            match self.w.write_all(b) {
                Ok(()) => self.len += b.len() as u64,
                Err(e) => self.err = Some(e),
            }
        }
    }

    /// `writeline`.
    fn line(&mut self, s: &[u8]) {
        if self.line_num == self.page_size {
            self.page_num += 1;
            let t = trunc(&self.title0, 60).to_vec();
            let hdr = format!("\n\x0c\n  Page {:<}    ", self.page_num);
            self.raw(hdr.as_bytes());
            // %60.60s: right-justified in 60 columns, at most 60 bytes
            let pad = 60 - t.len();
            self.raw(&vec![b' '; pad]);
            self.raw(&t);
            self.raw(b"\n");
            self.line_num = 3;
        }
        self.raw(b"\n  ");
        self.raw(s);
        self.line_num += 1;
    }

    fn text(&mut self, s: &str) {
        self.line(s.as_bytes());
    }

    /// `errmsg(code)`.
    fn errmsg(&mut self, code: i32) {
        if self.messages && code > 100 && code != 309 {
            self.text(&format!("Error {code}: {}", geterrmsg(code)));
        }
    }
}

/// A report file being written.
pub struct Report<W: Write> {
    inner: RefCell<Inner<W>>,
}

/// What a paused report needs to continue: the page and line counters
/// and the bytes written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RptState {
    /// `PageNum`.
    pub page_num: i64,
    /// `LineNum`.
    pub line_num: i64,
    /// Bytes in the file so far.
    pub len: u64,
}

impl RptState {
    /// 24 little-endian bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        [self.page_num.to_le_bytes(), self.line_num.to_le_bytes(), self.len.to_le_bytes()].concat()
    }

    /// The inverse of [`RptState::to_bytes`].
    pub fn from_bytes(b: &[u8]) -> Option<RptState> {
        if b.len() != 24 {
            return None;
        }
        let w = |k: usize| u64::from_le_bytes(b[8 * k..8 * k + 8].try_into().unwrap());
        Some(RptState { page_num: w(0) as i64, line_num: w(1) as i64, len: w(2) })
    }
}

/// Table kinds for [`Report::header`].
#[derive(Clone, Copy, PartialEq)]
enum Hdr {
    Stat,
    Energy,
    Node,
    Link,
}

impl<W: Write> Report<W> {
    /// `EN_open`: the first page header with `date` (as `ctime` gives it,
    /// ending in a newline) and the logo (`writelogo`). `m` is the model as
    /// read, before any setting is applied.
    pub fn open(w: W, m: &Model, date: &str) -> Self {
        let mut i = Inner {
            w,
            len: 0,
            page_size: m.report.page_size as i64,
            page_num: 1,
            line_num: 2,
            title0: m.meta.title.first().map(|t| t.as_bytes().to_vec()).unwrap_or_default(),
            statflag: m.report_status,
            messages: m.report.messages,
            units: field_units(m),
            err: None,
        };
        i.raw(b"  Page 1                                    ");
        i.raw(date.as_bytes());
        for l in LOGO {
            i.text(l);
        }
        i.text("");
        Report { inner: RefCell::new(i) }
    }

    /// Continue a report paused with [`Report::state`]: `w` holds the
    /// file's first `st.len` bytes and is positioned at their end. `m` is
    /// the model being run.
    pub fn resume(w: W, m: &Model, st: RptState) -> Self {
        Report {
            inner: RefCell::new(Inner {
                w,
                len: st.len,
                page_size: m.report.page_size as i64,
                page_num: st.page_num,
                line_num: st.line_num,
                title0: m.meta.title.first().map(|t| t.as_bytes().to_vec()).unwrap_or_default(),
                statflag: m.report_status,
                messages: m.report.messages,
                units: field_units(m),
                err: None,
            }),
        }
    }

    /// The writer's state between two steps.
    pub fn state(&self) -> RptState {
        let i = self.inner.borrow();
        RptState { page_num: i.page_num, line_num: i.line_num, len: i.len }
    }

    /// Flush buffered bytes.
    pub fn flush(&self) -> io::Result<()> {
        self.inner.borrow_mut().w.flush()
    }

    /// A report for an input that failed to open: as [`Report::open`],
    /// without a model (no page breaks), with `[REPORT] MESSAGES` as read.
    pub fn open_failed(w: W, date: &str, messages: bool) -> Self {
        let mut m = Model::empty();
        m.report = Default::default();
        m.report.messages = messages;
        Self::open(w, &m, date)
    }

    /// Lines written while reading the input (input errors).
    pub fn lines(&self, lines: &[Vec<u8>]) {
        let mut i = self.inner.borrow_mut();
        for l in lines {
            i.line(l);
        }
    }

    /// `errmsg(code)`: an error message, if messages are on.
    pub fn errmsg(&self, code: i32) {
        self.inner.borrow_mut().errmsg(code);
    }

    /// `writesummary` (at `EN_open`, if `[REPORT] SUMMARY` is on): `m` as
    /// read, `inp_fname` as the run was given it.
    pub fn summary(&self, m: &Model, inp_fname: &str) {
        if !m.report.summary {
            return;
        }
        let mut i = self.inner.borrow_mut();
        let h = &m.hyd;
        let ucf = &m.units.ucf;
        let u = i.units.clone();
        for t in m.meta.title.iter().take(3) {
            if !t.is_empty() {
                let b = trunc(t.as_bytes(), 70).to_vec();
                i.line(&b);
            }
        }
        i.text(" ");
        i.line(&[b"    Input Data File ................... ".as_slice(), inp_fname.as_bytes()].concat());
        let nj = m.njuncs();
        let nres = m.tanks.a.iter().filter(|&&a| a == 0.0).count();
        let (np, nv) = (m.pumps.link.len(), m.valves.link.len());
        i.text(&format!("    Number of Junctions................ {nj}"));
        i.text(&format!("    Number of Reservoirs............... {nres}"));
        i.text(&format!("    Number of Tanks ................... {}", m.tanks.len() - nres));
        i.text(&format!("    Number of Pipes ................... {}", m.links.len() - np - nv));
        i.text(&format!("    Number of Pumps ................... {np}"));
        i.text(&format!("    Number of Valves .................. {nv}"));
        let form = match h.formflag {
            HeadLoss::HazenWilliams => "Hazen-Williams",
            HeadLoss::DarcyWeisbach => "Darcy-Weisbach",
            HeadLoss::ChezyManning => "Chezy-Manning",
        };
        i.text(&format!("    Headloss Formula .................. {form}"));
        let dm = if h.demand_model == DemandModel::Pda { "PDA" } else { "DDA" };
        i.text(&format!("    Nodal Demand Model ................ {dm}"));
        i.text(&format!(
            "    Hydraulic Timestep ................ {} {}",
            ff(m.times.hstep as f64 * ucf[TIME], 2),
            u[TIME]
        ));
        i.text(&format!("    Hydraulic Accuracy ................ {}", ff(h.hacc, 6)));
        if h.head_error_limit > 0.0 {
            i.text(&format!(
                "    Headloss Error Limit .............. {} {}",
                ff(h.head_error_limit * ucf[HEAD], 6),
                u[HEAD]
            ));
        }
        if h.flow_change_limit > 0.0 {
            i.text(&format!(
                "    Flow Change Limit ................. {} {}",
                ff(h.flow_change_limit * ucf[FLOW], 6),
                u[FLOW]
            ));
        }
        i.text(&format!("    Status Check Frequency ............ {}", h.check_freq));
        i.text(&format!("    Maximum Trials Checked ............ {}", h.max_check));
        i.text(&format!("    Damping Limit Threshold ........... {}", ff(h.damp_limit, 6)));
        i.text(&format!("    Maximum Trials .................... {}", h.max_iter));
        let q = &m.qual;
        let dur = m.times.dur;
        let qa = "    Quality Analysis .................. ";
        if q.qualflag == QualityType::None || dur == 0 {
            i.text(&format!("{qa}None"));
        } else if q.qualflag == QualityType::Chem {
            i.text(&format!("{qa}{}", q.chem_name));
        } else if q.qualflag == QualityType::Trace {
            let id = q.trace_node.map_or("", |t| m.meta.node_ids[t as usize].as_str());
            i.text(&format!("{qa}Trace From Node {id}"));
        } else {
            i.text(&format!("{qa}Age"));
        }
        if q.qualflag != QualityType::None && dur > 0 {
            // (float)Qstep / 60.0
            i.text(&format!(
                "    Water Quality Time Step ........... {} min",
                ff(m.times.qstep as f32 as f64 / 60.0, 2)
            ));
            i.text(&format!("    Water Quality Tolerance ........... {} {}", ff(q.ctol * ucf[QUALITY], 2), u[QUALITY]));
        }
        i.text(&format!("    Specific Gravity .................. {}", ff(h.spgrav, 2)));
        i.text(&format!("    Relative Kinematic Viscosity ...... {}", ff(h.viscos / VISCOS, 2)));
        i.text(&format!("    Relative Chemical Diffusivity ..... {}", ff(q.diffus / DIFFUS, 2)));
        i.text(&format!("    Demand Multiplier ................. {}", ff(h.dmult, 2)));
        i.text(&format!("    Total Duration .................... {} {}", ff(dur as f64 * ucf[TIME], 2), u[TIME]));
        // Rptflag is always on for a file report
        i.text("    Reporting Criteria:");
        let r = &m.report;
        i.text(["       No Nodes", "       All Nodes", "       Selected Nodes"][r.nodeflag as usize]);
        writelimits(&mut i, m, DEMAND, QUALITY);
        i.text(["       No Links", "       All Links", "       Selected Links"][r.linkflag as usize]);
        writelimits(&mut i, m, DIAM, HEADLOSS);
        i.text(" ");
    }

    /// Lines `EN_openH` writes for an invalid network, then its error.
    pub fn openh_failed(&self, lines: &[String], code: i32) {
        let mut i = self.inner.borrow_mut();
        for l in lines {
            i.text(l);
        }
        i.errmsg(code);
    }

    /// `writetime`: `fmt` is "Analysis begun " or "Analysis ended "; `date`
    /// as `ctime` gives it (with its newline).
    pub fn time_line(&self, what: &str, date: &str) {
        self.inner.borrow_mut().text(&format!("{what}{date}"));
    }

    /// `EN_initH`: the status table heading, if status reports are on.
    pub fn inith(&self) {
        let mut i = self.inner.borrow_mut();
        if i.statflag > 0 {
            header(&mut i, None, Hdr::Stat, false, 0);
        }
    }

    /// `writereport` after the run: the energy table (if `[REPORT] ENERGY`)
    /// and the node and link tables, read from the finished `.out` file
    /// `out`. `s` is the state at the end of the run.
    pub fn results<R: Read + Seek>(&self, m: &Model, s: &State, out: &mut R) -> io::Result<()> {
        let mut i = self.inner.borrow_mut();
        if m.report.energy {
            writeenergy(&mut i, m, s);
        }
        writeresults(&mut i, m, out)
    }

    /// Finish: flush and return the writer.
    pub fn finish(self) -> io::Result<W> {
        let mut i = self.inner.into_inner();
        if let Some(e) = i.err.take() {
            return Err(e);
        }
        i.w.flush()?;
        Ok(i.w)
    }
}

fn writelimits<W: Write>(i: &mut Inner<W>, m: &Model, j1: usize, j2: usize) {
    for j in j1..=j2 {
        let f = &m.report.fields[j];
        if f.lim_low < BIG {
            let s = format!("       with {} below {} {}", FLDNAME[j], ff(f.lim_low, 2), i.units[j]);
            i.text(&s);
        }
        if f.lim_hi > -BIG {
            let s = format!("       with {} above {} {}", FLDNAME[j], ff(f.lim_hi, 2), i.units[j]);
            i.text(&s);
        }
    }
}

/// `writeheader(type, contin)`. `m` is needed for the node, link and
/// energy tables; `htime` for the results tables.
fn header<W: Write>(i: &mut Inner<W>, m: Option<&Model>, t: Hdr, contin: bool, htime: i64) {
    if i.line_num + 11 > i.page_size {
        while i.line_num < i.page_size {
            i.text(" ");
        }
    }
    i.text(" ");
    let cont = if contin { " (continued)" } else { "" };
    match t {
        Hdr::Stat => {
            i.text(&format!("Hydraulic Status:{cont}"));
            i.text(&fillstr('-', 70));
        }
        Hdr::Energy => {
            let m = m.unwrap();
            let s1 = if m.units.system == UnitSystem::Si { "  /m3" } else { "/Mgal" };
            i.text(&format!("Energy Usage:{cont}"));
            i.text(&fillstr('-', 63));
            i.text("           Usage   Avg.     Kw-hr      Avg.      Peak      Cost");
            i.text(&format!("Pump      Factor Effic.     {s1}        Kw        Kw      /day"));
            i.text(&fillstr('-', 63));
        }
        Hdr::Node | Hdr::Link => {
            let m = m.unwrap();
            let node = t == Hdr::Node;
            let what = if node { "Node" } else { "Link" };
            let ts = m.report.tstatflag;
            let s = if ts == 4 {
                format!("DIFFERENTIAL {what} Results:")
            } else if ts != 0 {
                format!("{} {what} Results:", TSTAT_TXT[ts as usize])
            } else if m.times.dur == 0 {
                format!("{what} Results:")
            } else {
                format!("{what} Results at {} hrs:", clocktime(htime))
            };
            i.text(&format!("{s}{cont}"));
            let mut n = 15;
            let mut s2 = rjust("", 15);
            let mut s3 = ljust(what, 15);
            let (a, b) = if node { (ELEV, QUALITY) } else { (LENGTH, FRICTION + 1) };
            for k in a..b {
                if m.report.fields[k].enabled {
                    n += 10;
                    s2 += &rjust(FLDNAME[k], 10);
                    s3 += &rjust(&i.units[k], 10);
                }
            }
            if node && m.report.fields[QUALITY].enabled {
                n += 10;
                s2 += &rjust(&m.qual.chem_name, 10);
                s3 += &rjust(&m.qual.chem_units, 10);
            }
            let s1 = fillstr('-', n);
            i.text(&s1);
            i.text(&s2);
            i.text(&s3);
            i.text(&s1);
        }
    }
}

fn writeenergy<W: Write>(i: &mut Inner<W>, m: &Model, s: &State) {
    if m.pumps.link.is_empty() {
        return;
    }
    i.text(" ");
    header(i, Some(m), Hdr::Energy, false, 0);
    let mut csum = 0.0;
    for j in 0..m.pumps.link.len() {
        let e = pump_energy_stats(m, s, j);
        csum += e[5];
        if i.line_num == i.page_size {
            header(i, Some(m), Hdr::Energy, true, 0);
        }
        let id = &m.meta.link_ids[m.pumps.link[j] as usize];
        let line = format!(
            "{}  {} {} {} {} {} {}",
            ljust(id, 8),
            rjust(&ff(e[0], 2), 6),
            rjust(&ff(e[1], 2), 6),
            rjust(&ff(e[2], 2), 9),
            rjust(&ff(e[3], 2), 9),
            rjust(&ff(e[4], 2), 9),
            rjust(&ff(e[5], 2), 9)
        );
        i.text(&line);
    }
    i.text(&fillstr('-', 63));
    let dc = s.solver.emax * m.hyd.dcost;
    i.text(&format!("{} Demand Charge: {}", rjust("", 38), rjust(&ff(dc, 2), 9)));
    i.text(&format!("{} Total Cost:    {}", rjust("", 38), rjust(&ff(csum + dc, 2), 9)));
    i.text(" ");
}

/// A value column: `%10.2e` above 1e6 in magnitude, else `%10.*f`.
fn value(y: f64, prec: i32) -> String {
    if y.abs() > 1.0e6 { rjust(&fe(y, 2), 10) } else { rjust(&ff(y, prec.max(0) as usize), 10) }
}

fn checklimits(m: &Model, y: &[f64], j1: usize, j2: usize) -> bool {
    (j1..=j2).all(|j| {
        let f = &m.report.fields[j];
        !(y[j] > f.lim_low || y[j] < f.lim_hi)
    })
}

fn writeresults<W: Write, R: Read + Seek>(i: &mut Inner<W>, m: &Model, out: &mut R) -> io::Result<()> {
    let r = &m.report;
    if r.nodeflag == 0 && r.linkflag == 0 {
        return Ok(());
    }
    let nnv = (ELEV..=QUALITY).filter(|&j| r.fields[j].enabled).count();
    let nlv = (LENGTH..=FRICTION).filter(|&j| r.fields[j].enabled).count();
    if nnv == 0 && nlv == 0 {
        return Ok(());
    }
    let (nn, nl) = (m.nodes.len(), m.links.len());
    // Nperiods from the epilog
    out.seek(SeekFrom::End(-12))?;
    let mut ep = [0u8; 12];
    out.read_exact(&mut ep)?;
    let nperiods = i32::from_le_bytes(ep[..4].try_into().unwrap());
    debug_assert_eq!(i32::from_le_bytes(ep[8..].try_into().unwrap()), MAGIC);
    out.seek(SeekFrom::Start(crate::out::periods_offset(m)))?;
    let mut xn = vec![vec![0f32; nn]; 4];
    let mut xl = vec![vec![0f32; nl]; 8];
    let mut buf = vec![0u8; 4 * nn.max(nl)];
    let mut read = |out: &mut R, x: &mut Vec<f32>| -> io::Result<()> {
        let b = &mut buf[..4 * x.len()];
        out.read_exact(b)?;
        for (k, v) in x.iter_mut().enumerate() {
            *v = f32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap());
        }
        Ok(())
    };
    let mut htime = m.times.rstart;
    for _ in 0..nperiods {
        for x in xn.iter_mut() {
            read(out, x)?;
        }
        if nnv > 0 && r.nodeflag > 0 {
            writenodetable(i, m, &xn, htime);
        }
        for x in xl.iter_mut() {
            read(out, x)?;
        }
        if nlv > 0 && r.linkflag > 0 {
            writelinktable(i, m, &xl, htime);
        }
        htime += m.times.rstep;
    }
    Ok(())
}

fn writenodetable<W: Write>(i: &mut Inner<W>, m: &Model, x: &[Vec<f32>], htime: i64) {
    header(i, Some(m), Hdr::Node, false, htime);
    let r = &m.report;
    let nj = m.njuncs();
    let mut y = [0f64; MAXVAR];
    for n in 0..m.nodes.len() {
        y[ELEV] = m.nodes.el[n] * m.units.ucf[ELEV];
        for j in DEMAND..=QUALITY {
            y[j] = x[j - DEMAND][n] as f64;
        }
        let rpt = r.nodeflag == 1 || r.node_rpt.get(n).copied().unwrap_or(false);
        if rpt && checklimits(m, &y, ELEV, QUALITY) {
            if i.line_num == i.page_size {
                header(i, Some(m), Hdr::Node, true, htime);
            }
            let mut s = ljust(&m.meta.node_ids[n], 15);
            for j in ELEV..=QUALITY {
                if r.fields[j].enabled {
                    s += &value(y[j], r.fields[j].precision);
                }
            }
            if n >= nj {
                s += "  ";
                s += NODE_TXT[getnodetype(m, n)];
            }
            i.text(&s);
        }
    }
    i.text(" ");
}

fn writelinktable<W: Write>(i: &mut Inner<W>, m: &Model, x: &[Vec<f32>], htime: i64) {
    header(i, Some(m), Hdr::Link, false, htime);
    let r = &m.report;
    let l = &m.links;
    let ucf = &m.units.ucf;
    let mut y = [0f64; MAXVAR];
    for k in 0..l.len() {
        y[LENGTH] = l.len[k] * ucf[LENGTH];
        y[DIAM] = l.diam[k] * ucf[DIAM];
        for j in FLOW..=FRICTION {
            y[j] = x[j - FLOW][k] as f64;
        }
        let rpt = r.linkflag == 1 || r.link_rpt.get(k).copied().unwrap_or(false);
        if rpt && checklimits(m, &y, DIAM, FRICTION) {
            if i.line_num == i.page_size {
                header(i, Some(m), Hdr::Link, true, htime);
            }
            let mut s = ljust(&m.meta.link_ids[k], 15);
            for j in LENGTH..=FRICTION {
                if r.fields[j].enabled {
                    if j == STATUS {
                        let st = if y[j] <= Status::Closed.code() as f64 {
                            Status::Closed
                        } else if y[j] == Status::Active.code() as f64 {
                            Status::Active
                        } else {
                            Status::Open
                        };
                        s += &rjust(stat_txt(st), 10);
                    } else {
                        s += &value(y[j], r.fields[j].precision);
                    }
                }
            }
            if l.kind[k] > LinkType::Pipe {
                s += "  ";
                s += link_txt(l.kind[k]);
            }
            i.text(&s);
        }
    }
    i.text(" ");
}

impl<W: Write> RunLog for Report<W> {
    fn event(&self, m: &Model, p: &Prepared, s: &State, e: Event) {
        let mut i = self.inner.borrow_mut();
        let full = i.statflag == 2;
        let at = clocktime(s.htime);
        let ucf = &m.units.ucf;
        let lid = |k: usize| m.meta.link_ids[k].as_str();
        let nid = |n: usize| m.meta.node_ids[n].as_str();
        match e {
            Event::ControlAction { link, control } => {
                if i.statflag == 0 {
                    return;
                }
                let c = &m.controls;
                let kt = link_txt(m.links.kind[link]);
                let line = match c.kind[control] {
                    ControlType::LowLevel | ControlType::HiLevel => {
                        let n = c.node[control].map_or(0, |n| n as usize);
                        format!(
                            "{}: {kt} {} changed by {} {} control",
                            rjust(&at, 10),
                            lid(link),
                            NODE_TXT[getnodetype(m, n)],
                            nid(n)
                        )
                    }
                    _ => format!("{}: {kt} {} changed by timer control", rjust(&at, 10), lid(link)),
                };
                i.text(&line);
            }
            Event::TrialsStart => {
                if full {
                    i.text(&format!("{}: Balancing the network:\n", rjust(&at, 10)));
                }
            }
            Event::Trial { iter, relerr } => {
                if full {
                    i.text(&format!("            Trial {iter:2}: relative flow change = {}", ff(relerr, 6)));
                }
            }
            Event::StatChange { link, old, new } => {
                if !full {
                    return;
                }
                let kt = link_txt(m.links.kind[link]);
                if old == new {
                    let mut setting = s.link_setting[link];
                    match m.links.kind[link] {
                        LinkType::Prv | LinkType::Psv | LinkType::Pbv => setting *= ucf[PRESSURE],
                        LinkType::Fcv => setting *= ucf[FLOW],
                        _ => {}
                    }
                    i.text(&format!("            {kt} {} setting changed to {}", lid(link), ff(setting, 2)));
                    return;
                }
                let class = |st: Status| {
                    if st == Status::Active {
                        Status::Active
                    } else if st <= Status::Closed {
                        Status::Closed
                    } else {
                        Status::Open
                    }
                };
                let (j1, j2) = (class(old), class(new));
                if j1 != j2 {
                    i.text(&format!(
                        "            {kt} {} switched from {} to {}",
                        lid(link),
                        stat_txt(j1),
                        stat_txt(j2)
                    ));
                }
            }
            Event::BadValve { link } => {
                if full {
                    i.text(&format!("{}: Valve {} caused ill-conditioning", rjust(&at, 10), lid(link)));
                }
            }
            Event::HydBalance { max_flow_change, max_flow_link, max_flow_node, max_head_error, max_head_link } => {
                if !full {
                    return;
                }
                let qchange = max_flow_change * ucf[FLOW];
                let herror = max_head_error * ucf[HEAD];
                if max_flow_link >= 1 {
                    i.text(&format!(
                        "                      maximum  flow change = {} for Link {}",
                        ff(qchange, 4),
                        lid(max_flow_link as usize - 1)
                    ));
                } else if max_flow_node >= 1 {
                    i.text(&format!(
                        "                      maximum  flow change = {} for Node {}",
                        ff(qchange, 4),
                        nid(max_flow_node as usize - 1)
                    ));
                }
                if max_head_link >= 1 {
                    i.text(&format!(
                        "                      maximum  head error  = {} for Link {}\n",
                        ff(herror, 4),
                        lid(max_head_link as usize - 1)
                    ));
                }
            }
            Event::HydStat { iter, relerr, forced } => {
                if i.statflag > 0 || forced {
                    writehydstat(&mut i, m, s, iter, relerr);
                }
            }
            Event::HydErr { node } => {
                if i.messages {
                    i.text(&format!("{}: System ill-conditioned at node {}", rjust(&at, 10), nid(node)));
                }
            }
            Event::Disconnected => disconnected(&mut i, m, p, s),
            Event::Warning(w) => {
                if !i.messages {
                    return;
                }
                let line = match w {
                    Warning::Unstable => {
                        format!("WARNING: Maximum trials exceeded at {at} hrs. System may be unstable.")
                    }
                    Warning::NegativePressures => format!("WARNING: Negative pressures at {at} hrs."),
                    Warning::Valve { link, status } => format!(
                        "WARNING: {} {} {} at {at} hrs.",
                        link_txt(m.links.kind[link]),
                        lid(link),
                        stat_txt(status)
                    ),
                    Warning::Pump { link, status } => {
                        format!("WARNING: Pump {} {} at {at} hrs.", lid(link), stat_txt(status))
                    }
                    Warning::Unbalanced { halted } => format!(
                        "WARNING: System unbalanced at {at} hrs.{}",
                        if halted { " EXECUTION HALTED." } else { "" }
                    ),
                };
                i.text(&line);
            }
            Event::WarningsEnd => {
                if i.messages {
                    i.text(" ");
                }
            }
            Event::RuleAction { link, rule } => {
                if i.statflag > 0 {
                    i.text(&format!(
                        "{}: {} {} changed by rule {}",
                        rjust(&at, 10),
                        link_txt(m.links.kind[link]),
                        lid(link),
                        m.rules[rule].label
                    ));
                }
            }
            Event::FlowBalance => {
                if i.statflag > 0 {
                    writeflowbalance(&mut i, m, s);
                }
            }
        }
    }
}

/// `writehydstat(iter, relerr)`, from the state before its effect.
fn writehydstat<W: Write>(i: &mut Inner<W>, m: &Model, s: &State, iter: i32, relerr: f64) {
    let at = clocktime(s.htime);
    let at10 = rjust(&at, 10);
    if iter > 0 {
        if relerr <= m.hyd.hacc {
            i.text(&format!("{at10}: Balanced after {iter} trials"));
        } else {
            i.text(&format!("{at10}: Unbalanced after {iter} trials (flow change = {})", ff(relerr, 6)));
        }
        if m.hyd.demand_model == DemandModel::Pda && s.solver.deficient_nodes > 0 {
            if s.solver.deficient_nodes == 1 {
                i.text(&format!(
                    "            1 node had its demand reduced by a total of {}%",
                    ff(s.solver.demand_reduction, 2)
                ));
            } else {
                i.text(&format!(
                    "            {} nodes had demands reduced by a total of {}%",
                    s.solver.deficient_nodes,
                    ff(s.solver.demand_reduction, 2)
                ));
            }
        }
    }
    let nl = m.links.len();
    let units_head = i.units[HEAD].clone();
    for t in 0..m.tanks.len() {
        let n = m.tanks.node[t] as usize;
        let d = s.node_demand[n];
        let old = s.old_status[nl + t];
        let newstat = if d.abs() < 0.001 {
            Status::Closed
        } else if d < 0.0 {
            Status::Emptying
        } else if d > 0.0 {
            if m.tanks.a[t] > 0.0 && (s.node_head[n] - m.tanks.hmax[t]).abs() < 0.001 {
                Status::Overflowing
            } else {
                Status::Filling
            }
        } else {
            old
        };
        if newstat != old {
            // snprintf(s1, MAXLINE, ...): at most 1024 characters
            let line = if m.tanks.a[t] > 0.0 {
                format!(
                    "{at10}: Tank {} is {} at {} {}",
                    m.meta.node_ids[n],
                    stat_txt(newstat),
                    ff((s.node_head[n] - m.nodes.el[n]) * m.units.ucf[HEAD], 2),
                    units_head
                )
            } else {
                format!("{at10}: Reservoir {} is {}", m.meta.node_ids[n], stat_txt(newstat))
            };
            let b = trunc(line.as_bytes(), 1023).to_vec();
            i.line(&b);
        }
    }
    for k in 0..nl {
        if s.link_status[k] != s.old_status[k] {
            let kt = link_txt(m.links.kind[k]);
            let line = if s.htime == 0 {
                format!("{at10}: {kt} {} {}", m.meta.link_ids[k], stat_txt(s.link_status[k]))
            } else {
                format!(
                    "{at10}: {kt} {} changed from {} to {}",
                    m.meta.link_ids[k],
                    stat_txt(s.old_status[k]),
                    stat_txt(s.link_status[k])
                )
            };
            i.text(&line);
        }
    }
    i.text(" ");
}

fn writeflowbalance<W: Write>(i: &mut Inner<W>, m: &Model, s: &State) {
    let ucf = m.units.ucf[FLOW];
    let fb = &s.flow_balance;
    // State order: inflow, outflow, consumer, emitter, leakage, deficit,
    // storage, ratio
    let du = i.units[DEMAND].clone();
    i.text(&format!("Hydraulic Flow Balance ({du})"));
    i.text("================================");
    for (label, v) in [
        ("Total Inflow:      ", fb[0] * ucf),
        ("Consumer Demand:   ", fb[2] * ucf),
        ("Demand Deficit:    ", fb[5] * ucf),
        ("Emitter Flow:      ", fb[3] * ucf),
        ("Leakage Flow:      ", fb[4] * ucf),
        ("Total Outflow:     ", fb[1] * ucf),
        ("Storage Flow:      ", fb[6] * ucf),
        ("Flow Ratio:        ", fb[7]),
    ] {
        i.text(&format!("{label}{}", rjust(&ff(v, 3), 12)));
    }
    i.text("================================\n");
}

/// `disconnected()`: nodes with demand that no open path joins to a tank
/// or to a junction feeding the network, and the closed link found first.
fn disconnected<W: Write>(i: &mut Inner<W>, m: &Model, p: &Prepared, s: &State) {
    let nn = m.nodes.len();
    let nj = m.njuncs();
    // 1-based lists as in report.c
    let mut nodelist = vec![0usize; nn + 1];
    let mut marked = vec![0u8; nn + 1];
    for t in 1..=m.tanks.len() {
        let j = nj + t;
        nodelist[t] = j;
        marked[j] = 1;
    }
    let mut mcount = m.tanks.len();
    for n in 1..=nj {
        if s.node_demand[n - 1] < 0.0 {
            mcount += 1;
            nodelist[mcount] = n;
            marked[n] = 1;
        }
    }
    marknodes(m, p, s, mcount, &mut nodelist, &mut marked);
    let at = clocktime(s.htime);
    let mut j = 0;
    let mut count = 0;
    for n in 1..=nj {
        if marked[n] == 0 && s.node_demand[n - 1] != 0.0 {
            count += 1;
            if count <= MAXCOUNT && i.messages {
                i.text(&format!("WARNING: Node {} disconnected at {at} hrs", m.meta.node_ids[n - 1]));
            }
            j = n;
        }
    }
    if count > 0 && i.messages {
        if count > MAXCOUNT {
            i.text(&format!("WARNING: {} additional nodes disconnected at {at} hrs", count - MAXCOUNT));
        }
        getclosedlink(i, m, p, j, &mut marked, &mut nodelist);
    }
}

fn adj(p: &Prepared, n: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
    let a = &p.adjacency;
    (a.start[n - 1] as usize..a.start[n] as usize).map(move |e| (a.link[e] as usize, a.node[e] as usize))
}

fn marknodes(m: &Model, p: &Prepared, s: &State, mut cnt: usize, nodelist: &mut [usize], marked: &mut [u8]) {
    let mut n = 1;
    while n <= cnt {
        let i = nodelist[n];
        for (k, j) in adj(p, i) {
            // Adjacency holds EPANET's 1-based link and node numbers
            if marked[j] != 0 {
                continue;
            }
            let kind = m.links.kind[k - 1];
            if matches!(kind, LinkType::CvPipe | LinkType::Prv | LinkType::Psv) && j == m.links.n1[k - 1] as usize + 1 {
                continue;
            }
            if s.link_status[k - 1] > Status::Closed {
                marked[j] = 1;
                cnt += 1;
                nodelist[cnt] = j;
            }
        }
        n += 1;
    }
}

fn getclosedlink<W: Write>(
    i: &mut Inner<W>,
    m: &Model,
    p: &Prepared,
    start: usize,
    marked: &mut [u8],
    stack: &mut [usize],
) {
    let mut top: isize = 0;
    marked[start] = 2;
    stack[0] = start;
    while top >= 0 {
        let n = stack[top as usize];
        top -= 1;
        for (k, j) in adj(p, n) {
            if marked[j] == 2 {
                continue;
            }
            if marked[j] == 1 {
                i.text(&format!("WARNING: System disconnected because of Link {}", m.meta.link_ids[k - 1]));
                return;
            }
            marked[j] = 2;
            top += 1;
            stack[top as usize] = j;
        }
    }
}

/// Title line 0 as EPANET keeps it (at most `TITLELEN` bytes).
pub fn title0(m: &Model) -> &[u8] {
    m.meta.title.first().map_or(&b""[..], |t| trunc(t.as_bytes(), TITLELEN))
}
