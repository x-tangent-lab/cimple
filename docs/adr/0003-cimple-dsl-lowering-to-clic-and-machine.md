# ADR 0003: `.cimple` DSL Lowering to `clic` and Compilation to `machine`

Scope: Explains why `.cimple` lowers one-to-one into `clic`'s format-agnostic configuration tree and why `cimple` compiles execution graphs into static `machine` modules instead of implementing its own runner.

## Status

Accepted

## Context

Large TOML CI descriptions become verbose with repeated `[step.<name>.matrix.axes]` headers and string-escaped shell scripts, while custom YAML/DSL parsers often diverge semantically from TOML/JSON overrides and lose file/line error provenance. Separately, writing a bespoke parallel DAG executor with timeouts, retries, process-group cancellation, dynamic fan-out, and `finally` phases duplicates a state-machine runtime.

## Decision

1. **One-to-one lowering via `clic::ConfigFormat`:** `.cimple` introduces zero separate execution semantics. `CimpleFormat` parses `.cimple` into the exact same `clic::tree::Table` as `.toml` and `.json`, preserving byte-level file and line provenance so `-c base.cimple -c override.toml base=main` layers seamlessly.
2. **Comment-preserving canonical formatter (`cimple fmt`):** The DSL lexer and parser retain trivia so `cimple fmt` normalizes layout canonically while preserving comments and command text byte-for-byte.
3. **Compile schedules to static `machine::syntax::Module`:** Scheduled steps, parameterized `matrix` definitions, nominal `matrix.rows` records, Phase 0 guard graphs, inline `guard` branch-conditional gates, dynamic `foreach` (`for E in ITEMS`), retries, timeouts, `--fail-fast`, and `finally` phases compile directly to canonical `.machine` modules verified by `machine::Program::check` and executed by `machine::Flat::run_with`.
4. **Inspectable intermediate output (`cimple machine`):** Users and offline tests (`cimple check`) can inspect and validate the exact compiled `.machine` text for both `--phase main` and `--phase guard` without running any command.

## Alternatives Considered

- **TOML/JSON only:** rejected for large monorepo pipelines where repeated table headers and escaped multi-line scripts hurt readability and reviewability.
- **Custom thread-pool step runner inside `cimple`:** rejected because `machine` already provides statically verified parallel DAGs, branch-conditional gates, dynamic `for` fan-out, visit-capped retries, work timeouts, and Unix process-group cancellation.

## Consequences

- The CLI can do nothing the library cannot; `.cimple`, `.toml`, `.json`, and Rust `Description` structs share one validation and planning pipeline.
- Every execution-order, skip-propagation, retry, timeout, and cancellation guarantee inherits `machine`'s static verification and process-group hygiene.

## Reversal Threshold

Revisit only if an execution requirement (such as persistent cross-run caching or remote worker RPC inside the executor) falls outside static `machine` graph semantics.
