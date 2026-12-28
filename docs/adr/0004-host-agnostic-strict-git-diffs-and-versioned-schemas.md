# ADR 0004: Host-Agnostic Execution, Strict Git Diffs, and Versioned JSON Schemas

Scope: Explains why `cimple` reads zero host environment variables, refuses unresolvable git diffs loudly with exit code `125`, and stamps `schema_version = 1` with Draft 2020-12 JSON Schemas.

## Status

Accepted

## Context

CI tools frequently embed host-specific heuristics (reading `GITHUB_BASE_REF`, emitting GitHub Actions `::group::` markers, or silently falling back to "run everything" when a shallow clone lacks merge-base history). Those shortcuts break portability across CI providers, hide misconfigured checkouts behind silent full-suite runs, and leave downstream orchestrators parsing unversioned JSON.

## Decision

1. **Zero host knowledge (`#[clic(no_env)]`):** `cimple` reads no environment variables, detects no CI provider, and emits plain host-neutral output. Callers explicitly pass `--base <commit>` or `--everything`.
2. **Strict git merge-base diffs:** `cimple` asks git for the repository root, `git merge-base <base> HEAD`, tracked changes (`--no-renames -z`), and untracked non-ignored files. If `base` starts with `-`, does not exist, or has no common ancestor (such as an overly shallow clone or unrelated history), `cimple` refuses loudly with exit code `125` and a clear remediation message instead of guessing.
3. **Versioned wire contracts and self-describing schemas:** Every JSON document (`Plan`, `Report`, `CheckReport`, `Resolved`) includes `"schema_version": 1` (`SCHEMA_VERSION = 1`), and `cimple schema --target config|plan|report|show` emits canonical Draft 2020-12 JSON Schemas offline.
4. **Forward-compatible `#[non_exhaustive]` library types:** Public output/report structs, options structs, and enums are `#[non_exhaustive]` while input description structs remain open for `..Default::default()` construction.

## Alternatives Considered

- **Auto-detecting `GITHUB_BASE_REF` / `CI_MERGE_REQUEST_DIFF_BASE_SHA`:** rejected because implicit host coupling makes local reproduction diverge from CI and ties `cimple` to specific vendors.
- **Falling back to `--everything` on shallow-clone `merge-base` failures:** rejected because silent fallback masks broken fetch depths in CI workflows and wastes compute unnoticed.

## Consequences

- Pipelines behave identically on developer laptops, GitHub Actions, GitLab CI, Buildkite, or bare servers.
- External schedulers, summary renderers, and editor/agent tools can validate configuration and wire outputs directly against `cimple schema`.

## Reversal Threshold

Revisit only if a future major version (`2.0`) introduces an explicit opt-in host adapter crate outside `cimple`'s core scope.
