# cimple Documentation

Index of the specification, guide, formal execution model, mock examples, and architecture decision records for `cimple`.

## Reading Path

- **Start here:** [`README.md`](../README.md) — overview, installation, quick start, Cargo features, and CLI commands.
- **User guide & cookbook:** [`guide.md`](guide.md) — decision guide, four-edge cheat sheet, `.cimple` syntax recipes, templates, matrices, guards, `foreach`, `finally`, and multi-runner CI patterns.
- **Normative specification:** [`spec.md`](spec.md) — complete `.cimple` DSL, configuration schema, pattern matching, git diff rules, `machine` compilation, Rust library API, and CLI specification.

## Reference Manuals & Examples

| Document | Scope |
|---|---|
| [`reference/model.md`](reference/model.md) | Formal mathematical model: per-step primitives, 2×2 dependency matrix, pure boolean two-pass selection algebra ($L \to D \to R$), conditional-guard exact bypass theorem, runtime outcomes, and worked traces. |
| [`../examples/README.md`](../examples/README.md) | Four mock repositories (`one-project`, `monorepo`, `adaptive`, `platform`) with 24 named change scenarios verified end-to-end by `cargo test`. |

## Architecture Decision Records

| ADR | Decision |
|---|---|
| [`adr/0001-two-pass-four-edge-selection-model.md`](adr/0001-two-pass-four-edge-selection-model.md) | Model step dependencies with two orthogonal bits (`follows`/`pulls` -> 4 edges) evaluated by a pure boolean two-pass selection algebra without re-invalidating pulled prerequisites. |
| [`adr/0002-two-phase-conditional-and-unconditional-guards.md`](adr/0002-two-phase-conditional-and-unconditional-guards.md) | Separate bypassable Phase 0 conditional `guard [files]` checks from inline unconditional runtime `guard:` gates with mixed hard/soft `skipped` propagation. |
| [`adr/0003-cimple-dsl-lowering-to-clic-and-machine.md`](adr/0003-cimple-dsl-lowering-to-clic-and-machine.md) | Lower `.cimple` one-to-one into `clic`'s config tree and compile scheduled DAGs directly to static `machine` graphs instead of writing an ad-hoc executor. |
| [`adr/0004-host-agnostic-strict-git-diffs-and-versioned-schemas.md`](adr/0004-host-agnostic-strict-git-diffs-and-versioned-schemas.md) | Stay language- and host-agnostic (`no_env`), refuse ambiguous git diffs loudly, and publish versioned JSON wire outputs (`SCHEMA_VERSION = 1`) with Draft 2020-12 schemas. |

## Code, Agent Bundles & Policies

- **Rust crate:** [`crates/cimple/src/lib.rs`](../crates/cimple/src/lib.rs), [`crates/cimple/src/main.rs`](../crates/cimple/src/main.rs)
- **Repository CI description:** [`ci.cimple`](../ci.cimple)
- **Agent bundles:** [`llms.txt`](../llms.txt), [`llms-full.txt`](../llms-full.txt)
- **Policies:** [`CHANGELOG.md`](../CHANGELOG.md), [`CONTRIBUTING.md`](../CONTRIBUTING.md), [`GOVERNANCE.md`](../GOVERNANCE.md), [`SECURITY.md`](../SECURITY.md)
