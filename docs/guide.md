# `cimple` Guide: Writing `.cimple` Descriptions

This guide shows when to use each `cimple` capability and how to write idiomatic `.cimple` files (`ci.cimple`). For the formal mathematical semantics of selection, dependencies, guards, and runtime outcomes, see [reference/model.md](reference/model.md).

---

## Quick Decision Guide

Ask yourself these five questions when writing a step:

1. **"Which changed files directly invalidate this step?"** Put them in `[./...]` on the header (or reuse a named set from `files:`).
   - *Any file in the repository?* Omit `[...]` when there is no conditional `guard [./...]:` and no `<` invalidating edge (`<(u)` or `<(u)>`).
   - *Never matched directly by files (only when pulled, invalidated, or under `--everything`)?* Write `[]`.
   - *Only triggered when an upstream step invalidates it?* Omit `[...]` when `<(u)` or `<(u)>` is present (defaults to `[]`).
2. **"How does this step relate to an upstream step `u`?"** *(All four wait for `u` whenever both run.)*
   - *Wait only (fail fast on cheap checks; neither pulls nor invalidates):* **`(u)`**
   - *Pull `u` when I run, without `u` triggering me (expensive/targeted consumer):* **`(u)>`**
   - *`u` invalidates me and runs before me, without me pulling `u` on my own edits:* **`<(u)`**
   - *Both: `u` invalidates me AND I pull `u` when I run (full artifact chain):* **`<(u)>`**
3. **"Did a coarse file like a lockfile change and I want a cheap script to inspect the diff?"** Use **`guard [./deps.lock]:`** (runs in Phase 0 before main steps with `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES`).
4. **"Does this step require a runtime precondition (device, tool, environment, or upstream artifact) and skip cleanly if absent?"** Use **`guard:`** with no files (runs inline right before the step's command).
5. **"Am I repeating settings, step structure, or dimensions?"** Use `defaults:`, `template` + `use ... with { ... }`, static `matrix:`, or runtime `foreach:`.

---

## Visual Cheat Sheet for Dependencies

Every dependency sits on the downstream step's header. Two orthogonal arrows sit directly around `(...)` — one character per bit:

```text
  step s  ...  [ < ] (u) [ > ]
                 │         │
                 │         └──  `>` on the right: s PULLS u (Pass 2, hard — cascades `skipped`)
                 └────────────  `<` on the left:  u INVALIDATES s (Pass 1 — arrow points into s)
```

Header clauses always appear in one fixed order (each optional):

```text
  step <name> [use ...] [with { ... }] [files] [<(needs)>] [<(follows)] [(pulls)>] [(after)]:
```

---

## Recipes

### Recipe 1 — Standalone file-triggered checks, file sets, and exclusions

Use `[./...]` for targeted checks, `files:` sets to avoid repeating path lists, `not` to carve out exceptions (evaluated in order), `./"..."` when a path contains spaces, and omit `[...]` on a standalone step when any change should trigger it.

```cimple
files:
  core = [./src/**, ./config.json, not ./src/generated/**]
  docs = [./docs/**, ./README.md]

# Targeted check: runs only when core sources or tests change.
step format [./src/**, ./tests/**]:
  $ ./scripts/check-format.sh

# Broad check with exclusions and re-inclusion (evaluated in order).
step verify [./**, not docs, ./docs/api.spec]:
  $ ./scripts/verify.sh

# Standalone step omitting `[...]`: implicitly `[./**]` (runs on any change).
# Uses no-shell exec: no quoting hazards, no /bin/sh overhead.
step licence:
  $ ["test", "-s", "LICENCE"]
```

---

### Recipe 2 — All four dependency edges in a monorepo (`(u)`, `(u)>`, `<(u)`, `<(u)>`)

Every dependency relationship sits right on the downstream step's header:

```cimple
# Cheap check: runs only on shared code changes.
step shared-tests [./shared/**]:
  $ ./scripts/test-shared.sh

# Invalidate-only `<(shared-tests)`:
# - Editing `./shared/**` triggers `shared-tests` -> invalidates `api-build` (and `api-build` waits).
# - Editing `./api/**` alone runs `api-build` WITHOUT pulling `shared-tests`.
step api-build [./api/**] <(shared-tests):
  $ ./scripts/build-api.sh

step web-build [./web/**] <(shared-tests):
  $ ./scripts/build-web.sh

# Bidirectional `<(api-build)>` (no `[...]` needed):
# runs whenever `api-build` is affected, and always materializes `api-build` first.
step api-tests <(api-build)>:
  $ ./scripts/test-api.sh

step web-tests <(web-build)>:
  $ ./scripts/test-web.sh

# Pull-only `(api-build)>`:
# - Editing `./bench/**` pulls `api-build` first, then runs `slow-bench`.
# - Editing `./api/**` does NOT run `slow-bench`.
step slow-bench [./bench/**] (api-build)>:
  $ ./scripts/bench-api.sh

# Combines `<(...)>` with wait-only `(...)`:
# - Editing `./api/**` runs: `api-build` -> `api-tests`, pulls `web-build` (not `web-tests`), then `end-to-end`.
# - Editing `./e2e/**` pulls `api-build` and `web-build` (not unit tests or `shared-tests`), then runs `end-to-end`.
step end-to-end [./e2e/**] <(api-build, web-build)> (api-tests, web-tests):
  $ ./scripts/e2e.sh
```

---

### Recipe 3 — Setup-only prerequisite (`[]`) and manual/scheduled step (`[]`)

Use explicit `[]` when a step should **never** match files on its own: either it is only materialized when pulled by a dependent (`(u)>` or `<(u)>`), or it only runs under `--everything`.

```cimple
# Never runs on its own; pulled automatically whenever `integration-tests` runs.
step start-fixtures []:
  $ ./scripts/start-fixtures.sh

step integration-tests [./integration/**] (start-fixtures)>:
  $ ./scripts/run-integration.sh

# Never runs on normal changes; runs with `--everything` (or `--everything --only full-audit`).
step full-audit []:
  $ ./scripts/full-audit.sh
```

---

### Recipe 4 — Conditional guard (`guard [./...]:`) vs. unconditional guard (`guard:`)

Use `guard [./...]:` with `CIMPLE_MERGE_BASE` to inspect diffs of coarse files in Phase 0 **before** any upstream build runs (and pass `cimple plan --resolve-guards` on multi-runner planners to evaluate Phase 0 guards once before provisioning worker machines). Use `guard:` without files for runtime preconditions (runs inline after predecessors).

```cimple
step build [./core/**]:
  $ ./scripts/build.sh

# Conditional guard: editing `./core/**` runs directly (guard bypassed).
# Editing only `./deps.lock` runs the guard FIRST (before `build`); if it exits 1,
# `suite-heavy` skips and `build` never runs.
step suite-heavy [./core/**] <(build)>:
  guard [./deps.lock]:
    timeout = 30s
    skip_on = [exit 1]
    $ git diff "$CIMPLE_MERGE_BASE" -- deps.lock | grep -q 'heavy'
  $ ./scripts/test-heavy.sh

# Unconditional guard: checked right before `device-tests` runs (after `build` passes).
# When no device is attached, `device-tests` skips cleanly without failing the run.
step device-tests [./kernels/**] <(build)>:
  guard:
    skip_on = [exit 1, output "no-device"]
    $ ./scripts/check-device.sh
  $ ./scripts/test-device.sh

# Wait-only `(device-tests)`: if `./report/**` changed and `device-tests` skipped,
# `summary-check` STILL runs (no `>` pull edge, so only failure blocks it).
step summary-check [./report/**] (device-tests):
  $ ./scripts/check-report.sh
```

---

### Recipe 5 — Defaults, templates, and matrices

Use `defaults:` for repository-wide settings, `template` for reusable step blueprints, and `matrix:` for static cross-products or coupled rows. Always forward matrix parameters into templates explicitly via `with { ... }`.

```cimple
defaults:
  timeout = 10m
  retries = 1
  meta = { pool = "standard" }

# Reusable blueprint with required param `svc` and optional default `level`.
template service params svc with { level = "1" } [./services/{{svc}}/**, ./shared/**]:
  dir = ./services/{{svc}}
  env = { SERVICE = "{{svc}}", LEVEL = "{{level}}" }

# Inherits `service` and supplies the command plus a reusable matrix.
template service-check use service with { svc = "{{svc}}" }:
  matrix:
    axes:
      svc = [api, web]
  $ ./scripts/check.sh

# Bodyless step inherits `service-check`'s matrix directly:
# expands to `lint-api` and `lint-web`.
step lint use service-check with { level = "2" }

# Coupled matrix rows + axis + named exclusion:
# expands to `suite-alpha-fast`, `suite-alpha-heavy`, `suite-beta-fast`.
step suite [./core/**]:
  matrix:
    axes:
      target = [alpha, beta]
    rows:
      fast = { workers = "4", pool = "standard" }
      heavy = { workers = "1", pool = "large" }
    exclude:
      no-heavy-beta = { target = beta, rows = heavy }
  meta = { pool = "{{pool}}" }
  $ ./scripts/suite.sh --target {{target}} --workers {{workers}}
```

---

### Recipe 6 — Dynamic fan-out (`foreach:`)

Use `foreach:` when the list of parallel jobs is only known at runtime (such as generated shards or workspace manifests).

```cimple
step build [./core/**]:
  $ ./scripts/build.sh

step shards [./core/**, ./shards.json] <(build)>:
  foreach:
    format = json-records
    fields = { path = text, workers = number }
    timeout = 30s
    $ ["cat", "shards.json"]
  $ ./scripts/run-shard.sh "{{path}}" "{{workers}}"
```

---

### Recipe 7 — Multi-command steps, multi-line scripts (`$:`), advisory checks, groups, and `finally`

Each `$` line is a fail-fast command in one shell (`&&`); a `$:` block is one multi-line shell script (dedented from its first non-blank line, run as `/bin/sh` reads it); `groups:` name step collections for headers and `--only`; `finally` runs post-run teardown.

```cimple
groups:
  quick = [format, lint]

step format [./src/**]:
  $ ./scripts/check-format.sh

step lint [./src/**]:
  $ ./scripts/lint.sh

step check-notes [./notes/**]:
  # Sequential fail-fast commands in one shell (first failure stops).
  $ ./scripts/check-headers.sh
  # Single multi-line shell script (dedented from first non-blank line).
  $:
    for f in notes/*.md; do
      test -s "$f" || exit 1
    done
  $ echo 'all notes verified'

# Advisory check: failure is reported as `failed (allowed)` and blocks nothing.
step experimental-lint [./src/**] (@quick):
  allow_failure = true
  $ ./scripts/experimental-lint.sh

# Runs after main phase finishes (pass or fail), ONLY if at least one main step ran.
finally cleanup:
  $ ./scripts/stop-fixtures.sh

# Runs ONLY if a main step failed (never on pass or allowed-failure).
finally dump-diagnostics on failure:
  $ ./scripts/collect-logs.sh
```

---

### Recipe 8 — Layering overrides across files and formatting

Pass multiple `-c` files (`cimple run -c ci.cimple -c fast.cimple --base main`, mixing `.cimple`, `.toml`, and `.json` freely). A later file only names the fields it overrides (and can clear a list with `[]`, `<()>`, `<()`, `()>`, or `()`):

```cimple
# fast.cimple: layered over ci.cimple for quick local iteration
fail_fast = true
stream = true

step suite:
  retries = 0
  timeout = 2m
```

Keep `.cimple` files canonical with `cimple fmt`:

```text
cimple fmt ci.cimple              # format in place (2-space indent by default)
cimple fmt --check ci.cimple      # fail with status 1 if not formatted
cimple fmt --indent 4 ci.cimple   # customize indentation width
cimple fmt - < ci.cimple          # format stdin to stdout
```

---

### Git history depth tip for large repositories

`cimple` computes changed files with `git merge-base <base> HEAD` and refuses with status `125` if `<base>` is not reachable in the local checkout:

- When `HEAD` is a **merge commit** whose first parent is `<base>` (common for pull-request merge refs), a shallow checkout of **depth `2`** fetches `HEAD` and both parents (`<base>` and the branch tip), so `git merge-base <base> HEAD` resolves cleanly without downloading full repository history.
- When `HEAD` is an **unmerged branch tip**, fetch enough history to reach the common ancestor with `<base>` (or full history), and use `--everything` on pushes where every step should run regardless of git history.
