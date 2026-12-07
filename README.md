# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads and the steps it needs.

## Scope

- Read steps. Each has a name, a command or a list of commands, patterns for the files that it reads, and the names of the steps that it needs.
- Run the commands of a list in order, in one shell, and end the step at the first that fails.
- Ask git which files changed since the work of a repository left a commit.
- Say which steps a change needs: those that read a file that changed.
- Write the needed steps as one machine of the `machine` library: a static dependency graph where steps with no order between them run side by side, and every step waits for the steps it needs.
- Run that machine. Steps with no order between them run at the same time, and a step that fails blocks only the steps that wait for it.
- Tell when each step starts, and how it ended, with what it wrote, whole.
- The command `cimple` does all this from configuration files (`-c` / `--config`, TOML or JSON) and CLI options or `key=value` overrides, which the `clic` library reads.

## The command

- `cimple run` says what changed and which steps are needed, runs them, and says how each step ended: passed, failed, blocked or not needed.
- `cimple machine` prints the machine that a run would run.
- `-c` / `--config` loads one or more TOML or JSON files, merged in order. `--base` (or `base=...`) sets the commit to compare with; `--everything` (or `everything=true`) marks every step needed without asking git what changed (and runs from the current folder if not inside a git repository).
- Every step is needed too when git cannot say what changed, and when a configuration file of the description changed.
- Patterns and commands start at the root of the repository that holds the folder of the command (or the current folder with `--everything` outside a repository).
- It ends with 0 when no step failed, with 1 when one did, with 128 + signal when stopped by `SIGINT` or `SIGTERM` (terminating active child process trees), and with 125 when it cannot do what it is asked.

## What it does not do

- Know a language or a host: it reads no environment variable, and prints no mark of a host.
- Install anything, or keep a record of what passed.
- Start the command of a step itself: `machine` does.
- Show what a step writes before the step has ended.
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

[steps.spelling]
# A command line, which the shell runs.
run = "! grep --line-number 'teh' notes/*.md"
# The files that the step reads: a change to one of them makes it needed.
# `*` is any characters but `/`.
files = ["notes/*.md"]

[steps.links]
# Several commands, in one shell: the folder of the first holds for the
# second, and the first that fails ends the step.
run = [
    "cd notes",
    "test -e index.md",
]
# `**` is any characters, folders included.
files = ["notes/**"]

[steps.book]
run = "cat notes/*.md | wc -l"
files = ["notes/**", "cover.txt"]
# The steps that must pass before it starts: one name, or a list.
needs = ["spelling", "links"]

[steps.licence]
run = "test -s LICENCE"
files = ["LICENCE"]
```

`cimple machine -c check.toml --everything` prints the machine of every step. `licence`, `links` and `spelling` run at the same time, and `book` starts once `links` and `spelling` pass. The two commands of `links` are one command line, where the shell reads each one whole and goes on while they pass:

```machine
use std: all

book = $ cat notes/*.md | wc -l
licence = $ test -s LICENCE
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
==> links passed
==> spelling failed with status 1
notes/intro.md:1:teh first note
==> how each step ended:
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
    let step = |run: &[&str], files: &[&str], needs: &[&str]| Step {
        run: texts(run),
        files: texts(files),
        needs: texts(needs),
    };
    // Steps, described in code. What is wrong with them is said all at once.
    let steps = Steps::new(BTreeMap::from([
        (
            "spelling".to_owned(),
            step(&["! grep --line-number 'teh' notes/*.md"], &["notes/*.md"], &[]),
        ),
        (
            "links".to_owned(),
            step(&["cd notes", "test -e index.md"], &["notes/**"], &[]),
        ),
        (
            "book".to_owned(),
            step(
                &["cat notes/*.md | wc -l"],
                &["notes/**", "cover.txt"],
                &["spelling", "links"],
            ),
        ),
        (
            "licence".to_owned(),
            step(&["test -s LICENCE"], &["LICENCE"], &[]),
        ),
    ]))?;

    // The steps that a change needs, from the files that changed, with no git.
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
