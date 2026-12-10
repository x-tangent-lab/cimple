# Changelog

All notable changes to `cimple` are documented in this file.

## 1.0.0 — 2026-12-10

First stable release of `cimple` — a language-agnostic, host-agnostic selective CI planner, library, `.cimple` DSL, and CLI built on `machine v2.0.2` and `clic v2.0.0`.

### Added
- **Phase 0 guard resolution for distributed planners (`Steps::resolve_plan`, `cimple plan --resolve-guards`):** Evaluates pending conditional `guard [files]` checks once on a planner machine before emitting the resolved `Plan` JSON (`pending_guards: []`), routing streamed guard output and failure diagnostics strictly to stderr and exiting `1` with empty stdout on non-`allow_failure` guard failures.

### Performance
- **Upgraded `machine` to `v2.0.2`:** Eliminates cubic DAG flattening blowup on large multi-hundred-step descriptions, cutting `cimple check` and full-graph `cimple machine` latency by ~180× on large DAGs.

### CI & Documentation
- Switched self-CI pull-request checkout to `fetch-depth: 2` on merge refs and documented history-depth requirements for merge-ref vs. branch-tip checkouts in `GUIDE.md` and `SPEC.md`.
- Marked all public enums, option structs, and output/report structs `#[non_exhaustive]` with versioned JSON wire outputs (`SCHEMA_VERSION = 1`) and Draft 2020-12 JSON Schemas (`cimple schema`).

## 0.3.0 — 2026-12-09

### Added
- **Matrix definitions inside templates (`[template.<name>.matrix]`):** Templates now support every step field, including `matrix` (`axes`, coupled `rows`, `exclude`) with whole-field override precedence, `{{param}}` substitution inside matrix values, and explicit child-template `with = { p = "{{p}}" }` passthrough.

## 0.2.0 — 2026-12-09

### Added
- **`.cimple` DSL and canonical formatter (`cimple fmt`):** Indentation-structured configuration language registered alongside `.toml` and `.json` via `clic::ConfigFormat`, with exact `line:col` diagnostics, `parse_dsl`, comment-preserving `format_dsl` / `cimple fmt [--check] [--indent N]`, and cookbook (`GUIDE.md`).
- **Four-edge two-pass execution model (`MODEL.md`) on `machine v2.0.1`:** Distinguishes `after` `(u)`, `pulls` `(u)>`, `follows` `<(u)`, and `needs` `<(u)>` with pure boolean two-pass selection (`L -> D -> R`), two-phase conditional `guard [files]` checks (`CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, `CIMPLE_MATCHED_FILES`), unconditional inline guards with mixed hard/soft `skipped` propagation via `machine v2` branch-conditional edges, and `--phase main|guard` on `cimple machine`.
- **Dynamic fan-out (`foreach`), composable templates, step groups, `finally`, and metadata:** Added `[template.*]`, `[groups]`, `[defaults]`, `[finally.*]` (`on = "always" | "failure"`), `matrix.axes` / coupled `matrix.rows` / named `matrix.exclude`, `meta`, `allow_failure`, and dynamic `foreach` (`json-list` and typed `json-records`).
- **Offline tooling and wire schemas:** Added `cimple check [--json]`, `cimple show [--only ...]`, `cimple schema [--target config|plan|report|show]`, `schema_version = 1`, `examples/adaptive`, `examples/platform`, `tests/ci_scenarios.rs`, and live CI dogfooding (`ci.cimple` + `.github/workflows/ci.yml`).

## 0.1.0 — 2026-12-07

### Added
- Initial release of the `cimple` library and CLI built on `machine` and `clic`: git diffing against `--base`, glob file pattern matching with `!` exclusions and `[files]` sets, static DAG compilation and execution, `--everything`, `--only`, `--jobs`, `--fail-fast`, `--stream`, `--logs`, `--results`, `cimple plan`, `cimple machine`, `cimple run`, and mock repository examples (`examples/one-project`, `examples/monorepo`).
