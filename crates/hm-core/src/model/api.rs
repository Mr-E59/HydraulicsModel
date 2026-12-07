//! Changes a caller can make to a model before a run, with EPANET's API
//! semantics (`EN_settimeparam`, `EN_setqualtype`), so that the corpus cases
//! that override settings after `EN_open` give the same model.

use super::{Model, QualityType, field};

/// Time parameters settable through [`Model::set_time_param`]
/// (`EN_TimeParameter` subset used by the corpus tools).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum TimeParam {
    Duration,
    HydStep,
    QualStep,
    PatternStep,
    PatternStart,
    ReportStep,
    ReportStart,
    RuleStep,
    StartTime,
}

impl TimeParam {
    /// From the oracle's `--set` key.
    pub fn from_key(k: &str) -> Option<Self> {
        Some(match k {
            "DURATION" => TimeParam::Duration,
            "HYDSTEP" => TimeParam::HydStep,
            "QUALSTEP" => TimeParam::QualStep,
            "PATTERNSTEP" => TimeParam::PatternStep,
            "PATTERNSTART" => TimeParam::PatternStart,
            "REPORTSTEP" => TimeParam::ReportStep,
            "REPORTSTART" => TimeParam::ReportStart,
            "RULESTEP" => TimeParam::RuleStep,
            "STARTTIME" => TimeParam::StartTime,
            _ => return None,
        })
    }
}

impl Model {
    /// `EN_settimeparam`: returns EPANET's error code on failure (213).
    pub fn set_time_param(&mut self, p: TimeParam, value: i64) -> Result<(), i32> {
        // EPANET's `long` is 64-bit on the reference platform.
        if !(0..=i64::MAX / 2).contains(&value) {
            return Err(213);
        }
        let t = &mut self.times;
        match p {
            TimeParam::Duration => {
                t.dur = value;
                if t.rstart > t.dur {
                    t.rstart = 0;
                }
            }
            TimeParam::HydStep => {
                if value == 0 {
                    return Err(213);
                }
                t.hstep = value;
                t.hstep = t.pstep.min(t.hstep);
                t.hstep = t.rstep.min(t.hstep);
                t.qstep = t.qstep.min(t.hstep);
            }
            TimeParam::QualStep => {
                if value == 0 {
                    return Err(213);
                }
                t.qstep = value;
                t.qstep = t.qstep.min(t.hstep);
            }
            TimeParam::PatternStep => {
                if value == 0 {
                    return Err(213);
                }
                t.pstep = value;
                if t.hstep > t.pstep {
                    t.hstep = t.pstep;
                }
            }
            TimeParam::PatternStart => t.pstart = value,
            TimeParam::ReportStep => {
                if value == 0 {
                    return Err(213);
                }
                t.rstep = value;
                if t.hstep > t.rstep {
                    t.hstep = t.rstep;
                }
            }
            TimeParam::ReportStart => {
                if value > t.dur {
                    return Err(213);
                }
                t.rstart = value;
            }
            TimeParam::RuleStep => {
                if value == 0 {
                    return Err(213);
                }
                t.rulestep = value;
                t.rulestep = t.rulestep.min(t.hstep);
            }
            TimeParam::StartTime => {
                if value > 86400 {
                    return Err(213);
                }
                t.tstart = value;
            }
        }
        Ok(())
    }

    /// `EN_setqualtype(EN_NONE, ...)`: what the oracle applies to every case
    /// (hydraulics only). Keeps EPANET's operation order, which rescales the
    /// quality values even though the factor is usually 1.
    pub fn set_quality_none(&mut self) {
        let ucf = &mut self.units.ucf;
        let q = &mut self.qual;
        q.trace_node = None;
        q.qualflag = QualityType::None;
        q.ctol *= ucf[field::QUALITY];
        q.climit *= ucf[field::QUALITY];
        let ccf = 1.0;
        for c in &mut self.nodes.c0 {
            *c *= ucf[field::QUALITY] / ccf;
        }
        ucf[field::QUALITY] = ccf;
        ucf[field::LINKQUAL] = ccf;
        ucf[field::REACTRATE] = ccf;
        q.ctol /= ucf[field::QUALITY];
        q.climit /= ucf[field::QUALITY];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Times;

    fn model(t: Times) -> Model {
        Model { times: t, ..Model::empty() }
    }

    #[test]
    fn hydstep_clamps_qstep_but_not_rulestep() {
        // docs/EPANET_ISSUES.md: HYDSTEP leaves the file's rule step alone.
        let mut m = model(Times {
            hstep: 3600,
            pstep: 7200,
            rstep: 3600,
            qstep: 300,
            rulestep: 360,
            ..Times::epanet_defaults()
        });
        m.set_time_param(TimeParam::HydStep, 1).unwrap();
        assert_eq!((m.times.hstep, m.times.qstep, m.times.rulestep), (1, 1, 360));
        m.set_time_param(TimeParam::RuleStep, 1).unwrap();
        assert_eq!(m.times.rulestep, 1);
        assert_eq!(m.set_time_param(TimeParam::HydStep, 0), Err(213));
        assert_eq!(m.set_time_param(TimeParam::Duration, -1), Err(213));
    }
}
