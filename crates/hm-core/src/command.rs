//! Commands: the changes a client may make to a running simulation between
//! two steps (docs/INTEGRATION.md §4, §8).
//!
//! Each [`Command`] is a literal port of one EPANET 2.3 toolkit call
//! (`EN_setlinkvalue`, `EN_setnodevalue`, `EN_setbasedemand`,
//! `EN_setpatternvalue`, `EN_setcurvevalue`), with its validation, its
//! error codes and its side effects, applied while the hydraulic solver is
//! open (`OpenHflag` set). Values are in the model's units, as the toolkit
//! takes them. [`crate::Simulation::apply`] calls them only between
//! `next_h` and the next `run_h`, where a toolkit user would call
//! `EN_set*`.
//!
//! Indices: nodes and links are 0-based model indices; patterns use
//! EPANET's index (1..=Npats; 0 means "no pattern" where EPANET allows
//! it); curves use EPANET's index (1..=Ncurves, `Model::curves[i - 1]`);
//! demand categories and pattern periods and curve points are 1-based, as
//! in EPANET.
//!
//! The text form of a command log ([`format_log`], [`parse_log`]) names
//! elements by ID, so the oracle can apply the same log through the C API.

use crate::model::field::{ELEV, FLOW, PRESSURE};
use crate::model::{LinkType, MISSING, Model, Status, UnitSystem};
use crate::prepare::Prepared;
use crate::solver::{Ctx, NoLog, c_round, resetpumpflow, setlinksetting, tankvolume};
use crate::state::State;
use hm_math::Libm;

const PSI_PER_FT: f64 = 0.4333;
const M_PER_FT: f64 = 0.3048;

/// One change between steps; each variant is one `EN_set*` call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `EN_setlinkvalue(link, EN_STATUS, value)`: 0 closes, 1 opens.
    LinkStatus {
        /// Link index (0-based).
        link: usize,
        /// 0 or 1 (EPANET rounds anything in [0, 1]).
        value: f64,
    },
    /// `EN_setlinkvalue(link, EN_SETTING, value)`: pump speed, valve
    /// setting (model units), or a pipe's roughness.
    LinkSetting {
        /// Link index (0-based).
        link: usize,
        /// The setting.
        value: f64,
    },
    /// `EN_setbasedemand(node, category, value)`.
    BaseDemand {
        /// Node index (0-based).
        node: usize,
        /// Demand category (1-based).
        category: i32,
        /// Base demand (flow units).
        value: f64,
    },
    /// `EN_setnodevalue(node, EN_PATTERN, pattern)`: the primary demand
    /// category's pattern, or a reservoir's head pattern.
    DemandPattern {
        /// Node index (0-based).
        node: usize,
        /// Pattern index (0 = none).
        pattern: i32,
    },
    /// `EN_setnodevalue(node, EN_TANKLEVEL, value)`.
    TankLevel {
        /// Node index (0-based).
        node: usize,
        /// Water level above the bottom (tank) or head (reservoir).
        value: f64,
    },
    /// `EN_setnodevalue(node, EN_EMITTER, value)`.
    Emitter {
        /// Node index (0-based).
        node: usize,
        /// Emitter coefficient (flow units at 1 psi or 1 m).
        value: f64,
    },
    /// `EN_setpatternvalue(pattern, period, value)`.
    PatternValue {
        /// Pattern index (1-based).
        pattern: i32,
        /// Period (1-based).
        period: i32,
        /// Multiplier.
        value: f64,
    },
    /// `EN_setcurvevalue(curve, point, x, y)` for an existing point.
    CurveValue {
        /// Curve index (1-based).
        curve: i32,
        /// Point (1-based, at most the curve's length).
        point: i32,
        /// x value.
        x: f64,
        /// y value.
        y: f64,
    },
}

/// Error code hm adds for a command EPANET accepts but hm does not port:
/// `EN_setcurvevalue` past the end of a curve (adding a point).
pub const NOT_SUPPORTED: i32 = 299;

impl Command {
    /// The log keyword of this kind.
    pub fn keyword(&self) -> &'static str {
        match self {
            Command::LinkStatus { .. } => "link_status",
            Command::LinkSetting { .. } => "link_setting",
            Command::BaseDemand { .. } => "base_demand",
            Command::DemandPattern { .. } => "demand_pattern",
            Command::TankLevel { .. } => "tank_level",
            Command::Emitter { .. } => "emitter",
            Command::PatternValue { .. } => "pattern_value",
            Command::CurveValue { .. } => "curve_value",
        }
    }

    /// Whether the command can change the model (not only the state).
    /// A run whose log has one keeps a copy of the unchanged model.
    pub fn changes_model(&self) -> bool {
        match self {
            Command::LinkStatus { .. } => false,
            Command::LinkSetting { .. } => true, // a pipe's roughness
            _ => true,
        }
    }

    /// Fixed-size binary form for the state blob: kind, two indices, two
    /// values.
    pub(crate) fn to_raw(self) -> (u8, i64, i64, f64, f64) {
        match self {
            Command::LinkStatus { link, value } => (0, link as i64, 0, value, 0.0),
            Command::LinkSetting { link, value } => (1, link as i64, 0, value, 0.0),
            Command::BaseDemand { node, category, value } => (2, node as i64, category as i64, value, 0.0),
            Command::DemandPattern { node, pattern } => (3, node as i64, pattern as i64, 0.0, 0.0),
            Command::TankLevel { node, value } => (4, node as i64, 0, value, 0.0),
            Command::Emitter { node, value } => (5, node as i64, 0, value, 0.0),
            Command::PatternValue { pattern, period, value } => (6, pattern as i64, period as i64, value, 0.0),
            Command::CurveValue { curve, point, x, y } => (7, curve as i64, point as i64, x, y),
        }
    }

    /// The inverse of [`Command::to_raw`].
    pub(crate) fn from_raw(k: u8, a: i64, b: i64, v: f64, w: f64) -> Option<Command> {
        let ua = usize::try_from(a).ok();
        let (ia, ib) = (i32::try_from(a).ok(), i32::try_from(b).ok());
        Some(match k {
            0 => Command::LinkStatus { link: ua?, value: v },
            1 => Command::LinkSetting { link: ua?, value: v },
            2 => Command::BaseDemand { node: ua?, category: ib?, value: v },
            3 => Command::DemandPattern { node: ua?, pattern: ib? },
            4 => Command::TankLevel { node: ua?, value: v },
            5 => Command::Emitter { node: ua?, value: v },
            6 => Command::PatternValue { pattern: ia?, period: ib?, value: v },
            7 => Command::CurveValue { curve: ia?, point: ib?, x: v, y: w },
            _ => return None,
        })
    }
}

/// The step of a script line written `*`: "the first boundary at or after
/// its time".
pub const ANY_STEP: u64 = u64::MAX;

/// A command as applied: where in the run, by whom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommandRecord {
    /// The step it precedes (the number of `run_h` calls before it).
    pub step: u64,
    /// Simulation time (s) when applied.
    pub t: i64,
    /// The client that sent it (0 = local; numbering is the caller's).
    pub client: u32,
    /// The command.
    pub cmd: Command,
}

/// Apply `cmd` to the model, the prepared data and the state, exactly as
/// the corresponding `EN_set*` call does with the solver open. Returns
/// EPANET's error code; on error nothing is changed.
pub(crate) fn apply(m: &mut Model, p: &mut Prepared, s: &mut State, libm: &dyn Libm, cmd: Command) -> Result<(), i32> {
    let nn = m.nodes.len();
    let nl = m.links.len();
    let nj = m.njuncs();
    let npats = m.patterns.len() as i32 - 1;
    let ncurves = m.curves.len() as i32;
    let ucf = m.units.ucf;
    match cmd {
        Command::LinkStatus { link: k, value } => {
            if k >= nl {
                return Err(204);
            }
            let t = m.links.kind[k];
            if t == LinkType::CvPipe {
                return Err(207);
            }
            if !(0.0..=1.0).contains(&value) {
                return Err(211);
            }
            let v = c_round(value);
            // setlinkstatus()
            let c = Ctx { m, p, libm, nj, log: &NoLog };
            if v == 1 {
                if t == LinkType::Pump {
                    s.link_setting[k] = 1.0;
                    if s.link_status[k] == Status::Closed {
                        resetpumpflow(&c, s, k);
                    }
                }
                if t > LinkType::Pump && t != LinkType::Gpv {
                    s.link_setting[k] = MISSING;
                }
                s.link_status[k] = Status::Open;
            } else if v == 0 {
                if t == LinkType::Pump {
                    s.link_setting[k] = 0.0;
                }
                if t > LinkType::Pump && t != LinkType::Gpv {
                    s.link_setting[k] = MISSING;
                }
                s.link_status[k] = Status::Closed;
            }
        }
        Command::LinkSetting { link: k, mut value } => {
            if k >= nl {
                return Err(204);
            }
            let t = m.links.kind[k];
            if t == LinkType::Pipe || t == LinkType::CvPipe {
                // EN_setlinkvalue(EN_ROUGHNESS) with the solver open
                if value <= 0.0 {
                    return Err(211);
                }
                m.links.kc[k] = value;
                if m.hyd.formflag == crate::model::HeadLoss::DarcyWeisbach {
                    m.links.kc[k] /= 1000.0 * ucf[ELEV];
                }
                s.link_r[k] = crate::prepare::coeffs::resistcoeff(m, k, libm);
            } else {
                match t {
                    LinkType::Pump => {
                        if value < 0.0 {
                            return Err(211);
                        }
                    }
                    LinkType::Prv | LinkType::Psv | LinkType::Pbv => value /= ucf[PRESSURE],
                    LinkType::Fcv => value /= ucf[FLOW],
                    LinkType::Tcv | LinkType::Pcv => {}
                    LinkType::Gpv => return Err(207),
                    _ => return Ok(()),
                }
                let c = Ctx { m, p, libm, nj, log: &NoLog };
                setlinksetting(&c, s, k, value);
            }
        }
        Command::BaseDemand { node, category, value } => {
            if node >= nn {
                return Err(203);
            }
            // finddemand(): categories are 1-based; tanks have none
            let (a, b) = (m.nodes.demand_start[node] as i64, m.nodes.demand_start[node + 1] as i64);
            if category <= 0 || category as i64 > b - a {
                return Err(253);
            }
            m.nodes.demand_base[(a + category as i64 - 1) as usize] = value / ucf[FLOW];
        }
        Command::DemandPattern { node, pattern: j } => {
            if node >= nn {
                return Err(203);
            }
            if j < 0 || j > npats {
                return Err(205);
            }
            if node < nj {
                let (a, b) = (m.nodes.demand_start[node] as usize, m.nodes.demand_start[node + 1] as usize);
                if b > a {
                    m.nodes.demand_pat[a] = j as u32;
                }
            } else {
                m.tanks.pat[node - nj] = j as u32;
            }
        }
        Command::TankLevel { node, value } => {
            if node >= nn {
                return Err(203);
            }
            if node < nj {
                return Err(263);
            }
            let j = node - nj;
            if m.tanks.a[j] == 0.0 {
                let tk = &mut m.tanks;
                tk.h0[j] = value / ucf[ELEV];
                tk.hmin[j] = tk.h0[j];
                tk.hmax[j] = tk.h0[j];
                m.nodes.el[node] = tk.h0[j];
                s.node_head[node] = tk.h0[j];
            } else {
                let value = m.nodes.el[node] + value / ucf[ELEV];
                if value > m.tanks.hmax[j] || value < m.tanks.hmin[j] {
                    return Err(225);
                }
                m.tanks.h0[j] = value;
                let v0 = tankvolume(m, j, value);
                m.tanks.v0[j] = v0;
                s.tank_v[j] = v0;
                s.node_head[node] = value;
            }
        }
        Command::Emitter { node, mut value } => {
            if node >= nn {
                return Err(203);
            }
            if node >= nj {
                return Ok(());
            }
            if value < 0.0 {
                return Err(209);
            }
            if value > 0.0 {
                let ecf = if m.units.system == UnitSystem::Us { PSI_PER_FT * m.hyd.spgrav } else { M_PER_FT };
                value = libm.pow(ucf[FLOW] / value, m.hyd.qexp) / ecf;
            }
            m.nodes.ke[node] = value;
            if s.emitter_flow[node] == 0.0 {
                s.emitter_flow[node] = 1.0;
            }
        }
        Command::PatternValue { pattern, period, value } => {
            if pattern <= 0 || pattern > npats {
                return Err(205);
            }
            let pat = &mut m.patterns[pattern as usize];
            if period <= 0 || period as usize > pat.f.len() {
                return Err(251);
            }
            pat.f[period as usize - 1] = value;
            p.pattern_factor[p.pattern_start[pattern as usize] as usize + period as usize - 1] = value;
        }
        Command::CurveValue { curve, point, x, y } => {
            if curve <= 0 || curve > ncurves {
                return Err(206);
            }
            if point <= 0 {
                return Err(251);
            }
            let ci = curve as usize - 1;
            let cv = &mut m.curves[ci];
            let npts = cv.x.len();
            if point as usize > npts {
                // EPANET adds a point; hm keeps curve sizes fixed during a run
                return Err(NOT_SUPPORTED);
            }
            let n = point as usize - 1;
            let x1 = if n >= 1 { cv.x[n - 1] } else { -1.0e37 };
            let x2 = if n + 1 < npts { cv.x[n + 1] } else { 1.0e37 };
            if x <= x1 || x >= x2 {
                return Err(230);
            }
            cv.x[n] = x;
            cv.y[n] = y;
            let at = p.curve_start[ci] as usize + n;
            p.curve_x[at] = x;
            p.curve_y[at] = y;
            for t in 0..m.tanks.len() {
                if m.tanks.vcurve[t] != Some(ci as u32) {
                    continue;
                }
                m.tanks.vmin[t] = tankvolume(m, t, m.tanks.hmin[t]);
                m.tanks.v0[t] = tankvolume(m, t, m.tanks.h0[t]);
                m.tanks.vmax[t] = tankvolume(m, t, m.tanks.hmax[t]);
            }
        }
    }
    Ok(())
}

/// Write a value so that C's `strtod` and Rust's `parse` give its bits back.
fn num(x: f64) -> String {
    if x.is_nan() {
        "nan".into()
    } else if x.is_infinite() {
        if x > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{x:?}")
    }
}

fn id_or_star(ids: &[String], i: i32) -> String {
    if i == 0 {
        return "*".into();
    }
    usize::try_from(i).ok().and_then(|i| ids.get(i)).cloned().unwrap_or_else(|| "?".into())
}

/// One record as a log line (docs/COMMANDS.md):
/// `STEP TIME CLIENT KIND ID [INDEX] VALUE [VALUE]`.
pub fn format_record(m: &Model, r: &CommandRecord) -> String {
    let meta = &m.meta;
    // an unknown element (a script naming one) stays unknown
    let node = |i: usize| meta.node_ids.get(i).cloned().unwrap_or_else(|| "?".into());
    let link = |i: usize| meta.link_ids.get(i).cloned().unwrap_or_else(|| "?".into());
    let body = match r.cmd {
        Command::LinkStatus { link: k, value } | Command::LinkSetting { link: k, value } => {
            format!("{} {}", link(k), num(value))
        }
        Command::BaseDemand { node: n, category, value } => format!("{} {} {}", node(n), category, num(value)),
        Command::DemandPattern { node: n, pattern } => {
            format!("{} {}", node(n), id_or_star(&meta.pattern_ids, pattern))
        }
        Command::TankLevel { node: n, value } | Command::Emitter { node: n, value } => {
            format!("{} {}", node(n), num(value))
        }
        Command::PatternValue { pattern, period, value } => {
            format!("{} {} {}", id_or_star(&meta.pattern_ids, pattern), period, num(value))
        }
        Command::CurveValue { curve, point, x, y } => {
            let id = usize::try_from(curve - 1).ok().and_then(|i| meta.curve_ids.get(i)).cloned();
            let id = id.unwrap_or_else(|| "?".into());
            format!("{} {} {} {}", id, point, num(x), num(y))
        }
    };
    let step = if r.step == ANY_STEP { "*".to_string() } else { r.step.to_string() };
    format!("{} {} {} {} {}", step, r.t, r.client, r.cmd.keyword(), body)
}

/// The first line of every log [`format_log`] writes.
pub const LOG_HEADER: &str = "# hm command log v1: STEP TIME CLIENT KIND ID [INDEX] VALUE [VALUE]\n";

/// A whole log as text, one record per line, after a header line.
pub fn format_log(m: &Model, log: &[CommandRecord]) -> String {
    let mut s = String::from(LOG_HEADER);
    for r in log {
        s.push_str(&format_record(m, r));
        s.push('\n');
    }
    s
}

/// Parse a log (blank lines and `#` comments ignored). An unknown ID is
/// kept as an out-of-range index, so applying it gives EPANET's code for
/// an unknown element (203 node, 204 link, 205 pattern, 206 curve).
pub fn parse_log(m: &Model, text: &str) -> Result<Vec<CommandRecord>, String> {
    let meta = &m.meta;
    let mut out = vec![];
    for (ln, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |what: &str| format!("command log line {}: {what}: {line}", ln + 1);
        let tok: Vec<&str> = line.split_whitespace().collect();
        if tok.len() < 6 {
            return Err(err("too few fields"));
        }
        // `*`: an authored script, applied at the first step boundary at or
        // after TIME (hm resolves it and records the actual step and time)
        let step: u64 = if tok[0] == "*" { ANY_STEP } else { tok[0].parse().map_err(|_| err("bad step"))? };
        let t: i64 = tok[1].parse().map_err(|_| err("bad time"))?;
        let client: u32 = tok[2].parse().map_err(|_| err("bad client"))?;
        let f = |i: usize| -> Result<f64, String> {
            let s = tok.get(i).ok_or_else(|| err("missing value"))?;
            s.parse::<f64>().map_err(|_| err("bad number"))
        };
        let int = |i: usize| -> Result<i32, String> {
            tok.get(i).ok_or_else(|| err("missing index"))?.parse::<i32>().map_err(|_| err("bad index"))
        };
        let node = |s: &str| meta.node_ids.iter().position(|x| x == s).unwrap_or(usize::MAX);
        let link = |s: &str| meta.link_ids.iter().position(|x| x == s).unwrap_or(usize::MAX);
        let pattern = |s: &str| -> i32 {
            if s == "*" {
                0
            } else {
                meta.pattern_ids.iter().skip(1).position(|x| x == s).map(|i| i as i32 + 1).unwrap_or(-1)
            }
        };
        let curve = |s: &str| meta.curve_ids.iter().position(|x| x == s).map(|i| i as i32 + 1).unwrap_or(-1);
        let id = tok[4];
        let cmd = match tok[3] {
            "link_status" => Command::LinkStatus { link: link(id), value: f(5)? },
            "link_setting" => Command::LinkSetting { link: link(id), value: f(5)? },
            "base_demand" => Command::BaseDemand { node: node(id), category: int(5)?, value: f(6)? },
            "demand_pattern" => Command::DemandPattern { node: node(id), pattern: pattern(tok[5]) },
            "tank_level" => Command::TankLevel { node: node(id), value: f(5)? },
            "emitter" => Command::Emitter { node: node(id), value: f(5)? },
            "pattern_value" => Command::PatternValue { pattern: pattern(id), period: int(5)?, value: f(6)? },
            "curve_value" => Command::CurveValue { curve: curve(id), point: int(5)?, x: f(6)?, y: f(7)? },
            _ => return Err(err("unknown command")),
        };
        out.push(CommandRecord { step, t, client, cmd });
    }
    Ok(out)
}
