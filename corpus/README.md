# Corpus

## Networks

| file | source | license | in repo |
|---|---|---|---|
| `networks/Net1.inp`, `Net2.inp`, `Net3.inp` | EPANET example networks (OWA EPANET @ 57d8bd8) | MIT (`networks/LICENSE.epanet-examples`) | yes |
| `networks/Net1_1s.inp` | Net1 with `Hydraulic Timestep 0:00:01` | MIT (derived) | yes |
| `networks/features/*.inp` (18 files plus `make_units.py`) | written for this project: valves, pumps and energy, convergence options, isolation, timing and rules, unit systems (see `networks/features/README.md`) | public domain | yes |
| `networks/quality/*.inp` (35 files plus `make_quality.py`) | written for this project: water quality (phase 2a): reactions, sources, tank mixing, overflow, flow cycles, units (see `networks/quality/README.md`) | public domain | yes |
| `networks/coverage_all_sections.inp` | written for this project: every .inp section, all valve types, rules, PDA, leakage | this project | yes |
| `networks/coverage_dw_si.inp` | written for this project: SI units (LPS, kPa), Darcy-Weisbach with a roughness correlation, nonzero minor losses on most pipes and valves, emitters (exponent 0.55, no backflow), leakage, a volume-curve tank, PDA with active deficits, 3-point, multi-point and constant-power pumps, all valve types but PCV | this project | yes |
| `networks/ext/KY12.inp`, `NW_Model.inp`, `PacificCity.inp`, `BWSN2.inp`, `GRID57460.inp`, `EXNET.inp`, `L-TOWN.inp` | KIOS-Research/EPANET-Benchmarks @ aaa7346 | none stated | **no**: fetched by `fetch_corpus.sh` |
| `networks/ext/EXNET_fixed.inp` | EXNET with the invalid `Start ClockTime 20 PM` changed to `8 PM` | derived | generated |
| `networks/ext/BWSN2_r100.inp` | BWSN2 + 100 rules from `make_rules.py` (seed 1) | derived | generated |

The KIOS collection has no license file, so those networks are downloaded at a pinned commit and checked against SHA-256 values instead of being stored here.

## Cases

`cases.json` lists 56 cases in two tiers: `quick` (39 cases, a few seconds) and `full` (all 56, about 35 s with the reference build). The 25 original cases are described here; the 31 `feat_*` cases are described in `networks/features/README.md`. The original cases cover:

- native time steps on every network, plus 24 h runs of the two snapshot-only networks;
- the second coverage network (`coverage_dw`), added before M4 so that the step-0 Newton gate meets Darcy-Weisbach, minor losses, emitters, leakage, PDA and curve-fitted pumps (review of PR #4);
- 1-s steps on Net1, Net3, both coverage networks, KY12, BWSN2 with 100 rules, L-TOWN and Pacific City (from 1 h up to a full day);
- one case where the 1-s step comes from the .inp, which must equal the API route (`same_as`);
- two expected-error cases (EXNET as published, and after the clock-time fix).

Each 1-s API case sets `HYDSTEP=1` and `RULESTEP=1`. See `../docs/EPANET_ISSUES.md` for why both.

## Quality cases (phase 2a)

`quality_cases.json` lists 48 water-quality cases, kept apart from `cases.json` because those run hydraulics only: 41 in the `quick` tier (the 35 small networks, Net1, Net2, Net3, Net1 with water age, and the two coverage networks) and 7 more in `full` (Net1 at 1-s steps, KY12, L-TOWN and BWSN2). `tools/run_quality_cases.py` runs each in both modes of `epanet-oracle --quality`, live and saved, and records both in `results/manifest-quality.json`. Keys:
- `type`: replaces the file's analysis (`--quality-type`). L-TOWN and BWSN2 ask for none; they run water age and a trace from a reservoir.
- `hydraulics`: the case of `cases.json` whose hydraulic run hash both modes must give, so quality does not disturb the hydraulics.
- `live_timeline_differs`: the one case where EPANET takes other hydraulic steps in live mode.
- `same_in_both_modes`: a run without any transport, where live and saved agree.
