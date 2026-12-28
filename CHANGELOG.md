# Changelog

Notable changes to `cimple` across its `.cimple` DSL, selection planner, Rust library, JSON schemas, and CLI.

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning 2.0.0](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-27

Initial public pre-release.

### Added
- **`.cimple` DSL and multi-format layering:** Indentation-structured `.cimple` configuration language with dedicated `./`/`../`/`/` path syntax, `not` exclusions, fixed-order headers, `$` / `$:` / `$ [...]` commands, comment-preserving canonical formatting (`format_dsl`, `cimple fmt [--check] [--indent N]`), and seamless `.cimple`/`.toml`/`.json` chaining via `clic::ConfigFormat` (`x-tangent-lab-clic 0.1.0`).
- **Four-edge two-pass selection model & guards:** Pure boolean two-pass selection (`L -> D -> R`) across `after` `(u)`, `pulls` `(u)>`, `follows` `<(u)`, and `needs` `<(u)>`; ordered include/exclude globs with `[files]` sets; `[groups]` step groups; `[defaults]`; composable `[template.*]` inheritance (`use`/`with`, including template-level `matrix`); static `matrix` (`axes`, coupled `rows`, named `exclude`); two-phase conditional `guard [files]` checks with exact bypass and `CIMPLE_BASE`/`CIMPLE_MERGE_BASE`/`CIMPLE_MATCHED_FILES`; inline unconditional `guard:` gates with mixed hard/soft `skipped` propagation; and planner-side guard resolution (`Steps::resolve_plan`, `cimple plan --resolve-guards`).
- **Compiled `machine` execution, `foreach`, and `finally`:** Compiles scheduled graphs into verified static `machine` modules (`x-tangent-lab-machine 0.1.0`) with dynamic parallel `foreach` fan-out (`json-list` and typed `json-records`), end-of-run `finally` phases (`on = "always" | "failure"`), `allow_failure`, per-step `dir`/`env`/`timeout`/`retries`, opaque `meta` labels, `--only`, `--jobs`, `--fail-fast`, `--stream`, `--logs`, `--results`, and Unix `SIGINT`/`SIGTERM` process-group cancellation.
- **Offline tooling & versioned wire contracts:** `cimple check [--json]`, `cimple show [--only ...]`, `cimple plan`, `cimple machine [--phase main|guard]`, `cimple schema [--target config|plan|report|show]` (Draft 2020-12), `SCHEMA_VERSION = 1`, `#[non_exhaustive]` public API types, and four end-to-end mock repositories (`examples/`).
- **Documentation & release hygiene:** Dual `MIT OR Apache-2.0` licensing, specification, cookbook guide, formal mathematical model, ADRs (`docs/`), architecture diagram, agent-readable bundles (`llms.txt`, `llms-full.txt`), `deny.toml` policy, hosted Linux/macOS CI, and keyless crates.io OIDC + SLSA-attested binary releases.
