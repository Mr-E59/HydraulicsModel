//! The binary output file (`.out`): a port of EPANET's `output.c` as run
//! by `EN_saveH` after a hydraulics-only analysis.
//!
//! EPANET writes it in two passes: during the run `savehyd` stores each
//! hydraulic step's demands, heads, flows (0 in closed links), statuses and
//! settings as 4-byte floats; afterwards the quality engine (with quality
//! off) reads them back and, at every step whose time reaches the next
//! report time, writes one reporting period. [`OutFile`] does both at once
//! for each solved step: it rounds the state to `f32` exactly as the
//! hydraulics file would, and derives the reported values from the rounded
//! numbers, as `nodeoutput` / `linkoutput` do.
//!
//! Layout: prolog (`savenetdata`), energy (`saveenergy`), the periods (or,
//! with a time statistic, one period of statistics, `savetimestat`), the
//! average reaction rates and the epilog. The energy section holds the
//! totals at the end of the run but sits before the periods, so it is
//! reserved when the file starts and filled in by [`OutFile::finish`].
//!
//! Operation order follows the C code wherever a value is rounded.

#![allow(clippy::needless_range_loop)]

use hm_core::model::field::*;
use hm_core::model::{LinkType, MISSING, Model, Status, UnitSystem};
use hm_core::state::State;
use hm_math::Libm;
use std::io::{self, Seek, SeekFrom, Write};

/// `MAGICNUMBER`.
pub const MAGIC: i32 = 516114521;
const VERSION: i32 = 20012;
const TITLELEN: usize = 79;
const MAXFNAME: usize = 259;
const MAXID: usize = 31;
const PI: f64 = std::f64::consts::PI;
const TINY: f64 = 1.0e-6;
const GPM_PER_CFS: f64 = 448.831;
const LPS_PER_CFS: f64 = 28.317;
/// Node variables written per period (`DEMAND`..`QUALITY`).
const NODE_VARS: usize = 4;
/// Link variables written per period (`FLOW`..`FRICTION`).
const LINK_VARS: usize = 8;

/// `Tstatflag` values.
const SERIES: u8 = 0;
const AVG: u8 = 1;
const MIN: u8 = 2;
const MAX: u8 = 3;

/// What the writer carries from one step to the next; with the bytes
/// written so far, it is all a resumed run needs (see [`OutFile::resume`]).
#[derive(Clone, Debug, PartialEq)]
pub struct OutState {
    /// Next reporting time (the quality engine's `Rtime`).
    pub rtime: i64,
    /// Periods reported so far (`Nperiods`).
    pub nperiods: i32,
    /// Last warning a step reported (`Warnflag`).
    pub warnflag: i32,
    /// With a time statistic: running sums or minima, per variable and
    /// element (node variables, then link variables).
    pub stat1: Vec<f32>,
    /// With a time statistic: running maxima.
    pub stat2: Vec<f32>,
    /// Bytes in the file so far.
    pub len: u64,
    /// Elevation (ft) of each reservoir when the file was started.
    pub res_el: Vec<f64>,
    /// Whether a reservoir's elevation differed from `res_el` at a period.
    pub res_moved: Vec<bool>,
    /// The head (as the hydraulics file holds it) of every reservoir at
    /// every period so far, period after period: EPANET computes the
    /// periods' pressures after the run, from the final elevations, so a
    /// command that moves a reservoir (M11) changes all of them.
    pub res_heads: Vec<f64>,
}

/// Node indices of the reservoirs (tanks with no area), in tank order.
fn reservoirs(m: &Model) -> impl Iterator<Item = usize> + '_ {
    (0..m.tanks.len()).filter(|&t| m.tanks.a[t] == 0.0).map(|t| m.tanks.node[t] as usize)
}

impl OutState {
    /// The state as little-endian bytes (for a state blob's extension).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(32 + 4 * (self.stat1.len() + self.stat2.len()));
        v.extend_from_slice(&self.rtime.to_le_bytes());
        v.extend_from_slice(&self.nperiods.to_le_bytes());
        v.extend_from_slice(&self.warnflag.to_le_bytes());
        v.extend_from_slice(&self.len.to_le_bytes());
        for s in [&self.stat1, &self.stat2] {
            v.extend_from_slice(&(s.len() as u64).to_le_bytes());
            for x in s.iter() {
                v.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        for s in [&self.res_el, &self.res_heads] {
            v.extend_from_slice(&(s.len() as u64).to_le_bytes());
            for x in s.iter() {
                v.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        v.extend_from_slice(&(self.res_moved.len() as u64).to_le_bytes());
        v.extend(self.res_moved.iter().map(|&b| u8::from(b)));
        v
    }

    /// The inverse of [`OutState::to_bytes`].
    pub fn from_bytes(b: &[u8]) -> Option<OutState> {
        let mut at = 0;
        let mut take = |n: usize| -> Option<&[u8]> {
            let s = b.get(at..at + n)?;
            at += n;
            Some(s)
        };
        let rtime = i64::from_le_bytes(take(8)?.try_into().ok()?);
        let nperiods = i32::from_le_bytes(take(4)?.try_into().ok()?);
        let warnflag = i32::from_le_bytes(take(4)?.try_into().ok()?);
        let len = u64::from_le_bytes(take(8)?.try_into().ok()?);
        let mut stats = [vec![], vec![]];
        for s in &mut stats {
            let n = u64::from_le_bytes(take(8)?.try_into().ok()?) as usize;
            for _ in 0..n {
                s.push(f32::from_bits(u32::from_le_bytes(take(4)?.try_into().ok()?)));
            }
        }
        let [stat1, stat2] = stats;
        let mut res = [vec![], vec![]];
        for s in &mut res {
            let n = u64::from_le_bytes(take(8)?.try_into().ok()?) as usize;
            for _ in 0..n {
                s.push(f64::from_bits(u64::from_le_bytes(take(8)?.try_into().ok()?)));
            }
        }
        let [res_el, res_heads] = res;
        let n = u64::from_le_bytes(take(8)?.try_into().ok()?) as usize;
        let mut res_moved = Vec::with_capacity(n);
        for _ in 0..n {
            res_moved.push(match take(1)?[0] {
                0 => false,
                1 => true,
                _ => return None,
            });
        }
        (at == b.len()).then_some(OutState {
            rtime,
            nperiods,
            warnflag,
            stat1,
            stat2,
            len,
            res_el,
            res_moved,
            res_heads,
        })
    }
}

/// The state as the hydraulics file holds it: each value rounded to `f32`
/// and read back into a double (`readhyd`).
struct HydRecord {
    demand: Vec<f64>,
    head: Vec<f64>,
    flow: Vec<f64>,
    status: Vec<i32>,
    setting: Vec<f64>,
}

/// An `.out` file being written.
pub struct OutFile<W: Write + Seek> {
    w: W,
    st: OutState,
    tstat: u8,
    rstep: i64,
    energy_at: u64,
    hyd: HydRecord,
    x: Vec<f32>,
    buf: Vec<u8>,
}

fn put_i32s(buf: &mut Vec<u8>, xs: impl IntoIterator<Item = i32>) {
    for x in xs {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

fn put_f32s(buf: &mut Vec<u8>, xs: &[f32]) {
    for x in xs {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

/// `n` bytes of `s` (or fewer), zero-padded to `n`: `strncpy` into a
/// zeroed `char[n]`, then `fwrite` of the whole array.
fn put_str(buf: &mut Vec<u8>, s: &[u8], n: usize) {
    let k = s.len().min(n - 1);
    buf.extend_from_slice(&s[..k]);
    buf.extend(std::iter::repeat_n(0u8, n - k));
}

/// The prolog's last blocks (`savenetdata`): tank areas, node elevations,
/// link lengths and diameters, as `f32` in the model's units.
fn put_network_floats(b: &mut Vec<u8>, m: &Model) {
    let (l, ucf) = (&m.links, &m.units.ucf);
    let x: Vec<f32> = m.tanks.a.iter().map(|&a| a as f32).collect();
    put_f32s(b, &x);
    let x: Vec<f32> = m.nodes.el.iter().map(|&e| (e * ucf[ELEV]) as f32).collect();
    put_f32s(b, &x);
    let x: Vec<f32> = l.len.iter().map(|&e| (e * ucf[ELEV]) as f32).collect();
    put_f32s(b, &x);
    let x: Vec<f32> =
        (0..l.len()).map(|i| if l.kind[i] != LinkType::Pump { (l.diam[i] * ucf[DIAM]) as f32 } else { 0.0 }).collect();
    put_f32s(b, &x);
}

fn energy_len(m: &Model) -> usize {
    m.pumps.link.len() * 28 + 4
}

impl<W: Write + Seek> OutFile<W> {
    /// Start the file: the prolog (`savenetdata`) and room for the energy
    /// section. `inp_fname` is the input file name as the run was given it
    /// (EPANET stores it in the prolog).
    pub fn create(mut w: W, m: &Model, inp_fname: &str) -> io::Result<Self> {
        let (nn, nl, nt) = (m.nodes.len(), m.links.len(), m.tanks.len());
        let r = &m.report;
        let mut b = Vec::with_capacity(1024 + 40 * (nn + nl));
        put_i32s(
            &mut b,
            [
                MAGIC,
                VERSION,
                nn as i32,
                nt as i32,
                nl as i32,
                m.pumps.link.len() as i32,
                m.valves.link.len() as i32,
                m.qual.qualflag.code(),
                m.qual.trace_node.map_or(0, |t| t as i32 + 1),
                m.units.flow.code(),
                m.units.pressure.code(),
                r.tstatflag as i32,
                m.times.rstart as i32,
                m.times.rstep as i32,
                m.times.dur as i32,
            ],
        );
        for i in 0..3 {
            let t = m.meta.title.get(i).map_or(&b""[..], |t| t.as_bytes());
            put_str(&mut b, t, TITLELEN + 1);
        }
        put_str(&mut b, inp_fname.as_bytes(), MAXFNAME + 1);
        put_str(&mut b, r.rpt2_fname.as_bytes(), MAXFNAME + 1);
        put_str(&mut b, m.qual.chem_name.as_bytes(), MAXID + 1);
        put_str(&mut b, r.quality_units.as_bytes(), MAXID + 1);
        for id in &m.meta.node_ids {
            put_str(&mut b, id.as_bytes(), MAXID + 1);
        }
        for id in &m.meta.link_ids {
            put_str(&mut b, id.as_bytes(), MAXID + 1);
        }
        let l = &m.links;
        put_i32s(&mut b, l.n1.iter().map(|&n| n as i32 + 1));
        put_i32s(&mut b, l.n2.iter().map(|&n| n as i32 + 1));
        put_i32s(&mut b, l.kind.iter().map(|k| k.code()));
        put_i32s(&mut b, m.tanks.node.iter().map(|&n| n as i32 + 1));
        put_network_floats(&mut b, m);
        let energy_at = b.len() as u64;
        b.resize(b.len() + energy_len(m), 0);
        w.write_all(&b)?;
        let tstat = r.tstatflag;
        let nstat = if tstat != SERIES { NODE_VARS * nn + LINK_VARS * nl } else { 0 };
        let (s1, s2) = match tstat {
            AVG => (0.0, 0.0),
            // stat1 = -MISSING, stat2 = MISSING
            _ => (-MISSING as f32, MISSING as f32),
        };
        let res_el: Vec<f64> = reservoirs(m).map(|i| m.nodes.el[i]).collect();
        // room for every period, so reporting never allocates
        let t = &m.times;
        let periods = if t.rstep > 0 && t.dur >= t.rstart { ((t.dur - t.rstart) / t.rstep + 2) as usize } else { 2 };
        let st = OutState {
            rtime: m.times.rstart,
            nperiods: 0,
            warnflag: 0,
            stat1: vec![s1; nstat],
            stat2: vec![s2; nstat],
            len: b.len() as u64,
            res_moved: vec![false; res_el.len()],
            res_heads: Vec::with_capacity(res_el.len() * periods),
            res_el,
        };
        Ok(Self::with_state(w, m, st, energy_at))
    }

    fn with_state(w: W, m: &Model, st: OutState, energy_at: u64) -> Self {
        let (nn, nl) = (m.nodes.len(), m.links.len());
        OutFile {
            w,
            st,
            tstat: m.report.tstatflag,
            rstep: m.times.rstep,
            energy_at,
            hyd: HydRecord {
                demand: vec![0.0; nn],
                head: vec![0.0; nn],
                flow: vec![0.0; nl],
                status: vec![0; nl],
                setting: vec![0.0; nl],
            },
            x: vec![0.0; nn.max(nl)],
            buf: Vec::with_capacity(4 * nn.max(nl)),
        }
    }

    /// Continue a file paused with [`OutFile::state`]: `w` must hold the
    /// file's first `st.len` bytes (and nothing after them), positioned
    /// anywhere.
    pub fn resume(mut w: W, m: &Model, st: OutState) -> io::Result<Self> {
        w.seek(SeekFrom::Start(st.len))?;
        let energy_at = Self::prolog_len(m);
        Ok(Self::with_state(w, m, st, energy_at))
    }

    fn prolog_len(m: &Model) -> u64 {
        let (nn, nl, nt) = (m.nodes.len() as u64, m.links.len() as u64, m.tanks.len() as u64);
        15 * 4
            + 3 * (TITLELEN as u64 + 1)
            + 2 * (MAXFNAME as u64 + 1)
            + 2 * (MAXID as u64 + 1)
            + (nn + nl) * (MAXID as u64 + 1)
            + 3 * 4 * nl
            + 4 * nt
            + 4 * nt
            + 4 * nn
            + 4 * nl
            + 4 * nl
    }

    /// The writer's state between two steps.
    pub fn state(&self) -> &OutState {
        &self.st
    }

    /// Flush buffered bytes (before the file is copied or the run paused).
    pub fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }

    /// One solved hydraulic step: `s` right after `EN_runH`, with the code
    /// it returned. Writes a reporting period if the step's time has reached
    /// the next report time (at most one period per step, as in EPANET).
    pub fn step(&mut self, m: &Model, s: &State, run_code: i32, libm: &dyn Libm) -> io::Result<()> {
        if (1..=6).contains(&run_code) {
            self.st.warnflag = run_code;
        }
        // savehyd, then readhyd
        let h = &mut self.hyd;
        for i in 0..m.nodes.len() {
            h.demand[i] = s.node_demand[i] as f32 as f64;
            h.head[i] = s.node_head[i] as f32 as f64;
        }
        for i in 0..m.links.len() {
            h.flow[i] = if s.link_status[i] <= Status::Closed { 0.0 } else { s.link_flow[i] as f32 as f64 };
            h.status[i] = s.link_status[i].code() as f32 as i32;
            h.setting[i] = s.link_setting[i] as f32 as f64;
        }
        // runqual: one period when the step reaches the report time
        let htime = s.htime as i32 as i64;
        if htime >= self.st.rtime {
            self.period(m, libm)?;
            self.st.nperiods += 1;
            self.st.rtime += self.rstep;
        }
        Ok(())
    }

    /// `saveoutput`: the node variables, then the link variables.
    fn period(&mut self, m: &Model, libm: &dyn Libm) -> io::Result<()> {
        let (nn, nl) = (m.nodes.len(), m.links.len());
        for (k, j) in (DEMAND..=QUALITY).enumerate() {
            self.nodeoutput(m, j);
            self.emit(k * nn, nn, false, j)?;
        }
        for (k, j) in (FLOW..=FRICTION).enumerate() {
            self.linkoutput(m, j, libm);
            self.emit(NODE_VARS * nn + k * nl, nl, true, j)?;
        }
        for (k, i) in reservoirs(m).enumerate() {
            self.st.res_heads.push(self.hyd.head[i]);
            if m.nodes.el[i].to_bits() != self.st.res_el[k].to_bits() {
                self.st.res_moved[k] = true;
            }
        }
        Ok(())
    }

    /// The pressures of moved reservoirs as EPANET reports them: from each
    /// period's head and the final elevation (`saveoutput` runs after the
    /// run, in `EN_saveH`).
    fn repressure(&mut self, m: &Model) -> io::Result<()> {
        let (nn, nl) = (m.nodes.len(), m.links.len());
        let nres = self.st.res_el.len();
        let ucf = m.units.ucf[PRESSURE];
        let per = (4 * (NODE_VARS * nn + LINK_VARS * nl)) as u64;
        let start = periods_offset(m);
        let np = self.st.nperiods as usize;
        for (k, i) in reservoirs(m).enumerate() {
            let el = m.nodes.el[i];
            if !self.st.res_moved[k] && el.to_bits() == self.st.res_el[k].to_bits() {
                continue;
            }
            let at = (PRESSURE - DEMAND) * nn + i;
            if self.tstat == SERIES {
                for p in 0..np {
                    let x = ((self.st.res_heads[p * nres + k] - el) * ucf) as f32;
                    self.w.seek(SeekFrom::Start(start + p as u64 * per + 4 * at as u64))?;
                    self.w.write_all(&x.to_le_bytes())?;
                }
            } else {
                // fold the statistic again, as emit() does
                let (mut s1, mut s2) = match self.tstat {
                    AVG => (0.0f32, 0.0f32),
                    _ => (-MISSING as f32, MISSING as f32),
                };
                for p in 0..np {
                    let xx = ((self.st.res_heads[p * nres + k] - el) * ucf) as f32;
                    if self.tstat == AVG {
                        s1 += xx;
                    } else {
                        s1 = if s1 < xx { s1 } else { xx };
                        s2 = if s2 > xx { s2 } else { xx };
                    }
                }
                self.st.stat1[at] = s1;
                self.st.stat2[at] = s2;
            }
        }
        Ok(())
    }

    /// Write `x[..n]` (series) or fold it into the statistics.
    fn emit(&mut self, at: usize, n: usize, link: bool, j: usize) -> io::Result<()> {
        if self.tstat == SERIES {
            self.buf.clear();
            put_f32s(&mut self.buf, &self.x[..n]);
            self.w.write_all(&self.buf)?;
            self.st.len += self.buf.len() as u64;
            return Ok(());
        }
        for i in 0..n {
            let mut xx = self.x[i];
            if link {
                if j == FLOW {
                    xx = xx.abs();
                }
                if j == STATUS {
                    xx = if xx >= Status::Open.code() as f32 { 1.0 } else { 0.0 };
                }
            }
            let (s1, s2) = (&mut self.st.stat1[at + i], &mut self.st.stat2[at + i]);
            if self.tstat == AVG {
                *s1 += xx;
            } else {
                *s1 = if *s1 < xx { *s1 } else { xx }; // MIN(stat1, xx)
                *s2 = if *s2 > xx { *s2 } else { xx }; // MAX(stat2, xx)
            }
        }
        Ok(())
    }

    /// `nodeoutput(j)`.
    fn nodeoutput(&mut self, m: &Model, j: usize) {
        let ucf = m.units.ucf[j];
        let h = &self.hyd;
        for i in 0..m.nodes.len() {
            self.x[i] = match j {
                DEMAND => (h.demand[i] * ucf) as f32,
                HEAD => (h.head[i] * ucf) as f32,
                PRESSURE => ((h.head[i] - m.nodes.el[i]) * ucf) as f32,
                // quality is off: NodeQual keeps the initial quality
                _ => (m.nodes.c0[i] * ucf) as f32,
            };
        }
    }

    /// `linkoutput(j)`.
    fn linkoutput(&mut self, m: &Model, j: usize, libm: &dyn Libm) {
        let ucf = m.units.ucf[j];
        let (l, h) = (&m.links, &self.hyd);
        let closed = Status::Closed.code();
        for i in 0..m.links.len() {
            let kind = l.kind[i];
            let (n1, n2) = (l.n1[i] as usize, l.n2[i] as usize);
            self.x[i] = match j {
                FLOW => (h.flow[i] * ucf) as f32,
                VELOCITY => {
                    if kind == LinkType::Pump {
                        0.0
                    } else {
                        let q = h.flow[i].abs();
                        let a = PI * (l.diam[i] * l.diam[i]) / 4.0;
                        (q / a * ucf) as f32
                    }
                }
                HEADLOSS => {
                    if h.status[i] <= closed {
                        0.0
                    } else {
                        let mut hl = h.head[n1] - h.head[n2];
                        if kind != LinkType::Pump {
                            hl = hl.abs();
                        }
                        if kind <= LinkType::Pipe { (1000.0 * hl / l.len[i]) as f32 } else { (hl * ucf) as f32 }
                    }
                }
                LINKQUAL => (0.0 * ucf) as f32, // avgqual() is 0 with quality off
                STATUS => h.status[i] as f32,
                SETTING => {
                    let setting = h.setting[i];
                    if setting != MISSING {
                        match kind {
                            LinkType::CvPipe | LinkType::Pipe | LinkType::Pump => setting as f32,
                            LinkType::Prv | LinkType::Psv | LinkType::Pbv => (setting * m.units.ucf[PRESSURE]) as f32,
                            LinkType::Fcv => (setting * m.units.ucf[FLOW]) as f32,
                            LinkType::Tcv | LinkType::Pcv => setting as f32,
                            _ => 0.0,
                        }
                    } else {
                        0.0
                    }
                }
                REACTRATE => 0.0, // quality off: memset 0
                _ => {
                    // FRICTION
                    if kind <= LinkType::Pipe && h.flow[i].abs() > TINY {
                        let hl = (h.head[n1] - h.head[n2]).abs();
                        let f = 39.725 * hl * libm.pow(l.diam[i], 5.0) / l.len[i] / (h.flow[i] * h.flow[i]);
                        f as f32
                    } else {
                        0.0
                    }
                }
            };
        }
    }

    /// End of the run: the energy section (from the totals in `s`), the
    /// time statistics if any, the reaction rates and the epilog. Returns
    /// the underlying writer.
    ///
    /// EPANET writes the whole file at `EN_saveH`, after the run, so its
    /// prolog shows the model as commands (M11) left it: the prolog's last
    /// blocks (tank areas, elevations, lengths, diameters) are written again
    /// here from `m`, and the pressures of a reservoir whose elevation a
    /// command moved are recomputed from the final elevation for every
    /// period. Without commands nothing changes.
    pub fn finish(mut self, m: &Model, s: &State) -> io::Result<W> {
        self.repressure(m)?;
        let mut nf = Vec::new();
        put_network_floats(&mut nf, m);
        self.w.seek(SeekFrom::Start(self.energy_at - nf.len() as u64))?;
        self.w.write_all(&nf)?;
        let mut b = Vec::with_capacity(energy_len(m));
        for (i, &link) in m.pumps.link.iter().enumerate() {
            b.extend_from_slice(&(link as i32 + 1).to_le_bytes());
            put_f32s(&mut b, &pump_energy_stats(m, s, i).map(|x| x as f32));
        }
        let dcharge = (s.solver.emax * m.hyd.dcost) as f32;
        put_f32s(&mut b, &[dcharge]);
        self.w.seek(SeekFrom::Start(self.energy_at))?;
        self.w.write_all(&b)?;
        self.w.seek(SeekFrom::Start(self.st.len))?;
        let mut tail = Vec::new();
        if self.tstat != SERIES && self.st.nperiods > 0 {
            self.savetimestat(m, &mut tail);
            self.st.nperiods = 1;
        }
        // savenetreacts: no reactions with quality off (0 / t)
        let t = m.times;
        let hrs = if t.dur > t.rstart { (t.dur - t.rstart) as f64 / 3600. } else { 1. };
        put_f32s(&mut tail, &[(0.0 / hrs) as f32; 4]);
        put_i32s(&mut tail, [self.st.nperiods, self.st.warnflag, MAGIC]);
        self.w.write_all(&tail)?;
        self.w.flush()?;
        Ok(self.w)
    }

    /// `savetimestat` for nodes, then links.
    fn savetimestat(&self, m: &Model, out: &mut Vec<u8>) {
        let (nn, nl) = (m.nodes.len(), m.links.len());
        let np = self.st.nperiods as f32;
        let mut x = vec![0f32; nn.max(nl)];
        for (base, n, vars, link) in [(0, nn, NODE_VARS, false), (NODE_VARS * nn, nl, LINK_VARS, true)] {
            for k in 0..vars {
                let at = base + k * n;
                for i in 0..n {
                    let (s1, s2) = (self.st.stat1[at + i], self.st.stat2[at + i]);
                    x[i] = match self.tstat {
                        AVG => s1 / np,
                        MIN => s1,
                        MAX => s2,
                        _ => s2 - s1, // RANGE
                    };
                }
                if link && FLOW + k == STATUS {
                    for v in &mut x[..n] {
                        *v = if *v < 0.5 { Status::Closed.code() as f32 } else { Status::Open.code() as f32 };
                    }
                }
                put_f32s(out, &x[..n]);
            }
        }
    }
}

/// Byte offset of the first reporting period (`OutOffset2`).
pub fn periods_offset(m: &Model) -> u64 {
    OutFile::<io::Cursor<Vec<u8>>>::prolog_len(m) + energy_len(m) as u64
}

/// `pumpenergystats` for pump `i`: time on line and efficiency in percent,
/// kWh per volume, average kW, peak kW, cost per day.
pub fn pump_energy_stats(m: &Model, s: &State, i: usize) -> [f64; 6] {
    let e = &s.energy[i];
    let (mut time_on_line, mut efficiency, mut kwhrs_per_flow, mut kwhrs) =
        (e.time_on_line, e.efficiency, e.kwhrs_per_flow, e.kwhrs);
    let mut total_cost = e.total_cost;
    let hdur = m.times.dur as f64 / 3600.0;
    if hdur == 0.0 {
        total_cost *= 24.0;
    } else {
        let t = time_on_line;
        time_on_line = t / hdur;
        if t > 0.0 {
            efficiency /= t;
            kwhrs_per_flow /= t;
            kwhrs /= t;
        }
        total_cost *= 24.0 / hdur;
    }
    time_on_line *= 100.0;
    efficiency *= 100.0;
    if m.units.system == UnitSystem::Si {
        kwhrs_per_flow *= 1000. / LPS_PER_CFS / 3600.;
    } else {
        kwhrs_per_flow *= 1.0e6 / GPM_PER_CFS / 60.;
    }
    [time_on_line, efficiency, kwhrs_per_flow, kwhrs, e.max_kwatts, total_cost]
}
