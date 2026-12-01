# Corpus

## Networks

| file | source | license | in repo |
|---|---|---|---|
| `networks/Net1.inp`, `Net2.inp`, `Net3.inp` | EPANET example networks (OWA EPANET @ 57d8bd8) | MIT (`networks/LICENSE.epanet-examples`) | yes |
| `networks/Net1_1s.inp` | Net1 with `Hydraulic Timestep 0:00:01` | MIT (derived) | yes |
| `networks/coverage_all_sections.inp` | written for this project: every .inp section, all valve types, rules, PDA, leakage | this project | yes |
| `networks/ext/KY12.inp`, `NW_Model.inp`, `PacificCity.inp`, `BWSN2.inp`, `GRID57460.inp`, `EXNET.inp`, `L-TOWN.inp` | KIOS-Research/EPANET-Benchmarks @ aaa7346 | none stated | **no**: fetched by `fetch_corpus.sh` |
| `networks/ext/EXNET_fixed.inp` | EXNET with the invalid `Start ClockTime 20 PM` changed to `8 PM` | derived | generated |
| `networks/ext/BWSN2_r100.inp` | BWSN2 + 100 rules from `make_rules.py` (seed 1) | derived | generated |

The KIOS collection has no license file, so those networks are downloaded at a pinned commit and checked against SHA-256 values instead of being stored here.

## Cases

`cases.json` lists 23 cases in two tiers: `quick` (8 cases, about 2 s) and `full` (all 23, about 30 s with the reference build). They cover:

- native time steps on every network, plus 24 h runs of the two snapshot-only networks;
- 1-s steps on Net1, Net3, the coverage network, KY12, BWSN2 with 100 rules, L-TOWN and Pacific City (from 1 h up to a full day);
- one case where the 1-s step comes from the .inp, which must equal the API route (`same_as`);
- two expected-error cases (EXNET as published, and after the clock-time fix).

Each 1-s API case sets `HYDSTEP=1` and `RULESTEP=1`. See `../docs/EPANET_ISSUES.md` for why both.
