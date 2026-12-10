# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads, and its dependency edges (`needs`, `follows`, `pulls`, `after`).

## Scope

- Read main steps (`[step.<name>]`), optional end-of-run teardown steps (`[finally.<name>]`, running after the main DAG passes or fails via `on = "always"` or `on = "failure"`), optional composable step templates (`[template.<name>]`, applied via `use` and `with`), optional named file sets (`[files]`), optional named step groups (`[groups]`, referenced as `@group` in dependency fields and `--only`), and optional shared defaults (`[defaults]` for `dir`, `env`, `timeout`, `retries`, and `meta`). Each step has a name, a shell command (`run`, one or a list) or no-shell argument list (`exec`), ordered include/exclude file patterns (`!pattern` and `@group`; optional with an implicit default — `[]` when a conditional `guard.files` or invalidating edge `needs`/`follows` is set, `["**"]` otherwise), four dependency edges (`needs`, `follows`, `pulls`, `after`), optional per-step `dir`, `env`, `timeout`, `retries`, `allow_failure`, opaque `meta` key-value labels (forwarded to `plan` and `results` JSON), optional runtime `guard` checks (`[step.<name>.guard]`: two-phase conditional `guard.files` checks with `CIMPLE_BASE`/`CIMPLE_MERGE_BASE`/`CIMPLE_MATCHED_FILES`, or unconditional inline guards cascading `skipped` through pulling edges `needs`/`pulls` without skipping `follows`/`after`), optional dynamic `foreach` fan-out (`[step.<name>.foreach]` discovering JSON lists or explicitly typed records at runtime), and optional `matrix` (`axes`, coupled `rows`, and named `exclude` tables, with `{{param}}` substitution and explicit `with` passthrough to templates).
- Run the commands of a `run` list in order, in one shell, and end the step at the first that fails.
- Ask git which files changed since the work of a repository left a commit (`git merge-base <base> HEAD`).
- Say which steps a change needs using the pure boolean two-pass model (formally defined in [MODEL.md](MODEL.md), with recipes in [GUIDE.md](GUIDE.md)): Pass 1 invalidates downstream along `needs` and `follows`, and Pass 2 pulls upstream prerequisites along `needs` and `pulls` without re-triggering Pass 1, optionally sliced to a subset with `only` and inspectable as a JSON execution plan (`plan`).
- Write the needed steps as one machine of the `machine` library: a static dependency graph where steps with no order between them run side by side, and every step waits for its predecessors while distinguishing pulling edges from non-pulling edges on `skipped`.
- Run that machine with optional concurrency cap (`jobs`), `fail_fast`, live prefixed `stream` output, per-step `logs` files, and a JSON run report (`results`).
- Tell when each step starts, retries, and ends with its elapsed time and output.
- The command `cimple` does all this from configuration files (`-c` / `--config`, `.cimple`, `.toml`, or `.json`, chained in order) and CLI options or `key=value` overrides, which the `clic` library reads, plus canonical formatting with `cimple fmt`.

## The command

- `cimple run` says what changed and which steps are needed, resolves any undecided conditional guards first, runs the main and `finally` phases, and says how each step ended: passed, failed, failed (allowed), skipped, blocked, or not needed.
- `cimple plan [--resolve-guards]` prints the execution plan (selection, pending conditional guards, topological order, parallel waves, match/invalidation/pull reasons, and direct wait edges) as versioned JSON (`schema_version = 1`), offline by default or resolving Phase 0 conditional guards first when `--resolve-guards` is passed.
- `cimple machine [--phase main|guard]` prints the machine that a run would run (either the main phase or the Phase 0 conditional guard phase).
- `cimple check [--json]` validates the description and compiled machines offline (no git repository or `--base` required, no commands executed), printing diagnostics to stderr or structured JSON with `--json`.
- `cimple show [--only <step|@group>]` prints every fully resolved concrete step (with defaults, templates, groups, and matrices expanded) as versioned JSON without inspecting git or running commands.
- `cimple schema [--target config|plan|report|show]` prints the canonical Draft 2020-12 JSON Schema for configuration files or JSON outputs without needing a configuration file.
- `cimple fmt [--check] [--indent <n>] [files...]` formats `.cimple` files canonically (default 2-space indent, `-` for stdin, defaults to `ci.cimple`), preserving comments and command text byte-for-byte.
- `-c` / `--config` loads one or more `.cimple`, `.toml`, or `.json` files, merged in order. `--base` (or `base=...`) sets the commit to compare with; `--everything` (or `everything=true`) marks every step needed without asking git what changed (and runs from the current folder if not inside a git repository).
- Optional controls: `--only <step|@group>` (repeatable; restrict to a subset of steps, matrix templates, or `@group` step groups intersected with needed steps without re-pulling excluded prerequisites), `--jobs <n>` (max concurrent steps), `--fail-fast` (cancel remaining steps on first failure), `--stream` (stream `[<step>]` prefixed lines live instead of buffering), `--logs <dir>` (keep per-step stdout/stderr files), and `--results <file>` (write a JSON summary of every step's outcome, exit status, attempts, and duration).
- Every step is needed when `--everything` is set or when a configuration file of the description changed. When git cannot resolve `--base` or compute a merge-base/diff, `cimple` refuses with status 125 instead of guessing.
- Patterns and commands start at the root of the repository that holds the folder of the command (or the current folder with `--everything` outside a repository), unless a step sets `dir`.
- It ends with 0 when no step failed, with 1 when one did, with 128 + signal when stopped by `SIGINT` or `SIGTERM` (terminating active child process trees), and with 125 when it cannot do what it is asked.

## What it does not do

- Know a language or a host: it reads no environment variable, and prints no mark of a host.
- Install anything, or keep a record of what passed.
- Start the command of a step itself: `machine` does.
- Stop a command of several lines at its first line that fails: the shell runs a command as it is written. A list of commands is what stops.

## What it must not know

Any project that uses it.

## Requirements

A Unix system, with `git` and `/bin/sh`.

## Examples

`cargo test` runs these examples.

The steps of a small book, in `ci.cimple`:

```cimple
# ci.cimple

files:
  # A named reusable file set; `not` excludes matching paths in order.
  notes = [./notes/**, not ./notes/drafts/**]

# `*` is any characters but `/`.
step spelling [./notes/*.md]:
  # A command line, which the shell runs.
  $ ! grep --line-number 'teh' notes/*.md

# `notes` references the named file set above (`**` matches across folders).
step links [notes]:
  # Several commands, in one shell: the folder of the first holds for the
  # second, and the first that fails ends the step.
  $ cd notes
  $ test -e index.md

# `<(links)>` (`needs`) invalidates downstream and pulls prerequisites;
# `(spelling)` (`after`) orders only when both run.
step book [notes, ./cover.txt] <(links)> (spelling):
  $ cat notes/*.md | wc -l

step licence [./LICENCE]:
  # A program and its arguments, run with no shell.
  $ ["test", "-s", "LICENCE"]
```

`cimple machine -c ci.cimple --everything` prints the machine of every step. `licence`, `links` and `spelling` run at the same time, and `book` starts once `links` and `spelling` pass. The two commands of `links` are one command line, where the shell reads each one whole and goes on while they pass:

```machine
use std: all

book = $ cat notes/*.md | wc -l
licence = ["test", "-s", "LICENCE"]
links = $ eval 'cd notes' && eval 'test -e index.md'
spelling = $ ! grep --line-number 'teh' notes/*.md
check = all(licence & links & spelling & book < (links, spelling))
```

After a change to one note that misspells a word, `cimple run -c ci.cimple --base main` runs three of the four steps and ends with 1. The two steps that run at the same time may tell in another order:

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

<details>
<summary>The same in code</summary>

```rust
use std::collections::BTreeMap;

use cimple::{RunOptions, Selection, Step, StepStatus, Steps};

fn main() -> Result<(), Vec<String>> {
    let texts = |texts: &[&str]| -> Vec<String> { texts.iter().map(|one| one.to_string()).collect() };
    let step = |run: &[&str], files: &[&str], needs: &[&str], after: &[&str]| Step {
        run: texts(run),
        files: Some(texts(files)),
        needs: texts(needs),
        after: texts(after),
        ..Step::default()
    };
    // Named file sets and steps, described in code. All faults are reported together.
    let files = BTreeMap::from([(
        "notes".to_owned(),
        texts(&["notes/**", "!notes/drafts/**"]),
    )]);
    let steps = Steps::with_files(
        BTreeMap::from([
            (
                "spelling".to_owned(),
                step(
                    &["! grep --line-number 'teh' notes/*.md"],
                    &["notes/*.md"],
                    &[],
                    &[],
                ),
            ),
            (
                "links".to_owned(),
                step(&["cd notes", "test -e index.md"], &["@notes"], &[], &[]),
            ),
            (
                "book".to_owned(),
                step(
                    &["cat notes/*.md | wc -l"],
                    &["@notes", "cover.txt"],
                    &["links"],
                    &["spelling"],
                ),
            ),
            (
                "licence".to_owned(),
                Step {
                    exec: texts(&["test", "-s", "LICENCE"]),
                    files: Some(texts(&["LICENCE"])),
                    ..Step::default()
                },
            ),
        ]),
        files,
    )?;

    // Changing only `cover.txt` matches `book` directly, pulls in `links` via
    // `needs`, and leaves `spelling` (`after`) and `licence` out.
    let cover = ["cover.txt".to_owned()];
    let cover_needed = steps.needed(&cover);
    assert_eq!(cover_needed["links"].steps, ["book"]);
    assert!(!cover_needed.contains_key("spelling"));

    // Changing a note matches `book`, `links`, and `spelling` directly.
    let plan = steps.plan(
        Selection::Changed {
            base: "main".to_owned(),
            files: vec!["notes/intro.md".to_owned()],
        },
        [],
    )?;
    assert_eq!(plan.order, ["links", "spelling", "book"]);
    assert_eq!(plan.waves, [vec!["links", "spelling"], vec!["book"]]);

    // The machine of those steps, as a machine file.
    let made = steps
        .machine(plan.order.iter().map(String::as_str))?
        .expect("a step is needed");
    assert!(
        made.text
            .ends_with("check = all(links & spelling & book < (links, spelling))\n")
    );

    // A run, in the folder of the program, returning a structured JSON-ready
    // report. That folder holds no note here, so `links` fails, and `book`
    // never starts.
    let report = made
        .run_report(&steps, &RunOptions::default(), |told| println!("{told:?}"))
        .map_err(|wrong| vec![wrong])?;
    assert!(!report.passed);
    assert_eq!(report.steps["links"].status, StepStatus::Failed);
    assert_eq!(report.steps["book"].status, StepStatus::Blocked);
    assert_eq!(report.steps["licence"].status, StepStatus::NotNeeded);
    Ok(())
}
```

</details>
