# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads and the steps it needs.

This describes cimple as it is on `main` on 27 December 2026. It stands alone: what the tool does, what was decided and by whom, what is not built, and what is open. No test reads this file, so a change to the tool changes it by hand, in the same pull request.

## Scope

- It reads steps and optional named file sets (`[files]`), step groups (`[groups]`), shared defaults (`[defaults]`), and composable templates (`[template.<name>]`). Each step has a name, a command or a list of commands (`run` or `exec`), ordered include/exclude file patterns (with `!pattern` and `@group`), and four dependency edges: `needs`, `follows`, `pulls`, and `after`.
- It asks git which files changed since the work of a repository left a commit (`git merge-base <base> HEAD`).
- It decides which steps a change needs via the pure boolean two-pass execution model formally defined in [reference/model.md](reference/model.md) (Pass 1 downstream invalidation along `needs`/`follows`, Pass 2 upstream pull along `needs`/`pulls`, plus two-phase short-circuit evaluation of conditional `guard.files` checks), optionally restricted to a named subset (`only`) and emitted as a JSON execution plan (`plan`).
- It writes the needed steps as static dependency graphs in the `machine` library (`x-tangent-lab-machine 0.1.0`), and that library runs them. What `machine` does with parallel branches, `<` wait edges, and conditional branch patterns `(@ok | skipped)` is the whole of execution order and skip/failure propagation: nothing else decides what runs, skips, or is blocked.
- It adds what `machine` does not know: which steps a change needs, how each step ended, and a structured JSON run report (`results`).
- It says what it will do before anything runs, each step as it starts and as it ends, and how every step ended.
- The command `cimple` does all this from configuration files (`-c` / `--config`, `.cimple`, `.toml`, or `.json`, merged in order) and CLI options or `key=value` overrides, which `clic` (`x-tangent-lab-clic 0.1.0`) reads, plus canonical `.cimple` formatting via `cimple fmt`.
- It knows no language and no host: it reads no environment variable (`#[clic(no_env)]`), and prints no mark of a host.
- It installs nothing, and keeps no record of what passed.
- It starts no command of a step itself: `machine` does. It starts git.
- It must not know any project that uses it.

## Rules

### A description

A description comes from zero or more configuration files (`-c` / `--config <file>`, `.cimple`, `.toml`, or `.json`, merged in order) and CLI flags (`--base`, `--everything`, `--step.<name>...`, `--unset`) or bare `key=value` overrides (`overrides = "both"`). No environment variable is read.

### The `.cimple` language

`.cimple` (default filename `ci.cimple`) is a dedicated, concise syntax that lowers one-to-one into the same configuration tree as TOML/JSON without adding separate execution semantics (for full recipes, see [guide.md](guide.md)):

- **Indentation and comments:** consistent space indentation per block is accepted at parse time (tabs and `\r` are refused); `cimple fmt` normalizes to 2 spaces (configurable via `--indent`). `#` starts a comment outside quoted strings and `$` / `$:` shell commands.
- **Dedicated path syntax:** unquoted paths start with `./`, `../`, or `/` (quoted `./"..."`, `../"..."`, `/"..."` when containing spaces or special characters). Repository-relative fields (`files:`, step `[...]`, `guard [...]`, `dir`) require `./` (`./src/**` normalizes to `"src/**"`, `dir = ./` normalizes to `"."`); `logs` and `results` accept `./`, `../`, and `/`. File sets inside `[...]` are bare names; `not` excludes patterns or file sets (`!` is never a DSL operator); `@group` is strictly for step groups.
- **Fixed-order headers:** `template`, `step`, and `finally` headers hold optional clauses in fixed order (`on always|failure`, `use ...`, `params ...`, `with { ... }`, `[files]`, `<(needs)>`, `<(follows)`, `(pulls)>`, `(after)`), ending with `:` when a body follows (no `:` for single-line bodyless steps).
- **Body fields and typed values:** bodies use `key = value` or `key:` blocks (never mixing header fields into bodies). Bare values apply to names, labels, numbers, durations (`30s`, `10m`, `1h30m`), booleans, `on`, `format`, `fields` types (`text` / `number`), and typed `guard` `skip_on` rules (`[exit 1]`, `[exit 1+]`, `[exit 3, output "unchanged"]`).
- **Commands:** `$ cmd` runs one shell command; `$:` starts a multi-line single shell script dedented from its first non-blank line; `$ ["prog", "arg"]` runs no-shell `exec` (`[` right after `$ ` always opens an argv list, refusing shell `$ [ -f ... ]` with the fix); `run = [...]` is an escape hatch for commands with invisible trailing/leading whitespace or control characters (converted to `$` / `$:` by `cimple fmt` whenever visibly representable).
- **Layering:** partial `.cimple` files omit unchanged fields and clear inherited lists with `[]`, `<()>`, `<()`, `()>`, `()`, `only = []`, or `skip_on = []`; empty maps `{}` are refused.

| Key | Type | When it is left out | What it says |
| --- | --- | --- | --- |
| `files.<name>` | a list of patterns | no named file sets | A reusable file set referenced as `@<name>` (union) or `!@<name>` (difference) in step `files` or other file sets. |
| `groups.<name>` | a list of step/template/`@group` names | no named step groups | A reusable step group referenced as `@<name>` in `needs`, `follows`, `pulls`, `after`, other step groups, and `only`. |
| `defaults.dir` | text | repository root | Default working directory relative to the repository root, inherited by steps that omit `dir`. |
| `defaults.env` | table of texts | none | Default environment variables merged under each step's `env` (step values win on key collisions). |
| `defaults.timeout` | duration text | no limit | Default time limit for one attempt, inherited by steps that omit `timeout`. |
| `defaults.retries` | whole number | `0` | Default retry count after failure or timeout, inherited by steps that omit `retries` (a step can set `retries = 0` to override). |
| `defaults.meta` | table of texts | none | Default opaque string metadata merged under each step's `meta` (step values win on key collisions). |
| `template.<name>.*` | any step key (including `matrix`), plus `use`, `params`, `with` | no templates | Composable step template. `params` lists required parameter names; `with` maps optional parameters to default values (and may reference other parameters or explicit matrix passthrough); `use` inherits other templates left-to-right (acyclic, ancestor-first deduplicated). A non-empty `matrix` is inherited by steps that omit `matrix` and replaced whole when a later template or step defines its own `matrix`. |
| `step.<name>.use` | text, or a list of texts | no templates | Composable `[template.<name>]` names applied left-to-right before this step's own fields (`[defaults]` < templates < step: scalars and sub-tables `matrix`/`guard`/`foreach` override, maps merge by key, lists `files`/`needs`/`follows`/`pulls`/`after` append in order). |
| `step.<name>.with` | table of texts | none | Parameter values bound for templates named in `use`. Matrix parameters must be forwarded explicitly (e.g. `with = { svc = "{{svc}}" }`; implicit capture from `matrix` is refused). |
| `step.<name>.run` | text, or a list of texts | required unless `exec` is set (or inherited) | The shell command of the step, or its commands, run in order in one `/bin/sh`. Mutually exclusive with `exec` within one layer; setting `run` on a step replaces an inherited template's `exec`. |
| `step.<name>.exec` | a list of texts | required unless `run` is set (or inherited) | Program and arguments run with no shell. Mutually exclusive with `run` within one layer; setting `exec` on a step replaces an inherited template's `run`. |
| `step.<name>.files` | a list of patterns | inherited from template, else `[]` when `guard.files`, `needs`, or `follows` is present, else `["**"]` | Ordered include/exclude patterns and `@<name>` file-set references. `**` says every file. Explicit `[]` matches nothing directly. |
| `step.<name>.needs` | text, or a list of texts | none | Bidirectional edge: waits for upstream, upstream invalidates this step (Pass 1), this step pulls upstream (Pass 2), and cascades `skipped` when upstream skips. |
| `step.<name>.follows` | text, or a list of texts | none | Invalidate-only edge: waits for upstream and upstream invalidates this step (Pass 1), without pulling upstream or cascading `skipped`. |
| `step.<name>.pulls` | text, or a list of texts | none | Pull-only edge: waits for upstream, pulls upstream (Pass 2), and cascades `skipped` when upstream skips, without upstream invalidating this step. |
| `step.<name>.after` | text, or a list of texts | none | Wait-only edge: orders upstream before this step when both run, without invalidating, pulling, or cascading `skipped`. |
| `step.<name>.dir` | text | repository root | Working directory for the step, relative to the repository root. |
| `step.<name>.env` | table of texts | none | Environment variables applied to the step. |
| `step.<name>.timeout` | duration text | no limit | Time limit for one attempt (e.g. `30s`, `10m`, `1h30m`). |
| `step.<name>.retries` | whole number | `0` (or `defaults.retries`) | Number of retries after an initial failure or timeout (`0` explicitly overrides a non-zero default). |
| `step.<name>.matrix` | table (`axes`, `rows`, `exclude`) | none | Parameter `axes` (`[step.<name>.matrix.axes]`) and/or named coupled `rows` (`[step.<name>.matrix.rows.<label>]`) expanding one template into `<step>-<label>...` instances. Each axis is a list of lowercase suffixes or a `label = "value"` map; every coupled row defines the same parameter keys; `exclude` (`[step.<name>.matrix.exclude]`) maps named rules to partial or exact `axis = "label"` (or `rows = "<label>"`) tables; `{{param}}` substitutes into `run`, `exec`, `files`, `needs`, `follows`, `pulls`, `after`, `with`, `dir`, `env`, `meta`, `guard`, and `foreach`. |
| `step.<name>.allow_failure` | `true` or `false` | `false` | When `true`, failure or timeout of this step is reported as `allowed-failure` without failing the run, triggering `--fail-fast`, triggering `finally` `on = "failure"` steps, or blocking downstream dependents. |
| `step.<name>.meta` | table of texts | none | Opaque user-defined metadata merged over `defaults.meta`, never interpreted by `cimple`, and emitted in `Plan` and `Report` JSON when non-empty. |
| `step.<name>.guard` | table (`run` or `exec`, optional `files`, `timeout`, `skip_on`) | none | Runtime guard checked before the step runs (inherits step `dir` and `env`, supports matrix `{{param}}`). When `guard.files` is non-empty (**conditional guard**), it runs in Phase 0 before main steps with `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES` injected whenever its outcome can change the required set (bypassed otherwise and under `--everything`). When `guard.files` is omitted (**unconditional guard**), it always runs inline right before the step's command. `skip_on` accepts `"exit:<n>"`, `"exit:1+"`, and `"output:<text>"` (defaults to `["exit:1"]`; if only `output:...` is set, non-zero exits fail). A matching unconditional skip cascades `skipped` through pulling edges (`needs`, `pulls`) without skipping `follows` or `after` dependents. |
| `step.<name>.foreach` | table (`run` or `exec`, `format`, optional `item`/`fields`, `timeout`) | none | Dynamic parallel fan-out. Runs the discovery command, validates its stdout against `format = "json-list"` (JSON array of strings bound to `item`, default `"item"`) or `format = "json-records"` (JSON array of objects matching the explicit typed `fields` map of `field = "text" | "number"`), and runs the step's command in parallel for each item via `machine`'s `for E in ITEMS` with per-item `timeout`, `retries`, `--jobs`, `--fail-fast`, and `allow_failure`. Empty arrays succeed with zero work; malformed JSON or schema mismatches fail with an explicit format diagnostic. |
| `finally.<name>.*` | same keys as `step.<name>`, plus `on` | no end-of-run steps | End-of-run steps executed in a post-run phase after the main DAG finishes. `on` is `"always"` (default: runs whether main passed or failed) or `"failure"` (runs only if main failed). |
| `base` | text | it is an error, unless `everything` is `true` | The commit to compare with. |
| `everything` | `true` or `false` | `false` | Every step is needed, whatever changed. |
| `only` | a list of step names | no restriction | Restrict execution to these steps (intersected with needed steps, without re-pulling excluded `needs`). |
| `jobs` | positive whole number | unlimited | Maximum number of steps running at once. |
| `fail_fast` | `true` or `false` | `false` | Cancel remaining steps immediately when one fails. |
| `stream` | `true` or `false` | `false` | Stream step output lines live, prefixed with `[<step>]`. |
| `logs` | path | none | Folder where each step's stdout and stderr logs are written. |
| `results` | path | none | File path where the structured JSON run report is written. |

- A key that is none of these is an error.
- Steps are named tables, never a list of tables, so that a second config file or CLI override changes one step by its name.
- A description with no step is refused.
- A step's name (and a file set's name, a step group's name, a template's name, a template parameter's name, and a matrix parameter's name) is a lowercase letter, then lowercase letters, digits and `-`. Matrix axis labels are non-empty lowercase letters, digits, and `-`.
- Templates under `[template.<name>]` are strictly checked: unknown `use` targets, inheritance cycles, duplicate or overlapping `params`/`with` names, undeclared or unused parameters (including dead `with` chains), parameter-default cycles, unknown `with` keys on steps, missing required parameters (matrix axes/rows do not implicitly bind template params — forward them explicitly via `with = { p = "{{p}}" }`), template/`matrix` parameter collisions (including colliding `with` defaults that do not explicitly forward `{{p}}`), and template/`matrix`/`foreach` parameter collisions are all refused. `{{param}}` substitutes across all string fields (`run`, `exec`, `files`, `needs`, `follows`, `pulls`, `after`, `dir`, `env`, `meta`, `matrix` values, `guard`, `foreach`) and `{{{{` escapes a literal `{{` across template, matrix, and `foreach` passes.
- Six step names are refused, because the machine that is made keeps them: `check`, `all`, `fail-fast`, and the words `use`, `as` and `type` of the machine language. Expanded matrix step names (`<step>-<label>...`) cannot use reserved names or collide with any other step or template.
- Inside a matrix step, `{{param}}` substitutes the value of a declared parameter in `run`, `exec`, `files`, `needs`, `follows`, `pulls`, `after`, `with`, `dir`, `env`, `meta`, `guard`, and `foreach` (`{{{{` writes a literal `{{`). Referencing an undeclared `{{param}}` is refused. `[step.<name>.matrix]` accepts only three keys: `axes`, `rows`, and `exclude` (named tables under `[step.<name>.matrix.exclude]`, using `rows = "<label>"` to match a coupled row); empty exclusions, invalid exclusion names, unknown axes/labels, or excluding every combination are refused. Naming a matrix template in `needs`, `follows`, `pulls`, `after`, or `only` selects all of its expanded instances.
- A step must give exactly one of `run` or `exec`; an empty list, blank shell command, or blank `exec` program is refused.
- `dir` must be non-empty and relative (on both `defaults` and each step; `dir = "."` on a step overrides an inherited `defaults.dir` back to the repository root); `env` keys cannot be empty or contain `=` or `\0`; `timeout` must be a positive duration (`d`, `h`, `m`, `s`, `ms`, `us`, `ns`).
- A pattern that is empty, bare `!`, starts with `/` (or `!/`), or references an unknown `@<name>` file set is refused.
- A file set or step group that includes itself, directly or through others, is refused.
- A list of files may be empty (`files = []`). Such a step matches no file directly and runs only when pulled, invalidated, or under `--everything`. When `files` is omitted (and not inherited from a template), it defaults to `[]` if `guard.files`, `needs`, or `follows` is present, and `["**"]` otherwise.
- `needs`, `follows`, `pulls`, `after`, and `only` accept concrete step names, matrix template names, or `@<group>` step-group references. Unknown names are refused all at once. Step names must be unique across `[step.*]` and `[finally.*]`; main steps cannot wait on `finally` steps, `finally` steps can only wait on other `finally` steps, and an `on = "always"` `finally` step cannot wait on an `on = "failure"` `finally` step (enforced after expanding templates and `@<group>`).
- A step that waits for itself, directly or through others across `needs`, `follows`, `pulls`, and `after`, is refused.
- Every acyclic dependency graph is accepted.
- What is wrong with each file set and step is said all at once, one sentence for each thing. Cycles in `[files]` and in `[steps]` are checked once individual entries are sound.

One example, used below:

```toml
# check.toml

[step.format]
run = "cargo fmt --check"
files = ["src/**", "tests/**"]

[step.lints]
run = "cargo clippy --locked --all-targets -- --deny warnings"
files = ["src/**", "tests/**", "Cargo.toml", "Cargo.lock"]

[step.tests]
# Several commands, in one shell: the first that fails ends the step.
run = [
    "cargo test --locked",
    "cargo test --locked --doc",
]
files = ["src/**", "tests/**", "Cargo.toml", "Cargo.lock", "README.md"]
after = "lints"

[step.docs]
run = "cargo doc --locked"
files = ["src/**", "Cargo.toml", "Cargo.lock", "README.md"]
after = "lints"

[step.package]
run = "cargo package --locked"
files = ["**"]
after = "tests"
```

It is run as `cimple run -c check.toml --base origin/main` (or `cimple run -c check.toml base=origin/main`).

### Patterns

- A pattern is a path, from the root of the repository, with `/` between folders. It matches the whole path of a file, never a part of it.
- `*` stands for any characters but `/`. `src/*` matches `src/a.rs`, and not `src/a/b.rs`.
- `**` stands for any characters. `src/**` matches `src/a.rs` and `src/a/b.rs`, and not `src` or `srcs/a.rs`.
- `**/` where the name of a folder would start stands for any number of folders, none included. `**/notes.md` matches `notes.md` and `a/b/notes.md`, and not `a/my-notes.md`.
- Entries in `files` are evaluated in order: a plain pattern includes matching paths, and a leading `!` excludes matching paths (allowing later entries to re-include narrower paths, as in `["**", "!docs/**", "docs/api.md"]`).
- `@<name>` includes paths matching the named file set `[files.<name>]` as a set union (exclusions inside the set never undo earlier matches outside it); `!@<name>` excludes paths matching that set (set difference).
- Every other character stands for itself. There is no `?` and no `[...]`.

### The files that changed

- The caller always gives the commit, as `base`. No commit is taken by default, and no variable of a host is read to find one.
- The repository that is checked is the one that holds the folder where the command runs. Git says where its root is. Without `--everything`, the command cannot run in a folder that is in no repository.
- The files as they are now are compared with the commit where the current work left `base`.
- Five things count as changed: what was committed since the work left that commit, what is not committed yet, a new file that git does not ignore, a removed file, and a moved file at both of its paths.
- What changed in `base` since the work left it does not count. What git ignores does not count.
- Git cannot say what changed when it does not know the commit, when the work never left it (e.g. shallow clone or unrelated history), or when `base` starts with `-`, which git would read as one of its options. `cimple` refuses with status 125 and reports why (pointing to `--base` or `--everything`) instead of guessing.
- With `everything`, git is not asked what changed; if the folder is inside a git repository, commands still start at the repository root, and otherwise they start in the current folder.
- Git is asked four things: `git rev-parse --show-toplevel`, `git merge-base <base> HEAD`, `git diff --name-only --no-renames -z <commit> --`, and `git ls-files --others --exclude-standard -z`.

### Which steps are needed

See [reference/model.md](reference/model.md) for the complete mathematical formalism, exact conditional-guard bypass theorem, and worked traces. In summary:

- **Equation 1 (local):** a step is locally dirty when a changed file matches its `files` rules, or when its conditional `guard.files` matched and its Phase 0 guard returned `run`.
- **Pass 1 (downstream invalidation):** dirty status propagates forward along `needs` and `follows`.
- **Pass 2 (upstream pull):** required status propagates backward along `needs` and `pulls` without re-running Pass 1.
- **Two-phase conditional guards:** before main steps execute, `cimple` evaluates only the conditional guards whose outcome can alter the required set (with `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES` set), then recomputes the final schedule.
- **Implicit `finally` suppression:** `finally` steps whose `files` defaulted implicitly to `["**"]` stay `not-needed` whenever zero main steps actually run or fail (unless `--everything` is set).
- Every step is needed when `--everything` is set or when a configuration file of the description (`-c` / `--config`), or its symlink target inside the repository, changed.
- When `only` is non-empty, the scheduled set is the intersection of the change-selected steps and `only`. Excluded prerequisites are not re-pulled, while minimal DAG ordering is preserved among the remaining steps.

With the description above, as the command says it:

| The change touches | Needed | Not needed |
| --- | --- | --- |
| `src/lib.rs` | all five | none |
| `Cargo.lock` | `lints`, `tests`, `docs`, `package` | `format` |
| `README.md` | `tests`, `docs`, `package` | `format`, `lints` |
| `LICENSE` | `package` | the four others |
| `check.toml` | all five | none |

### The order between steps

- A step waits for the steps in its `needs`, `follows`, `pulls`, and `after`, and for those that they wait for.
- Steps with no order between them run at the same time. Nothing limits how many.
- A step that fails blocks the steps that wait for it, and no other step.
- A skipped non-pulling step in the middle keeps the order around it. Suppose that `tests` comes `after` `lints`, and that `lints` comes `after` `format`: when `lints` is not needed and `format` fails, `tests` is blocked. So what a failure blocks is the same for every change.
- Every acyclic order of steps is accepted, including non-series-parallel DAGs (such as `end-to-end` needing `api-build` and `web-build` while `api-tests` needs `api-build` alone and runs beside `end-to-end`, shown in `examples/monorepo`).
- The needed steps are ordered by wave (longest dependency path from a root, ties broken by name), and each step carries a minimal subset of direct dependencies that preserves both wait reachability ($W$) and pulling reachability ($P$) without redundancy (never dropping a direct pulling edge through a soft path).

### The machine that is made

- The needed steps are built directly as a `machine::syntax::Module`, formatted canonically with `machine::format_module` (which `cimple machine` prints), loaded via `Program::of`, statically checked with `Program::check`, and lowered with `flatten`.
- Each needed step without `timeout`, `retries`, `allow_failure`, an unconditional `guard`, a soft-consuming pulling gate, or dynamic `foreach` is one line: its name and its command (`$ ...` or `[...]`). A step with `timeout`, `retries`, or `allow_failure` is a single-state machine carrying its work time limit and/or retry visit cap `[retries + 1]`. A step with an unconditional `guard` compiles to a two-state machine (`guard` -> `run`, ending with `skipped` on matching `skip_on`); pulling dependents wait on default `@ok` (auto-blocking/skipping on `skipped`), while non-pulling dependents wait via `machine v2.0.0`'s `dep(@ok | skipped)` branch-conditional edge so `skipped` lets them proceed while `@fail`/`@blocked` still blocks them. Pulling intermediates feeding downstream non-pulling edges receive the predecessor's outcome via `dep(@ok as GATE | skipped as GATE)` and resolve `skipped -> ^skipped` synchronously with `match GATE` before executing. Phases containing skippable steps use a local `run-all` / `run-fail-fast` combinator that fails only on real failures (`@fail(*, ...)`) while allowing `skipped` and `@blocked` branches to pass.
- Phase 0 conditional guards compile to their own parallel guard-resolution machine (inspectable via `cimple machine --phase guard`).
- A step with dynamic `foreach` compiles to an optional nominal `type <Step>Item` record, a per-item worker machine carrying `timeout`/`retries`/`allow_failure`, and an outer `[guard ->] discover -> fan(ITEMS)` machine invoking `all(<worker>(E) for E in ITEMS)` or `fail-fast(...)` with an explicit format-mismatch error arm. A matrix template compiles to a single parameterized machine definition taking the parameters used by its command (and a nominal record `type` for coupled `matrix.rows` parameters), invoked via labeled branches (`step-label: step(...)`).
- When one step alone is needed, `check = <step>`, with no `use std: ...`.
- When two or more steps are needed, `check = all(...)` (or `check = fail-fast(...)` when `fail_fast` is `true`) lists them in wave/topological order joined by `&`, with minimal `< dep` or `< (dep1, dep2)` dependency edges.
- When both main steps and `[finally.*]` steps are needed, `check` compiles to a state machine (`main` -> `finally-pass` on `@ok`, `main` -> `finally-fail` on `@fail`) so `always` teardown runs regardless of main outcome (even under `--fail-fast`), `failure` steps run only when main failed (reporting `not needed` when main passed), and a failing `finally` step still fails the run.
- The whole has the name `check`.
- A step that is not needed is not written. When no step is needed, no machine is made.
- Anything that `machine` refuses during formatting, loading, flattening, or checking is an error, shown with the machine text.

The machine of the five steps above, when all are needed:

```machine
use std: all

docs = $ cargo doc --locked
format = $ cargo fmt --check
lints = $ cargo clippy --locked --all-targets -- --deny warnings
package = $ cargo package --locked
tests = $ eval 'cargo test --locked' && eval 'cargo test --locked --doc'
check = all(format & lints & docs < lints & tests < lints & package < tests)
```

When fewer steps are needed, their lines go, and `check` becomes:

| The change touches | `check` |
| --- | --- |
| `src/lib.rs` or `check.toml` | `check = all(format & lints & docs < lints & tests < lints & package < tests)` |
| `Cargo.lock` | `check = all(lints & docs < lints & tests < lints & package < tests)` |
| `README.md` | `check = all(docs & tests & package < tests)` |
| `LICENSE` | `check = package` |

With `package` needing both `tests` and `docs`, `check` becomes `check = all(format & lints & docs < lints & tests < lints & package < (docs, tests))`.

### A command

- A step executes either `run` (through `/bin/sh`) or `exec` (program and arguments directly with no shell). It starts at the root of the repository (or `<root>/<dir>` when `dir` is set), with any `env` entries applied via `machine::Running`.
- It reaches the shell or program as the description wrote it. `{{` is doubled to `{{{{` for `machine`, and any `run` command that holds a line break, has leading or trailing whitespace, or ends with `\` is emitted as `["/bin/sh", "-c", "..."]` so `$` trimming and line continuations cannot alter it.
- One `run` command of several lines ends as the shell ends it. It does not stop at a line that fails.
- A list of `run` commands runs in order in one shell, so a folder or a variable of one command holds for the next. The first command that fails ends the step, with its status. The list ends as its commands joined by `&&` would.
- A list is written in the machine file as one command line, `eval 'first' && eval 'second'`, with each `'` of a command as `'\''`, and a leading space inside `'...'` when a command starts with `-` (so shells like `bash` do not parse it as an `eval` option while staying portable on `dash`). So each command is read whole: two halves of a command, in two items, do not make one.
- A command of a list sees what a command alone sees: no argument, and no variable of cimple.
- A list of one command is that command alone.
- This is stricter than a shell started with `-e`, which goes on past a failing command that starts with `!`.
- `timeout` compiles to a native `machine` work-state time limit (`@timeout`, terminating the step's Unix process group). `retries` compiles to a visit cap `[retries + 1]` on the step's state.

### A run

- A step passes when its command ends with status 0.
- It fails when its command ends with another status, times out, is ended by a signal, or cannot start (after exhausting any `retries`). When `allow_failure` is `true`, that failure is recorded as `allowed-failure` instead and does not fail the run, trigger `--fail-fast`, trigger `finally` `on = "failure"` steps, or block dependents.
- It is skipped when its runtime `guard` matched `skip_on` (for a conditional guard, when no other step pulled it in), or when a pulling prerequisite (`needs` or `pulls`) was skipped by an unconditional guard.
- It is blocked when a step that it waits for failed or was blocked, or when `fail_fast` stopped the run before it finished.
- So each step of a description ends as one of six: passed, failed, allowed failure, skipped, blocked, not needed.
- One thing is told at a time: a step start, a streamed line (when `stream` is `true`), a retry notice, or a step end with its duration and (when buffered) what it wrote, whole. Two steps are never mixed mid-line.
- What a step wrote is two texts, its output and its errors, each without its last line break. The order between the two is lost unless combined (`2>&1`) or streamed (`stream = true`).
- `jobs` caps how many steps run concurrently (`RunOptions.concurrency`). `logs` writes per-step stdout/stderr files via `machine::Running.logs`.
- Stopping `cimple` with `SIGINT` or `SIGTERM` cancels the run via `Cancel`, terminates active child process groups (`SIGTERM`, brief grace, `SIGKILL`), suppresses bogus failure lines for cancelled steps, and exits with `128 + signal`.

### What the command says

`cimple run` writes on its standard output. A line of its own starts with `==>`.

- Every step needed: `==> every step is needed:` and why. The reason is one of "`everything` is set" and "`<file>` of the description changed".
- Otherwise the files: `==> no file changed since` and the commit, or `==> 1 file changed since` or `==> 3 files changed since` and the commit, then one line for each file, after four spaces.
- When `only` is non-empty: `==> restricted to: <names>`.
- Then one line for each step, in the order of the names: `==> lints is needed by Cargo.lock` (with `and 2 more` when other files match too), `==> suite is guarded by deps.lock` (when a conditional guard is pending), `==> api-tests is triggered by api-build` (when invalidated via `needs`/`follows`), `==> api-build is needed for end-to-end` (when pulled in via `needs`/`pulls`), or `==> format is not needed`.
- When no step is needed: `==> no step is needed: nothing is to run`.
- `==> lints started` (or `==> lints started (attempt 2)` on retries).
- With `stream = true`: `[<step>] <line>` as each line arrives.
- On a failed attempt with retries remaining: `==> lints failed with status 1 (12ms), retrying (1/3)`.
- When a step ends: `==> lints passed (12ms)`, `==> suite skipped (4ms)`, `==> lints timed out (10.0s)`, `==> lints failed with status 1 (15ms)`, or `==> lints failed (15ms)` (with ` [allowed]` when `allow_failure` is `true`). When `stream` is `false`, its output then its errors follow when non-empty.
- At the end, `==> how each step ended (<total>):` and one line for each step of the description: four spaces, its name, and one of `passed`, `failed`, `failed (allowed)`, `skipped`, `blocked`, `not needed`.
- What it cannot do is said on its standard error, one line for each thing, after `cimple:`.
- When its reader has left, the lines are lost and the run goes on.

A run of the example of the README, after a change to one note. The two steps that run at the same time may tell in another order:

```text
==> 1 file changed since `main`:
    notes/intro.md
==> book is needed by notes/intro.md
==> licence is not needed
==> links is needed by notes/intro.md
==> spelling is needed by notes/intro.md
==> links started
==> spelling started
==> links passed (2ms)
==> spelling failed with status 1 (3ms)
notes/intro.md:1:teh first note
==> how each step ended (5ms):
    book      blocked
    licence   not needed
    links     passed
    spelling  failed
```

### On a host

cimple knows no host. What a repository would write in the host's own file, for GitHub Actions or any other:

- Start for every change. The host's own filter on paths is not used: cimple decides what is needed, and a run that the host skipped would report nothing.
- Fetch enough git history for `git merge-base <base> HEAD` to succeed. On a synthetic pull-request merge ref whose first parent is `<base>`, a shallow depth of `2` suffices (avoiding full-history fetches on large repositories); on an unmerged branch tip, fetch full history (`0`) or enough depth to reach the branch point.
- Get the command from a pinned release tag (e.g. `v0.1.0`).
- Give the commit that the change is based on, as `base`.
- Run `cimple run`. Its exit status is the check, under one name that never changes.

Left to the host's file, and not specified: folding the log, rendering a host-specific summary (which can read the JSON written by `--results`), and distributing work across multiple machines (which can drive a matrix from `cimple plan` and run each slice with `--only`).

This repository checks itself with `cimple` on GitHub-hosted runners (`.github/workflows/ci.yml` and `ci.cimple`): the workflow fetches with `fetch-depth: 2`, downloads and SHA-256-verifies the pinned public `v0.1.0` static Linux binary via `.github/actions/install-cimple/action.yml`, and runs `cimple run -c ci.cimple --base <pull_request.base.sha>` on pull requests and `cimple run -c ci.cimple --everything` on pushes to `main` and release tags.

One rule keeps self-checking and checking upstream dependencies safe when running `cimple` in CI: the `cimple` binary that checks a change always comes from a pinned release tag, never from the files under test. Otherwise a fault in the change could keep its own check from seeing it.

## The library

A program that uses the library can:

- Parse `.cimple` descriptions directly into a `Description` with `parse_dsl` (`DslError` with 1-based line, column, and byte offset) and format `.cimple` text canonically while preserving comments and command bytes with `format_dsl(&str, &FormatOptions)` (both available with `--no-default-features`). With feature `command`, `CimpleFormat` implements `clic::ConfigFormat` for `.cimple` files with exact file and line provenance.
- Describe main steps (`Step`, with optional `Matrix` / `MatrixAxis` parameter axes and exclusions), end-of-run steps (`FinallyStep`, `FinallyOn`), composable step templates (`Template`, referenced via `use` and `with`), optional shared defaults (`Defaults`), named file sets (`[files]`), and named step groups (`[groups]`) inside a `Description`, validated together with `Steps::from_description` (or shorthands `Steps::new` and `Steps::with_files`). It gives concrete steps that are sound (with defaults, templates, groups, and matrix templates resolved), or everything that is wrong with them. `Steps::all`, `Steps::finally_on`, `Steps::files`, `Steps::groups`, `Steps::defaults`, and `Steps::templates` give them back.
- Validate a `Description` and its compiled `machine` graphs offline (normal, `fail_fast`, and conditional guard-phase machines) with `check_description` (`CheckReport`), inspect fully resolved concrete steps as JSON with `Steps::resolved` (`Resolved`, `ResolvedStep`), and emit Draft 2020-12 JSON Schemas with `schema(SchemaTarget)` (`Config`, `Plan`, `Report`, `Show`). Every JSON wire output stamps `schema_version` (`SCHEMA_VERSION = 1`).
- Decide which steps a change needs, from a list of changed files and with no git, with `Steps::needed`. Each needed step comes with a `Need` naming the changed `files`, `guard_files`, `invalidated_by`, `steps` (pullers), and `guarded`/`guard_pending`/`conditional` flags.
- Build a JSON-serializable execution `Plan` (`Selection`, `StepPlan`, `Plan::to_json`) with `Steps::plan(selection, only)`, capturing `pending_guards`, topological `order`, parallel `waves`, match/invalidation/pull reasons, and minimal `waits_for` edges while validating `only` step names, and optionally evaluate Phase 0 conditional guards into a resolved `Plan` (`pending_guards = []`) with `Steps::resolve_plan(&plan, fail_fast, &options, tell)`.
- Make the machine of some steps, with `Steps::machine`, `Steps::machine_with(needed, fail_fast)`, or `Steps::machine_for_phase(plan, fail_fast, MachinePhase::Main | MachinePhase::Guard)`. It gives a `Made`, with the `text` of the machine file and the `steps` that it holds, or nothing when no step is named.
- Run a plan end-to-end (including Phase 0 conditional guard resolution, main phase, and `finally` phase) with `Steps::run_plan(&plan, fail_fast, &options, tell)`, or run a single compiled `Made` machine with `Made::run`, `Made::run_with(&options, tell)`, or `Made::run_report(&steps, &options, tell)`. `RunOptions` is constructed with `RunOptions::new()` / `RunOptions::default()` and configured via `.dir()`, `.jobs()`, `.logs()`, `.stream()`, `.cancel()`, `.base()`, and `.merge_base()`. `tell` (`impl FnMut(Told) + Send`) is told `Told::Started`, `Told::Line` (when streaming), `Told::Retrying`, and `Told::Ended` (with `end`, `timed_out`, `status`, `output`, `errors`, `duration`), one at a time.
- Ask git for the root of the repository that holds a folder with `root`, and for the merge-base and changed files since `base` with `diff` (`Diff { merge_base, files }`) or shorthand `changed`, returning an explicit `Err` when git cannot diff.

All public enums (`End`, `StepStatus`, `Told`, `Stream`, `Selection`, `FinallyOn`, `ForeachFormat`, `FieldType`, `MatrixAxis`, `SchemaTarget`, `MachinePhase`) and output/options structs (`Diff`, `DslError`, `FormatOptions`, `RunOptions`, `Plan`, `StepPlan`, `Report`, `StepResult`, `Need`, `Made`, `CheckReport`, `Resolved`, `ResolvedStep`) are `#[non_exhaustive]` for forward-compatible `1.x` evolution; input description structs (`Description`, `Step`, `FinallyStep`, `Template`, `Defaults`, `Matrix`, `Guard`, `Foreach`) remain open for `..Default::default()` construction.

The crate has one feature, `command`, which is on by default: it builds the `cimple` command and brings `clic`. Without it, the library depends on `machine` (with feature `run`), `serde`, and `serde_json`.

## The command

- `cimple run` says what it will do, runs the steps that are needed, says how each ended, and optionally writes the JSON `Report` to `--results <file>` (creating parent folders as needed, even when a step fails or nothing is needed).
- `cimple plan [--resolve-guards]` prints the JSON `Plan` for the change (and any `--only` filter) to stdout without running main steps. By default it runs completely offline; with `--resolve-guards`, it evaluates any pending Phase 0 conditional `guard [files]` checks first (routing any streamed lines or guard failure output to stderr so stdout remains clean JSON, and exiting 1 if a non-`allow_failure` guard fails or times out) and emits the exact resolved `Plan` (`pending_guards: []`) for multi-runner dispatchers.
- `cimple machine [--phase main|guard]` prints the machine that a run would run (`--phase main` by default, or `--phase guard` for pending conditional guards). It needs `base` or `everything` as a run does, and asks git the same way. When no step or guard is needed for the requested phase, it says so on its standard error and prints nothing.
- `cimple check [--json]` validates the description and compiled `machine` graphs (normal and `fail_fast` modes) offline without git, `--base`, or running any command; emits diagnostics to stderr (or a structured `CheckReport` JSON object with `--json`, including on configuration parse errors) and exits 0 when valid or 125 when invalid.
- `cimple show [--only <step|@group>]` prints the fully resolved concrete steps (`Resolved` JSON) offline without git, `--base`, or running any command.
- `cimple schema [--target config|plan|report|show]` prints the canonical Draft 2020-12 JSON Schema (default `config`) without needing a git repository or `-c` configuration file.
- `cimple fmt [--check] [--indent <n>] [files...]` formats `.cimple` files canonically in place (or checks formatting with `--check`, exiting 1 if any file would change; `-` formats stdin to stdout; defaults to `ci.cimple` when no path is given; exits 125 on syntax or I/O errors without modifying files).
- Built-in `clic` flags work on the command: `-h`/`--help`, `-V`/`--version`, `-c`/`--config <file>` (repeatable, `.cimple`, `.toml`, or `.json`), `--unset <path>`, `--print-config`, `--print-default-config`, and `--completions <bash|zsh|fish>`.
- Options accept both POSIX flags (`--base main`, `--everything`, `--only a --only b`, `--results out.json`, `--step.<name>.run=...`) and bare `key=value` overrides (`base=main`, `everything=true`).

The keys are those of "A description". The command holds what the library is given, under the same names, plus config-file change detection (making every step needed when a `-c` config file changed) and Unix `SIGINT`/`SIGTERM` cancellation forwarding to `Cancel`.

It ends with one of four classes of codes:

- 0 when no step failed, for `cimple plan`, `cimple show`, `cimple schema`, `cimple check` when valid, `cimple machine` when it could make the machine or had none to make, and for built-in meta-actions (`--help`, `--version`, `--print-config`, `--completions`).
- 1 when a step failed (after writing `--results` if requested), or when a conditional guard failed during `cimple plan --resolve-guards`.
- `128 + signal` (130 for `SIGINT`, 143 for `SIGTERM`) when stopped by a signal.
- 125 (`clic::exit::FAILED`) when it cannot do what it is asked: bad CLI usage or config files, steps that are refused, unknown names in `only`, no `base` and no `everything`, a folder that is in no git repository, a git that cannot start, a machine that `machine` refuses, or a `--results` file that cannot be written.

## Requirements and limits

- A Unix system, with `git` and `/bin/sh`.
- The toolchain of `rust-toolchain.toml`, which is `1.100.0`.
- `machine` (`x-tangent-lab-machine 0.1.0`, `default-features = false`, `features = ["run"]`) and `clic` (`x-tangent-lab-clic 0.1.0`, `default-features = false`, `features = ["derive", "toml", "json", "completions", "serde"]`) are fetched from crates.io under `MIT OR Apache-2.0`.
- Nothing is changed from here in `machine` or in `clic`. What is wrong or missing in one is said to the owner, with what the change would be.
- CI runs `ci.cimple` on GitHub-hosted `ubuntu-latest` via the pinned public `cimple v0.1.0` release binary (plus macOS tests on `macos-latest`, see `.github/runner.md`).
- Latest tagged release: `v0.1.0` (`x-tangent-lab-cimple` on crates.io, plus attested Linux musl and macOS arm64 binaries on GitHub Releases).

Relevant `machine` (`x-tangent-lab-machine 0.1.0`) contracts that `cimple` relies on:

- `all` and `fail-fast` take two or more branches (`&`), with optional `< dep` or `< (dep1, dep2)` dependencies referencing earlier branches in topological order; branch-conditional dependencies (`dep(@ok | skipped)` and `dep(@ok as VAR | skipped as VAR)`) and synchronous `match VAR` states let `cimple` propagate `skipped` along pulling edges (`needs`, `pulls`) while allowing non-pulling edges (`follows`, `after`) to proceed past a skipped predecessor. For one step alone, `check = <step>` is emitted without importing `all`.
- `format_module(&Module)` prints canonical `.machine` text and verifies round-trip parse equivalence; `Program::of` loads and `Program::check` statically checks modular programs before `flatten`.
- Nominal record `type` definitions (`type Name = (field: Text, ...)`) and `for E in ITEMS` dynamic parallel fan-out power coupled `matrix.rows` and runtime `foreach` discovery.
- `{{NAME}}` in a command or argument list is interpolated; `{{{{` writes literal `{{`.
- `$` command lines cannot hold line breaks, strip leading/trailing whitespace, and continue on trailing `\`, so any command with those properties is emitted as `Step::Arguments(["/bin/sh", "-c", ...])`.
- `Running.dir` runs commands in the given working directory without changing process cwd.
- `Flat::run_with` + `RunOptions::new().cancel(...)` + `ShellOptions::new().cancel(...)` isolate each command in its own Unix process group and terminate entire process trees on cancellation.
- The state name of a one-step machine inside `all(...)` ends with `/<step_name>`, and dynamic `for E in ITEMS` tasks are named `<for_each_state>/<index>/<inner_state>`.

## Files

- `docs/spec.md`: this file.
- `docs/reference/model.md`: mathematical formalism of the four-edge two-pass selection model, conditional/unconditional guards, exact bypass theorem, runtime outcomes, and worked traces.
- `docs/guide.md`: engineer's cookbook and decision guide for writing idiomatic `.cimple` descriptions.
- `docs/README.md` and `docs/adr/`: documentation index and architecture decision records.
- `docs/architecture.svg`: static architecture diagram embedded in `README.md`.
- `README.md`: the scope, install instructions, and the examples that the tests run. It is the documentation of the library.
- `CHANGELOG.md`: version history and release notes (Keep a Changelog).
- `AGENTS.md`: the owner's rules for anyone working in the repository.
- `GOVERNANCE.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `LICENSE-MIT`, `LICENSE-APACHE`: public project governance, `issues-only` contribution policy, security disclosure policy, and dual `MIT OR Apache-2.0` licenses.
- `llms.txt`, `llms-full.txt`, and `scripts/build_llms_full.py`: agent-readable documentation index and CI-verified concatenated bundle.
- `Cargo.toml` and `crates/cimple/Cargo.toml`: virtual workspace manifest (the single place for dependency versions) and the `x-tangent-lab-cimple` crate manifest (`[lib] name = "cimple"`, `[[bin]] name = "cimple"`).
- `deny.toml`: `cargo-deny` license, advisory, and source allowlist policy.
- `ci.cimple`: this repository's single-source CI pipeline description, run by the pinned public `cimple v0.1.0` binary and validated in `crates/cimple/tests/ci_scenarios.rs`.
- `.github/actions/install-cimple/action.yml`: composite action downloading and SHA-256-verifying the pinned `cimple` Linux musl release binary.
- `crates/cimple/src/lib.rs`: what the library gives.
- `crates/cimple/src/dsl/`: the `.cimple` DSL (`mod.rs` AST and public API, `lex.rs` lexer, `parse.rs` parser, `lower.rs` lowering to `Description` and `clic::tree::Table`, `fmt.rs` canonical comment-preserving formatter).
- `crates/cimple/src/steps.rs`: the steps of a description: what each one says, what is refused when they are read, and which of them a change needs.
- `crates/cimple/src/pattern.rs`: whether the path of a file matches a pattern.
- `crates/cimple/src/order.rs`: the order between steps: cycle detection, transitive closure, wave/topological ordering, and transitive reduction for any subset of steps.
- `crates/cimple/src/plan.rs`: execution planning for a change: match reasons, step subsetting (`only`), minimal DAG edges, parallel waves, and JSON serialization.
- `crates/cimple/src/made.rs`: the machine that the steps of a change make: its text, as a machine file, and the machine that runs.
- `crates/cimple/src/run.rs`: a run of that machine: what it tells as it goes, how each step ended, and the JSON-serializable run report.
- `crates/cimple/src/check.rs`: offline validation of a description and its compiled `machine` graphs (`check_description`, `CheckReport`).
- `crates/cimple/src/schema.rs`: `SCHEMA_VERSION` and canonical Draft 2020-12 JSON Schemas (`schema`, `SchemaTarget`) for configuration files and `plan`/`report`/`show` JSON outputs.
- `crates/cimple/src/change.rs`: what changed in a repository since a commit, as git says it.
- `crates/cimple/src/main.rs`: the `cimple` command.
- `crates/cimple/tests/repositories.rs`: feature, CLI, README, and mock-example tests that need a git repository.
- `crates/cimple/tests/ci_scenarios.rs`: comprehensive end-to-end CI scenario and stress tests across simple, complex, and adversarial real-world workflows (git edge cases, 4-edge monorepo diamonds, true wall-clock concurrency and `--jobs` caps, distributed `plan`/`--only` workers, Phase 0 conditional guards, multi-hop mixed hard/soft unconditional guards, `matrix` × `foreach` × `guard`, diamond templates, process-group timeout cleanup, keyword step names, schema conformance, and self-dogfooding validation of repository-root `ci.cimple`).
- `examples/`: mock repositories, each a representative use. `examples/README.md` says how one is laid out: the repository before a change, named changes, and what each must give. A new example is a new folder, with no code.
- `examples/one-project`: one project with five steps, and seven changes.
- `examples/monorepo`: two services, a library that both use, and a step that spans both services, with six changes.
- `examples/adaptive`: a repository using step metadata (`meta`), coupled `matrix.rows`, guarded lockfile triggers (`guard`), pull-only edges (`pulls`), and dynamic parallel fan-out (`foreach`), with five changes.
- `examples/platform`: a multi-team repository combining defaults, templates, coupled `matrix.rows` with exclusions, step groups, all four dependency edges, conditional and unconditional guards, dynamic `foreach` fan-out, advisory `allow_failure`, and `finally` teardown, with six changes.
- `.github/workflows/ci.yml`: checks every pull request on `ubuntu-latest` with `cimple run -c ci.cimple --base <base.sha>` and `main` on `ubuntu-latest` (`--everything`) + `macos-latest`.
- `.github/workflows/release.yml`: runs `cimple run -c ci.cimple --everything`, builds attested Linux musl and macOS arm64 binaries, and publishes `x-tangent-lab-cimple` via keyless crates.io OIDC Trusted Publishing on `v*` tags.
- `.github/runner.md`: hosted CI runner configuration and security boundary.

## Tests

The README holds the examples that the tests run: a description, the machine that `cimple machine` prints for it, what `cimple run` says after a change, and the same in code, which runs with the documentation.

The tests check these properties:

- **Four-edge dependency model (`needs`, `follows`, `pulls`, `after`), exclusions, and `[files]`.** Two-pass selection (Pass 1 downstream invalidation along `needs`/`follows`, Pass 2 upstream pull along `needs`/`pulls` without re-triggering Pass 1), ordered `!` exclusions and `@group` / `!@group` set union and difference, implicit `files` rules, and cycle detection across `[files]` and all four edge types.
- **Cycle detection and mixed hard/soft DAG ordering.** Direct, 2-step, and prefixed multi-step cycles are refused without non-cycle prefix noise; across all $3^6 = 729$ four-step mixed hard/soft acyclic graphs and every non-empty subset, `order::dag` is strictly topological, preserves both wait reachability ($W$) and pulling reachability ($P$), and carries zero redundant edges.
- **A machine blocks exactly the steps that wait for a failure.** For every way four steps can need each other (all 64 acyclic DAGs, including non-series-parallel ones), every set of them that a change can need, and every set of those that can fail: the machine is written, the steps that start are exactly those that wait for no failing step, and the machine succeeds when no step that started failed. It runs with no process.
- **Every five-step DAG makes a machine.** All 1,024 acyclic dependency graphs on five steps are accepted and produce a valid flat machine.
- **A step can have a name that the machine file uses.** Steps named `run`, `jobs`, `std`, `part-1` and `end` make a machine that is accepted, and that runs.
- **A pattern matches whole paths only.** Fifteen patterns (including coalesced/repeated wildcards), each with paths that match and paths that do not, plus linear-time check on pathological repeated wildcards with a reused `Matcher`.
- **A command runs as it is written.** Braces, quotes, backslashes, line breaks, tabs, leading/trailing spaces (including trailing `\ `), and what starts a comment give what the shell gives for the same line.
- **Several commands end at the first that fails.** With what each case must give written by hand: a folder and a variable that hold, a failing command in the middle, among them one that a shell with `-e` would pass over, a command that fails inside and ends well, a command of several lines, a comment, a command starting with `-`, what a command sees, and two halves that do not make one command.
- **Git says what changed since the work left a commit.** In a repository made for the test: each of the five things that count, what changed in the base only, what git ignores, a commit that git does not know, a name that git would read as an option, and work that never left the base.
- **The README shows what the command does.** The machine that the command prints is the one shown, and a run matches the header and summary verbatim while keeping every step's output attached to its event line and verifying every step starts before it ends.
- **CLI edge cases and refusals.** Missing `base`, non-git folder refusal vs git-free `--everything`, running from a subdirectory, multi-file TOML/JSON chains with `--unset`, symlinked config file retargeting, `cimple machine` with nothing needed, and unknown verbs.
- **Step and run controls, defaults, and `allow_failure`.** Library and CLI tests cover `[defaults]` validation, inheritance, partial `env` merging, and per-step overrides (`dir = "."`, `retries = 0`), `allow_failure` on `[step.*]` and `[finally.*]` (retrying, timeout, non-blocking, not triggering `--fail-fast` or `on = "failure"`, all-allowed main phase), plus `exec` (no shell expansion), per-step `dir` and `env`, `timeout` (process-group termination and `@timeout` reporting), `retries` (retry until pass and preserving last failure status on exhaustion), `fail_fast` (early cancellation of slow parallel siblings), `jobs` concurrency cap, `stream` live prefixed output, `logs` file writing, and elapsed durations.
- **Composable step templates.** Library and CLI tests cover `[template.<name>]` validation (names, unknown `use`, cycles, duplicate/overlapping/undeclared/unused params including dead `with` chains, `with` without `use`, unknown `with` keys, missing required params, `with`+`matrix` collisions, `params`/`with`/`foreach` collisions with template `matrix`, eager validation of template `matrix`, omitted `files`), precedence (`[defaults]` < templates in deduplicated ancestor-first `use` order < step, including diamond inheritance), scalar and sub-table overrides (`allow_failure = false`, `retries = 0`, `exec` replacing `run`, `matrix` whole-field inheritance and override), map merges (`env`, `meta`), list appends (`files`, `needs`, `follows`, `pulls`, `after`), transitive `with` specialization, template `{{param}}` substitution into `matrix` values, explicit child-template `with = { p = "{{p}}" }` matrix passthrough, `matrix` and `foreach` combination with `{{{{` escape preservation, `[finally.*]` template use (including inherited template `matrix`), and CLI `with` overrides.
- **Matrix steps.** Library and CLI tests cover explicit `matrix.axes` (plain list and labeled map axes), named coupled `matrix.rows` (standalone and combined with axes), Cartesian expansion, partial and exact named `matrix.exclude` filtering (including `rows = "<label>"`), lowercase `{{param}}` substitution across `run`/`exec`/`files`/`needs`/`after`/`dir`/`env`/`meta`/`guard`/`each`, literal `{{{{` and non-param `{{...}}` preservation, shared parameterized `machine` definitions (including nominal record `type` definitions for coupled rows and shell `$ROW` collision avoidance) with labeled branches, single-instance selection, multi-command `run` with single quotes, template-name vs instance-name references in `needs`/`only`, and refusal of unknown `matrix` keys, invalid parameter names, empty axes or rows, mismatched row keys, axis/row parameter collisions, bad/duplicate labels, invalid or total exclusions, unknown placeholders, reserved expansions, and collisions.
- **End-of-run `finally` steps.** Library and CLI tests cover cross-phase and `always`/`failure` validation rules, name collision refusal, `Plan` wave ordering and `finally_on` tagging, `always` running on pass and fail (including after `--fail-fast`), `failure` running only when main fails (and reporting `not-needed` on pass or when no main steps run), failing `always` failing the run, and blocked dependents inside the `finally` phase.
- **Step groups.** Library and CLI tests cover `[groups]` validation, nested `@group` and matrix template expansion, cycle detection, cross-phase enforcement through `@group`, `@group` in `needs`, `after`, and `--only`, empty group selection, and unknown `@group` refusal.
- **Runtime guards (conditional two-phase and unconditional inline).** Library and CLI tests cover `[step.<name>.guard]` validation (`run`/`exec`, `timeout`, `files`, `skip_on`, matrix placeholders), two-phase conditional guard execution with `CIMPLE_BASE`/`CIMPLE_MERGE_BASE`/`CIMPLE_MATCHED_FILES`, Traces D/E/F (chained guards, expensive upstream skipped by fast downstream guard, pulled step with sibling dependent), Phase 0 failure blocking and `--fail-fast` / `finally on = "failure"` handling, unconditional inline guards with mixed pulling (`needs`/`pulls` cascade-skip) and non-pulling (`follows`/`after` still run) dependents including multi-hop `match` gates, `--phase guard|main` on `cimple machine`, and `Plan` (`pending_guards`, `guard_pending`, `conditional`, `guarded`) / `Report` (`skipped`) JSON.
- **Dynamic fan-out (`foreach`).** Library and CLI tests cover `[step.<name>.foreach]` and `[finally.<name>.foreach]` validation (`run`/`exec`, `timeout`, `format = "json-list"` with `item`, `format = "json-records"` with typed `fields`, placeholder checking, static `matrix` + dynamic `foreach` combination), nominal record generation and `for E in ITEMS` compilation, shell `$ITEM` collision avoidance, empty list `[]` no-op, per-item retries and `--fail-fast` cancellation, combined `guard` + `foreach`, `allow_failure`, `Plan` (`dynamic: true`), and format-mismatch diagnostics (invalid JSON, wrong top-level/element/field types, missing required fields).
- **Planning, subsetting, metadata, and JSON reports.** Library and CLI tests cover `cimple plan` (empty, changed, waves, `pulled_by`, `waits_for`, `meta`, `guarded`, `dynamic`, JSON round-trip, no execution), `[defaults.meta]` / `[step.<name>.meta]` / `[finally.<name>.meta]` validation, inheritance, matrix substitution, and CLI overrides, `--only` subsetting across `plan`/`machine`/`run` (no re-pulling of excluded `needs`, preserved DAG edges, empty intersection, unknown name refusal), and `--results` JSON reporting across empty, passing, retried, failed, timed-out, blocked, skipped, not-needed, `meta`, and unwritable paths.
- **Offline validation, inspection, and JSON Schemas (`check`, `show`, `schema`).** Library and CLI tests cover `check_description` / `cimple check [--json]` (valid configs, semantic failures, and parse errors outside git without `--base`), `Steps::resolved` / `cimple show [--only ...]` (expanded templates, matrices, defaults, groups, and `finally_on`), `schema(SchemaTarget)` / `cimple schema [--target config|plan|report|show]` (Draft 2020-12 `$ref` integrity and structural conformance against real serialized `Plan`, `Report`, `Resolved`, and config JSON with `schema_version = 1`).
- **A signal stops the command and its children.** Sending `SIGTERM` to `cimple` while a step is running exits with 143 and terminates the step's child process tree without leaving orphans.
- **The `.cimple` DSL and canonical formatter (`cimple fmt`).** Library and CLI tests cover every `.cimple` construct (options, `files`, `groups`, `defaults`, `template`, `step`, `finally`, all four edges, explicit `with` matrix passthrough, `matrix`, conditional/unconditional `guard` with typed `skip_on`, `foreach`, `$`, `$:`, `$ [...]`, `run = [...]`), byte-for-byte survival of tricky command strings across `format_dsl` and `parse_dsl`, formatter idempotency, comment preservation, layout independence, exact `line:col` refusal diagnostics with fixes, multi-format `.cimple` + `.toml` + `.json` chaining and `--unset` via `CimpleFormat`, `cimple fmt [--check] [--indent N] [-]`, and verification that every `.cimple` block in `README.md`, `docs/guide.md`, and `examples/` parses cleanly and is already canonically formatted.
- **Comprehensive end-to-end CI scenarios (`crates/cimple/tests/ci_scenarios.rs`).** Sixteen real-repository scenarios stress-testing simple/no-op/manual workflows, diverged git branches, deletions, renames, spaces/Unicode paths, shallow/orphan/unknown-ref strict refusals, 4-edge monorepo diamonds with real wall-clock concurrency and `--jobs` slot caps, distributed `plan`/`--only` worker partitioning and `--only` guard bypass, Phase 0 conditional guard Traces D/E/F + `CIMPLE_*` env vars + Phase 0 failures/`--fail-fast`, multi-hop & multi-gate mixed hard/soft unconditional guards, `matrix` × `foreach` × conditional `guard` × `dir` × `env` + coupled `matrix.rows` + `allow_failure` + `retries`, diamond templates + 4-format config chaining, process-group timeout cleanup, retry-after-timeout recovery/exhaustion, keyword step names, subdirectory execution, live schema conformance, self-dogfooding validation/selectivity of repository-root `ci.cimple`, and monorepo template-inherited matrices with conditional lockfile guards and per-runner sharding.
- **The examples end as they say.** Each of the twenty-four changes across the four mock repositories runs in a repository of its own: the status of the command, how each step ended, and what it says when it refuses.

CI runs `ci.cimple` via the pinned public `cimple v0.1.0` binary on GitHub-hosted `ubuntu-latest` (plus macOS tests on `main`) to check `llms-full.txt`, Rust and `.cimple` formatting, `cargo deny check`, clippy and rustdoc (`RUSTDOCFLAGS=-D warnings cargo doc --no-deps`) across default and `--no-default-features`, unit, doc, repository, scenario, static musl, and release tests, `cargo package`, and prints what the command says for each change of the examples.

No test covers a reader that has left (tried by hand).

## Decisions

The owner's, of 5 December 2026 unless a date is given:

- **A tool that knows no language and no host.** "could ci be language agnostic, and described just in term of rules and command lines ? (e.g. if files change, run build X; if linter doesn't pass, block step). It should also work well with github actions, but should not be dependent on it (or even know it exists)."
- **Generic.** "can we investigate making a very generic CI tool, that would cover all the main common cases, be simple, generic and tool agnostic."
- **On `machine`.** "machine can be the underlying mechanism, but we probably want a CI layer on top ?"
- **No record of what passed.** On a first shape that goes by the files that changed since a commit, with no record of what passed: "ok".
- **A list of steps.** On what the tool is, a list of steps that becomes a machine or a machine that the repository writes itself: "list of steps".
- **Details are settled from common practice.** "can't you figure that out yourself instead of asking me all the details ?", and "the most common one is the Github Actions". So the details are settled below, and the owner corrects any of them.
- **The name, and its own repository.** "the name of the tool is "cimple". let's create the repo for it, and start some implementation".
- **Mock examples, seen in GitHub Actions.** "I want to see how it would work with github actions on mock examples we will make as "representative" e2e use cases."
- **No version yet.** "don't worry about managing the version of the tool for now, since nothing else uses it."
- **A list of commands.** "run should optionally be a list of commands (for readability)".
- **The spec is this file.** "write the spec to markdown file for cimple like you did before, I'll continue this project with another agent". Moved to `docs/spec.md` alongside ADRs in `docs/adr/` for the public release.
- **Public release under `x-tangent-lab` (`v0.1.0`).** On 27 December 2026: adopt dual `MIT OR Apache-2.0` licensing, `crates/cimple/` workspace packaging as `x-tangent-lab-cimple`, crates.io dependencies (`x-tangent-lab-clic 0.1.0`, `x-tangent-lab-machine 0.1.0`), `issues-only` governance, GitHub-hosted CI, and keyless OIDC + attested binary releases.
- **Upgrade to `machine v0.2.0` and `clic v1.0.0`, and approve the phased roadmap.** On 6 December 2026: upgrade to `machine v0.2.0` (in its own repository, with static DAGs, `format_module`, `Running.dir`, `Cancel`/process-group cleanup) and `clic v1.0.0`, and approved separating hard prerequisites (`needs`) from soft fail-fast gates (`after`) in a later milestone.
- **Release `v0.1.0`.** On 7 December 2026: "let's make this one v0.1.0".
- **Upgrade to `machine v1.0.0` and `clic v2.0.0`.** On 8 December 2026: adopt stable `machine v1.0.0` (modular `Program::check`, nominal record types, dynamic parallel fan-out, builder APIs) and `clic v2.0.0`.
- **Add step metadata (`meta`), coupled matrix rows (`matrix.rows`), runtime guards (`guard`), and dynamic fan-out (`each`).** On 8 December 2026: owner approved all four capabilities one by one — opaque `meta` labels forwarded to `Plan` and `Report` JSON, named coupled `matrix.rows` compiled with nominal `machine` records, explicit `[step.<name>.guard]` with guarded `files`, `skip_on = ["exit:...", "output:..."]`, and cascade-skip through `needs`, and `[step.<name>.each]` with explicit expected JSON `format` (`json-list` / `json-records`) compiled via `machine`'s `for ITEM in LIST`.
- **Tighten configuration schema ahead of `v1.0.0`.** On 8 December 2026: owner approved making the schema explicit and unambiguous for agents and human reviewers — fixed keys (`axes`, `rows`, `exclude`) under `[step.<name>.matrix]`, named tables only under `[step.<name>.matrix.exclude]`, explicit typed field map only under `[step.<name>.each.fields]`, and allowing `files` to be omitted when `guard.files` is set.
- **Add composable step templates (`[template.<name>]`).** On 8 December 2026: owner approved explicit reusable step templates with `params` (required), `with` (optional defaults), multi-template `use` composition (left-to-right precedence, templates inheriting templates), append/union for list fields (`files`, `needs`, `after`), key merge for maps (`env`, `meta`, `with`), scalar overrides, and `{{param}}` substitution across all string fields including `files`.
- **Add `check`, `show`, `schema`, and `schema_version = 1`.** On 8 December 2026: owner approved offline validation (`cimple check [--json]`), fully resolved JSON step inspection (`cimple show [--only ...]`), canonical Draft 2020-12 JSON Schema generation (`cimple schema [--target config|plan|report|show]`), and stamping `schema_version = 1` on JSON outputs.
- **Adopt four-edge two-pass execution model, two-phase conditional guards, `foreach`, strict git diff errors, and `machine v2.0.0`.** On 9 December 2026: owner finalized the four-edge dependency matrix (`after`, `pulls`, `follows`, `needs`), pure boolean two-pass selection (`L -> D -> R`), two-phase conditional guards with `CIMPLE_BASE`/`CIMPLE_MERGE_BASE`/`CIMPLE_MATCHED_FILES`, `machine v2.0.0` branch-conditional edges for mixed hard/soft unconditional guards, renaming `each` to `foreach`, explicit `with` passthrough for matrix-to-template parameters, implicit `files` with implicit-`finally` suppression, strict exit-125 refusal when git cannot diff `--base`, and `--phase main|guard` on `cimple machine` (formally documented in `MODEL.md`).
- **Add the `.cimple` language (`ci.cimple`) and `cimple fmt`.** On 9 December 2026: owner finalized the `.cimple` DSL (consistent-space indentation with `cimple fmt` normalizing to 2 spaces, dedicated `./`/`../`/`/` path syntax, `not` exclusions, `@group` strictly for step groups, visual 4-edge arrows `(u)`/`(u)>`/`<(u)`/`<(u)>` in fixed header order, typed `skip_on`, `$`/`$:`/`$ [...]`/`run = [...]` commands, and `GUIDE.md` cookbook) registered alongside `.toml` and `.json` via `clic::ConfigFormat`.
- **Add comprehensive CI tests, cut `v0.2.0`, and dogfood `cimple` as its own CI.** On 9 December 2026: owner requested extensive end-to-end CI tests across simple and complex workflows and running `cimple` as its own CI, cutting `v0.2.0` first so CI always runs from a pinned release tag before deciding on `v1.0.0`.
- **Allow `matrix` inside `[template.*]` (`v0.3.0`).** On 9 December 2026: owner approved adding `matrix` to templates so templates cover every step field (whole-field override, template `{{param}}` substitution inside `matrix` values, and explicit `with = { p = "{{p}}" }` passthrough for child templates that define a matrix).
- **Add `cimple plan --resolve-guards` (`Steps::resolve_plan`).** On 9 December 2026: owner approved adding `--resolve-guards` to `cimple plan` so multi-runner planners can resolve Phase 0 conditional `guard [files]` checks once before provisioning worker runners.
- **Release `v1.0.0`.** On 10 December 2026: owner approved cutting the first stable release `v1.0.0` after verifying matrix templates, `plan --resolve-guards`, `machine v2.0.2` large-DAG compilation speed, and full-scale monorepo parity.

Not confirmed by the owner. Each is settled from how the common tools work, and says what it follows. Where one goes apart from GitHub Actions, it says so, and why:

| What | The choice | What it follows |
| --- | --- | --- |
| The word for "waits for" | `needs` (hard prerequisite, pulls upstream in) and `after` (soft ordering gate, does not pull in). | Owner approved on 6 December 2026: combines hard build prerequisites with GitLab-style optional ordering. |
| A step that waits for several steps | `needs` and `after` each take one name or a list. | GitHub: `needs` "can be a string or array of strings". Every acyclic graph is accepted. |
| Steps that wait for nothing | They run at the same time. | GitHub: jobs "run in parallel by default". |
| A step that is not needed | Soft `after` gates block nothing when skipped; hard `needs` pull their prerequisites in so clean runners never miss build artifacts. | Combines fail-fast gating with clean-runner build correctness. |
| A step in the middle that is not needed | The order around it stays. | No tool was followed: so that what a failure blocks is the same for every change. |
| What is shown | What a step wrote, whole, when the step ends, under its name. | Ninja: "Command output is always buffered." make has it as `--output-sync`, and Turborepo groups the output by task in CI. |
| Where patterns and commands start | At the root of the repository that is checked, wherever the description is kept. | GitHub: path patterns "start from the repository's root", and the repository's folder is "the default working directory" of steps. |
| `**/` in a pattern | Any number of folders, none included. | GitHub: `**/README.md` matches `README.md` and `js/README.md`. |
| A step with several commands | In order in one shell, ended by the first command that fails. | GitLab: `script` takes "a string or an array of strings", and when a command fails "the job fails and further commands do not execute". GitHub: "When you provide multi-line commands, each line runs in the same shell." Apart from GitHub, whose shell is `sh -e`: that goes on past a failing command that starts with `!`, which was tried, and here such a command ends the step. |

Not confirmed by the owner either:

- **A list no longer means a program and its arguments.** It did until the owner asked that a list be commands, and a list cannot mean both. The owner was told, and did not answer.
- **A file of the description that changed makes every step needed.**
- **The command ends with 125** when it cannot do what it is asked (`clic::exit::FAILED`), and with `128 + signal` when stopped by `SIGINT` or `SIGTERM`.
- **An example is a folder** with stand-in commands, and one test runs them all.

## Not built

- More examples. Four exist (`one-project`, `monorepo`, `adaptive`, `platform`).

Left for later, each with why it waits:

| What | Why it waits |
| --- | --- |
| A step that is a machine of the repository | For what a command line cannot say: wait for a person, custom loops. |
| Folding the log and a summary, for a host | cimple prints no mark of a host. The text would have to come from the repository (which can read `--results`). |
| A record of what passed | Left out with the owner's "ok". |

## Open

- **The machine of a list is hard to read** when its commands hold quotes, since each `'` becomes `'\''`. It is exact, and no other way of writing it was looked for.
