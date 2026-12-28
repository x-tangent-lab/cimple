# `cimple` Step Execution Model

This document defines the mathematical semantics of step selection, the four-edge dependency model, conditional and unconditional guards, and runtime outcomes in `cimple`. For practical `.cimple` recipes and when to choose each construct, see [../guide.md](../guide.md).

---

## 1. Per-Step Primitives

After templates, defaults, step groups, and matrices are expanded, a description defines a finite set of concrete steps $S$. Every concrete step $s \in S$ has:

| Symbol | `.cimple` / Config field | Meaning |
| --- | --- | --- |
| $F(s)$ | `[./...]` / `files` | Direct file-trigger rules (ordered includes, `not` / `!` excludes, and file-set references). |
| $G(s)$ | `guard [./...]:` / `guard.files` | Optional coarse file-trigger rules for a **conditional guard** (empty if unguarded, or if the guard is unconditional). |
| $P_F(s)$ | Conditional `guard [./...]:` | File-change predicate evaluated in the guard phase (`1` = input changed / run, `0` = matched `skip_on` / clean, or failure/timeout). Present iff $G(s) \neq \emptyset$. |
| $P_R(s)$ | Unconditional `guard:` (no files) | Runtime precondition checked inline right before $s$'s command (`run`, `skip`, or failure/timeout). Present iff $s$ declares a guard with $G(s) = \emptyset$. |
| $W(s) \subseteq S$ | `(u)`, `(u)>`, `<(u)`, `<(u)>` (`after` $\cup$ `pulls` $\cup$ `follows` $\cup$ `needs`) | Execution-order predecessors: if both $u \in W(s)$ and $s$ run, $s$ waits for $u$. The directed graph $(S, W)$ is acyclic. |
| $I(s) \subseteq W(s)$ | `<(u)`, `<(u)>` (`follows` $\cup$ `needs`) | Downstream invalidation predecessors (Pass 1). Write $a \le_I b$ when $a = b$ or $b$ is transitively invalidated by $a$. |
| $P(s) \subseteq W(s)$ | `(u)>`, `<(u)>` (`pulls` $\cup$ `needs`) | Hard upstream pull predecessors (Pass 2). Write $a \le_P b$ when $a = b$ or $b$ transitively pulls $a$. |
| $\text{allow}(s)$ | `allow_failure` | Whether failure or timeout becomes `allowed-failure` instead of `failed`. |
| $\text{phase}(s)$ | `step` vs `finally on always\|failure` | Main phase, `finally (always)`, or `finally (failure)`. |

### The 2×2 Dependency Matrix (declared on downstream step $s$)

Every dependency edge wraps upstream step names in `(...)` and places $u \in W(s)$ (if both $u$ and $s$ run, $s$ waits for $u$). Two orthogonal arrows sit directly around `(...)`:

```text
  step s  ...  [ < ] (u) [ > ]
                 │         │
                 │         └──  `>` on the right: s PULLS u (Pass 2, hard — cascades `skipped`)
                 └────────────  `<` on the left:  u INVALIDATES s (Pass 1 — arrow points into s)
```

| `.cimple` syntax | Field on step $s$ | Waits for $u$ ($W$) | $u$ invalidates $s$ (Pass 1, $I$) | $s$ pulls $u$ (Pass 2, $P$) | On $u$ `skipped` | Typical role |
| --- | --- | --- | --- | --- | --- | --- |
| `(u)` | `after` | Yes | No | No | $s$ still runs | **Wait only:** fail fast on cheap checks without pulling or invalidating. |
| `(u)>` | `pulls` | Yes | No | **Yes** | $s$ skips | **Pull only:** materialize $u$ whenever $s$ runs, without $u$ triggering $s$ (e.g. a slow benchmark pulling a build). |
| `<(u)` | `follows` | Yes | **Yes** | No | $s$ still runs | **Invalidate only:** $u$ triggers $s$ (and $s$ waits for $u$), without $s$ pulling $u$ on $s$-only edits (e.g. a service build invalidated by shared library tests). |
| `<(u)>` | `needs` | Yes | **Yes** | **Yes** | $s$ skips | **Bidirectional:** full artifact chain — $u$ invalidates $s$ and $s$ pulls $u$ (e.g. tests or packaging bound to a build). |

### Conditional vs. Unconditional Guards

| Guard kind | Declaration | Meaning | When it runs | Bypassable? |
| --- | --- | --- | --- | --- |
| **Conditional** (change guard) | `guard` with non-empty `guard.files` | A coarse file changed; decide whether $s$'s inputs actually changed. | Phase 0 (guard phase), before main steps | **Yes**, whenever its outcome cannot change the required set (Section 3), or under `--everything` / config change. |
| **Unconditional** (runtime guard) | `guard` with empty `guard.files` | Check a runtime precondition (hardware, tool, environment, or upstream artifact) right before $s$ executes. | Inline inside the main or `finally` phase, after $s$'s predecessors finish | **Never** — always runs whenever $s$ is scheduled. |

When `cimple` executes a conditional guard, it injects three read-only environment variables into that guard's process (without `cimple` itself ever reading any host environment variable):

- `CIMPLE_BASE`: the `--base` ref passed by the caller.
- `CIMPLE_MERGE_BASE`: the resolved commit SHA from `git merge-base <base> HEAD` (the exact commit `cimple` diffed against).
- `CIMPLE_MATCHED_FILES`: newline-separated repository-relative paths of the changed files that matched $G(s)$.

### Implicit `files` Rule

When `files` is omitted on a step (and no `use` template supplies `files`):

- If $G(s) \neq \emptyset$ (conditional guard) **or** $I(s) \neq \emptyset$ (`follows` or `needs` is non-empty), then $F(s) = \emptyset$ (the step is triggered only through its guard or its invalidators).
- Otherwise (no template `files`, no conditional guard, and no invalidating edge — including standalone steps or steps with only `after` / `pulls`), $F(s) = [\text{"**"}]$ (matches any change).
- Writing `files = []` explicitly always sets $F(s) = \emptyset$ (never matched directly by files; runs only when pulled, invalidated, or under `--everything`).

---

## 2. Selection Algebra (Pure Boolean $\{0, 1\}$)

Given changed repository paths $\Delta$, let $m_F(s) \in \{0, 1\}$ indicate whether $\Delta$ matches $F(s)$, and let $m_G(s) \in \{0, 1\}$ indicate whether $\Delta$ matches $G(s)$ ($0$ when $G(s) = \emptyset$).

Selection is governed by **three pure boolean equations**, evaluated independently within the main phase and within the `finally` phase:

### Equation 1 — Local Input Change $L(s) \in \{0, 1\}$

Did $s$'s own inputs change (before considering invalidation edges)?

$$L(s) = m_F(s) \lor \big(m_G(s) \land P_F(s)\big)$$

- If $m_F(s) = 1$, $L(s) = 1$ immediately.
- If $m_F(s) = 0$ and $m_G(s) = 1$, $P_F(s)$ decides whether $L(s) = 1$ or $0$.
- Otherwise $L(s) = 0$. An unconditional guard $P_R(s)$ does **not** appear in Equation 1 — it is a runtime gate, not a file trigger.

### Equation 2 — Pass 1: Downstream Invalidation ("is $s$ affected?")

Evaluate in topological order (roots to leaves) along invalidation edges $I$ (`follows` $\cup$ `needs`) only:

$$D(s) = L(s) \lor \bigvee_{u \in I(s)} D(u)$$

- Even when $m_F(s) = 0$ and $L(s) = 0$, $s$ becomes affected ($D(s) = 1$) whenever any invalidator $u \in I(s)$ is affected.
- Non-invalidating edges (`after` and `pulls`) do not participate in Pass 1.

### Equation 3 — Pass 2: Upstream Pull ("is $s$ required to run?")

Evaluate in reverse topological order (leaves to roots) along pull edges $P$ (`pulls` $\cup$ `needs`) only:

$$R(s) = D(s) \lor \bigvee_{d \,:\, s \in P(d)} R(d)$$

- If a downstream step $d$ is affected ($D(d) = 1$), every transitive pull prerequisite $s \le_P d$ is pulled in ($R(s) = 1$) so clean runners materialize $s$ first.
- Pass 2 **never** re-runs Pass 1: pulling $s$ upstream does not mark $s$ as affected and does not invalidate unrelated siblings downstream of $s$.
- Non-pulling edges (`after` and `follows`) do not participate in Pass 2.

### Special Modes and Diff Failure

- Under `--everything`, or when a `-c` configuration file (or its in-repo symlink target) changed, Equations 1–3 are bypassed and $R(s) = 1$ for every $s \in S$. No conditional guard runs; unconditional guards still run inline.
- **Git diff failure is an error (exit 125):** if `--everything` is not set and git cannot resolve `--base` or compute `git merge-base <base> HEAD` and the diff (not inside a git repository, unknown `--base` ref, shallow clone without a common ancestor, or `--base` starting with `-`), `cimple` fails explicitly instead of guessing.

---

## 3. Exact Short-Circuit Evaluation of Conditional Guards

Because conditional guards $P_F(s)$ run commands, `cimple` executes only those whose answer can change the final required set.

### Step 1 — Static Lower Bound (Zero Commands)

Evaluate Equations 1–3 with every $P_F(s) = 0$:

$$L_0(s) = m_F(s), \qquad D_0(s) = L_0(s) \lor \bigvee_{u \in I(s)} D_0(u), \qquad R_0(s) = D_0(s) \lor \bigvee_{d \,:\, s \in P(d)} R_0(d)$$

### Step 2 — Undecided Conditional Guards $U$ (Exact Bypass Theorem)

Because Equations 1–3 are monotone in $P_F$, setting $P_F(s) = 1$ can change $R(x)$ from $0$ to $1$ for some step $x$ **if and only if** $s \in U$:

$$U = \{\, s \in S \mid G(s) \neq \emptyset \land m_G(s) = 1 \land \exists\, d \in S : s \le_I d \land R_0(d) = 0 \,\}$$

- **Proof sketch.** Flipping $L(s)$ from $0$ to $1$ can raise $D(d)$ from $0$ to $1$ only for steps $d$ with $s \le_I d$, which in turn raises $R(x)$ for $x \le_P d$. If every $d$ with $s \le_I d$ already satisfies $R_0(d) = 1$, then every $x \le_P d$ already satisfies $R_0(x) = 1$ (since $R_0$ is closed downward under $\le_P$), so $P_F(s)$ cannot alter $R$ regardless of other guards. Conversely, if some $d \ge_I s$ has $R_0(d) = 0$, then when all other undecided guards return $0$, $R(d) = P_F(s)$, so $P_F(s)$ strictly decides $R(d)$.
- In particular, whenever $D_0(s) = 1$ (either $m_F(s) = 1$ or an invalidator of $s$ is statically dirty), every $d \ge_I s$ already has $R_0(d) = 1$, so $s \notin U$ and $s$'s conditional guard is bypassed.
- If $s$ is statically pulled ($R_0(s) = 1$) and has no unrequired $I$-dependent (for example, `slow-bench` with `pulls = ["build"]`), $s$'s guard is bypassed. If $s$ *does* have an unrequired $I$-dependent (Trace F below), $s$'s guard still runs to decide whether that dependent becomes affected.
- **Refinement under `--only`:** restrict $d$ to steps for which some $x \in \text{only}$ satisfies $x \le_P d$ and $R_0(x) = 0$ (any $s$ that cannot reach an unrequired step in `--only` via an $I$-path down to $d$ and a $P$-path up to $x$ is bypassed). In addition, if the main static lower bound is empty and an implicit-`["**"]` `finally` step (or a step reachable from it) is in `--only` with $R_0 = 0$, any main conditional guard $s$ with $m_G(s) = 1$ remains in $U$ because triggering any main step unlocks implicit `finally` steps.

### Step 3 — Guard Phase (Phase 0, Only When $U \neq \emptyset$)

All conditional guards in $U$ run in parallel via `machine` (`dir`, `env`, `timeout`, `--jobs`, `--logs`, and cancellation apply natively, with `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES` injected):

- Guard exits `0` (not matching `skip_on`) $\implies$ $P_F(s) = 1$ ($L(s) = 1$).
- Guard matches `skip_on` $\implies$ $P_F(s) = 0$ ($L(s) = 0$). If $s$ ends up with $R(s) = 0$, $s$ is reported as **`skipped`**; if another step pulls $s$ in ($R(s) = 1$), $s$ still executes in the main phase.
- Guard fails or times out:
  - If $\text{allow}(s) = \text{false}$: $s$ ends **`failed`** (its command does not run), and every step transitively waiting on $s$ along $W$ ends **`blocked`**. Under `--fail-fast`, the main phase is skipped and `finally` (`on = "always"` and `on = "failure"`) runs immediately.
  - If $\text{allow}(s) = \text{true}$: $s$ ends **`allowed-failure`** (its command does not run, the run does not fail, dependents are not blocked, and $L(s) = 0$).

### Step 4 — Final Schedule

Re-evaluate Equations 1–3 with the resolved $L(s) \in \{0, 1\}$. Let $S_{\text{req}} = \{ s \in S \mid R(s) = 1 \}$, removing any $s$ that already ended `failed` or `allowed-failure` in Phase 0 and any step waiting transitively on a Phase 0 failure. When `--only` is given, the scheduled set is $S_{\text{req}} \cap \text{only}$ (excluded prerequisites are never re-pulled).

---

## 4. Execution Order & Runtime Outcomes

Within each phase (main steps first, then `finally` steps after main completes):

- **Minimal wait and pull DAG:** every scheduled step $s$ waits for a minimal subset of scheduled predecessors that preserves **both** wait reachability ($W$) and pulling reachability ($P$) without redundancy (a direct pulling edge $u \to s$ is never dropped in favor of a longer path that traverses a non-pulling edge, because a non-pulling hop does not propagate `skipped`).
- **Unconditional guard $P_R(s)$:** when present on $s$, executes inline right before $s$'s command once all predecessors of $s$ finish. It is never bypassed.
- **Hard (`needs`, `pulls`) vs. soft (`follows`, `after`) handling of `skipped`:**
  - If $u$ ends `skipped` (via $P_R(u)$ or via cascade-skip), every $c$ with $u \in P(c)$ (`needs` or `pulls`) cascade-skips (`skipped`).
  - Any $b$ waiting on $u$ only through non-pulling edges (`after` or `follows`) still runs; only `failed` or `blocked` on $u$ blocks $b$.

### Outcome Table

| Condition | Outcome of $s$ | Blocks dependents? | Fails the run? |
| --- | --- | --- | --- |
| $R(s) = 0$ and no conditional guard ran on $s$ | `not-needed` | No | No |
| Conditional guard matched `skip_on` and $R(s) = 0$ | `skipped` | No | No |
| Any predecessor in $W(s)$ ended `failed` or `blocked` | `blocked` | Yes | *(upstream failed)* |
| Unconditional guard matched `skip_on` | `skipped` | Cascades `skipped` along pulling edges $P$ only | No |
| Any predecessor in $P(s)$ ended `skipped` (from unconditional guard) | `skipped` | Cascades `skipped` along pulling edges $P$ only | No |
| Guard or command fails/times out and $\text{allow}(s) = \text{false}$ | `failed` | Yes | Yes |
| Guard or command fails/times out and $\text{allow}(s) = \text{true}$ | `allowed-failure` | No | No |
| Command exits `0` | `passed` | No | No |

### Phase Transition (`step` $\to$ `finally`)

- `finally` steps whose `files` defaulted implicitly to `["**"]` stay **`not-needed`** whenever **zero main steps actually ran or failed** (no main step matched and every main conditional guard returned `skip`), unless `--everything` is set.
- `finally` steps with `on = "always"` run after the main phase completes, whether main passed or failed (including after `--fail-fast`).
- `finally` steps with `on = "failure"` run only if at least one main step (or main Phase 0 guard) ended `failed` (not `allowed-failure`, not `skipped`); otherwise they are reported as `not-needed`.

### Offline Commands (`cimple plan` and `cimple machine`)

- **`cimple plan`** executes no commands: it reports statically required steps ($R_0 = 1$), lists undecided conditional guards in `pending_guards` ($U$), marks each step in $U$ with `guard_pending: true`, and marks steps that become required only if $U$ triggers with `conditional: true`.
- **`cimple machine [--phase main|guard]`** executes no commands: when $U = \emptyset$, `--phase main` (default) prints the exact `.machine` file that `cimple run` executes. When $U \neq \emptyset$, `--phase guard` prints the Phase 0 guard-resolution machine for $U$, while `--phase main` prints the optimistic main machine assuming $U$ triggers (and notes the pending guards on stderr).

---

## 5. Worked Traces

### Trace A — Monorepo Using All Four Edge Types

```text
shared-tests   [./shared/**]
api-build      [./api/**]     <(shared-tests)
web-build      [./web/**]     <(shared-tests)
api-tests                     <(api-build)>
web-tests                     <(web-build)>
slow-bench     [./bench/**]   (api-build)>
end-to-end     [./e2e/**]     <(api-build, web-build)> (api-tests, web-tests)
```

**Change 1: `api/code.txt` changed**

| Step | $L$ | Pass 1 ($D$) | Pass 2 ($R$) | Result |
| --- | --- | --- | --- | --- |
| `shared-tests` | `0` | `0` | `0` *(`follows` does not pull)* | `not-needed` |
| `api-build` | `1` | `1` | `1` | runs (wave 0) |
| `web-build` | `0` | `0` | `1` *(pulled by `end-to-end` via `needs`)* | runs (wave 0) |
| `api-tests` | `0` | `1` *(from `api-build` via `needs`)* | `1` | runs (wave 1) |
| `web-tests` | `0` | `0` *(Pass 2 never re-runs Pass 1)* | `0` | `not-needed` |
| `slow-bench` | `0` | `0` *(`pulls` does not invalidate)* | `0` | `not-needed` |
| `end-to-end` | `0` | `1` *(from `api-build` via `needs`)* | `1` | runs (wave 2, waits on `web-build` and `api-tests`) |

**Change 2: `shared/util.txt` changed**
- `shared-tests` ($L = 1$) invalidates `api-build` and `web-build` via `follows` (without duplicating `shared/**` in their `files`), which invalidate `api-tests`, `web-tests`, and `end-to-end` via `needs`. `slow-bench` stays **`not-needed`** because `pulls` does not invalidate.

**Change 3: `bench/run.txt` changed**
- `slow-bench` ($L = 1$) pulls `api-build` via `pulls`. `shared-tests` stays `not-needed` (`follows` does not pull), and `api-tests` and `end-to-end` stay `not-needed` (Pass 2 never re-runs Pass 1). Only `api-build` $\to$ `slow-bench` runs.

### Trace B — Guarded Chain (`deps.lock` Changed, Target Absent in Diff)

```text
suite-heavy   files = ["core/**"]   guard.files = ["deps.lock"]
package       files = ["pack/**"]   needs = ["suite-heavy"]
```

- Static pass: $R_0 = 0$ for both $\implies U = \{\text{suite-heavy}\}$.
- Guard phase: `suite-heavy` guard matches `skip_on` $\implies L(\text{suite-heavy}) = 0$.
- Final pass: $R = 0$ for both $\implies$ `suite-heavy` = **`skipped`**, `package` = **`not-needed`**.

### Trace C — Direct Downstream Change (`pack/a.txt` and `deps.lock` Both Changed)

- Static pass: $L_0(\text{package}) = 1 \implies R_0(\text{package}) = 1$ and $R_0(\text{suite-heavy}) = 1$.
- Every $I$-dependent of `suite-heavy` ($\{\text{suite-heavy}, \text{package}\}$) already satisfies $R_0 = 1 \implies U = \emptyset$ (`suite-heavy`'s guard is **bypassed**).
- Result: `suite-heavy` runs, then `package` runs.

### Trace D — Chained Conditional Guards (`build` and `test` Both Watch `deps.lock`)

```text
build   files = ["src/**"]     guard.files = ["deps.lock"]
test    files = ["tests/**"]   needs = ["build"]   guard.files = ["deps.lock"]
```

Changed file: `deps.lock`. Static pass gives $R_0 = 0$ for both $\implies U = \{\text{build}, \text{test}\}$; both guards run in parallel:

| Guard results (`build`, `test`) | Resolved $L$ | Pass 1 ($D$) | Pass 2 ($R$) | Result |
| --- | --- | --- | --- | --- |
| `skip`, `skip` | `0`, `0` | `0`, `0` | `0`, `0` | both `skipped` |
| `run`, `skip` | `1`, `0` | `1`, `1` | `1`, `1` | `build` runs $\to$ `test` runs *(re-tested against rebuilt `build`)* |
| `skip`, `run` | `0`, `1` | `0`, `1` | `1`, `1` | `build` pulled & runs $\to$ `test` runs *(no silent false negative)* |
| `run`, `run` | `1`, `1` | `1`, `1` | `1`, `1` | `build` runs $\to$ `test` runs |

### Trace E — Expensive Unguarded Upstream + Fast Downstream Conditional Guard

```text
build   files = ["src/**"]     # 10 min, no guard
test    files = ["tests/**"]   needs = ["build"]   guard.files = ["test.lock"]
```

Changed file: `test.lock` (irrelevant edit).
- Static pass: $R_0 = 0$ for both $\implies U = \{\text{test}\}$.
- Guard phase runs `test`'s fast guard **first** $\to$ matches `skip_on` $\implies L(\text{test}) = 0$.
- Final pass: $R = 0$ for both $\implies$ `test` = **`skipped`**, `build` = **`not-needed`** (zero minutes wasted on `build`).

### Trace F — Pulled Step With a Conditional Guard and an Unrelated Sibling Dependent

```text
api-build    files = ["api/**"]
web-build    files = ["web/**"]    guard.files = ["deps.lock"]
web-tests    (files omitted -> []) needs = ["web-build"]
end-to-end   files = ["e2e/**"]    needs = ["api-build", "web-build"]
```

Changed files: `api/code.txt` and `deps.lock`.
- Static pass: $R_0(\text{api-build}) = 1$, $R_0(\text{end-to-end}) = 1$, $R_0(\text{web-build}) = 1$ *(pulled by `end-to-end`)*, **$R_0(\text{web-tests}) = 0$**.
- Because `web-build` has an $I$-dependent `web-tests` with $R_0(\text{web-tests}) = 0$, $U = \{\text{web-build}\}$ — `web-build`'s guard **does** run:
  - If `deps.lock` touched `web` (`run`): $L(\text{web-build}) = 1 \implies$ `web-tests` runs too.
  - If `deps.lock` did not touch `web` (`skip`): $L(\text{web-build}) = 0 \implies$ `web-build` **still runs** (pulled by `end-to-end`), while `web-tests` stays `not-needed`.
