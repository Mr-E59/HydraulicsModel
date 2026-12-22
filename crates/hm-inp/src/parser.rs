//! Port of EPANET's input reader: `netsize` (counting pass), `readdata`
//! (input2.c) and the section readers (input3.c, rules.c).
//!
//! Indexes are 1-based inside this module, as in the C code, so the port can
//! be checked line by line against it; `finalize` converts to the 0-based
//! [`hm_core::Model`].

use crate::text::*;
use hm_core::cconv::{c_int, c_long};
use hm_core::model::*;
use std::collections::HashMap;

pub(crate) const SECTIONS: [&str; 30] = [
    "[TITLE]",
    "[JUNCTIONS]",
    "[RESERVOIRS]",
    "[TANKS]",
    "[PIPES]",
    "[PUMPS]",
    "[VALVES]",
    "[CONTROLS]",
    "[RULES]",
    "[DEMANDS]",
    "[SOURCES]",
    "[EMITTERS]",
    "[PATTERNS]",
    "[CURVES]",
    "[QUALITY]",
    "[STATUS]",
    "[ROUGHNESS]",
    "[ENERGY]",
    "[REACTIONS]",
    "[MIXING]",
    "[REPORT]",
    "[TIMES]",
    "[OPTIONS]",
    "[COORDINATES]",
    "[VERTICES]",
    "[LABELS]",
    "[BACKDROP]",
    "[TAGS]",
    "[LEAKAGE]",
    "[END]",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(clippy::upper_case_acronyms)]
enum Sect {
    Title,
    Junctions,
    Reservoirs,
    Tanks,
    Pipes,
    Pumps,
    Valves,
    Controls,
    Rules,
    Demands,
    Sources,
    Emitters,
    Patterns,
    Curves,
    Quality,
    Status,
    Roughness,
    Energy,
    Reactions,
    Mixing,
    Report,
    Times,
    Options,
    Coords,
    Vertices,
    Labels,
    Backdrop,
    Tags,
    Leakage,
    End,
}

const SECT_ORDER: [Sect; 30] = [
    Sect::Title,
    Sect::Junctions,
    Sect::Reservoirs,
    Sect::Tanks,
    Sect::Pipes,
    Sect::Pumps,
    Sect::Valves,
    Sect::Controls,
    Sect::Rules,
    Sect::Demands,
    Sect::Sources,
    Sect::Emitters,
    Sect::Patterns,
    Sect::Curves,
    Sect::Quality,
    Sect::Status,
    Sect::Roughness,
    Sect::Energy,
    Sect::Reactions,
    Sect::Mixing,
    Sect::Report,
    Sect::Times,
    Sect::Options,
    Sect::Coords,
    Sect::Vertices,
    Sect::Labels,
    Sect::Backdrop,
    Sect::Tags,
    Sect::Leakage,
    Sect::End,
];

fn find_section(tok: &[u8]) -> Option<Sect> {
    findmatch(tok, &SECTIONS).map(|i| SECT_ORDER[i])
}

pub(crate) const CURVE_TYPES: [&str; 6] = ["VOLUME", "PUMP", "EFFIC", "HEADLOSS", "GENERIC", "VALVE"];
const MIX_TXT: [&str; 4] = ["MIXED", "2COMP", "FIFO", "LIFO"];
const DEMAND_MODEL_TXT: [&str; 2] = ["DDA", "PDA"];
const BACKFLOW_TXT: [&str; 2] = ["NO", "YES"];
const FLDNAME: [&str; 21] = [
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
    "",
    "",
    "",
    "",
    "",
    "",
];

/// A node while parsing.
#[derive(Clone, Debug, Default)]
pub(crate) struct RNode {
    pub id: Vec<u8>,
    pub kind: u8, // NodeType code
    pub el: f64,
    pub c0: f64,
    pub ke: f64,
    pub x: f64,
    pub y: f64,
    /// (base, pattern, name)
    pub demands: Vec<(f64, u32, Vec<u8>)>,
    pub source: Option<Source>,
    pub tag: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RTank {
    pub node: usize,
    pub a: f64,
    pub hmin: f64,
    pub hmax: f64,
    pub h0: f64,
    pub vmin: f64,
    pub vmax: f64,
    pub v0: f64,
    pub kb: f64,
    pub pat: u32,
    pub vcurve: usize,
    pub mix_model: u8,
    pub v1frac: f64,
    pub can_overflow: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct RLink {
    pub id: Vec<u8>,
    pub kind: LinkType,
    pub n1: usize,
    pub n2: usize,
    pub diam: f64,
    pub len: f64,
    pub kc: f64,
    pub km: f64,
    pub kb: f64,
    pub kw: f64,
    pub leak_area: f64,
    pub leak_expan: f64,
    pub init_status: Status,
    pub init_setting: f64,
    pub tag: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct RPump {
    pub link: usize,
    pub ptype: PumpType,
    pub hcurve: usize,
    pub ecurve: usize,
    pub upat: u32,
    pub epat: u32,
    pub ecost: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct RCurve {
    pub id: Vec<u8>,
    pub kind: CurveType,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
}

#[derive(Clone, Debug)]
pub(crate) struct RControl {
    pub link: usize,
    pub node: usize,
    pub time: i64,
    pub grade: f64,
    pub setting: f64,
    pub status: Status,
    pub kind: ControlType,
    pub enabled: bool,
}

// rules.c state machine (Ruleword indexes)
const R_RULE: usize = 0;
const R_IF: usize = 1;
const R_AND: usize = 2;
const R_OR: usize = 3;
const R_THEN: usize = 4;
const R_ELSE: usize = 5;
const R_PRIORITY: usize = 6;
const R_DISABLED: usize = 7;
const R_ERROR: usize = 8;
const RULEWORD: [&str; 8] = ["RULE", "IF", "AND", "OR", "THEN", "ELSE", "PRIO", "DISABLED"];
const VARWORD: [&str; 13] = [
    "DEMAND",
    "HEAD",
    "GRADE",
    "LEVEL",
    "PRESSURE",
    "FLOW",
    "STATUS",
    "SETTING",
    "POWER",
    "TIME",
    "CLOCKTIME",
    "FILLTIME",
    "DRAINTIME",
];
const V_DEMAND: usize = 0;
const V_HEAD: usize = 1;
const V_GRADE: usize = 2;
const V_LEVEL: usize = 3;
const V_PRESSURE: usize = 4;
const V_FLOW: usize = 5;
const V_STATUS: usize = 6;
const V_SETTING: usize = 7;
const V_TIME: usize = 9;
const V_CLOCKTIME: usize = 10;
const V_FILLTIME: usize = 11;
const V_DRAINTIME: usize = 12;
const OBJECT: [&str; 9] = ["Junc", "Reser", "Tank", "Pipe", "Pump", "Valve", "NODE", "LINK", "SYSTEM"];
const O_JUNC: usize = 0;
const O_RESERV: usize = 1;
const O_TANK: usize = 2;
const O_PIPE: usize = 3;
const O_PUMP: usize = 4;
const O_VALVE: usize = 5;
const O_NODE: usize = 6;
const O_LINK: usize = 7;
const O_SYSTEM: usize = 8;
const OPERATOR: [&str; 10] = ["=", "<>", "<=", ">=", "<", ">", "IS", "NOT", "BELOW", "ABOVE"];
const VALUE: [&str; 4] = ["XXXX", "OPEN", "CLOSED", "ACTIVE"];

const PI: f64 = std::f64::consts::PI; // M_PI on the reference platform
const SECPERDAY: i64 = 86400;

/// Parser state (EPANET's `Parser` plus the parts of `Network`, `Hydraul`,
/// `Quality`, `Times` the reader fills).
pub(crate) struct Parser {
    // counts from netsize
    pub max_juncs: usize,
    pub max_tanks: usize,
    pub max_pipes: usize,
    pub max_pumps: usize,
    pub max_valves: usize,
    pub max_controls: usize,
    pub max_nodes: usize,
    pub max_links: usize,
    // network
    pub njuncs: usize,
    pub ntanks: usize,
    pub nnodes: usize,
    pub nlinks: usize,
    pub npipes: usize,
    pub nodes: Vec<RNode>,                  // 1-based, len max_nodes + 1
    pub node_demand_marker: Vec<f64>,       // hyd->NodeDemand used as a marker by the reader
    pub tanks: Vec<RTank>,                  // 1-based
    pub links: Vec<RLink>,                  // 1-based (index 0 unused)
    pub pumps: Vec<RPump>,                  // 1-based
    pub valves: Vec<(usize, usize)>,        // 1-based (link, curve)
    pub patterns: Vec<(Vec<u8>, Vec<f64>)>, // index 0 = dummy
    pub curves: Vec<RCurve>,                // 1-based
    pub controls: Vec<RControl>,            // 1-based
    pub rules: Vec<Rule>,
    node_hash: HashMap<Vec<u8>, usize>,
    link_hash: HashMap<Vec<u8>, usize>,
    prev_pat: Option<usize>,
    prev_curve: Option<usize>,
    rule_state: usize,
    // options
    pub unitsflag: UnitSystem,
    pub flowflag: FlowUnits,
    pub pressflag: PressureUnits,
    pub hyd: HydOptions,
    pub qual: QualOptions,
    pub times: Times,
    pub def_pat_id: Vec<u8>,
    pub title: Vec<String>,
    pub report_status: u8,
    /// `[REPORT]` options and `[TIMES] Statistic` (`Report` in EPANET).
    pub report: hm_core::model::ReportOptions,
    /// Parser indices (1-based) of nodes and links named in `[REPORT]`.
    pub report_nodes: Vec<usize>,
    /// See `report_nodes`.
    pub report_links: Vec<usize>,
    // current line
    tok: Vec<Vec<u8>>,
    comment: Vec<u8>,
    /// `parser->ErrTok`: index of the token an error refers to, or -1.
    /// Reset for every line; set where input3.c calls `setError`.
    err_tok: isize,
    /// The lines `readdata` writes to the report file (`writeline` text,
    /// without the leading "\n  "), in order.
    pub report_lines: Vec<Vec<u8>>,
    /// `rules->Errcode`: the code behind the last rule error.
    rule_errcode: i32,
    /// The raw bytes of each rule's label (`Rule[i].label`), parallel to
    /// `rules`, for `ruleerrmsg`.
    rule_labels: Vec<Vec<u8>>,
}

type R = Result<(), i32>;

impl Parser {
    fn new() -> Self {
        let links = vec![RLink {
            id: vec![],
            kind: LinkType::Pipe,
            n1: 0,
            n2: 0,
            diam: 0.0,
            len: 0.0,
            kc: 0.0,
            km: 0.0,
            kb: 0.0,
            kw: 0.0,
            leak_area: 0.0,
            leak_expan: 0.0,
            init_status: Status::XHead,
            init_setting: 0.0,
            tag: vec![],
        }];
        Parser {
            max_juncs: 0,
            max_tanks: 0,
            max_pipes: 0,
            max_pumps: 0,
            max_valves: 0,
            max_controls: 0,
            max_nodes: 0,
            max_links: 0,
            njuncs: 0,
            ntanks: 0,
            nnodes: 0,
            nlinks: 0,
            npipes: 0,
            nodes: vec![],
            node_demand_marker: vec![],
            tanks: vec![RTank::default()],
            links,
            pumps: vec![RPump {
                link: 0,
                ptype: PumpType::NoCurve,
                hcurve: 0,
                ecurve: 0,
                upat: 0,
                epat: 0,
                ecost: 0.0,
            }],
            valves: vec![(0, 0)],
            patterns: vec![(vec![], vec![1.0])],
            curves: vec![RCurve { id: vec![], kind: CurveType::Generic, x: vec![], y: vec![] }],
            controls: vec![RControl {
                link: 0,
                node: 0,
                time: 0,
                grade: 0.0,
                setting: 0.0,
                status: Status::XHead,
                kind: ControlType::LowLevel,
                enabled: false,
            }],
            rules: vec![],
            node_hash: HashMap::new(),
            link_hash: HashMap::new(),
            prev_pat: None,
            prev_curve: None,
            rule_state: R_PRIORITY,
            unitsflag: UnitSystem::Us,
            flowflag: FlowUnits::Gpm,
            pressflag: PressureUnits::Default,
            hyd: HydOptions::default(),
            qual: QualOptions::default(),
            times: Times::epanet_defaults(),
            def_pat_id: b"1".to_vec(),
            title: vec![],
            report_status: 0,
            report: hm_core::model::ReportOptions::default(),
            report_nodes: vec![],
            report_links: vec![],
            tok: vec![],
            comment: vec![],
            err_tok: -1,
            report_lines: vec![],
            rule_errcode: 0,
            rule_labels: vec![],
        }
    }

    /// `setError(parser, tokindex, errcode)`: records the token an error
    /// refers to and returns the code.
    fn set_error(&mut self, tokindex: isize, code: i32) -> i32 {
        self.err_tok = tokindex;
        code
    }

    fn t(&self, i: usize) -> &[u8] {
        &self.tok[i]
    }

    /// `hour(Tok[i], units)` with `units` = `Tok[u]` or "". As in C, where
    /// `hour` splits the token with `strtok(time, ":")`, the token is cut at
    /// the ':' that ends its first field: error messages show it cut.
    fn hour_tok(&mut self, i: usize, u: Option<usize>) -> f64 {
        let y = hour(&self.tok[i], u.map_or(&b""[..], |u| &self.tok[u]));
        let t = &mut self.tok[i];
        if let Some(start) = t.iter().position(|&c| c != b':')
            && let Some(end) = t[start..].iter().position(|&c| c == b':')
        {
            t.truncate(start + end);
        }
        y
    }
    fn n(&self) -> usize {
        self.tok.len()
    }

    // ---------------------------------------------------------- lookups
    pub(crate) fn findnode(&self, id: &[u8]) -> usize {
        self.node_hash.get(id).copied().unwrap_or(0)
    }
    pub(crate) fn findlink(&self, id: &[u8]) -> usize {
        self.link_hash.get(id).copied().unwrap_or(0)
    }
    /// Pattern index, or -1 (the dummy pattern 0 has ID "").
    fn findpattern(&self, id: &[u8]) -> i64 {
        self.patterns.iter().position(|(pid, _)| pid == id).map(|i| i as i64).unwrap_or(-1)
    }
    fn findcurve(&self, id: &[u8]) -> usize {
        self.curves.iter().skip(1).position(|c| c.id == id).map(|i| i + 1).unwrap_or(0)
    }
    fn findpump(&self, link: usize) -> usize {
        self.pumps.iter().skip(1).position(|p| p.link == link).map(|i| i + 1).unwrap_or(0)
    }

    fn addnode_id(&mut self, n: usize, id: &[u8]) -> R {
        if self.findnode(id) != 0 {
            return Err(215);
        }
        if id.len() > MAXID {
            return Err(252);
        }
        self.nodes[n].id = id.to_vec();
        self.node_hash.insert(id.to_vec(), n);
        Ok(())
    }
    fn addlink_id(&mut self, id: &[u8]) -> R {
        if self.findlink(id) != 0 {
            return Err(215);
        }
        if id.len() > MAXID {
            return Err(252);
        }
        Ok(())
    }

    /// `addpattern` (netsize pass).
    fn addpattern(&mut self, id: &[u8]) -> R {
        let n = self.patterns.len() - 1;
        if n > 0 {
            if self.patterns[n].0 == id {
                return Ok(());
            }
            if self.findpattern(id) > 0 {
                return Ok(());
            }
        }
        if id.len() > MAXID {
            return Err(252);
        }
        self.patterns.push((id.to_vec(), vec![]));
        Ok(())
    }
    /// `addcurve` (netsize pass).
    fn addcurve(&mut self, id: &[u8]) -> R {
        let n = self.curves.len() - 1;
        if n > 0 {
            if self.curves[n].id == id {
                return Ok(());
            }
            if self.findcurve(id) > 0 {
                return Ok(());
            }
        }
        if id.len() > MAXID {
            return Err(252);
        }
        self.curves.push(RCurve { id: id.to_vec(), kind: CurveType::Generic, x: vec![], y: vec![] });
        Ok(())
    }

    // ----------------------------------------------------------- passes
    /// `netsize`: count objects; create patterns and curves in order of
    /// first appearance.
    pub(crate) fn netsize(&mut self, lines: &[Line<'_>]) -> R {
        let mut sect: Option<Sect> = None;
        let mut max_rules = 0usize;
        for line in lines {
            let Some(tok) = strtok_first(line.text) else { continue };
            if tok[0] == b';' {
                continue;
            }
            if tok[0] == b'[' {
                sect = find_section(tok);
                if sect == Some(Sect::End) {
                    break;
                }
                continue;
            }
            match sect {
                Some(Sect::Junctions) => self.max_juncs += 1,
                Some(Sect::Reservoirs) | Some(Sect::Tanks) => self.max_tanks += 1,
                Some(Sect::Pipes) => self.max_pipes += 1,
                Some(Sect::Pumps) => self.max_pumps += 1,
                Some(Sect::Valves) => self.max_valves += 1,
                Some(Sect::Controls) => self.max_controls += 1,
                Some(Sect::Rules) => {
                    if matches(tok, "RULE") {
                        max_rules += 1;
                    }
                }
                Some(Sect::Patterns) => self.addpattern(tok)?,
                Some(Sect::Curves) => self.addcurve(tok)?,
                // [OPTIONS] UNITS / HEADLOSS: netsize calls getunitsoption(pr,
                // strtok(line, SEPSTR)), which re-reads the first token
                // ("UNITS"/"HEADLOSS") and so never changes anything.
                _ => {}
            }
        }
        let _ = max_rules;
        self.max_nodes = self.max_juncs + self.max_tanks;
        self.max_links = self.max_pipes + self.max_pumps + self.max_valves;
        self.nodes = vec![RNode::default(); self.max_nodes + 1];
        self.node_demand_marker = vec![0.0; self.max_nodes + 1];
        Ok(())
    }

    /// `readdata`: returns the number of lines with errors.
    pub(crate) fn readdata(&mut self, lines: &[Line<'_>]) -> usize {
        let mut sect: Option<Sect> = None;
        let mut errsum = 0;
        for line in lines {
            let toolong = line.lost && !cstr(line.text).contains(&b';');
            let (tok, comment) = gettokens(line.text);
            if tok.is_empty() {
                continue;
            }
            self.tok = tok;
            self.comment = comment;
            self.err_tok = -1;
            // The line as C's `%s` prints it (up to a NUL byte).
            let echo = cstr(line.text);
            if toolong && let Some(s) = sect {
                let msg = format!("Error 214: {} in {} section:", geterrmsg(214), SECTIONS[s as usize]);
                self.report_lines.push(msg.into_bytes());
                self.report_lines.push(echo.to_vec());
                errsum += 1;
            }
            if self.tok[0][0] == b'[' {
                match find_section(&self.tok[0]) {
                    Some(s) => {
                        sect = Some(s);
                        if s == Sect::End {
                            break;
                        }
                    }
                    None => {
                        sect = None;
                        self.err_tok = 0;
                        errsum += 1;
                        self.inperrmsg(299, None, echo);
                    }
                }
                continue;
            }
            let Some(s) = sect else { continue };
            if let Err(e) = self.newline(s, line.text) {
                self.inperrmsg(e, Some(s), echo);
                errsum += 1;
            }
        }
        errsum
    }

    /// `inperrmsg(pr, err, sect, line)` (input2.c).
    fn inperrmsg(&mut self, err: i32, sect: Option<Sect>, line: &[u8]) {
        // strncpy(tok, Tok[ErrTok], MAXMSG): only the first MAXMSG bytes can
        // reach the message, which snprintf cuts to MAXMSG bytes anyway.
        let tok: &[u8] = if self.err_tok >= 0 { &self.tok[self.err_tok as usize] } else { b"" };
        let tok = &tok[..tok.len().min(MAXMSG)];
        let mut msg = format!("Error {err}: {} ", geterrmsg(err)).into_bytes();
        msg.extend_from_slice(tok);
        match sect {
            None => msg.extend_from_slice(b": section contents ignored."),
            Some(s) => {
                msg.extend_from_slice(b" in ");
                msg.extend_from_slice(SECTIONS[s as usize].as_bytes());
                msg.extend_from_slice(b" section:");
            }
        }
        msg.truncate(MAXMSG); // snprintf(pr->Msg, sizeof(pr->Msg), ...)
        self.report_lines.push(msg);
        self.report_lines.push(line.to_vec());
    }

    fn newline(&mut self, sect: Sect, line: &[u8]) -> R {
        match sect {
            Sect::Title => {
                if self.title.len() < 3 {
                    let mut l = line;
                    if l.last() == Some(&b'\n') {
                        l = &l[..l.len() - 1];
                    }
                    let l = &l[..l.len().min(79)];
                    self.title.push(String::from_utf8_lossy(l).into_owned());
                }
                Ok(())
            }
            Sect::Junctions => self.juncdata(),
            Sect::Reservoirs | Sect::Tanks => self.tankdata(),
            Sect::Pipes => self.pipedata(),
            Sect::Pumps => self.pumpdata(),
            Sect::Valves => self.valvedata(),
            Sect::Patterns => self.patterndata(),
            Sect::Curves => self.curvedata(),
            Sect::Demands => self.demanddata(),
            Sect::Controls => self.controldata(),
            Sect::Rules => {
                // On an error EPANET reports it (ruleerrmsg), then deletes
                // rule number Nrules (the last one).
                let r = self.ruledata();
                if r.is_err() {
                    self.ruleerrmsg();
                    self.rules.pop();
                    self.rule_labels.pop();
                }
                r
            }
            Sect::Sources => self.sourcedata(),
            Sect::Emitters => self.emitterdata(),
            Sect::Leakage => self.leakagedata(),
            Sect::Quality => self.qualdata(),
            Sect::Status => self.statusdata(),
            Sect::Roughness => Ok(()),
            Sect::Energy => self.energydata(),
            Sect::Reactions => self.reactdata(),
            Sect::Mixing => self.mixingdata(),
            Sect::Report => self.reportdata(),
            Sect::Times => self.timedata(),
            Sect::Options => self.optiondata(),
            Sect::Tags => self.tagdata(),
            Sect::Coords => self.coordata(),
            Sect::Vertices => self.vertexdata(),
            Sect::Labels | Sect::Backdrop => Ok(()),
            Sect::End => Err(201),
        }
    }
}

// ----------------------------------------------------------------------
// Section readers (input3.c). Error codes as EPANET returns them; any
// error makes the whole read fail with 200.
// ----------------------------------------------------------------------
impl Parser {
    fn new_node(&mut self, i: usize, kind: NodeType, el: f64) {
        let nd = &mut self.nodes[i];
        nd.x = MISSING;
        nd.y = MISSING;
        nd.el = el;
        nd.c0 = 0.0;
        nd.source = None;
        nd.ke = 0.0;
        nd.kind = kind.code() as u8;
    }

    fn juncdata(&mut self) -> R {
        if self.nnodes == self.max_nodes {
            return Err(200);
        }
        let idx = self.njuncs + 1;
        let id = self.t(0).to_vec();
        self.addnode_id(idx, &id).map_err(|e| self.set_error(0, e))?;
        self.njuncs += 1;
        self.nnodes += 1;
        let n = self.n();
        let (mut el, mut d, mut p) = (0.0, 0.0, 0i64);
        let mut err = None;
        let mut errtok = -1;
        if n > 1 {
            match getfloat(self.t(1)) {
                Some(x) => el = x,
                None => (err, errtok) = (Some(202), 1),
            }
        }
        if err.is_none() && n > 2 {
            match getfloat(self.t(2)) {
                Some(x) => d = x,
                None => (err, errtok) = (Some(202), 2),
            }
        }
        if err.is_none() && n > 3 {
            p = self.findpattern(self.t(3));
            if p < 0 {
                (err, errtok) = (Some(205), 3);
            }
        }
        self.new_node(idx, NodeType::Junction, el);
        // adddemand(node, d, p, NULL): no name
        self.nodes[idx].demands.push((d, p.max(0) as u32, vec![]));
        self.node_demand_marker[idx] = d;
        match err {
            Some(e) => Err(self.set_error(errtok, e)),
            None => Ok(()),
        }
    }

    fn gettokvalue(&self, x: f64, itok: usize, err: &mut i32, errtok: &mut isize) -> f64 {
        if *err != 0 {
            return x;
        }
        match getfloat(self.t(itok)) {
            None => {
                *err = 202;
                *errtok = itok as isize;
                x
            }
            Some(r) if r < 0.0 => {
                *err = 209;
                *errtok = itok as isize;
                x
            }
            Some(r) => r,
        }
    }

    fn tankdata(&mut self) -> R {
        if self.ntanks == self.max_tanks || self.nnodes == self.max_nodes {
            return Err(200);
        }
        let i = self.max_juncs + self.ntanks + 1;
        let id = self.t(0).to_vec();
        self.addnode_id(i, &id).map_err(|e| self.set_error(0, e))?;
        self.ntanks += 1;
        self.nnodes += 1;
        let n = self.n();
        let mut err = 0;
        let mut errtok = -1;
        let (mut el, mut initlevel, mut minlevel, mut maxlevel, mut minvol, mut diam) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let mut pattern = 0i64;
        let mut curve = 0usize;
        let mut overflow = false;
        if n < 2 {
            err = 201;
        } else {
            match getfloat(self.t(1)) {
                Some(x) => el = x,
                None => (err, errtok) = (202, 1),
            }
        }
        if n <= 3 {
            if n == 3 && err == 0 {
                pattern = self.findpattern(self.t(2));
                if pattern < 0 {
                    (err, errtok) = (205, 2);
                }
            }
        } else if err == 0 {
            if n < 6 {
                err = 201;
            } else {
                initlevel = self.gettokvalue(initlevel, 2, &mut err, &mut errtok);
                minlevel = self.gettokvalue(minlevel, 3, &mut err, &mut errtok);
                maxlevel = self.gettokvalue(maxlevel, 4, &mut err, &mut errtok);
                diam = self.gettokvalue(diam, 5, &mut err, &mut errtok);
                if n >= 7 {
                    minvol = self.gettokvalue(minvol, 6, &mut err, &mut errtok);
                }
                if err == 0 && n >= 8 && !self.t(7).is_empty() && self.t(7)[0] != b'*' {
                    curve = self.findcurve(self.t(7));
                    if curve == 0 {
                        (err, errtok) = (206, 7);
                    } else {
                        self.curves[curve].kind = CurveType::Volume;
                    }
                }
                if err == 0 && n >= 9 {
                    if matches(self.t(8), "YES") {
                        overflow = true;
                    } else if matches(self.t(8), "NO") {
                        overflow = false;
                    } else {
                        (err, errtok) = (213, 8);
                    }
                }
            }
        }
        let kind = if diam == 0.0 { NodeType::Reservoir } else { NodeType::Tank };
        self.new_node(i, kind, el);
        let area = PI * (diam * diam) / 4.0;
        let mut vmin = area * minlevel;
        if minvol > 0.0 {
            vmin = minvol;
        }
        let tank = RTank {
            node: i,
            h0: initlevel,
            hmin: minlevel,
            hmax: maxlevel,
            a: diam,
            pat: pattern.max(0) as u32,
            kb: MISSING,
            can_overflow: overflow,
            vmin,
            v0: vmin + area * (initlevel - minlevel),
            vmax: vmin + area * (maxlevel - minlevel),
            vcurve: curve,
            mix_model: MixModel::Mix1.code() as u8,
            v1frac: 1.0,
        };
        self.tanks.push(tank);
        if err != 0 { Err(self.set_error(errtok, err)) } else { Ok(()) }
    }

    fn new_link(&mut self, id: Vec<u8>, kind: LinkType, n1: usize, n2: usize) {
        self.nlinks += 1;
        self.link_hash.insert(id.clone(), self.nlinks);
        self.links.push(RLink {
            id,
            kind,
            n1,
            n2,
            diam: 0.0,
            len: 0.0,
            kc: 0.0,
            km: 0.0,
            kb: 0.0,
            kw: 0.0,
            leak_area: 0.0,
            leak_expan: 0.0,
            init_status: Status::Open,
            init_setting: 0.0,
            tag: vec![],
        });
    }

    fn link_ends(&mut self) -> Result<(usize, usize), i32> {
        let j1 = self.findnode(self.t(1));
        if j1 == 0 {
            return Err(self.set_error(1, 203));
        }
        let j2 = self.findnode(self.t(2));
        if j2 == 0 {
            return Err(self.set_error(2, 203));
        }
        if j1 == j2 {
            return Err(self.set_error(0, 222));
        }
        Ok((j1, j2))
    }

    fn pipedata(&mut self) -> R {
        if self.nlinks == self.max_links {
            return Err(200);
        }
        let n = self.n();
        if n < 3 {
            return Err(self.set_error(-1, 201));
        }
        let (j1, j2) = self.link_ends()?;
        let id = self.t(0).to_vec();
        self.addlink_id(&id).map_err(|e| self.set_error(0, e))?;
        self.npipes += 1;
        self.new_link(id, LinkType::Pipe, j1, j2);
        let si = self.unitsflag == UnitSystem::Si;
        let form = self.hyd.formflag;
        let k = self.nlinks;
        {
            let l = &mut self.links[k];
            if si {
                l.len = 100.0;
                l.diam = 254.0;
            } else {
                l.len = 330.0;
                l.diam = 10.0;
            }
            l.kc = match form {
                HeadLoss::HazenWilliams => 130.0,
                HeadLoss::DarcyWeisbach => 0.0005,
                HeadLoss::ChezyManning => 0.01,
            };
            l.km = 0.0;
            l.kb = MISSING;
            l.kw = MISSING;
            l.init_status = Status::Open;
            l.init_setting = l.kc;
        }
        let pos = |p: &Self, i: usize, strict: bool| -> Result<f64, i32> {
            match getfloat(p.t(i)) {
                Some(x) if (strict && x > 0.0) || (!strict && x >= 0.0) => Ok(x),
                _ => Err(202),
            }
        };
        if n > 3 {
            let x = pos(self, 3, true).map_err(|e| self.set_error(3, e))?;
            self.links[k].len = x;
        }
        if n > 4 {
            let x = pos(self, 4, true).map_err(|e| self.set_error(4, e))?;
            self.links[k].diam = x;
        }
        if n > 5 {
            let x = pos(self, 5, true).map_err(|e| self.set_error(5, e))?;
            self.links[k].kc = x;
        }
        if n > 6 {
            if matches(self.t(6), "CV") {
                self.links[k].kind = LinkType::CvPipe;
            } else if matches(self.t(6), "CLOSED") {
                self.links[k].init_status = Status::Closed;
            } else if matches(self.t(6), "OPEN") {
                self.links[k].init_status = Status::Open;
            } else {
                let x = pos(self, 6, false).map_err(|e| self.set_error(6, e))?;
                self.links[k].km = x;
            }
        }
        if n > 7 {
            let x = pos(self, 6, false).map_err(|e| self.set_error(6, e))?;
            self.links[k].km = x;
            if matches(self.t(7), "CV") {
                self.links[k].kind = LinkType::CvPipe;
            } else if matches(self.t(7), "CLOSED") {
                self.links[k].init_status = Status::Closed;
            } else if matches(self.t(7), "OPEN") {
                self.links[k].init_status = Status::Open;
            } else {
                return Err(self.set_error(7, 213));
            }
        }
        Ok(())
    }

    fn pumpdata(&mut self) -> R {
        if self.nlinks == self.max_links || self.pumps.len() - 1 == self.max_pumps {
            return Err(200);
        }
        let n = self.n();
        if n < 3 {
            return Err(self.set_error(-1, 201));
        }
        let (j1, j2) = self.link_ends()?;
        let id = self.t(0).to_vec();
        self.addlink_id(&id).map_err(|e| self.set_error(0, e))?;
        self.new_link(id, LinkType::Pump, j1, j2);
        let k = self.nlinks;
        {
            let l = &mut self.links[k];
            l.kc = 1.0;
            l.init_status = Status::Open;
            l.init_setting = 1.0;
        }
        self.pumps.push(RPump {
            link: k,
            ptype: PumpType::NoCurve,
            hcurve: 0,
            ecurve: 0,
            upat: 0,
            epat: 0,
            ecost: 0.0,
        });
        let pi = self.pumps.len() - 1;
        if n < 4 {
            return Ok(());
        }
        let mut m = 4;
        while m < n {
            let key = self.t(m - 1);
            if matches(key, "POWER") {
                match getfloat(self.t(m)) {
                    Some(y) if y > 0.0 => {
                        self.pumps[pi].ptype = PumpType::ConstHp;
                        self.links[k].km = y;
                    }
                    _ => return Err(self.set_error(m as isize, 202)),
                }
            } else if matches(key, "HEAD") {
                let c = self.findcurve(self.t(m));
                if c == 0 {
                    return Err(self.set_error(m as isize, 206));
                }
                self.pumps[pi].ptype = PumpType::Custom;
                self.pumps[pi].hcurve = c;
            } else if matches(key, "PATT") {
                let p = self.findpattern(self.t(m));
                if p < 0 {
                    return Err(self.set_error(m as isize, 205));
                }
                self.pumps[pi].upat = p as u32;
            } else if matches(key, "SPEE") {
                match getfloat(self.t(m)) {
                    Some(y) if y >= 0.0 => self.links[k].kc = y,
                    _ => return Err(self.set_error(m as isize, 202)),
                }
            } else {
                return Err(self.set_error(m as isize - 1, 201));
            }
            m += 2;
        }
        self.links[k].init_setting = self.links[k].kc;
        Ok(())
    }

    /// `valvecheck(pr, 0, type, j1, j2)` for a new valve.
    fn valvecheck(&self, kind: LinkType, j1: usize, j2: usize) -> i32 {
        use LinkType::*;
        if matches!(kind, Prv | Psv | Fcv) {
            if j1 > self.njuncs || j2 > self.njuncs {
                return 219;
            }
            for &(vl, _) in self.valves.iter().skip(1) {
                let l = &self.links[vl];
                let (vj1, vj2, vt) = (l.n1, l.n2, l.kind);
                if vt == Prv && kind == Prv && (vj2 == j2 || vj2 == j1 || vj1 == j2) {
                    return 220;
                }
                if vt == Psv && kind == Psv && (vj1 == j1 || vj1 == j2 || vj2 == j1) {
                    return 220;
                }
                if vt == Psv && kind == Prv && vj1 == j2 {
                    return 220;
                }
                if vt == Prv && kind == Psv && vj2 == j1 {
                    return 220;
                }
                if vt == Fcv && kind == Psv && vj2 == j1 {
                    return 220;
                }
                if vt == Fcv && kind == Prv && vj1 == j2 {
                    return 220;
                }
                if vt == Psv && kind == Fcv && vj1 == j2 {
                    return 220;
                }
                if vt == Prv && kind == Fcv && vj2 == j1 {
                    return 220;
                }
            }
        }
        0
    }

    fn valvedata(&mut self) -> R {
        if self.nlinks == self.max_links || self.valves.len() - 1 == self.max_valves {
            return Err(200);
        }
        let n = self.n();
        if n < 5 {
            return Err(self.set_error(-1, 201));
        }
        let (j1, j2) = self.link_ends()?;
        let t4 = self.t(4);
        let kind = if matches(t4, "PRV") {
            LinkType::Prv
        } else if matches(t4, "PSV") {
            LinkType::Psv
        } else if matches(t4, "PBV") {
            LinkType::Pbv
        } else if matches(t4, "FCV") {
            LinkType::Fcv
        } else if matches(t4, "TCV") {
            LinkType::Tcv
        } else if matches(t4, "GPV") {
            LinkType::Gpv
        } else if matches(t4, "PCV") {
            LinkType::Pcv
        } else {
            return Err(self.set_error(4, 213));
        };
        if self.valvecheck(kind, j1, j2) != 0 {
            return Err(if j1 > self.njuncs {
                self.set_error(1, 219)
            } else if j2 > self.njuncs {
                self.set_error(2, 219)
            } else {
                self.set_error(-1, 220)
            });
        }
        let id = self.t(0).to_vec();
        self.addlink_id(&id).map_err(|e| self.set_error(0, e))?;
        self.new_link(id, kind, j1, j2);
        let k = self.nlinks;
        {
            let si = self.unitsflag == UnitSystem::Si;
            let l = &mut self.links[k];
            l.diam = if si { 254.0 } else { 10.0 };
            l.init_status = Status::Active;
        }
        self.valves.push((k, 0));
        let vi = self.valves.len() - 1;
        match getfloat(self.t(3)) {
            Some(x) if x > 0.0 => self.links[k].diam = x,
            _ => return Err(self.set_error(3, 202)),
        }
        if n > 5 {
            if kind == LinkType::Gpv {
                let c = self.findcurve(self.t(5));
                if c == 0 {
                    return Err(self.set_error(5, 206));
                }
                self.valves[vi].1 = c;
                self.curves[c].kind = CurveType::HeadLoss;
                self.links[k].init_status = Status::Open;
            } else {
                match getfloat(self.t(5)) {
                    Some(x) => self.links[k].kc = x,
                    None => return Err(self.set_error(5, 202)),
                }
            }
        }
        if n > 6 {
            match getfloat(self.t(6)) {
                Some(x) if x >= 0.0 => self.links[k].km = x,
                _ => return Err(self.set_error(6, 202)),
            }
        }
        if n > 7 && kind == LinkType::Pcv {
            let c = self.findcurve(self.t(7));
            if c == 0 {
                return Err(self.set_error(7, 206));
            }
            self.valves[vi].1 = c;
            self.curves[c].kind = CurveType::Valve;
            if self.links[k].kc > 100.0 {
                self.links[k].kc = 100.0;
            }
        }
        self.links[k].init_setting = self.links[k].kc;
        Ok(())
    }

    fn patterndata(&mut self) -> R {
        let n = self.n() as isize - 1;
        if n < 1 {
            return Err(201);
        }
        let pi = match self.prev_pat {
            Some(p) if self.patterns[p].0 == self.t(0) => p,
            _ => {
                let i = self.findpattern(self.t(0));
                if i <= 0 {
                    return Err(self.set_error(0, 205));
                }
                i as usize
            }
        };
        for j in 1..=n as usize {
            match getfloat(self.t(j)) {
                Some(x) => self.patterns[pi].1.push(x),
                None => {
                    // EPANET extends the pattern by all n factors (preset to
                    // 1.0) before parsing, then stops at the bad one.
                    let have = j - 1;
                    for _ in have..n as usize {
                        self.patterns[pi].1.push(1.0);
                    }
                    return Err(self.set_error(j as isize, 202));
                }
            }
        }
        self.prev_pat = Some(pi);
        Ok(())
    }

    fn curvedata(&mut self) -> R {
        if self.n() < 3 {
            return Err(201);
        }
        let x = getfloat(self.t(1)).ok_or_else(|| self.set_error(1, 202))?;
        let y = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
        let ctype = if self.n() > 3 { findmatch(self.t(3), &CURVE_TYPES) } else { None };
        let ci = match self.prev_curve {
            Some(c) if self.curves[c].id == self.t(0) => c,
            _ => {
                let i = self.findcurve(self.t(0));
                if i == 0 {
                    return Err(self.set_error(0, 206));
                }
                i
            }
        };
        self.curves[ci].x.push(x);
        self.curves[ci].y.push(y);
        if let Some(ct) = ctype {
            self.curves[ci].kind = CurveType::from_code(ct as i32).unwrap();
        }
        self.prev_curve = Some(ci);
        Ok(())
    }

    fn coordata(&mut self) -> R {
        if self.n() < 3 {
            return Ok(());
        }
        let j = self.findnode(self.t(0));
        if j == 0 {
            return Ok(());
        }
        let (Some(x), Some(y)) = (getfloat(self.t(1)), getfloat(self.t(2))) else { return Ok(()) };
        self.nodes[j].x = x;
        self.nodes[j].y = y;
        Ok(())
    }

    fn vertexdata(&mut self) -> R {
        // Vertices are not part of the model; invalid data are ignored.
        Ok(())
    }

    fn demanddata(&mut self) -> R {
        let n = self.n();
        if n < 2 {
            return Err(201);
        }
        let y = getfloat(self.t(1)).ok_or_else(|| self.set_error(1, 202))?;
        let j = self.findnode(self.t(0));
        if j == 0 {
            return Err(self.set_error(0, 203));
        }
        if j > self.njuncs {
            return Ok(());
        }
        let mut p = 0i64;
        if n >= 3 {
            p = self.findpattern(self.t(2));
            if p < 0 {
                return Err(self.set_error(2, 205));
            }
        }
        let mut name = self.comment.clone();
        name.truncate(MAXID);
        if !self.nodes[j].demands.is_empty() && self.node_demand_marker[j] != MISSING {
            let d = &mut self.nodes[j].demands[0];
            d.0 = y;
            d.1 = p as u32;
            if !self.comment.is_empty() {
                d.2 = name;
            }
            self.node_demand_marker[j] = MISSING;
        } else {
            self.nodes[j].demands.push((y, p as u32, name));
        }
        Ok(())
    }

    fn controldata(&mut self) -> R {
        let mut n = self.n();
        if n < 6 {
            return Err(201);
        }
        let mut enabled = true;
        if matches(self.t(n - 1), "DISABLED") {
            enabled = false;
            n -= 1;
        }
        let k = self.findlink(self.t(1));
        if k == 0 {
            return Err(self.set_error(1, 204));
        }
        let lt = self.links[k].kind;
        if lt == LinkType::CvPipe {
            return Err(self.set_error(1, 207));
        }
        let mut setting = MISSING;
        let mut status = Status::Active;
        if matches(self.t(2), "OPEN") {
            status = Status::Open;
            if lt == LinkType::Pump {
                setting = 1.0;
            }
        } else if matches(self.t(2), "CLOSED") {
            status = Status::Closed;
            if lt == LinkType::Pump {
                setting = 0.0;
            }
        } else if lt == LinkType::Gpv {
            return Err(self.set_error(1, 207));
        } else {
            setting = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
        }
        if (lt == LinkType::Pump || lt == LinkType::Pipe) && setting != MISSING {
            if setting < 0.0 {
                return Err(self.set_error(2, 211));
            } else if setting == 0.0 {
                status = Status::Closed;
            } else {
                status = Status::Open;
            }
        }
        let mut i = 0;
        let ctltype = if matches(self.t(4), "TIME") {
            ControlType::Timer
        } else if matches(self.t(4), "CLOCKTIME") {
            ControlType::TimeOfDay
        } else {
            if n < 8 {
                return Err(201);
            }
            i = self.findnode(self.t(5));
            if i == 0 {
                return Err(self.set_error(5, 203));
            }
            if matches(self.t(6), "BELOW") {
                ControlType::LowLevel
            } else if matches(self.t(6), "ABOVE") {
                ControlType::HiLevel
            } else {
                return Err(self.set_error(6, 213));
            }
        };
        let mut time = 0.0;
        let mut level = 0.0;
        match ctltype {
            ControlType::Timer | ControlType::TimeOfDay => {
                if n == 6 {
                    time = self.hour_tok(5, None);
                }
                if n >= 7 {
                    time = self.hour_tok(5, Some(6));
                }
                if time < 0.0 {
                    return Err(self.set_error(5, 213));
                }
            }
            _ => level = getfloat(self.t(7)).ok_or_else(|| self.set_error(7, 202))?,
        }
        if self.controls.len() > self.max_controls {
            // Ncontrols++ then check > MaxControls
            return Err(200);
        }
        let mut t = c_long(3600.0 * time + 0.5);
        if ctltype == ControlType::TimeOfDay {
            t %= SECPERDAY;
        }
        self.controls.push(RControl {
            link: k,
            node: i,
            kind: ctltype,
            status,
            setting,
            time: t,
            grade: level,
            enabled,
        });
        Ok(())
    }

    fn sourcedata(&mut self) -> R {
        let n = self.n();
        if n < 2 {
            return Err(201);
        }
        let j = self.findnode(self.t(0));
        if j == 0 {
            return Err(self.set_error(0, 203));
        }
        let mut i = 2;
        let t1 = self.t(1);
        let kind = if matches(t1, "CONCEN") {
            SourceType::Concen
        } else if matches(t1, "MASS") {
            SourceType::Mass
        } else if matches(t1, "SETPOINT") {
            SourceType::Setpoint
        } else if matches(t1, "FLOWPACED") {
            SourceType::FlowPaced
        } else {
            i = 1;
            SourceType::Concen
        };
        let c0 = match getfloat(self.t(i)) {
            Some(v) => v,
            None => return Err(self.set_error(i as isize, if i == 1 { 213 } else { 202 })),
        };
        let mut p = 0i64;
        if n > i + 1 && !self.t(i + 1).is_empty() && self.t(i + 1) != b"*" {
            p = self.findpattern(self.t(i + 1));
            if p < 0 {
                return Err(self.set_error(i as isize + 1, 205));
            }
        }
        self.nodes[j].source = Some(Source { kind, c0, pat: p as u32 });
        Ok(())
    }

    fn emitterdata(&mut self) -> R {
        if self.n() < 2 {
            return Err(201);
        }
        let j = self.findnode(self.t(0));
        if j == 0 {
            return Err(self.set_error(0, 203));
        }
        if j > self.njuncs {
            return Ok(());
        }
        let k = getfloat(self.t(1)).ok_or_else(|| self.set_error(1, 202))?;
        if k < 0.0 {
            return Err(self.set_error(1, 209));
        }
        self.nodes[j].ke = k;
        Ok(())
    }

    fn leakagedata(&mut self) -> R {
        if self.n() < 3 {
            return Err(201);
        }
        let j = self.findlink(self.t(0));
        if j == 0 {
            return Err(self.set_error(0, 203));
        }
        if self.links[j].kind > LinkType::Pipe {
            return Ok(());
        }
        let c1 = getfloat(self.t(1)).ok_or_else(|| self.set_error(1, 202))?;
        if c1 < 0.0 {
            return Err(self.set_error(1, 209));
        }
        let c2 = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
        if c2 < 0.0 {
            // EPANET charges a negative expansion to token 1
            return Err(self.set_error(1, 209));
        }
        self.links[j].leak_area = c1;
        self.links[j].leak_expan = c2;
        Ok(())
    }

    /// Indexes of objects whose numeric IDs lie in `[a, b]` (when both
    /// tokens are positive integers) or whose IDs sort between the tokens.
    fn id_range(ids: &[&[u8]], a: &[u8], b: &[u8]) -> Vec<usize> {
        let (i1, i2) = (atol(a), atol(b));
        let mut out = vec![];
        if i1 > 0 && i2 > 0 {
            for (k, id) in ids.iter().enumerate() {
                let i = atol(id);
                if i >= i1 && i <= i2 {
                    out.push(k);
                }
            }
        } else {
            for (k, id) in ids.iter().enumerate() {
                if a <= *id && b >= *id {
                    out.push(k);
                }
            }
        }
        out
    }

    fn qualdata(&mut self) -> R {
        if self.nnodes == 0 {
            return Err(self.set_error(0, 203));
        }
        let n = self.n();
        if n < 2 {
            return Ok(());
        }
        if n == 2 {
            let j = self.findnode(self.t(0));
            if j == 0 {
                return Err(self.set_error(0, 203));
            }
            let c0 = getfloat(self.t(1)).ok_or_else(|| self.set_error(1, 202))?;
            if c0 < 0.0 {
                return Err(self.set_error(1, 209));
            }
            self.nodes[j].c0 = c0;
        } else {
            let c0 = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
            if c0 < 0.0 {
                return Err(self.set_error(2, 209));
            }
            // EPANET loops over Node[1..Nnodes] by position.
            let ids: Vec<&[u8]> = (1..=self.nnodes).map(|j| self.nodes[j].id.as_slice()).collect();
            let hits = Self::id_range(&ids, self.t(0), self.t(1));
            for h in hits {
                self.nodes[h + 1].c0 = c0;
            }
        }
        Ok(())
    }

    fn reactdata(&mut self) -> R {
        let n = self.n();
        if n < 3 {
            return Ok(());
        }
        let t0 = self.t(0).to_vec();
        // getfloat(Tok[n - 1], &y), or setError(parser, n-1, 202)
        let last = |p: &mut Self| -> Result<f64, i32> {
            getfloat(&p.tok[n - 1]).ok_or_else(|| p.set_error(n as isize - 1, 202))
        };
        if matches(&t0, "ORDER") {
            let y = last(self)?;
            if matches(self.t(1), "BULK") {
                self.qual.bulk_order = y;
            } else if matches(self.t(1), "TANK") {
                self.qual.tank_order = y;
            } else if matches(self.t(1), "WALL") {
                if y == 0.0 {
                    self.qual.wall_order = 0.0;
                } else if y == 1.0 {
                    self.qual.wall_order = 1.0;
                } else {
                    return Err(self.set_error(n as isize - 1, 213));
                }
            } else {
                return Err(self.set_error(1, 213));
            }
            return Ok(());
        }
        if matches(&t0, "ROUG") {
            self.qual.rfactor = last(self)?;
            return Ok(());
        }
        if matches(&t0, "LIMIT") {
            self.qual.climit = last(self)?;
            return Ok(());
        }
        if matches(&t0, "GLOB") {
            let y = last(self)?;
            if matches(self.t(1), "BULK") {
                self.qual.kbulk = y;
            } else if matches(self.t(1), "WALL") {
                self.qual.kwall = y;
            } else {
                return Err(self.set_error(1, 213));
            }
            return Ok(());
        }
        let item = if matches(&t0, "BULK") {
            1
        } else if matches(&t0, "WALL") {
            2
        } else if matches(&t0, "TANK") {
            3
        } else {
            return Err(self.set_error(0, 213));
        };
        let y = last(self)?;
        if item == 3 {
            if n == 3 {
                let j = self.findnode(self.t(1));
                if j <= self.njuncs {
                    return Ok(());
                }
                if let Some(t) = self.tank_of_node(j) {
                    self.tanks[t].kb = y;
                }
            } else {
                // EPANET: for j = Njuncs+1..Nnodes, Tank[j - Njuncs]
                let pos: Vec<usize> = (self.njuncs + 1..=self.nnodes).collect();
                let ids: Vec<&[u8]> = pos.iter().map(|&j| self.nodes[j].id.as_slice()).collect();
                for h in Self::id_range(&ids, self.t(1), self.t(2)) {
                    if let Some(t) = self.tank_of_node(pos[h]) {
                        self.tanks[t].kb = y;
                    }
                }
            }
        } else {
            if self.nlinks == 0 {
                return Ok(());
            }
            let targets: Vec<usize> = if n == 3 {
                let j = self.findlink(self.t(1));
                if j == 0 {
                    return Ok(());
                }
                vec![j]
            } else {
                let ids: Vec<&[u8]> = self.links[1..].iter().map(|l| l.id.as_slice()).collect();
                Self::id_range(&ids, self.t(1), self.t(2)).into_iter().map(|k| k + 1).collect()
            };
            for j in targets {
                if item == 1 {
                    self.links[j].kb = y;
                } else {
                    self.links[j].kw = y;
                }
            }
        }
        Ok(())
    }

    /// EPANET's `Tank[j - Njuncs]` for node position `j`. While reading,
    /// tanks sit at MaxJuncs + t, so this is only the tank of node `j` once
    /// every junction has been read (as in any file where [JUNCTIONS] comes
    /// first). An index outside the tank array (undefined behaviour in C)
    /// gives None.
    fn tank_of_node(&self, j: usize) -> Option<usize> {
        let t = j.checked_sub(self.njuncs)?;
        (t >= 1 && t < self.tanks.len()).then_some(t)
    }

    fn mixingdata(&mut self) -> R {
        if self.nnodes == 0 {
            return Err(self.set_error(0, 203));
        }
        let n = self.n();
        if n < 2 {
            return Ok(());
        }
        let j = self.findnode(self.t(0));
        if j == 0 {
            return Err(self.set_error(0, 203));
        }
        if j <= self.njuncs {
            return Ok(());
        }
        let m = findmatch(self.t(1), &MIX_TXT).ok_or_else(|| self.set_error(1, 213))?;
        let mut v = 1.0;
        if m == MixModel::Mix2.code() as usize && n == 3 {
            v = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
        }
        if v == 0.0 {
            v = 1.0;
        }
        let Some(i) = self.tank_of_node(j) else { return Ok(()) };
        if self.tanks[i].a == 0.0 {
            return Ok(());
        }
        self.tanks[i].mix_model = m as u8;
        self.tanks[i].v1frac = v;
        Ok(())
    }

    fn changestatus(&mut self, j: usize, status: Status, y: f64) {
        let l = &mut self.links[j];
        match l.kind {
            LinkType::Pipe | LinkType::Gpv => {
                if status != Status::Active {
                    l.init_status = status;
                }
            }
            LinkType::Pump => {
                let mut status = status;
                if status == Status::Active {
                    l.kc = y;
                    status = if y == 0.0 { Status::Closed } else { Status::Open };
                } else if status == Status::Open {
                    l.kc = 1.0;
                } else if status == Status::Closed {
                    l.kc = 0.0;
                }
                l.init_status = status;
                l.init_setting = l.kc;
            }
            k if k >= LinkType::Prv => {
                if status == Status::Active {
                    l.kc = y;
                }
                l.init_status = status;
                l.init_setting = l.kc;
            }
            _ => {} // CV pipes
        }
    }

    fn statusdata(&mut self) -> R {
        if self.nlinks == 0 {
            return Err(self.set_error(0, 204));
        }
        let n = self.n() as isize - 1;
        if n < 1 {
            return Err(201);
        }
        let n = n as usize;
        let mut y = 0.0;
        let mut status = Status::Active;
        if matches(self.t(n), "OPEN") {
            status = Status::Open;
        } else if matches(self.t(n), "CLOSED") {
            status = Status::Closed;
        } else {
            y = getfloat(self.t(n)).ok_or_else(|| self.set_error(n as isize, 202))?;
            if y < 0.0 {
                return Err(self.set_error(n as isize, 211));
            }
        }
        if n == 1 {
            let j = self.findlink(self.t(0));
            if j == 0 {
                return Err(self.set_error(0, 204));
            }
            if self.links[j].kind == LinkType::CvPipe {
                return Err(self.set_error(0, 207));
            }
            if self.links[j].kind == LinkType::Gpv && status == Status::Active {
                return Err(self.set_error(0, 207));
            }
            self.changestatus(j, status, y);
        } else {
            let ids: Vec<&[u8]> = self.links[1..].iter().map(|l| l.id.as_slice()).collect();
            let hits = Self::id_range(&ids, self.t(0), self.t(1));
            for h in hits {
                self.changestatus(h + 1, status, y);
            }
        }
        Ok(())
    }

    fn energydata(&mut self) -> R {
        let n = self.n();
        if n < 3 {
            return Err(201);
        }
        let t0 = self.t(0);
        if matches(t0, "DEMAN") {
            let y = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
            if y < 0.0 {
                return Err(self.set_error(2, 213));
            }
            self.hyd.dcost = y;
            return Ok(());
        }
        let j = if matches(t0, "GLOB") {
            0
        } else if matches(t0, "PUMP") {
            if n < 4 {
                return Err(201);
            }
            let k = self.findlink(self.t(1));
            if k == 0 || self.links[k].kind != LinkType::Pump {
                return Err(self.set_error(1, 216));
            }
            self.findpump(k)
        } else {
            return Err(self.set_error(0, 213));
        };
        let last = n as isize - 1;
        let key = self.t(n - 2);
        if matches(key, "PRICE") {
            let y = getfloat(self.t(n - 1)).ok_or_else(|| self.set_error(last, 202))?;
            if y < 0.0 {
                return Err(self.set_error(last, 217));
            }
            if j == 0 {
                self.hyd.ecost = y;
            } else {
                self.pumps[j].ecost = y;
            }
            Ok(())
        } else if matches(key, "PATT") {
            let p = self.findpattern(self.t(n - 1));
            if p < 0 {
                return Err(self.set_error(last, 205));
            }
            if j == 0 {
                self.hyd.epat = p as u32;
            } else {
                self.pumps[j].epat = p as u32;
            }
            Ok(())
        } else if matches(key, "EFFI") {
            if j == 0 {
                let y = getfloat(self.t(n - 1)).ok_or_else(|| self.set_error(last, 202))?;
                if y <= 0.0 {
                    return Err(self.set_error(last, 217));
                }
                self.hyd.epump = y;
            } else {
                let c = self.findcurve(self.t(n - 1));
                if c == 0 {
                    return Err(self.set_error(last, 206));
                }
                self.pumps[j].ecurve = c;
                self.curves[c].kind = CurveType::Efficiency;
            }
            Ok(())
        } else {
            Err(201)
        }
    }

    /// `reportdata` (input3.c).
    fn reportdata(&mut self) -> R {
        let n = self.n() as isize - 1;
        if n < 1 {
            return Err(201);
        }
        let n = n as usize;
        let t0 = self.t(0).to_vec();
        let t0 = t0.as_slice();
        if matches(t0, "PAGE") {
            let y = getfloat(self.t(n)).ok_or_else(|| self.set_error(n as isize, 202))?;
            if !(0.0..=255.0).contains(&y) {
                return Err(self.set_error(n as isize, 213));
            }
            self.report.page_size = y as i32;
            return Ok(());
        }
        let tn = self.t(n).to_vec();
        let tn = tn.as_slice();
        if matches(t0, "STATUS") {
            // three independent tests, as in input3.c
            if matches(tn, "NO") {
                self.report_status = 0;
            }
            if matches(tn, "YES") {
                self.report_status = 1;
            }
            if matches(tn, "FULL") {
                self.report_status = 2;
            }
            return Ok(());
        }
        for (key, flag) in [("SUMM", 0), ("MESS", 1), ("ENER", 2)] {
            if matches(t0, key) {
                let r = &mut self.report;
                let f = match flag {
                    0 => &mut r.summary,
                    1 => &mut r.messages,
                    _ => &mut r.energy,
                };
                if matches(tn, "NO") {
                    *f = false;
                }
                if matches(tn, "YES") {
                    *f = true;
                }
                return Ok(());
            }
        }
        if matches(t0, "NODE") {
            if matches(tn, "NONE") {
                self.report.nodeflag = 0;
            } else if matches(tn, "ALL") {
                self.report.nodeflag = 1;
            } else {
                if self.nnodes == 0 {
                    return Err(self.set_error(1, 203));
                }
                for i in 1..=n {
                    let j = self.findnode(self.t(i));
                    if j == 0 {
                        return Err(self.set_error(i as isize, 203));
                    }
                    self.report_nodes.push(j);
                }
                self.report.nodeflag = 2;
            }
            return Ok(());
        }
        if matches(t0, "LINK") {
            if matches(tn, "NONE") {
                self.report.linkflag = 0;
            } else if matches(tn, "ALL") {
                self.report.linkflag = 1;
            } else {
                if self.nlinks == 0 {
                    return Err(self.set_error(1, 204));
                }
                for i in 1..=n {
                    let j = self.findlink(self.t(i));
                    if j == 0 {
                        return Err(self.set_error(i as isize, 204));
                    }
                    self.report_links.push(j);
                }
                self.report.linkflag = 2;
            }
            return Ok(());
        }
        let field = if strcomp(t0, "Headloss") { Some(9) } else { findmatch(t0, &FLDNAME) };
        if let Some(i) = field {
            if i > 14 {
                return Err(self.set_error(0, 213));
            }
            if self.n() == 1 || matches(self.t(1), "YES") {
                self.report.fields[i].enabled = true;
                return Ok(());
            }
            if matches(self.t(1), "NO") {
                self.report.fields[i].enabled = false;
                return Ok(());
            }
            if self.n() < 3 {
                return Err(201);
            }
            let t1 = self.t(1);
            let j = if matches(t1, "BELOW") {
                0
            } else if matches(t1, "ABOVE") {
                1
            } else if matches(t1, "PREC") {
                2
            } else {
                return Err(self.set_error(1, 213));
            };
            let y = getfloat(self.t(2)).ok_or_else(|| self.set_error(2, 202))?;
            let f = &mut self.report.fields[i];
            match j {
                2 => {
                    let y = if y >= 0.0 { y } else { 0.0 }; // MAX(y, 0.0)
                    let y = if y <= 6.0 { y } else { 6.0 }; // MIN(y, 6.0)
                    f.enabled = true;
                    f.precision = (y + 0.5) as i32; // ROUND(y), y >= 0 here
                }
                0 => f.lim_low = y,
                _ => f.lim_hi = y,
            }
            return Ok(());
        }
        if matches(t0, "FILE") {
            // strncpy(Rpt2Fname, Tok[1], MAXFNAME)
            let t1 = self.t(1);
            self.report.rpt2_fname = String::from_utf8_lossy(&t1[..t1.len().min(259)]).into_owned();
            return Ok(());
        }
        Err(201)
    }

    fn timedata(&mut self) -> R {
        let n = self.n() as isize - 1;
        if n < 1 {
            return Err(201);
        }
        let n = n as usize;
        let t0 = self.t(0).to_vec();
        if matches(&t0, "STAT") {
            let tn = self.t(n);
            // input3.c's w_NONE, w_NO, w_AVG, w_MIN, w_MAX, w_RANGE
            let flag = [("NONE", 0), ("NO", 0), ("AVERAGE", 1), ("MINIMUM", 2), ("MAXIMUM", 3), ("RANGE", 4)]
                .iter()
                .find(|(k, _)| matches(tn, k))
                .map(|&(_, f)| f);
            return match flag {
                Some(f) => {
                    self.report.tstatflag = f;
                    Ok(())
                }
                None => Err(self.set_error(n as isize, 213)),
            };
        }
        let y = match getfloat(self.t(n)) {
            Some(y) => y,
            None => {
                let y = self.hour_tok(n, None);
                if y < 0.0 {
                    let y = self.hour_tok(n - 1, Some(n));
                    if y < 0.0 {
                        return Err(self.set_error(n as isize - 1, 213));
                    }
                    y
                } else {
                    y
                }
            }
        };
        // LONG_MAX on the reference platform is i64::MAX.
        if !(y >= 0.0 && y < i64::MAX as f64 / 7200.0) {
            return Err(self.set_error(n as isize, 213));
        }
        let t = c_long(3600.0 * y + 0.5);
        let tm = &mut self.times;
        if matches(&t0, "DURA") {
            tm.dur = t;
        } else if matches(&t0, "HYDR") {
            tm.hstep = t;
        } else if matches(&t0, "QUAL") {
            tm.qstep = t;
        } else if matches(&t0, "RULE") {
            tm.rulestep = t;
        } else if matches(&t0, "MINI") {
            return Ok(());
        } else if matches(&t0, "PATT") {
            if matches(&self.tok[1], "TIME") {
                self.times.pstep = t;
            } else if matches(&self.tok[1], "STAR") {
                self.times.pstart = t;
            } else {
                return Err(self.set_error(1, 213));
            }
        } else if matches(&t0, "REPO") {
            if matches(&self.tok[1], "TIME") {
                self.times.rstep = t;
            } else if matches(&self.tok[1], "STAR") {
                self.times.rstart = t;
            } else {
                return Err(self.set_error(1, 213));
            }
        } else if matches(&t0, "STAR") {
            tm.tstart = t % SECPERDAY;
        } else {
            return Err(self.set_error(0, 213));
        }
        Ok(())
    }

    fn getunitsoption(&mut self, u: &[u8]) -> bool {
        let f = if matches(u, "CFS") {
            FlowUnits::Cfs
        } else if matches(u, "GPM") {
            FlowUnits::Gpm
        } else if matches(u, "AFD") {
            FlowUnits::Afd
        } else if matches(u, "MGD") {
            FlowUnits::Mgd
        } else if matches(u, "IMGD") {
            FlowUnits::Imgd
        } else if matches(u, "LPS") {
            FlowUnits::Lps
        } else if matches(u, "LPM") {
            FlowUnits::Lpm
        } else if matches(u, "CMH") {
            FlowUnits::Cmh
        } else if matches(u, "CMD") {
            FlowUnits::Cmd
        } else if matches(u, "MLD") {
            FlowUnits::Mld
        } else if matches(u, "CMS") {
            FlowUnits::Cms
        } else if matches(u, "SI") {
            FlowUnits::Lps
        } else {
            return false;
        };
        self.flowflag = f;
        self.unitsflag = if f >= FlowUnits::Lps { UnitSystem::Si } else { UnitSystem::Us };
        true
    }

    fn optiondata(&mut self) -> R {
        let n = self.n() as isize - 1;
        match self.optionchoice(n)? {
            true => Ok(()),
            false => self.optionvalue(n),
        }
    }

    /// `optionchoice`: Ok(true) if handled, Ok(false) to try `optionvalue`.
    fn optionchoice(&mut self, n: isize) -> Result<bool, i32> {
        if n < 0 {
            return Err(201);
        }
        let t0 = self.t(0).to_vec();
        if matches(&t0, "UNIT") {
            if n < 1 {
                return Ok(true);
            }
            let u = self.t(1).to_vec();
            if !self.getunitsoption(&u) {
                return Err(self.set_error(1, 213));
            }
        } else if matches(&t0, "PRESSURE") {
            if n < 1 {
                return Ok(true);
            }
            let t1 = self.t(1);
            self.pressflag = if matches(t1, "EXP") {
                return Ok(false);
            } else if matches(t1, "PSI") {
                PressureUnits::Psi
            } else if matches(t1, "KPA") {
                PressureUnits::Kpa
            } else if matches(t1, "METERS") {
                PressureUnits::Meters
            } else if matches(t1, "BAR") {
                PressureUnits::Bar
            } else if matches(t1, "FEET") {
                PressureUnits::Feet
            } else {
                return Err(self.set_error(1, 213));
            };
        } else if matches(&t0, "HEADL") {
            if n < 1 {
                return Ok(true);
            }
            let t1 = self.t(1);
            self.hyd.formflag = if matches(t1, "H-W") {
                HeadLoss::HazenWilliams
            } else if matches(t1, "D-W") {
                HeadLoss::DarcyWeisbach
            } else if matches(t1, "C-M") {
                HeadLoss::ChezyManning
            } else {
                return Err(self.set_error(1, 213));
            };
        } else if matches(&t0, "HYDR") {
            if n < 2 {
                return Ok(true);
            }
            if !(matches(self.t(1), "USE") || matches(self.t(1), "SAVE")) {
                return Err(self.set_error(1, 213));
            }
            // A hydraulics file is not part of the model.
        } else if matches(&t0, "QUAL") {
            if n < 1 {
                return Ok(true);
            }
            let t1 = self.t(1).to_vec();
            let q = &mut self.qual;
            if matches(&t1, "NONE") {
                q.qualflag = QualityType::None;
            } else if matches(&t1, "CHEM") {
                q.qualflag = QualityType::Chem;
            } else if matches(&t1, "AGE") {
                q.qualflag = QualityType::Age;
            } else if matches(&t1, "TRACE") {
                q.qualflag = QualityType::Trace;
            } else {
                q.qualflag = QualityType::Chem;
                q.chem_name = trunc_id(&t1);
                if n >= 2 {
                    q.chem_units = trunc_id(&self.tok[2]);
                }
            }
            if self.qual.qualflag == QualityType::Trace {
                if n < 2 {
                    return Err(201);
                }
                let tn = self.findnode(self.t(2));
                if tn == 0 {
                    return Err(self.set_error(2, 212));
                }
                self.qual.trace_node = Some(tn as u32); // 1-based here
                self.qual.chem_name = "% from".into();
                self.qual.chem_units = trunc_id(&self.tok[2]);
            }
            if self.qual.qualflag == QualityType::Age {
                self.qual.chem_name = "AGE".into();
                self.qual.chem_units = "hrs".into();
            }
        } else if matches(&t0, "MAP") || matches(&t0, "VERI") {
            // not part of the model
        } else if matches(&t0, "UNBA") {
            if n < 1 {
                return Ok(true);
            }
            if matches(self.t(1), "STOP") {
                self.hyd.extra_iter = -1;
            } else if matches(self.t(1), "CONT") {
                self.hyd.extra_iter = if n >= 2 { atoi(self.t(2)) } else { 0 };
            } else {
                return Err(self.set_error(1, 213));
            }
        } else if matches(&t0, "PATT") {
            if n < 1 {
                return Ok(true);
            }
            let mut id = self.t(1).to_vec();
            id.truncate(MAXID);
            self.def_pat_id = id;
        } else if matches(&t0, "DEMAND") {
            if n < 2 {
                return Ok(true);
            }
            if !matches(self.t(1), "MODEL") {
                return Ok(false);
            }
            let c = findmatch(self.t(2), &DEMAND_MODEL_TXT).ok_or_else(|| self.set_error(2, 213))?;
            self.hyd.demand_model = if c == 0 { DemandModel::Dda } else { DemandModel::Pda };
        } else if matches(&t0, "BACK") {
            if n < 2 {
                return Ok(true);
            }
            if !matches(self.t(1), "ALLOW") {
                return Ok(false);
            }
            let c = findmatch(self.t(2), &BACKFLOW_TXT).ok_or_else(|| self.set_error(2, 213))?;
            self.hyd.emit_back_flag = c as i32;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn optionvalue(&mut self, n: isize) -> R {
        let t0 = self.t(0).to_vec();
        if matches(&t0, "SEGM") {
            return Ok(());
        }
        let nvalue: usize =
            if ["SPEC", "EMIT", "DEMAND", "MINI", "REQ", "PRESSURE", "PREC"].iter().any(|k| matches(&t0, k)) {
                2
            } else {
                1
            };
        if n < nvalue as isize {
            return Ok(());
        }
        let nv = nvalue as isize;
        let y = getfloat(self.t(nvalue)).ok_or_else(|| self.set_error(nv, 202))?;
        if y < 0.0 {
            return Err(self.set_error(nv, 213));
        }
        // setError(parser, nvalue, code), without borrowing all of self
        let err_tok = &mut self.err_tok;
        let mut fail = |code: i32| -> R {
            *err_tok = nv;
            Err(code)
        };
        let h = &mut self.hyd;
        if matches(&t0, "TOLER") {
            self.qual.ctol = y;
            return Ok(());
        }
        if matches(&t0, "DIFF") {
            self.qual.diffus = y;
            return Ok(());
        } else if matches(&t0, "CHECKFREQ") {
            h.check_freq = c_int(y);
            return Ok(());
        } else if matches(&t0, "MAXCHECK") {
            h.max_check = c_int(y);
            return Ok(());
        }
        if matches(&t0, "DAMPLIMIT") {
            h.damp_limit = y;
            return Ok(());
        } else if matches(&t0, "FLOWCHANGE") {
            h.flow_change_limit = y;
            return Ok(());
        } else if matches(&t0, "HEADERROR") {
            h.head_error_limit = y;
            return Ok(());
        } else if matches(&t0, "MINI") {
            if h.preq == 0.1 {
                h.preq = y + 0.1;
            } else if h.preq - y < 0.1 {
                return fail(208);
            }
            h.pmin = y;
            return Ok(());
        } else if matches(&t0, "REQ") {
            if y - h.pmin < 0.1 {
                return fail(208);
            }
            h.preq = y;
            return Ok(());
        } else if matches(&t0, "PRESSURE") {
            if y <= 0.0 {
                return fail(213);
            }
            h.pexp = y;
            return Ok(());
        }
        if y <= 0.0 {
            return fail(213);
        }
        if (matches(&t0, "TRIAL") || matches(&t0, "CHECKFREQ") || matches(&t0, "MAXCHECK")) && y > i32::MAX as f64 {
            // C: !(y <= INT_MAX); the same here, as getfloat never returns NaN
            return fail(213);
        }
        if matches(&t0, "VISC") {
            h.viscos = y;
        } else if matches(&t0, "SPEC") {
            h.spgrav = y;
        } else if matches(&t0, "TRIAL") {
            if y < 1.0 {
                return fail(213);
            }
            h.max_iter = c_int(y);
        } else if matches(&t0, "ACCU") {
            // C: MIN(MAX(y, 1e-5), 1e-1); y is finite, so clamp is identical
            let y = y.clamp(1.0e-5, 1.0e-1);
            h.hacc = y;
        } else if matches(&t0, "HTOL") {
            h.htol = y;
        } else if matches(&t0, "QTOL") {
            h.qtol = y;
        } else if matches(&t0, "RQTOL") {
            if y >= 1.0 {
                return Err(213); // a plain return in input3.c: no token
            }
            h.rqtol = y;
        } else if matches(&t0, "EMIT") {
            h.qexp = 1.0 / y;
        } else if matches(&t0, "DEMAND") {
            h.dmult = y;
        } else {
            return Err(201);
        }
        Ok(())
    }

    fn tagdata(&mut self) -> R {
        if self.n() < 3 {
            return Err(201);
        }
        let mut tag = self.t(2).to_vec();
        tag.truncate(MAXMSG);
        if matches(self.t(0), "NODE") {
            let j = self.findnode(self.t(1));
            if j == 0 {
                return Err(self.set_error(0, 203));
            }
            self.nodes[j].tag = tag;
        } else if matches(self.t(0), "LINK") {
            let j = self.findlink(self.t(1));
            if j == 0 {
                return Err(self.set_error(0, 203));
            }
            self.links[j].tag = tag;
        }
        Ok(())
    }

    // ------------------------------------------------------------ rules
    fn ruledata(&mut self) -> R {
        let key = findmatch(self.t(0), &RULEWORD);
        if self.rule_state == R_ERROR && key != Some(R_RULE) {
            return Ok(());
        }
        let r = match key {
            None => Err(201),
            Some(R_RULE) => {
                // newrule: label is Tok[1] truncated to MAXID
                let label = if self.n() > 1 { trunc_id(self.t(1)) } else { String::new() };
                let raw = if self.n() > 1 { self.t(1) } else { b"" };
                self.rule_labels.push(raw[..raw.len().min(MAXID)].to_vec());
                self.rule_errcode = 0;
                self.rules.push(Rule {
                    label,
                    priority: 0.0,
                    enabled: true,
                    premises: vec![],
                    then_actions: vec![],
                    else_actions: vec![],
                });
                self.rule_state = R_RULE;
                if self.n() != 2 { Err(201) } else { Ok(()) }
            }
            Some(R_IF) => {
                if self.rule_state != R_RULE {
                    Err(221)
                } else {
                    self.rule_state = R_IF;
                    self.newpremise(R_AND)
                }
            }
            Some(R_AND) => {
                if self.rule_state == R_IF {
                    self.newpremise(R_AND)
                } else if self.rule_state == R_THEN || self.rule_state == R_ELSE {
                    self.newaction()
                } else {
                    Err(221)
                }
            }
            Some(R_OR) => {
                if self.rule_state == R_IF {
                    self.newpremise(R_OR)
                } else {
                    Err(221)
                }
            }
            Some(R_THEN) => {
                if self.rule_state != R_IF {
                    Err(221)
                } else {
                    self.rule_state = R_THEN;
                    self.newaction()
                }
            }
            Some(R_ELSE) => {
                if self.rule_state != R_THEN {
                    Err(221)
                } else {
                    self.rule_state = R_ELSE;
                    self.newaction()
                }
            }
            Some(R_PRIORITY) => {
                if self.rule_state != R_THEN && self.rule_state != R_ELSE {
                    Err(221)
                } else {
                    self.rule_state = R_PRIORITY;
                    self.newpriority()
                }
            }
            Some(R_DISABLED) => {
                if self.rule_state != R_THEN && self.rule_state != R_ELSE && self.rule_state != R_PRIORITY {
                    Err(221)
                } else {
                    if let Some(r) = self.rules.last_mut() {
                        r.enabled = false;
                    }
                    Ok(())
                }
            }
            Some(_) => Err(201),
        };
        if let Err(e) = r {
            self.rule_state = R_ERROR;
            self.rule_errcode = e;
            return Err(200);
        }
        Ok(())
    }

    /// `ruleerrmsg` (rules.c): the rule's error message and the clause.
    fn ruleerrmsg(&mut self) {
        let msg: &str = match self.rule_errcode {
            201 => "Input Error 201: syntax error in following line of ",
            202 => "Input Error 202: illegal numeric value in following line of ",
            203 => "Input Error 203: undefined node in following line of ",
            204 => "Input Error 204: undefined link in following line of ",
            207 => "Input Error 207: attempt to control a CV in following line of ",
            221 => "Input Error 221: mis-placed clause in following line of ",
            _ => return,
        };
        let mut line = msg.as_bytes().to_vec();
        match self.rule_labels.last() {
            Some(label) => {
                line.extend_from_slice(b"Rule ");
                line.extend_from_slice(label);
            }
            None => line.extend_from_slice(b"[RULES] section"),
        }
        line.push(b':');
        self.report_lines.push(line);
        // The clause: the line's tokens joined by single blanks.
        let clause = self.tok.join(&b' ');
        self.report_lines.push(clause);
    }

    fn newpremise(&mut self, logop: usize) -> R {
        let nt = self.n();
        if nt != 5 && nt != 6 {
            return Err(201);
        }
        let mut i = findmatch(self.t(1), &OBJECT);
        let j: usize;
        let v: usize;
        if i == Some(O_SYSTEM) {
            j = 0;
            v = findmatch(self.t(2), &VARWORD).ok_or(201)?;
            if v != V_DEMAND && v != V_TIME && v != V_CLOCKTIME {
                return Err(201);
            }
        } else {
            v = findmatch(self.t(3), &VARWORD).ok_or(201)?;
            let k = match i {
                Some(O_NODE) | Some(O_JUNC) | Some(O_RESERV) | Some(O_TANK) => O_NODE,
                Some(O_LINK) | Some(O_PIPE) | Some(O_PUMP) | Some(O_VALVE) => O_LINK,
                _ => return Err(201),
            };
            i = Some(k);
            if k == O_NODE {
                j = self.findnode(self.t(2));
                if j == 0 {
                    return Err(203);
                }
                match v {
                    V_DEMAND | V_HEAD | V_GRADE | V_LEVEL | V_PRESSURE => {}
                    V_FILLTIME | V_DRAINTIME => {
                        if j <= self.njuncs {
                            return Err(201);
                        }
                    }
                    _ => return Err(201),
                }
            } else {
                j = self.findlink(self.t(2));
                if j == 0 {
                    return Err(204);
                }
                match v {
                    V_FLOW | V_STATUS | V_SETTING => {}
                    _ => return Err(201),
                }
            }
        }
        let i = i.unwrap();
        let m = if i == O_SYSTEM { 3 } else { 4 };
        let k = findmatch(self.t(m), &OPERATOR).ok_or(201)?;
        let r = match k {
            6 => 0, // IS -> EQ
            7 => 1, // NOT -> NE
            8 => 4, // BELOW -> LT
            9 => 5, // ABOVE -> GT
            k => k,
        };
        let mut s = 0usize;
        let mut x = MISSING;
        if v == V_TIME || v == V_CLOCKTIME {
            x = if nt == 6 { self.hour_tok(4, Some(5)) * 3600.0 } else { self.hour_tok(4, None) * 3600.0 };
            if x < 0.0 {
                return Err(202);
            }
            x = (x + 0.5).floor();
        } else {
            match findmatch(self.t(nt - 1), &VALUE) {
                Some(k) if k > 0 => s = k,
                _ => {
                    x = getfloat(self.t(nt - 1)).ok_or(202)?;
                    if v == V_FILLTIME || v == V_DRAINTIME {
                        x *= 3600.0;
                    }
                }
            }
        }
        if s > 0 && i != O_LINK {
            return Err(202);
        }
        let p = Premise {
            logop: logop as i32,
            object: i as i32,
            index: j as i32,
            variable: v as i32,
            relop: r as i32,
            status: s as i32,
            value: x,
        };
        self.rules.last_mut().ok_or(201)?.premises.push(p);
        Ok(())
    }

    fn newaction(&mut self) -> R {
        if self.n() != 6 {
            return Err(201);
        }
        let j = self.findlink(self.t(2));
        if j == 0 {
            return Err(204);
        }
        let lt = self.links[j].kind;
        if lt == LinkType::CvPipe {
            return Err(207);
        }
        let mut s: i32 = -1;
        let mut x = MISSING;
        match findmatch(self.t(5), &VALUE) {
            Some(k) if k > 0 => s = k as i32,
            _ => {
                x = getfloat(self.t(5)).ok_or(202)?;
                if x < 0.0 {
                    return Err(202);
                }
            }
        }
        if x != MISSING && lt == LinkType::Gpv {
            return Err(202);
        }
        if x != MISSING && lt == LinkType::Pipe {
            s = if x == 0.0 { 2 } else { 1 }; // IS_CLOSED / IS_OPEN
            x = MISSING;
        }
        let a = Action { link: j as i32, status: s, setting: x };
        let rule = self.rules.last_mut().ok_or(201)?;
        if self.rule_state == R_THEN {
            rule.then_actions.push(a);
        } else {
            rule.else_actions.push(a);
        }
        Ok(())
    }

    fn newpriority(&mut self) -> R {
        if self.n() < 2 {
            return Err(201);
        }
        let x = getfloat(self.t(1)).ok_or(202)?;
        self.rules.last_mut().ok_or(201)?.priority = x;
        Ok(())
    }
}

/// `strncpy(dst, src, MAXID)` into a `MAXID + 1` buffer, as a String.
pub(crate) fn trunc_id(s: &[u8]) -> String {
    let s = &s[..s.len().min(MAXID)];
    String::from_utf8_lossy(s).into_owned()
}

/// A failed read: EPANET's error code, the counts `EN_open` leaves behind,
/// and the lines `readdata` wrote to the report file.
/// Code, sizes, report lines, `Messageflag` as read.
pub(crate) type ReadError = (i32, NetworkSizes, Vec<Vec<u8>>, bool);

/// Run both passes. Returns the parser state, or EPANET's error code with
/// the counts `EN_open` leaves behind: zero after a `netsize` failure
/// (`initpointers`), what `readdata` added after input errors.
pub(crate) fn read(input: &[u8]) -> Result<Parser, ReadError> {
    let lines = lines(input);
    let mut p = Parser::new();
    p.netsize(&lines).map_err(|c| (c, NetworkSizes::default(), vec![], true))?;
    let errsum = p.readdata(&lines);
    if errsum > 0 {
        let sizes = p.sizes();
        return Err((200, sizes, std::mem::take(&mut p.report_lines), p.report.messages));
    }
    Ok(p)
}

impl Parser {
    /// `Nnodes`, `Nlinks`, `Njuncs`, `Ntanks`, `Npumps` as they stand.
    pub(crate) fn sizes(&self) -> NetworkSizes {
        NetworkSizes {
            nodes: self.nnodes,
            links: self.nlinks,
            junctions: self.njuncs,
            tanks: self.ntanks,
            pumps: self.pumps.len() - 1,
        }
    }
}
