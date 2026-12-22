//! M9: differential fuzzing of the `.inp` importer against EPANET.
//!
//! Corpus networks are mutated at random (a fixed seed, so the run is
//! repeatable): token values, deleted, duplicated or swapped lines, keyword
//! case, foreign IDs, removed section headers, extra options, truncation.
//! Each mutated input goes through `epanet-oracle --level model` and through
//! hm's importer and set-up (`hm_cli::model_dump`). EPANET's codes
//! (`EN_open`, `EN_openH`) must agree, and whenever the input opens, the
//! whole model dump must be equal: the network as read, the derived
//! set-up (pump fits, ordering, sparse structure) and the initial state,
//! every float compared by its bits. hm must never panic where EPANET
//! returns.
//!
//! `HM_FUZZ_N` sets the mutations per network (default 40) and
//! `HM_FUZZ_SEED` the seed. Needs `tools/setup.sh`.

use hm_cli::engine::import;
use hm_cli::model_dump::{ModelDumpInfo, first_difference, model_dump};
use hm_core::Mode;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// xorshift64*: small, fixed, platform-independent.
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
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
}

const VALUES: &[&str] = &[
    "0",
    "-1",
    "1",
    "0.001",
    "1e6",
    "1e-12",
    "-0",
    "abc",
    "1e999",
    "0x10",
    "NaN",
    "inf",
    "12:30",
    "2:00 PM",
    "13 PM",
    "0.5",
    "100",
    "-1e6",
    "*",
    "1.2.3",
    "99999999999999999999",
];

const OPTIONS: &[&str] = &[
    " Units LPS",
    " Units CMH",
    " Units MGD",
    " Headloss D-W",
    " Headloss C-M",
    " Demand Model PDA",
    " Minimum Pressure 5",
    " Required Pressure 30",
    " Pressure Exponent 0.6",
    " Trials 7",
    " Accuracy 0.01",
    " Unbalanced Continue 5",
    " Unbalanced Stop",
    " Quality Chlorine mg/L",
    " Quality Age",
    " Viscosity 2",
    " Specific Gravity 0.9",
    " Demand Multiplier 1.5",
    " Emitter Exponent 0.7",
    " Pattern 1",
    " CheckFreq 3",
    " MaxCheck 5",
    " DampLimit 0.1",
    " Headerror 0.001",
    " Flowchange 0.01",
    " Pressure KPA",
    " Pressure Meters",
];

/// A section line's tokens, ignoring comments.
fn tokens(l: &str) -> Vec<&str> {
    l.split(';').next().unwrap_or("").split_whitespace().collect()
}

fn mutate(src: &str, rng: &mut Rng) -> (String, String) {
    let mut ls: Vec<String> = src.lines().map(str::to_string).collect();
    let data: Vec<usize> =
        (0..ls.len()).filter(|&i| !tokens(&ls[i]).is_empty() && !ls[i].trim_start().starts_with('[')).collect();
    let headers: Vec<usize> = (0..ls.len()).filter(|&i| ls[i].trim_start().starts_with('[')).collect();
    let ids: Vec<String> = data.iter().filter_map(|&i| tokens(&ls[i]).first().map(|s| s.to_string())).collect();
    let what;
    match rng.below(10) {
        0 | 1 => {
            // a token's value
            let i = *rng.pick(&data);
            let mut t: Vec<String> = tokens(&ls[i]).iter().map(|s| s.to_string()).collect();
            let k = rng.below(t.len());
            t[k] = rng.pick(VALUES).to_string();
            what = format!("line {}: token {k} = {}", i + 1, t[k]);
            ls[i] = format!(" {}", t.join(" "));
        }
        2 => {
            let i = *rng.pick(&data);
            what = format!("line {} deleted", i + 1);
            ls.remove(i);
        }
        3 => {
            let i = *rng.pick(&data);
            what = format!("line {} duplicated", i + 1);
            ls.insert(i, ls[i].clone());
        }
        4 => {
            let (a, b) = (*rng.pick(&data), *rng.pick(&data));
            what = format!("lines {} and {} swapped", a + 1, b + 1);
            ls.swap(a, b);
        }
        5 => {
            // an ID from elsewhere in the file
            let i = *rng.pick(&data);
            let mut t: Vec<String> = tokens(&ls[i]).iter().map(|s| s.to_string()).collect();
            let k = rng.below(t.len());
            t[k] = rng.pick(&ids).clone();
            what = format!("line {}: token {k} = id {}", i + 1, t[k]);
            ls[i] = format!(" {}", t.join(" "));
        }
        6 => {
            if headers.is_empty() {
                what = "no header".into();
            } else {
                let i = *rng.pick(&headers);
                what = format!("header {} removed", ls[i].trim());
                ls.remove(i);
            }
        }
        7 => {
            // an option
            let o = rng.pick(OPTIONS).to_string();
            let at = ls.iter().position(|l| l.trim().eq_ignore_ascii_case("[OPTIONS]"));
            match at {
                Some(i) => ls.insert(i + 1, o.clone()),
                None => {
                    let end = ls.iter().position(|l| l.trim().eq_ignore_ascii_case("[END]")).unwrap_or(ls.len());
                    ls.insert(end, o.clone());
                    ls.insert(end, "[OPTIONS]".into());
                }
            }
            what = format!("option{o}");
        }
        8 => {
            let n = data[rng.below(data.len())];
            what = format!("truncated after line {n}");
            ls.truncate(n);
        }
        _ => {
            // a token's case, or junk appended to a line
            let i = *rng.pick(&data);
            if rng.below(2) == 0 {
                ls[i] = ls[i].to_lowercase();
                what = format!("line {} lowercased", i + 1);
            } else {
                ls[i].push_str(" junk 7");
                what = format!("line {}: extra tokens", i + 1);
            }
        }
    }
    (what, ls.join("\n") + "\n")
}

/// Compare one input; Ok(true) if it opened (model dump compared).
fn compare(oracle: &Path, dir: &Path, k: usize, text: &str) -> Result<Option<bool>, String> {
    let inp = dir.join(format!("f{k}.inp"));
    let out = dir.join(format!("f{k}.json"));
    std::fs::write(&inp, text).unwrap();
    let o = Command::new(oracle).arg("--level").arg("model").arg("--inp").arg(&inp).arg("--out").arg(&out).output();
    let _ = std::fs::remove_file(&inp);
    let o = o.unwrap();
    if o.status.code().is_none() {
        return Ok(None); // EPANET crashed
    }
    let theirs: Value = match std::fs::read(&out).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(v) => v,
        None => return Err(format!("oracle wrote no model dump: {}", String::from_utf8_lossy(&o.stderr))),
    };
    let _ = std::fs::remove_file(&out);
    let bytes = text.as_bytes().to_vec();
    let ours = std::panic::catch_unwind(move || {
        let opened = import(&bytes, &[], Mode::D0).map_err(|e| e.to_string())?;
        Ok::<Value, String>(model_dump(&opened, &ModelDumpInfo { mode: "D0".into(), ..Default::default() }))
    })
    .map_err(|_| "hm panicked".to_string())??;
    for key in ["open_error", "openh_error", "inith_error"] {
        if theirs[key] != ours[key] {
            return Err(format!("{key} {} (EPANET) vs {} (hm)", theirs[key], ours[key]));
        }
    }
    let opened = theirs["open_error"].as_i64().unwrap_or(0) <= 100;
    let (a, b) = (theirs["stages"].as_array(), ours["stages"].as_array());
    match (a, b) {
        (Some(a), Some(b)) if a.len() == b.len() => {
            for (x, y) in a.iter().zip(b) {
                let stage = x["stage"].as_str().unwrap_or("?");
                if let Some(d) = first_difference(x, y, &format!("stages[{stage}]")) {
                    return Err(d);
                }
            }
        }
        (None, None) => {}
        _ => return Err("different numbers of model-dump stages".into()),
    }
    Ok(Some(opened))
}

#[test]
fn importer_agrees_with_epanet_on_mutated_inputs() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    let per: usize = std::env::var("HM_FUZZ_N").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
    let seed: u64 = std::env::var("HM_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x5eed_2026);
    let mut files: Vec<PathBuf> = vec![];
    for dir in ["corpus/networks", "corpus/networks/features"] {
        let mut v: Vec<PathBuf> = std::fs::read_dir(r.join(dir))
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "inp"))
            .collect();
        v.sort();
        files.extend(v);
    }
    // a few real networks from the KIOS collection, fewer mutations each
    for f in ["KY12.inp", "NW_Model.inp", "L-TOWN.inp"] {
        files.push(r.join("corpus/networks/ext").join(f));
    }
    let mut rng = Rng(seed);
    let mut cases: Vec<(String, String)> = vec![];
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let n = if f.to_string_lossy().contains("/ext/") { per / 4 } else { per };
        for _ in 0..n {
            let (what, text) = mutate(&src, &mut rng);
            cases.push((format!("{name}: {what}"), text));
        }
    }
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("importer_fuzz");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(vec![]);
    let tally: Mutex<BTreeMap<&str, usize>> = Mutex::new(BTreeMap::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some((name, text)) = cases.get(k) else { break };
                    let key = match compare(&oracle, &tmp, k, text) {
                        Ok(Some(true)) => "opened: model dumps equal",
                        Ok(Some(false)) => "input error: codes equal",
                        Ok(None) => "EPANET crashed",
                        Err(e) => {
                            failures.lock().unwrap().push(format!("{name}: {e}"));
                            "differ"
                        }
                    };
                    *tally.lock().unwrap().entry(key).or_default() += 1;
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&tmp);
    let tally = tally.into_inner().unwrap();
    eprintln!("{} mutated inputs (seed {seed:#x}): {tally:?}", cases.len());
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
