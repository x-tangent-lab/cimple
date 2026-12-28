# ADR 0001: Two-Pass Four-Edge Selection Model

Scope: Explains why `cimple` models dependencies with four orthogonal edge kinds (`after`, `pulls`, `follows`, `needs`) and evaluates selection with a two-pass pure boolean algebra ($L \to D \to R$).

## Status

Accepted

## Context

Conventional CI tools collapse execution ordering, downstream change invalidation, and upstream artifact pulling into a single `needs` edge. In real monorepos that conflation causes two opposite failures:

- Cheap checks block or pull unrelated slow builds when you only want fail-fast ordering.
- Expensive targeted suites (benchmarks, end-to-end tests) either fail to pull the build artifacts they need on clean runners, or spuriously run on every library change if wired with a bidirectional edge.

## Decision

1. **Factor dependencies into two orthogonal bits (all four wait when both run):**
   - **Downstream invalidation ($I$, Pass 1, `<` on left):** `follows` (`<(u)`) and `needs` (`<(u)>`) propagate dirty status forward from $u$ to $s$.
   - **Upstream pull ($P$, Pass 2, `>` on right):** `pulls` (`(u)>`) and `needs` (`<(u)>`) pull $u$ backward when $s$ is required, and cascade `skipped` when $u$ is skipped by an unconditional guard.
   - **Wait-only (`after`, `(u)`):** orders $u$ before $s$ when both run, without invalidating, pulling, or cascading `skipped`.
2. **Evaluate selection in two strict non-iterating passes:**
   - Pass 1 propagates dirty status forward along $I$ ($D(s)$).
   - Pass 2 propagates required status backward along $P$ ($R(s)$) without re-running Pass 1, so pulling a build $u$ for step $s$ never drags in unrelated siblings that merely follow $u$.
3. **Preserve transitive reachability across skipped intermediates:** When building the execution DAG for any subset (including `--only`), transitive reduction preserves both wait reachability ($W$) and pulling reachability ($P$) without redundant edges.

## Alternatives Considered

- **Single `needs` edge:** rejected because it cannot separate fail-fast ordering (`after`), targeted artifact pulling (`pulls`), and change propagation (`follows`).
- **Fixed-point alternating invalidation and pull:** rejected because pulling an upstream build for one targeted suite would spuriously invalidate every other downstream consumer of that build.

## Consequences

- Every real CI relationship (fail-fast gate, clean-runner artifact pull, shared-library invalidation, full build-test chain) maps directly to one exact edge with simple boolean equations (see [`docs/reference/model.md`](../reference/model.md)).
- The `--only` filter intersects with $R$ without re-pulling excluded prerequisites, enabling clean multi-runner sharding from a single `cimple plan`.

## Reversal Threshold

Revisit only if a common selective-CI graph requires a third independent propagation axis that cannot be modeled cleanly with the four edges and explicit step groups.
