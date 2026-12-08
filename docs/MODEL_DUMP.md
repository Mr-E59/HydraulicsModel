# Model dump (`epanet-oracle --level model`), format version 1

The network exactly as EPANET holds it, for checking the Rust importer (M2) and setup (M3/M4) bit for bit. Written by `oracle/src/model_dump.c`; it only reads the project.

```bash
oracle/build/epanet-oracle --level model --inp corpus/networks/Net1.inp --out net1.model.json [--set KEY=VALUE]...
```

Adding this level did not change any `.eor` dump: `tools/verify_reference.sh full` gave 23/23 identical for the rerun, -O0, -O3, native-without-FMA and instrumented builds after the change, with unchanged `eor_sha256` values in the manifest (5 Dec 2026).

## Encoding

- JSON, compact. Every `double` is a string of 16 lowercase hex digits: its IEEE-754 bit pattern (`"3ff0000000000000"` is 1.0). Integers are JSON numbers. Strings are escaped as in the `.eor` header.
- Arrays are 0-based: element `k` is EPANET's object `k + 1`. Values that are indexes (`n1`, `node`, `link`, `pat`, `hcurve`, ...) are EPANET's 1-based indexes, 0 = none. Pattern index 0 is EPANET's built-in pattern (one factor, 1.0).
- Enumerations are EPANET's integer codes (`types.h`); rule fields use the codes in `rules.c` (`Ruleword`, `Object`, `Varword`, `Operator`, `Value`).

## Top level

| key | meaning |
|---|---|
| `format`, `format_version` | `"epanet-oracle-model"`, `1` |
| `case`, `input`, `input_sha256`, `settings`, `epanet_commit`, `variant`, `build` | as in the `.eor` header |
| `open_error`, `setting_error` | codes from `EN_open` and the `--set` overrides |
| `stages` | snapshots, see below (empty if `EN_open` failed) |
| `openh_error`, `inith_error` | codes from `EN_openH` and `EN_initH` |

## Stages

Taken in the order of a case run, each before the next step changes anything:

| stage | after | adds | gate |
|---|---|---|---|
| `open` | `EN_open`, the `--set` overrides, `EN_setqualtype(NONE)` | network | M2 (importer and unit conversion) |
| `openh` | `EN_openH` (validation, sparse set-up) | `sparse`, `adjacency` | M3 (`hm model-dump` writes `open` and `openh`) |
| `inith` | `EN_initH` | `state` | M4 |

Every stage holds a full network snapshot, so a later stage shows what that step changed. For example, `EN_openH` fills in the pump curve parameters (`pumps.ptype`, `q0`, `r`, `n`, ...) and may change curve types; `EN_initH` computes `links.r`.

### Network sections

| key | content |
|---|---|
| `counts` | `nodes`, `tanks` (tanks + reservoirs), `junctions`, `links`, `pipes`, `pumps`, `valves`, `controls`, `rules`, `patterns`, `curves` |
| `nodes` | `id`, `type`, `el`, `x`, `y`, `c0`, `ke`, `tag`; demands as `demand_start` (length nodes + 1) with `demand_base`, `demand_pat`, `demand_name` in list order; `source_type` (-1 = none), `source_c0`, `source_pat` |
| `links` | `id`, `type`, `n1`, `n2`, `diam`, `len`, `kc`, `km`, `kb`, `kw`, `r`, `rc`, `leak_area`, `leak_expan`, `init_status`, `init_setting`, `tag` |
| `tanks` | `node`, `a`, `hmin`, `hmax`, `h0`, `vmin`, `vmax`, `v0`, `kb`, `v`, `pat`, `vcurve`, `mix_model`, `v1frac`, `can_overflow` |
| `pumps` | `link`, `ptype`, `q0`, `qmax`, `hmax`, `h0`, `r`, `n`, `hcurve`, `ecurve`, `upat`, `epat`, `ecost` |
| `valves` | `link`, `curve` |
| `patterns` | list of `{id, f}` (EPANET patterns 1..Npats; the built-in pattern 0 is not listed) |
| `curves` | list of `{id, type, x, y}` |
| `controls` | `link`, `node`, `time`, `grade`, `setting`, `status`, `type`, `enabled` |
| `rules` | list of `{label, priority, enabled, premises: [{logop, object, index, variable, relop, status, value}], then: [{link, status, setting}], else: [...]}` |
| `times` | every `Times` field (s) |
| `hydraul` | hydraulic options: tolerances, exponents, PDA limits, `dmult`, `viscos`, `spgrav`, energy defaults, `def_pat`, `epat`, `demand_model`, `formflag`, `emit_back_flag`, `max_iter`, `extra_iter`, `check_freq`, `max_check` |
| `quality` | `qualflag`, `trace_node`, `chem_name`, `chem_units`, `ctol`, `diffus`, `rfactor`, reaction orders, `kbulk`, `kwall`, `climit` |
| `report` | `statflag` (`[REPORT] STATUS`: 0 no, 1 yes, 2 full). Not a report-only option: with 1 or 2, `writehydstat` updates `OldStatus`, which is exported state |
| `units` | `unitsflag`, `flowflag`, `pressflag`, `ucf` (all 21 `Ucf` factors) |

Not included (cold data that never reaches hydraulics): comments, report options and fields, labels, backdrop, link vertices, title.

### `openh` additions

- `sparse`: `ncoeffs`, `order`, `row` (nodes), `ndx` (links), `xlnz` (junctions + 1), `nzsub`, `lnz`.
- `adjacency`: EPANET's adjacency lists in list order, flattened: `start` (nodes + 1), `node`, `link`.

### `inith` additions

`state`: `node_head`, `node_demand`, `demand_flow`, `emitter_flow`, `leakage_flow`, `link_flow`, `link_setting`, `link_status`, `old_status` (links + tanks), `has_leakage`, and if there is leakage, `leak_cfa`, `leak_cva`, `leak_qfa`, `leak_qva` (junctions only: EPANET's `Leakage` array has `Njuncs + 1` entries; before 8 Dec 2026 the dump wrote `Nnodes` values and so read past its end for tanks and reservoirs).
