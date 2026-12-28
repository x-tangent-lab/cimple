# ADR 0002: Two-Phase Conditional Guards and Inline Unconditional Guards

Scope: Explains why `cimple` separates coarse-file conditional guards (`guard [files]`, Phase 0) from runtime unconditional guards (`guard:`, inline) and how bypass and skip propagation work.

## Status

Accepted

## Context

Coarse shared files like lockfiles (`Cargo.lock`, `uv.lock`) touch dozens of packages even when only one package's dependency changed. Path globs alone cannot inspect file diffs, yet running full per-package jobs just to exit early wastes runners and time. Conversely, runtime preconditions (e.g., GPU hardware or generated artifacts) cannot be decided before upstream build steps finish.

## Decision

1. **Conditional guards (`guard [files]`):** When `guard.files` is non-empty, the guard runs in **Phase 0** before any main step executes, receiving `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES`. Its outcome (`run` vs. `skip_on`) feeds directly into Equation 1 ($L(s)$) before final DAG compilation.
2. **Exact bypass theorem:** `cimple` skips executing a conditional guard whenever its outcome cannot alter the required set $R$ (for example, $s$ already matched its own `files`, an upstream invalidator already marked $s$ dirty, a downstream puller already required $s$, or `--everything` is active).
3. **Planner-side resolution (`cimple plan --resolve-guards`):** Distributed runners can resolve all pending Phase 0 guards once on a lightweight planner host (`Steps::resolve_plan`), emitting a final `Plan` with `pending_guards: []` before provisioning worker machines.
4. **Unconditional guards (`guard:` without `files`):** Always run inline right before the step's command. A matching `skip_on` cascades `skipped` along pulling edges (`needs`, `pulls`) while letting non-pulling dependents (`follows`, `after`) proceed via `machine` branch-conditional edges (`dep(@ok | skipped)`).

## Alternatives Considered

- **Running lockfile guards inline inside main execution:** rejected because a planner distributing work across cloud VMs would have to boot every candidate runner before learning it was a no-op.
- **Treating `skipped` identically to `@fail` or `@ok` on all edges:** rejected because pulling consumers lack the skipped producer's artifacts while wait-only/invalidate-only consumers should not be blocked by an optional skipped step.

## Consequences

- Lockfile-only changes resolve hundreds of package guards in seconds on a single planner machine and boot zero wasted workers.
- Mixed hard/soft skip semantics are enforced statically by the compiled `machine` graph rather than ad-hoc runtime flags.

## Reversal Threshold

Revisit only if conditional guards need to depend on outputs produced by main-phase steps (which today belongs in an inline unconditional `guard:` or dynamic `foreach:`).
