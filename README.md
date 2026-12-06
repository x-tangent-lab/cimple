# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads and the steps it needs.

## Scope

- Read steps. Each has a name, a command, patterns for the files that it reads, and the names of the steps that it needs.
- Ask git which files changed since the work of a repository left a commit.
- Say which steps a change needs: those that read a file that changed.
- Write the needed steps as one machine of the `machine` library: a step and the steps that need it one after the other, steps with no order between them side by side.
- Run that machine. Steps with no order between them run at the same time, and a step that fails blocks only the steps that wait for it.
- Tell when each step starts, and how it ended, with what it wrote, whole.
- The command `cimple` does all this from a chain of TOML files and operations, which the `clic` library reads.

## The command

- `cimple run` says what changed and which steps are needed, runs them, and says how each step ended: passed, failed, blocked or not needed.
- `cimple machine` prints the machine that a run would run.
- `base` is the commit to compare with. With `everything = true`, every step is needed and git is not asked.
- Every step is needed too when git cannot say what changed, and when a file of the description changed.
- Patterns and commands start at the root of the repository that holds the folder of the command.
- It ends with 0 when no step failed, with 1 when one did, and with 125 when it cannot do what it is asked.

## What it does not do

- Know a language or a host: it reads no variable of a host, and prints no mark of one.
- Install anything, or keep a record of what passed.
- Start the command of a step itself: `machine` does.
- Show what a step writes before the step has ended.
- Write every order of steps. Two steps with no order between them, where both wait for a third step and one of them alone waits for a fourth, are refused.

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
# A program and its arguments, run with no shell.
run = ["test", "-e", "notes/index.md"]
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

`cimple machine check.toml everything=true` prints the machine of every step. `spelling` and `links` run at the same time, then `book`, and `licence` beside them:

```machine
use std: all

book = $ cat notes/*.md | wc -l
licence = $ test -s LICENCE
links = ["test", "-e", "notes/index.md"]
spelling = $ ! grep --line-number 'teh' notes/*.md

check = all((all(links & spelling), book) & licence)
```

After a change to one note that misspells a word, `cimple run check.toml base=main` runs three of the four steps and ends with 1. The two steps that run at the same time may tell in another order:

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

use cimple::{End, Run, Step, Steps};

fn main() -> Result<(), Vec<String>> {
    let step = |run: Run, files: &[&str], needs: &[&str]| Step {
        run,
        files: files.iter().map(|one| one.to_string()).collect(),
        needs: needs.iter().map(|one| one.to_string()).collect(),
    };
    let line = |line: &str| Run::Line(line.to_owned());
    let links = ["test", "-e", "notes/index.md"].map(str::to_owned);
    // Steps, described in code. What is wrong with them is said all at once.
    let steps = Steps::new(BTreeMap::from([
        (
            "spelling".to_owned(),
            step(line("! grep --line-number 'teh' notes/*.md"), &["notes/*.md"], &[]),
        ),
        (
            "links".to_owned(),
            step(Run::Arguments(links.to_vec()), &["notes/**"], &[]),
        ),
        (
            "book".to_owned(),
            step(
                line("cat notes/*.md | wc -l"),
                &["notes/**", "cover.txt"],
                &["spelling", "links"],
            ),
        ),
        (
            "licence".to_owned(),
            step(line("test -s LICENCE"), &["LICENCE"], &[]),
        ),
    ]))?;

    // The steps that a change needs, from the files that changed, with no git.
    let changed = ["notes/intro.md".to_owned()];
    let needed = steps.needed(&changed);
    let names: Vec<&str> = needed.keys().copied().collect();
    assert_eq!(names, ["book", "links", "spelling"]);

    // The machine of those steps, as a machine file.
    let made = steps.machine(names)?.expect("a step is needed");
    assert!(made.text.ends_with("check = all(links & spelling), book\n"));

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
