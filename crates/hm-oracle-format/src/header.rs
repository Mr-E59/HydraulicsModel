//! The JSON header.
//!
//! [`Header::to_json`] writes the same bytes as `oracle/src/oracle.c` (key
//! order, compact form, string escaping), so a dump read and written again is
//! byte-identical.

use crate::registry::{ArrSpec, Counts, DType};
use crate::{Error, FORMAT_VERSION};
use serde_json::Value;

/// Detail level of a dump.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level {
    /// Array hashes for every step.
    #[default]
    Hashes,
    /// Plus full arrays for the step range.
    Full,
    /// Plus every Newton iteration for the step range.
    Iter,
}

impl Level {
    /// Header name.
    pub fn name(self) -> &'static str {
        match self {
            Level::Hashes => "hashes",
            Level::Full => "full",
            Level::Iter => "iter",
        }
    }

    /// Parse a header name.
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "hashes" => Some(Level::Hashes),
            "full" => Some(Level::Full),
            "iter" => Some(Level::Iter),
            _ => None,
        }
    }
}

/// Build information (`build`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Build {
    /// Compiler and version, e.g. `gcc 13.3.0`.
    pub cc: String,
    /// Compiler flags (or the engine's mode for `hm`).
    pub cflags: String,
    /// glibc version.
    pub glibc: String,
}

/// Where a resumed dump starts (`hm resume`): the steps before `step` ran
/// in an earlier process and are not in the file; their hash chain is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resume {
    /// First step in the file (= steps written before the pause).
    pub step: u32,
    /// Run hash over steps `0..step`.
    pub run_hash: u64,
    /// Last nonzero code in steps `0..step` (0 if none).
    pub last_code: i32,
}

/// How a dump made with `--quality` ran water quality (`quality`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quality {
    /// `live` (beside the hydraulics) or `saved` (after them, from the
    /// hydraulics file).
    pub mode: String,
    /// `chem`, `age` or `trace`.
    pub analysis: String,
    /// The `--quality-type` option; empty if the file's analysis was used.
    pub type_option: String,
    /// Quality-array registry (`quality_arrays`).
    pub arrays: Vec<ArrSpec>,
}

/// The dump header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// Always `epanet-oracle`.
    pub format: String,
    /// Always 1.
    pub format_version: u32,
    /// Case name.
    pub case: String,
    /// Input path as given (relative to the repo root in the reference runs).
    pub input: String,
    /// SHA-256 of the input file, hex.
    pub input_sha256: String,
    /// `--set` overrides in order: key and the value's raw JSON text.
    pub settings: Vec<(String, String)>,
    /// True unless water quality was kept.
    pub force_no_quality: bool,
    /// The water-quality run, if there was one; written only when present.
    pub quality: Option<Quality>,
    /// EPANET commit the producer reproduces.
    pub epanet_commit: String,
    /// `pristine` or `instrumented` for the C oracle; `hm` for the Rust engine.
    pub variant: String,
    /// Determinism mode (`D0` or `portable`); written only when present
    /// (the C oracle does not write it).
    pub mode: Option<String>,
    /// Set in a dump written after a restore; written only when present
    /// (never by the C oracle). The end record's step count and run hash
    /// then cover the whole run, including the steps before `step`.
    pub resume: Option<Resume>,
    /// Build information.
    pub build: Build,
    /// Code from opening the input.
    pub open_error: i32,
    /// First error from applying the settings.
    pub setting_error: i32,
    /// Code from opening/initialising hydraulics.
    pub openh_error: i32,
    /// Detail level.
    pub level: Level,
    /// First step with full/iteration data.
    pub from_step: i32,
    /// Last step with full/iteration data; -1 = to the end.
    pub to_step: i32,
    /// Network sizes.
    pub counts: Counts,
    /// Step-array registry.
    pub step_arrays: Vec<ArrSpec>,
    /// Iteration-array registry (empty unless level is `iter`).
    pub iter_arrays: Vec<ArrSpec>,
    /// Node IDs in index order.
    pub node_ids: Vec<String>,
    /// Link IDs in index order.
    pub link_ids: Vec<String>,
}

impl Header {
    /// A header with the format fields set and everything else empty.
    pub fn new() -> Self {
        Header {
            format: "epanet-oracle".into(),
            format_version: FORMAT_VERSION,
            force_no_quality: true,
            to_step: -1,
            ..Default::default()
        }
    }

    /// True if `step` is inside the full/iteration range.
    pub fn in_range(&self, step: u32) -> bool {
        let s = step as i64;
        s >= self.from_step as i64 && (self.to_step < 0 || s <= self.to_step as i64)
    }

    /// Serialise exactly as the C oracle does.
    pub fn to_json(&self) -> String {
        let mut o = String::with_capacity(1024 + 24 * (self.node_ids.len() + self.link_ids.len()));
        o.push_str("{\"format\":");
        json_str(&mut o, &self.format);
        o.push_str(&format!(",\"format_version\":{},\"case\":", self.format_version));
        json_str(&mut o, &self.case);
        o.push_str(",\"input\":");
        json_str(&mut o, &self.input);
        o.push_str(",\"input_sha256\":");
        json_str(&mut o, &self.input_sha256);
        o.push_str(",\"settings\":{");
        for (i, (k, v)) in self.settings.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            json_str(&mut o, k);
            o.push(':');
            o.push_str(v);
        }
        o.push_str(&format!("}},\"force_no_quality\":{}", self.force_no_quality));
        if let Some(q) = &self.quality {
            o.push_str(&format!(
                ",\"quality\":{{\"mode\":\"{}\",\"analysis\":\"{}\",\"type_option\":",
                q.mode, q.analysis
            ));
            json_str(&mut o, &q.type_option);
            o.push('}');
        }
        o.push_str(",\"epanet_commit\":");
        json_str(&mut o, &self.epanet_commit);
        o.push_str(",\"variant\":");
        json_str(&mut o, &self.variant);
        if let Some(m) = &self.mode {
            o.push_str(",\"mode\":");
            json_str(&mut o, m);
        }
        if let Some(r) = &self.resume {
            o.push_str(&format!(
                ",\"resume\":{{\"step\":{},\"run_hash\":\"{:016x}\",\"last_code\":{}}}",
                r.step, r.run_hash, r.last_code
            ));
        }
        o.push_str(",\"build\":{\"cc\":");
        json_str(&mut o, &self.build.cc);
        o.push_str(",\"cflags\":");
        json_str(&mut o, &self.build.cflags);
        o.push_str(",\"glibc\":");
        json_str(&mut o, &self.build.glibc);
        let c = &self.counts;
        o.push_str(&format!(
            "}},\"open_error\":{},\"setting_error\":{},\"openh_error\":{},\"level\":\"{}\",\"from_step\":{},\"to_step\":{},\
             \"counts\":{{\"nodes\":{},\"links\":{},\"junctions\":{},\"tanks\":{},\"pumps\":{},\"coeffs\":{}}},\"step_arrays\":[",
            self.open_error,
            self.setting_error,
            self.openh_error,
            self.level.name(),
            self.from_step,
            self.to_step,
            c.nodes,
            c.links,
            c.junctions,
            c.tanks,
            c.pumps,
            c.coeffs
        ));
        specs_json(&mut o, &self.step_arrays);
        o.push_str("],\"iter_arrays\":[");
        specs_json(&mut o, &self.iter_arrays);
        if let Some(q) = &self.quality {
            o.push_str("],\"quality_arrays\":[");
            specs_json(&mut o, &q.arrays);
        }
        o.push_str("],\"node_ids\":[");
        ids_json(&mut o, &self.node_ids);
        o.push_str("],\"link_ids\":[");
        ids_json(&mut o, &self.link_ids);
        o.push_str("]}");
        o
    }

    /// Parse header JSON.
    pub fn from_json(bytes: &[u8]) -> Result<Header, Error> {
        let v: Value = serde_json::from_slice(bytes).map_err(|e| Error::Header(e.to_string()))?;
        let fv = v["format_version"].as_u64();
        if fv != Some(FORMAT_VERSION as u64) {
            return Err(Error::Header(format!("unsupported format_version {}", v["format_version"])));
        }
        let s = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| Error::Header(format!("missing {k}")));
        let i = |k: &str| -> Result<i32, Error> {
            v[k].as_i64().and_then(|x| i32::try_from(x).ok()).ok_or_else(|| Error::Header(format!("missing {k}")))
        };
        let cu = |k: &str| -> Result<usize, Error> {
            v["counts"][k].as_u64().map(|x| x as usize).ok_or_else(|| Error::Header(format!("missing counts.{k}")))
        };
        let settings = match &v["settings"] {
            Value::Object(m) => m.iter().map(|(k, x)| (k.clone(), x.to_string())).collect(),
            _ => return Err(Error::Header("missing settings".into())),
        };
        let b = &v["build"];
        let bs = |k: &str| b[k].as_str().map(str::to_string).ok_or_else(|| Error::Header(format!("missing build.{k}")));
        Ok(Header {
            format: s("format")?,
            format_version: FORMAT_VERSION,
            case: s("case")?,
            input: s("input")?,
            input_sha256: s("input_sha256")?,
            settings,
            force_no_quality: v["force_no_quality"]
                .as_bool()
                .ok_or_else(|| Error::Header("missing force_no_quality".into()))?,
            quality: parse_quality(&v)?,
            epanet_commit: s("epanet_commit")?,
            variant: s("variant")?,
            mode: v["mode"].as_str().map(str::to_string),
            resume: parse_resume(&v["resume"])?,
            build: Build { cc: bs("cc")?, cflags: bs("cflags")?, glibc: bs("glibc")? },
            open_error: i("open_error")?,
            setting_error: i("setting_error")?,
            openh_error: i("openh_error")?,
            level: v["level"].as_str().and_then(Level::parse).ok_or_else(|| Error::Header("bad level".into()))?,
            from_step: i("from_step")?,
            to_step: i("to_step")?,
            counts: Counts {
                nodes: cu("nodes")?,
                links: cu("links")?,
                junctions: cu("junctions")?,
                tanks: cu("tanks")?,
                pumps: cu("pumps")?,
                coeffs: cu("coeffs")?,
            },
            step_arrays: parse_specs(&v["step_arrays"])?,
            iter_arrays: parse_specs(&v["iter_arrays"])?,
            node_ids: parse_ids(&v["node_ids"])?,
            link_ids: parse_ids(&v["link_ids"])?,
        })
    }
}

fn parse_quality(v: &Value) -> Result<Option<Quality>, Error> {
    let q = &v["quality"];
    if q.is_null() {
        return Ok(None);
    }
    let s = |k: &str| q[k].as_str().map(str::to_string).ok_or_else(|| Error::Header(format!("missing quality.{k}")));
    Ok(Some(Quality {
        mode: s("mode")?,
        analysis: s("analysis")?,
        type_option: s("type_option")?,
        arrays: parse_specs(&v["quality_arrays"])?,
    }))
}

fn parse_resume(v: &Value) -> Result<Option<Resume>, Error> {
    if v.is_null() {
        return Ok(None);
    }
    let bad = || Error::Header("bad resume".into());
    let step = v["step"].as_u64().and_then(|x| u32::try_from(x).ok()).ok_or_else(bad)?;
    let run_hash = v["run_hash"].as_str().and_then(|h| u64::from_str_radix(h, 16).ok()).ok_or_else(bad)?;
    let last_code = v["last_code"].as_i64().and_then(|x| i32::try_from(x).ok()).ok_or_else(bad)?;
    Ok(Some(Resume { step, run_hash, last_code }))
}

/// JSON string as `json_str()` in oracle.c writes it: escape `"` and `\`,
/// control characters as `\u00XX`, everything else verbatim.
fn json_str(o: &mut String, s: &str) {
    o.push('"');
    for ch in s.chars() {
        match ch {
            '"' | '\\' => {
                o.push('\\');
                o.push(ch);
            }
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}

fn specs_json(o: &mut String, specs: &[ArrSpec]) {
    for (k, a) in specs.iter().enumerate() {
        if k > 0 {
            o.push(',');
        }
        o.push_str(&format!(
            "{{\"name\":\"{}\",\"kind\":\"{}\",\"dtype\":\"{}\",\"len\":{}}}",
            a.name, a.kind, a.dtype, a.len
        ));
    }
}

fn ids_json(o: &mut String, ids: &[String]) {
    for (k, id) in ids.iter().enumerate() {
        if k > 0 {
            o.push(',');
        }
        json_str(o, id);
    }
}

fn parse_specs(v: &Value) -> Result<Vec<ArrSpec>, Error> {
    let arr = v.as_array().ok_or_else(|| Error::Header("array registry missing".into()))?;
    arr.iter()
        .map(|a| {
            let name = a["name"].as_str().ok_or_else(|| Error::Header("registry: name".into()))?;
            let kind = a["kind"].as_str().ok_or_else(|| Error::Header("registry: kind".into()))?;
            let dtype = a["dtype"]
                .as_str()
                .and_then(DType::parse)
                .ok_or_else(|| Error::Header(format!("registry: unknown dtype {}", a["dtype"])))?;
            let len = a["len"].as_u64().ok_or_else(|| Error::Header("registry: len".into()))? as usize;
            Ok(ArrSpec::new(name, kind, dtype, len))
        })
        .collect()
}

fn parse_ids(v: &Value) -> Result<Vec<String>, Error> {
    let arr = v.as_array().ok_or_else(|| Error::Header("id list missing".into()))?;
    arr.iter()
        .map(|x| x.as_str().map(str::to_string).ok_or_else(|| Error::Header("id is not a string".into())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{iter_registry, step_registry};

    #[test]
    fn round_trip() {
        let mut h = Header::new();
        h.case = "x\"y".into();
        h.input = "networks/a\\b.inp".into();
        h.settings = vec![("HYDSTEP".into(), "1".into()), ("DURATION".into(), "3600.5".into())];
        h.level = Level::Iter;
        h.counts = Counts { nodes: 2, links: 1, junctions: 1, tanks: 1, pumps: 0, coeffs: 0 };
        h.step_arrays = step_registry(&h.counts);
        h.iter_arrays = iter_registry(&h.counts);
        h.node_ids = vec!["J\t1".into(), "T1".into()];
        h.link_ids = vec!["P-1".into()];
        h.mode = Some("D0".into());
        let j = h.to_json();
        assert!(j.contains("\"J\\u0009"));
        assert!(j.contains("\"settings\":{\"HYDSTEP\":1,\"DURATION\":3600.5}"));
        let back = Header::from_json(j.as_bytes()).unwrap();
        assert_eq!(back, h);
        assert_eq!(back.to_json(), j);
    }

    #[test]
    fn rejects_other_versions() {
        assert!(Header::from_json(b"{\"format_version\":2}").is_err());
    }
}
