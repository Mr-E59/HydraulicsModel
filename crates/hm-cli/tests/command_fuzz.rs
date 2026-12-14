//! M11: random command scripts on random networks, hm against EPANET.
//!
//! Each seeded random network (junctions, loops, a reservoir with a head
//! pattern, a tank, a pump, valves of random types, emitters, patterns,
//! curves, a control; random units and head-loss formula) gets random
//! command scripts: every command kind, valid and invalid elements and
//! values, at random times. hm runs the script (`*` lines, resolved at the
//! first step boundary at or after their time) and writes the resolved
//! script; `epanet-oracle --commands` applies the same lines through
//! `EN_set*`. The run hash, step count, last code and every command's code
//! must be equal.
//!
//! `HM_CMD_FUZZ_N` sets the number of networks (default 25, three scripts
//! each) and `HM_CMD_FUZZ_SEED` the seed. Needs `tools/setup.sh`.

use hm_cli::dump::{DumpOptions, write_dump};
use hm_cli::engine;
use hm_core::Mode;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// xorshift64*.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn f(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }
    fn chance(&mut self, p: f64) -> bool {
        self.f(0.0, 1.0) < p
    }
}

/// A random network and what the script generator needs to know about it.
struct Net {
    inp: String,
    junctions: Vec<String>,
    pipes: Vec<String>,
    /// (id, type)
    valves: Vec<(String, &'static str)>,
    patterns: Vec<(String, usize)>,
    /// (id, points)
    curves: Vec<(String, Vec<(f64, f64)>)>,
    dw: bool,
    dur: i64,
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn network(rng: &mut Rng) -> Net {
    let n = 4 + rng.below(8);
    let dw = rng.chance(0.4);
    let units = ["GPM", "LPS", "CMH", "MGD"][rng.below(4)];
    let mut s = String::from("[TITLE]\nrandom network for command fuzzing\n\n[JUNCTIONS]\n");
    let mut junctions = vec![];
    for i in 1..=n {
        let pat = ["", "PD1", "PD2"][rng.below(3)];
        writeln!(s, "J{i} {} {} {pat}", r2(rng.f(0.0, 30.0)), r2(rng.f(0.0, 40.0))).unwrap();
        junctions.push(format!("J{i}"));
    }
    // a valve's downstream junctions
    let nv = rng.below(4);
    for v in 1..=nv {
        writeln!(s, "K{v} {} {}", r2(rng.f(0.0, 20.0)), r2(rng.f(0.0, 20.0))).unwrap();
        junctions.push(format!("K{v}"));
    }
    s += "\n[RESERVOIRS]\nR1 120 PR\n\n[TANKS]\nT1 70 10 2 20 40 0\n\n[PIPES]\n";
    let rough = |rng: &mut Rng| if dw { r2(rng.f(0.05, 2.0)) } else { r2(rng.f(80.0, 140.0)) };
    let mut pipes = vec![];
    let mut add = |s: &mut String, rng: &mut Rng, a: &str, b: &str| {
        let id = format!("P{}", pipes.len() + 1);
        let len = r2(rng.f(100.0, 2000.0));
        let d = [6.0, 8.0, 10.0, 12.0, 16.0][rng.below(5)];
        writeln!(s, "{id} {a} {b} {len} {d} {} {}", rough(rng), r2(rng.f(0.0, 2.0))).unwrap();
        pipes.push(id);
    };
    for i in 2..=n {
        let j = 1 + rng.below(i - 1);
        add(&mut s, rng, &format!("J{j}"), &format!("J{i}"));
    }
    for _ in 0..rng.below(4) {
        let (a, b) = (1 + rng.below(n), 1 + rng.below(n));
        if a != b {
            add(&mut s, rng, &format!("J{a}"), &format!("J{b}"));
        }
    }
    let j = format!("J{}", 1 + rng.below(n));
    add(&mut s, rng, &j, "T1");
    let j = format!("J{}", 1 + rng.below(n));
    add(&mut s, rng, "R1", &j);
    for v in 1..=nv {
        let j = format!("J{}", 1 + rng.below(n));
        add(&mut s, rng, &format!("K{v}"), &j);
    }
    let single = rng.chance(0.3);
    writeln!(s, "\n[PUMPS]\nPU1 R1 J1 HEAD {} PATTERN PS", if single { "C1" } else { "C3" }).unwrap();
    let types = ["PRV", "PSV", "FCV", "TCV", "PBV", "GPV"];
    let mut valves = vec![];
    s += "\n[VALVES]\n";
    for v in 1..=nv {
        let t = types[rng.below(types.len())];
        let setting = match t {
            "PRV" | "PSV" | "PBV" => format!("{}", r2(rng.f(5.0, 40.0))),
            "FCV" => format!("{}", r2(rng.f(5.0, 100.0))),
            "TCV" => format!("{}", r2(rng.f(1.0, 20.0))),
            _ => "GC".to_string(),
        };
        writeln!(s, "V{v} J{} K{v} 8 {t} {setting} 0", 1 + rng.below(n)).unwrap();
        valves.push((format!("V{v}"), t));
    }
    s += "\n[EMITTERS]\n";
    for j in 1..=n {
        if rng.chance(0.2) {
            writeln!(s, "J{j} {}", r2(rng.f(0.1, 2.0))).unwrap();
        }
    }
    let mut patterns = vec![];
    s += "\n[PATTERNS]\n";
    for (id, lo, hi) in [("PD1", 0.3, 1.8), ("PD2", 0.5, 1.5), ("PR", 0.95, 1.05), ("PS", 0.8, 1.2)] {
        let len = 2 + rng.below(10);
        let f: Vec<String> = (0..len).map(|_| format!("{}", r2(rng.f(lo, hi)))).collect();
        writeln!(s, "{id} {}", f.join(" ")).unwrap();
        patterns.push((id.to_string(), len));
    }
    let curves = vec![
        ("C1".to_string(), vec![(600.0, 150.0)]),
        ("C3".to_string(), vec![(0.0, 180.0), (500.0, 150.0), (1000.0, 80.0)]),
        ("GC".to_string(), vec![(0.0, 0.0), (100.0, 5.0), (400.0, 30.0)]),
    ];
    s += "\n[CURVES]\n";
    for (id, pts) in &curves {
        for (x, y) in pts {
            writeln!(s, "{id} {x} {y}").unwrap();
        }
    }
    let dur = 3600 * (6 + rng.below(18)) as i64;
    writeln!(
        s,
        "\n[CONTROLS]\nLINK {} CLOSED AT TIME {}\n\n[TIMES]\nDuration {}\nHydraulic Timestep 1:00\nPattern Timestep 2:00\n\n[OPTIONS]\nUnits {units}\nHeadloss {}\n\n[END]",
        pipes[0],
        1 + rng.below(5),
        dur / 3600,
        if dw { "D-W" } else { "H-W" }
    )
    .unwrap();
    Net { inp: s, junctions, pipes, valves, patterns, curves, dw, dur }
}

/// A random script of `*` lines.
fn script(rng: &mut Rng, net: &Net) -> String {
    let mut out = String::new();
    let mut t = 0i64;
    let n = 1 + rng.below(10);
    let links: Vec<String> =
        net.pipes.iter().cloned().chain(net.valves.iter().map(|v| v.0.clone())).chain(["PU1".into()]).collect();
    let nodes: Vec<String> = net.junctions.iter().cloned().chain(["R1".into(), "T1".into()]).collect();
    for _ in 0..n {
        t += 900 * rng.below(8) as i64;
        if t > net.dur {
            break;
        }
        let pick = |rng: &mut Rng, v: &[String]| {
            if rng.chance(0.05) { "NOSUCH".to_string() } else { v[rng.below(v.len())].clone() }
        };
        let line = match rng.below(8) {
            0 => {
                let st = [0.0, 1.0, 1.0, 0.0, 0.5, 2.0, -1.0][rng.below(7)];
                format!("link_status {} {st}", pick(rng, &links))
            }
            1 => {
                let l = pick(rng, &links);
                let v = if l == "PU1" {
                    r2(rng.f(-0.2, 1.4))
                } else if l.starts_with('P') {
                    if net.dw { r2(rng.f(-0.1, 2.0)) } else { r2(rng.f(-10.0, 150.0)) }
                } else {
                    match net.valves.iter().find(|v| v.0 == l).map(|v| v.1) {
                        Some("FCV") => r2(rng.f(0.0, 120.0)),
                        Some("TCV") => r2(rng.f(0.0, 30.0)),
                        _ => r2(rng.f(0.0, 60.0)),
                    }
                };
                format!("link_setting {l} {v}")
            }
            2 => {
                format!("base_demand {} {} {}", pick(rng, &nodes), [1, 1, 1, 2, 0][rng.below(5)], r2(rng.f(0.0, 80.0)))
            }
            3 => {
                let p = ["*", "PD1", "PD2", "PR", "NOPAT"][rng.below(5)];
                format!("demand_pattern {} {p}", pick(rng, &nodes))
            }
            4 => {
                let node = if rng.chance(0.8) { ["T1", "R1"][rng.below(2)].to_string() } else { pick(rng, &nodes) };
                let v = if node == "R1" { r2(rng.f(100.0, 130.0)) } else { r2(rng.f(0.0, 24.0)) };
                format!("tank_level {node} {v}")
            }
            5 => format!("emitter {} {}", pick(rng, &nodes), [0.0, 0.5, 1.2, -1.0, 0.05][rng.below(5)]),
            6 => {
                let (id, len) = &net.patterns[rng.below(net.patterns.len())];
                format!("pattern_value {id} {} {}", 1 + rng.below(len + 1), r2(rng.f(0.0, 2.0)))
            }
            _ => {
                let (id, pts) = &net.curves[rng.below(net.curves.len())];
                let k = rng.below(pts.len());
                let (x, y) = pts[k];
                let x = if rng.chance(0.8) { x + r2(rng.f(-20.0, 20.0)) } else { r2(rng.f(-100.0, 1500.0)) };
                format!("curve_value {id} {} {x} {}", k + 1, r2(y * rng.f(0.8, 1.2)))
            }
        };
        writeln!(out, "* {t} 1 {line}").unwrap();
    }
    out
}

#[test]
fn random_commands_agree_with_epanet() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    assert!(oracle.exists(), "{} missing: run tools/setup.sh", oracle.display());
    let n: usize = std::env::var("HM_CMD_FUZZ_N").ok().and_then(|v| v.parse().ok()).unwrap_or(25);
    let seed: u64 = std::env::var("HM_CMD_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x5eed_c0de);
    let dir = r.join("target/command-fuzz");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rng = Rng(seed | 1);
    let (mut runs, mut commands, mut refused, mut failed_open) = (0, 0, 0, 0);
    for k in 0..n {
        let net = network(&mut rng);
        let inp = dir.join(format!("net{k}.inp"));
        std::fs::write(&inp, &net.inp).unwrap();
        for j in 0..3 {
            let text = script(&mut rng, &net);
            let mut src = engine::open(net.inp.as_bytes(), &[], Mode::D0).unwrap();
            if src.codes().fatal().is_some() {
                failed_open += 1;
                break;
            }
            src.set_commands(&text).unwrap();
            let o = DumpOptions { to_step: -1, mode: "D0".into(), ..Default::default() };
            let end = write_dump(src.as_mut(), &o, std::io::sink()).unwrap();
            let codes = src.command_codes().unwrap();
            let resolved = src.command_texts().unwrap().1;
            let cmd = dir.join(format!("net{k}_{j}.cmd"));
            std::fs::write(&cmd, &resolved).unwrap();
            let codes_path = dir.join(format!("net{k}_{j}.codes"));
            let out = Command::new(&oracle)
                .arg("--inp")
                .arg(&inp)
                .arg("--out")
                .arg(dir.join("o.eor"))
                .arg("--commands")
                .arg(&cmd)
                .arg("--command-codes")
                .arg(&codes_path)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "oracle failed on {}: {}",
                cmd.display(),
                String::from_utf8_lossy(&out.stderr)
            );
            let line = String::from_utf8_lossy(&out.stdout).to_string();
            let want = format!("{} steps, run hash {:016x}, last code {}", end.n_steps, end.run_hash, end.last_code);
            assert!(line.contains(&want), "{}: hm {want}, oracle {line}", cmd.display());
            let ocodes: Vec<i32> =
                std::fs::read_to_string(&codes_path).unwrap().split_whitespace().map(|x| x.parse().unwrap()).collect();
            assert_eq!(codes, ocodes, "{}: command codes", cmd.display());
            runs += 1;
            commands += codes.len();
            refused += codes.iter().filter(|&&c| c != 0).count();
        }
    }
    println!("{runs} commanded runs, {commands} commands ({refused} refused), {failed_open} networks failed to open");
    assert!(runs >= 2 * n, "too few networks opened: {runs} runs");
}
