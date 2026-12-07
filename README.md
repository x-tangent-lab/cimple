# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads, its hard prerequisites (`needs`), and its soft ordering gates (`after`).

## Scope

- Read steps and optional named file sets (`[files]`). Each step has a name, a shell command (`run`, one or a list) or no-shell argument list (`exec`), ordered include/exclude file patterns (`!pattern` and `@group`), hard prerequisites (`needs`), soft ordering gates (`after`), and optional `dir`, `env`, `timeout`, and `retries`.
- Run the commands of a `run` list in order, in one shell, and end the step at the first that fails.
- Ask git which files changed since the work of a repository left a commit.
- Say which steps a change needs: those matching a changed file plus any prerequisites pulled in through `needs` (`after` orders steps when both run without pulling skipped steps in).
- Write the needed steps as one machine of the `machine` library: a static dependency graph where steps with no order between them run side by side, and every step waits for the steps it needs or comes after.
- Run that machine with optional concurrency cap (`jobs`), `fail_fast`, live prefixed `stream` output, and per-step `logs` files.
- Tell when each step starts, retries, and ends with its elapsed time and output.
- The command `cimple` does all this from configuration files (`-c` / `--config`, TOML or JSON) and CLI options or `key=value` overrides, which the `clic` library reads.

## The command

- `cimple run` says what changed and which steps are needed, runs them, and says how each step ended: passed, failed, blocked or not needed.
- `cimple machine` prints the machine that a run would run.
- `-c` / `--config` loads one or more TOML or JSON files, merged in order. `--base` (or `base=...`) sets the commit to compare with; `--everything` (or `everything=true`) marks every step needed without asking git what changed (and runs from the current folder if not inside a git repository).
- Optional run controls: `--jobs <n>` (max concurrent steps), `--fail-fast` (cancel remaining steps on first failure), `--stream` (stream `[<step>]` prefixed lines live instead of buffering), and `--logs <dir>` (keep per-step stdout/stderr files).
- Every step is needed too when git cannot say what changed, and when a configuration file of the description changed.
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

The steps of a small book, in a file:

```toml
# check.toml

[files]
# A named reusable file set; `!` excludes matching paths in order.
notes = ["notes/**", "!notes/drafts/**"]

[steps.spelling]
# A command line, which the shell runs.
run = "! grep --line-number 'teh' notes/*.md"
# `*` is any characters but `/`.
files = ["notes/*.md"]

[steps.links]
# Several commands, in one shell: the folder of the first holds for the
# second, and the first that fails ends the step.
run = [
    "cd notes",
    "test -e index.md",
]
# `@notes` references the named file set above (`**` matches across folders).
files = ["@notes"]

[steps.book]
run = "cat notes/*.md | wc -l"
files = ["@notes", "cover.txt"]
# `needs` pulls prerequisites into the run; `after` orders only when both run.
needs = "links"
after = "spelling"

[steps.licence]
# A program and its arguments, run with no shell.
exec = ["test", "-s", "LICENCE"]
files = ["LICENCE"]
```

`cimple machine -c check.toml --everything` prints the machine of every step. `licence`, `links` and `spelling` run at the same time, and `book` starts once `links` and `spelling` pass. The two commands of `links` are one command line, where the shell reads each one whole and goes on while they pass:

```machine
use std: all

book = $ cat notes/*.md | wc -l
licence = ["test", "-s", "LICENCE"]
links = $ eval 'cd notes' && eval 'test -e index.md'
spelling = $ ! grep --line-number 'teh' notes/*.md
check = all(licence & links & spelling & book < (links, spelling))
```

After a change to one note that misspells a word, `cimple run -c check.toml --base main` runs three of the four steps and ends with 1. The two steps that run at the same time may tell in another order:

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

use cimple::{End, Step, Steps};

fn main() -> Result<(), Vec<String>> {
    let texts = |texts: &[&str]| -> Vec<String> { texts.iter().map(|one| one.to_string()).collect() };
    let step = |run: &[&str], files: &[&str], needs: &[&str], after: &[&str]| Step {
        run: texts(run),
        files: texts(files),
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
                    files: texts(&["LICENCE"]),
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
    let changed = ["notes/intro.md".to_owned()];
    let needed = steps.needed(&changed);
    let names: Vec<&str> = needed.keys().copied().collect();
    assert_eq!(names, ["book", "links", "spelling"]);

    // The machine of those steps, as a machine file.
    let made = steps.machine(names)?.expect("a step is needed");
    assert!(
        made.text
            .ends_with("check = all(links & spelling & book < (links, spelling))\n")
    );

    // A run, in the folder of the program, which is told what happens as it
    // goes. That folder holds no note here, so `links` fails, and `book`
    // never starts.
    let ends = made.run(|told| println!("{told:?}"));
    let ends = ends.map_err(|wrong| vec![wrong])?;
    assert_eq!(ends["links"], End::Failed);
    assert_eq!(ends["book"], End::Blocked);
    Ok(())
}
```

</details>
