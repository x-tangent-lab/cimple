# cimple

Run the steps that a change needs: a list of steps, each with a command, the files it reads and the steps it needs.

This describes cimple as it is on `main` on 5 December 2026. It stands alone: what the tool does, what was decided and by whom, what is not built, and what is open. No test reads this file, so a change to the tool changes it by hand, in the same pull request.

## Scope

- It reads steps. Each has a name, a command or a list of commands, patterns for the files that it reads, and the names of the steps that it needs.
- It asks git which files changed since the work of a repository left a commit.
- It decides which steps a change needs: those that read a file that changed.
- It writes the needed steps as one machine of the `machine` library, and that library runs it. What `machine` does with steps one after the other and side by side is the whole of the order: nothing else decides what runs or what is blocked.
- It adds what `machine` does not know: which steps a change needs, and how each step ended.
- It says what it will do before anything runs, each step as it starts and as it ends, and how every step ended.
- The command `cimple` does all this from a chain of TOML files and operations, which the `clic` library reads.
- It knows no language and no host: it reads no variable of a host, and prints no mark of one.
- It installs nothing, and keeps no record of what passed.
- It starts no command of a step itself: `machine` does. It starts git.
- It must not know any project that uses it.

## Rules

### A description

A description is a chain of TOML files and operations. The files are merged in their order, and an operation `key=value` sets one value.

| Key | Type | When it is left out | What it says |
| --- | --- | --- | --- |
| `steps.<name>.run` | text, or a list of texts | it is an error | The command of the step, or its commands, each a command line for the shell. |
| `steps.<name>.files` | a list of patterns | it is an error | The files that the step reads. `**` says every file. |
| `steps.<name>.needs` | text, or a list of texts | the step waits for nothing | The steps that must pass before it starts, by name. |
| `base` | text | it is an error, unless `everything` is `true` | The commit to compare with. |
| `everything` | `true` or `false` | `false` | Every step is needed, whatever changed. |

- A key that is none of these is an error.
- Steps are named tables, never a list of tables, so that a second file of the chain changes one step by its name.
- A description with no step is refused.
- A step's name is a lowercase letter, then lowercase letters, digits and `-`.
- Five names are refused, because the machine that is made keeps them: `check`, the name of the whole, `all`, and the words `use`, `as` and `type` of the machine language.
- A `run` that is an empty list is refused, and so is a command that is empty or blank.
- A pattern that is empty, or that starts with `/`, is refused: it would match no file.
- A list of files may be empty. Such a step is needed only when every step is.
- `needs` names steps of the description. A name that no step has is refused.
- A step that needs itself, directly or through others, is refused.
- One order of steps is refused: see "The order between steps".
- What is wrong with each step is said all at once, one sentence for each thing. A step that needs itself, then the refused order, are looked for once every step is sound on its own.

One example, used below:

```toml
# check.toml

[steps.format]
run = "cargo fmt --check"
files = ["src/**", "tests/**"]

[steps.lints]
run = "cargo clippy --locked --all-targets -- --deny warnings"
files = ["src/**", "tests/**", "Cargo.toml", "Cargo.lock"]

[steps.tests]
# Several commands, in one shell: the first that fails ends the step.
run = [
    "cargo test --locked",
    "cargo test --locked --doc",
]
files = ["src/**", "tests/**", "Cargo.toml", "Cargo.lock", "README.md"]
needs = "lints"

[steps.docs]
run = "cargo doc --locked"
files = ["src/**", "Cargo.toml", "Cargo.lock", "README.md"]
needs = "lints"

[steps.package]
run = "cargo package --locked"
files = ["**"]
needs = "tests"
```

It is run as `cimple run check.toml base=origin/main`.

### Patterns

- A pattern is a path, from the root of the repository, with `/` between folders. It matches the whole path of a file, never a part of it.
- `*` stands for any characters but `/`. `src/*` matches `src/a.rs`, and not `src/a/b.rs`.
- `**` stands for any characters. `src/**` matches `src/a.rs` and `src/a/b.rs`, and not `src` or `srcs/a.rs`.
- `**/` where the name of a folder would start stands for any number of folders, none included. `**/notes.md` matches `notes.md` and `a/b/notes.md`, and not `a/my-notes.md`.
- Every other character stands for itself. There is no `?`, no `[...]`, and no pattern that takes files away.

### The files that changed

- The caller always gives the commit, as `base`. No commit is taken by default, and no variable of a host is read to find one.
- The repository that is checked is the one that holds the folder where the command runs. Git says where its root is. In a folder that is in no repository, the command cannot run.
- The files as they are now are compared with the commit where the current work left `base`.
- Five things count as changed: what was committed since the work left that commit, what is not committed yet, a new file that git does not ignore, a removed file, and a moved file at both of its paths.
- What changed in `base` since the work left it does not count. What git ignores does not count.
- Git cannot say what changed when it does not know the commit, when the work never left it, and when `base` starts with `-`, which git would read as one of its options. Every step is then needed, and the command says so.
- With `everything`, git is not asked what changed.
- Git is asked four things: `git rev-parse --show-toplevel`, `git merge-base <base> HEAD`, `git diff --name-only --no-renames -z <commit> --`, and `git ls-files --others --exclude-standard -z`.

### Which steps are needed

- A step is needed when a file that changed matches one of its patterns.
- Every step is needed when a file of the description changed: one of the TOML files of the chain.
- Every step is needed when git cannot say what changed, and with `everything`.
- Whether a step is needed never hangs on another step. A change to the files of `lints` alone does not make `tests` needed.
- A step that is not needed does not run, and blocks nothing. The steps that need it wait, in its place, for the steps that it needs.

With the description above, as the command says it:

| The change touches | Needed | Not needed |
| --- | --- | --- |
| `src/lib.rs` | all five | none |
| `Cargo.lock` | `lints`, `tests`, `docs`, `package` | `format` |
| `README.md` | `tests`, `docs`, `package` | `format`, `lints` |
| `LICENSE` | `package` | the four others |
| `check.toml` | all five | none |

### The order between steps

- A step waits for the steps that it needs, and for those that they need.
- Steps with no order between them run at the same time. Nothing limits how many.
- A step that fails blocks the steps that wait for it, and no other step.
- A step in the middle that is not needed keeps the order around it. Suppose that `tests` needs `lints`, and that `lints` needs `format`: when `lints` is not needed and `format` fails, `tests` is blocked. So what a failure blocks is the same for every change.
- The order is written with two things, which is all a machine has: steps one after the other, and steps side by side.
- One order cannot be written that way: two steps with no order between them, where both wait for a third step, and one of them alone waits for a fourth. In a monorepo, `end-to-end` needs `api-build` and `web-build`, and `api-tests` needs `api-build` alone.
- The reason: a machine runs a step where it is written. `api-build` would be written before two steps that are otherwise side by side, so in two places, and it would run twice. A check runs a step once.
- Such a description is refused when it is read, whatever changed, and the four steps are named: "`end-to-end` waits for `web-build` and `api-build`, and `api-tests` waits for `api-build` and not for `web-build`: steps one after the other and side by side cannot say this".
- A need more brings it back within what can be written. `examples/monorepo` has `end-to-end` need the tests of each service, and one of its changes shows the refusal.
- No other order is refused: this is tested for every way that four and five steps can need each other.
- The steps are judged whole when they are read, so a description is refused for every change, or for none. Once it is accepted, the machine of any of its steps can be written: this is tested for four steps, and reasoned beyond, since taking steps away from an order adds nothing to it.

### The machine that is made

- The needed steps make one machine file, which `cimple machine` prints. The text is the machine: what runs is read from the text that is printed.
- Each needed step is one line: its name, and its command.
- A step and the steps that wait for it are written one after the other, as `lints, tests`.
- Steps with no order between them are written side by side, as `all(format & lints)`. The line that brings `all` is there only when something is side by side.
- The whole has the name `check`.
- A step that is not needed is not written. When no step is needed, no machine is made.
- When one sequence holds several `all`, or one `all` holds several sequences, each of them is written under a name of its own, `part-1`, `part-2`: the machine language refuses them in place. A sequence written that way is a machine with one state. A name that a step has is passed over.
- The text is laid out by `machine`, then read and checked by it. What it refuses is an error, shown with the text.

The machine of the five steps above, when all are needed:

```machine
use std: all

docs = $ cargo doc --locked
format = $ cargo fmt --check
lints = $ cargo clippy --locked --all-targets -- --deny warnings
package = $ cargo package --locked
tests = $ eval 'cargo test --locked' && eval 'cargo test --locked --doc'

check = all((lints, all(docs & (tests, package))) & format)
```

When fewer steps are needed, their lines go, and the last line becomes:

| The change touches | The last line |
| --- | --- |
| `src/lib.rs` or `check.toml` | `check = all((lints, all(docs & (tests, package))) & format)` |
| `Cargo.lock` | `check = lints, all(docs & (tests, package))` |
| `README.md` | `check = all(docs & (tests, package))` |
| `LICENSE` | `check = package` |

With `package` needing both `tests` and `docs`, the last line of the whole is `check = all((lints, all(docs & tests), package) & format)`.

Two chains side by side, a build and its tests for each of two services, are written as two parts:

```machine
use std: all

build-api = $ make api
build-web = $ make web
test-api = $ make test-api
test-web = $ make test-web

part-1 -> @ok(...) | @fail(...)
  run: build-api, test-api
    @ as END                    -> ^END

part-2 -> @ok(...) | @fail(...)
  run: build-web, test-web
    @ as END                    -> ^END

check = all(part-1 & part-2)
```

### A command

- A command is a command line for `/bin/sh`. It starts at the root of the repository, wherever the files of the description are kept.
- It reaches the shell as the description wrote it. In the machine file, `{{` is written twice, since the machine language reads it, and a command that holds a line break or ends with `\` is written as an argument list for `/bin/sh -c`.
- One command of several lines ends as the shell ends it. It does not stop at a line that fails.
- A list of commands runs in order in one shell, so a folder or a variable of one command holds for the next. The first command that fails ends the step, with its status. The list ends as its commands joined by `&&` would.
- A list is written in the machine file as one command line, `eval 'first' && eval 'second'`, with each `'` of a command as `'\''`. So each command is read whole: two halves of a command, in two items, do not make one.
- A command of a list sees what a command alone sees: no argument, and no variable of cimple.
- A list of one command is that command alone.
- This is stricter than a shell started with `-e`, which goes on past a failing command that starts with `!`.
- A command takes a time limit from `timeout`, in its own line.

### A run

- A step passes when its command ends with status 0.
- It fails when its command ends with another status, when a signal ends it, and when it cannot start.
- It is blocked when a step that it waits for failed or was blocked. It never starts.
- So each step of a description ends as one of four: passed, failed, blocked, not needed.
- One thing is told at a time: a step that starts, or a step that ended with what it wrote, whole. Two steps are never mixed.
- What a step wrote is two texts, its output and its errors, each without its last line break. The order between the two is lost. A command that ends with `2>&1` gives one text, in order.
- Nothing of what a step writes shows before the step has ended.

### What the command says

`cimple run` writes on its standard output. A line of its own starts with `==>`.

- Every step needed: `==> every step is needed:` and why. The reason is one of "`everything` is set", "git cannot say what changed since `<base>`", and "`<file>` of the description changed".
- Otherwise the files: `==> no file changed since` and the commit, or `==> 1 file changed since` or `==> 3 files changed since` and the commit, then one line for each file, after four spaces.
- Then one line for each step, in the order of the names: `==> lints is needed by Cargo.lock`, with `and 2 more` when other files make it needed too, or `==> format is not needed`.
- When no step is needed: `==> no step is needed: nothing is to run`.
- `==> lints started` when a step starts.
- When a step ends: `==> lints passed`, `==> lints failed with status 1`, or `==> lints failed` when it has no status. Then what it wrote: its output, then its errors, each when it is not empty.
- At the end, `==> how each step ended:` and one line for each step of the description: four spaces, its name, and one of `passed`, `failed`, `blocked`, `not needed`.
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
==> links passed
==> spelling failed with status 1
notes/intro.md:1:teh first note
==> how each step ended:
    book      blocked
    licence   not needed
    links     passed
    spelling  failed
```

### On a host

cimple knows no host. What a repository would write in the host's own file, for GitHub Actions or any other:

- Start for every change. The host's own filter on paths is not used: cimple decides what is needed, and a run that the host skipped would report nothing.
- Fetch the repository with its history, which the comparison needs.
- Get the command. There is no version of it to fetch, so this is not settled.
- Give the commit that the change is based on, as `base`.
- Run `cimple run`. Its exit status is the check, under one name that never changes.

Left to the host's file, and not specified: folding the log, a summary of the run, and spreading the steps over several machines.

What ran on a host so far is the check of this repository alone, on GitHub Actions. It is made of plain commands: the format, the lints, the tests, and a step that shows what the command says for each change of the examples. The changes of the examples are made up, and the test gives the commit to compare with. So nothing read what a pull request or a push of a host gives.

Reasoned, and not run: cimple can check a repository whose crate it depends on, since that crate never names cimple. One rule keeps this safe: the cimple that checks a change comes from a version, never from the files under test. Otherwise a fault in the change could keep its own check from seeing it. The same holds for cimple checking itself.

## The library

A program that uses the library can:

- Describe a step, with `Step`: its `run`, its `files` and its `needs`. A step is also read from TOML, where `run` and `needs` are one text or a list.
- Read steps by name, with `Steps::new`. It gives steps that are sound, or everything that is wrong with them. `Steps::all` gives them back.
- Decide which steps a change needs, from a list of changed files and with no git, with `Steps::needed`. Each needed step comes with the files that make it needed.
- Make the machine of some steps, with `Steps::machine`. It gives a `Made`, with the `text` of the machine file and the `steps` that it holds, or nothing when no step is named.
- Run it, with `Made::run`, in the folder where the program is. It is told each `Told::Started` and each `Told::Ended`, one at a time: the step, its `End`, the status of a command that failed, its output and its errors. It gets back the `End` of each step of the machine: `Passed`, `Failed` or `Blocked`.
- Ask git for the root of the repository that holds a folder, with `root`, and for the files that changed since the work left a commit, with `changed`, which gives nothing when git cannot say.

A step that is not needed is a step that is not in the machine. Only the command says "not needed".

The crate has one feature, `command`, which is on by default: it builds the `cimple` command and brings `clic`. Without it, the library depends on `machine` and `serde`.

## The command

- `cimple run`, then the chain, says what it will do, runs the steps that are needed, and says how each ended.
- `cimple machine`, then the chain, prints the machine that a run would run. It needs `base` or `everything` as a run does, and asks git the same way. When no step is needed, it says so on its standard error and prints nothing.
- Anything else is refused: `usage: cimple run|machine [<file> | <operation>]...`.

The keys of the chain are those of "A description". The command holds what the library is given, under the same names, and three things of its own, each a few lines over the library: it reads the chain, it moves to the root of the repository before anything runs, and it makes every step needed when a file of the chain changed.

It ends with one of three codes:

- 0 when no step failed. That is so when no step is needed, and for `cimple machine` when it could make the machine or had none to make.
- 1 when a step failed.
- 125 when it cannot do what it is asked: a chain that it cannot read, steps that are refused, no `base` and no `everything`, a folder that is in no git repository, a git that cannot start, or a machine that `machine` refuses.

## Requirements and limits

- A Unix system, with `git` and `/bin/sh`.
- The toolchain of `rust-toolchain.toml`, which is 1.100.0.
- `machine` and `clic` come from private repositories, which the manifest names. Cargo fetches them with the `git` of the machine, as `.cargo/config.toml` says, so the machine needs a key that reads them.
- `machine` is named by a commit, since it has no version. `clic` is named by its version `v0.1.0`. The `main` of `clic` has since moved to another design, which cimple does not use. Of `clic`, cimple uses four things: `chain`, `described`, `files` and `FAILED`.
- Nothing is changed from here in `machine` or in `clic`. What is wrong or missing in one is said to the owner, with what the change would be.
- CI needs the machine that `.github/runner.md` describes: a machine of GitHub cannot fetch a private repository. That machine serves every repository of the organisation. Each job runs there as the user who set the runner up, which is acceptable only while every repository of the organisation is private and every author is trusted.
- cimple has no version. Nothing else uses it.
- One order of steps is refused: see "The order between steps".
- Nothing limits how many steps run at once, and no key gives a time limit.
- Every command goes through a shell. A description cannot say a program and its arguments, run with no shell.

What `machine` does, as it was tried. Each is a fact about the library as it is, and none asks for a change:

- `all` takes a list of machines. With one machine alone it is refused: "a can end with @ok(Text, Text), which jobs does not take". So one step alone is written as it is.
- A line that brings `all` and does not use it is refused: "all is imported and never used".
- Two `all` in one sequence are refused: "two states would be named `all`". A state is named after what it calls. With a name for each, as `first = all(a & b)`, it is accepted.
- Two sequences side by side under one `all` are refused, even with a name each: "two states would be named `run/^`". The end of every sequence has the same name. It is accepted when each sequence is the one state of a machine.
- A step written twice directly under one `all` is refused: "two states would be named `run/b`". Written twice anywhere else, in one sequence or in two parts, it is accepted, and it runs twice.
- Machines side by side tell each other nothing, as the README of `machine` says. So a step of one side cannot wait for a step of the other, which the refused order would need.
- `{{NAME}}` in a command line is refused: "{{NAME}} in a command line: use "$NAME", or {{!NAME}} to paste it as shell code". `{{{{` writes `{{`.
- A command line of a machine file holds no line break. Quoted text has three escapes: `\"`, `\\` and `\n`.
- A command starts in the folder where the process is. No setting gives it another folder.
- What a command wrote comes when the command ends, as two texts. Shown as it comes, the lines of several steps are mixed, with no name.
- The name of the state that runs a step is the name of the step, after a `/` when the step is inside a sequence or an `all`.
- Stopped by a signal that reaches it alone, the `machine` command ends and leaves its command running. When the signal reaches both, as Ctrl-C does in a terminal, both end. This was tried with the `machine` command, and not with cimple.

## Files

- `SPEC.md`: this file.
- `README.md`: the scope, and the examples that the tests run. It is the documentation of the library.
- `AGENTS.md`: the owner's rules for anyone working in the repository.
- `Cargo.toml`: the crate, alone in its repository, and the one place for the version of each dependency.
- `src/lib.rs`: what the library gives.
- `src/steps.rs`: the steps of a description: what each one says, what is refused when they are read, and which of them a change needs.
- `src/pattern.rs`: whether the path of a file matches a pattern.
- `src/order.rs`: the order between steps: which ones each step waits for, and how a set of steps is written with steps one after the other and side by side.
- `src/made.rs`: the machine that the steps of a change make: its text, as a machine file, and the machine that runs.
- `src/run.rs`: a run of that machine: what it tells as it goes, and how each step ended.
- `src/change.rs`: what changed in a repository since a commit, as git says it.
- `src/main.rs`: the `cimple` command.
- `tests/repositories.rs`: the tests that need a git repository.
- `examples/`: mock repositories, each a representative use. `examples/README.md` says how one is laid out: the repository before a change, named changes, and what each must give. A new example is a new folder, with no code.
- `examples/one-project`: one project with five steps, and seven changes.
- `examples/monorepo`: two services, a library that both use, and a step that spans both services, with six changes.
- `.github/workflows/ci.yml`: checks every pull request, and `main` after every merge.
- `.github/runner.md`: the machine that CI runs on, and what this repository needs of it.

## Tests

The README holds the examples that the tests run: a description, the machine that `cimple machine` prints for it, what `cimple run` says after a change, and the same in code, which runs with the documentation.

The tests check these properties:

- **A machine blocks exactly the steps that wait for a failure.** For every way four steps can need each other, every set of them that a change can need, and every set of those that can fail: the machine is written, the steps that start are exactly those that wait for no failing step, and the machine succeeds when no step that started failed. It runs with no process.
- **Only one order of steps is refused.** For every way four and five steps can need each other, a description is refused when it holds the order of "The order between steps", and only then. One that is accepted makes a machine of all its steps.
- **A step can have a name that the machine file uses.** Steps named `run`, `jobs`, `std`, `part-1` and `end` make a machine that is accepted, and that runs.
- **A pattern matches whole paths only.** Twelve patterns, each with paths that match and paths that do not.
- **A command runs as it is written.** Braces, quotes, backslashes, line breaks, tabs and what starts a comment give what the shell gives for the same line.
- **Several commands end at the first that fails.** With what each case must give written by hand: a folder and a variable that hold, a failing command in the middle, among them one that a shell with `-e` would pass over, a command that fails inside and ends well, a command of several lines, a comment, what a command sees, and two halves that do not make one command.
- **Git says what changed since the work left a commit.** In a repository made for the test: each of the five things that count, what changed in the base only, what git ignores, a commit that git does not know, a name that git would read as an option, and work that never left the base.
- **The README shows what the command does.** The machine that the command prints is the one shown, and a run says what is shown and ends with 1.
- **The examples end as they say.** Each of the thirteen changes runs in a repository of its own: the status of the command, how each step ended, and what it says when it refuses.

CI shows what the command says for each change of the examples, in a step of its own, so that it can be read in the log of a run.

No test covers a stop from outside, a reader that has left, or a run from a folder below the root. The last two were tried by hand.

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
- **The spec is this file.** "write the spec to markdown file for cimple like you did before, I'll continue this project with another agent". Before that it was a page outside the repository, which is no longer kept.
- **One runner for every repository.** On 6 December 2026: "we want only one runner on this machines (called adeptus-mechanicus on github) with many slots so all our repos can use it without being blocked." Until then the repository had a runner of its own, since its build fetches private repositories.

Not confirmed by the owner. Each is settled from how the common tools work, and says what it follows. Where one goes apart from GitHub Actions, it says so, and why:

| What | The choice | What it follows |
| --- | --- | --- |
| The word for "waits for" | `needs`, on a step. | GitHub and GitLab both write `needs`. |
| A step that needs several steps | `needs` takes one name or a list. | GitHub: `needs` "can be a string or array of strings". Apart from GitHub, which takes any needs that make no loop: one order is refused here, because of how a machine is written. |
| Steps that wait for nothing | They run at the same time. | GitHub: jobs "run in parallel by default". |
| A step that is not needed | It blocks nothing. `tests` needs `lints`, and a change touches a test file only: `tests` runs. | Apart from GitHub, where "if a job fails or is skipped, all jobs that need it are skipped": a change to a test alone would then never be tested. GitLab has this as `optional: true` on a need, for "a job that sometimes does not exist in the pipeline". |
| A step in the middle that is not needed | The order around it stays. | No tool was followed: so that what a failure blocks is the same for every change. |
| What is shown | What a step wrote, whole, when the step ends, under its name. | Ninja: "Command output is always buffered." make has it as `--output-sync`, and Turborepo groups the output by task in CI. |
| Where patterns and commands start | At the root of the repository that is checked, wherever the description is kept. | GitHub: path patterns "start from the repository's root", and the repository's folder is "the default working directory" of steps. |
| `**/` in a pattern | Any number of folders, none included. | GitHub: `**/README.md` matches `README.md` and `js/README.md`. |
| A step with several commands | In order in one shell, ended by the first command that fails. | GitLab: `script` takes "a string or an array of strings", and when a command fails "the job fails and further commands do not execute". GitHub: "When you provide multi-line commands, each line runs in the same shell." Apart from GitHub, whose shell is `sh -e`: that goes on past a failing command that starts with `!`, which was tried, and here such a command ends the step. |

Not confirmed by the owner either:

- **A list no longer means a program and its arguments.** It did until the owner asked that a list be commands, and a list cannot mean both. The owner was told, and did not answer.
- **The one order that cannot be written is refused**, where it could run one step twice.
- **A file of the description that changed makes every step needed.**
- **The command ends with 125** when it cannot do what it is asked, the code that `clic` gives for this.
- **`machine` is fetched at a commit** from the repository that holds it. Its move to a repository of its own is the owner's, and was not asked for this.
- **An example is a folder** with stand-in commands, and one test runs them all.

The investigation that led here compares about fifty tools, with its sources. It is `specs/ci-investigation.md` in the repository that holds `machine`, and need not be done again.

## Not built

- `cimple plan`: prints what a run would do, as JSON, and runs nothing.
- The key `results`, a path: a file where the end of each step is written, as JSON.
- The key `logs`, a path: a folder where what each step writes is kept, as `machine` keeps it.
- cimple as the check of a repository on a host, with what a pull request and a push give, and a way for that repository to get the command.
- More examples. Two exist.

Left for later, each with why it waits:

| What | Why it waits |
| --- | --- |
| The one order of steps that cannot be written | Running the shared step once would need machines side by side to tell each other something, which `machine` does not do. It would take a change in `machine`. |
| Lines shown as they come while a step runs, with the step's name | `machine` shows lines as they come only mixed, with no name. This would take a change in `machine` too. |
| A version of cimple that another repository fetches | The owner: "don't worry about managing the version of the tool for now, since nothing else uses it." |
| A program and its arguments, run with no shell | A list in `run` meant this until a list became commands. `machine` can do it, and a description has no way to say it now. |
| A list of files with a name, which several steps name | It is a concept more. The example above repeats its lists from one step to the next, which shows what it would save. |
| One step for several versions or platforms | `machine` does it with values given to a step. How a description says it is not thought through. |
| A step that is a machine of the repository | For what a command line cannot say: try again a set number of times, wait for a person. |
| A time limit as a key of a step | A command line takes one from `timeout` today. |
| A limit on how many steps run at once | Nothing asks for it yet. |
| Folding the log and a summary, for a host | cimple prints no mark of a host. The text would have to come from the repository. |
| Spreading the steps over several machines of a host | The results would pass from one job to the next through the host. |
| A record of what passed | Left out with the owner's "ok". |

## Open

- **Real events of a host.** The owner was offered a small mock repository on GitHub with cimple as its check, to see real pull requests and pushes. It is a second repository, which needs the owner's yes, and the owner did not answer.
- **The form with no shell.** The owner was told that it is gone, and did not answer.
- **With the owner, and not needed to go on:** the move of `machine` to a repository of its own, and a first version of cimple once another repository is to use it.
- **Not tried:** a stop of cimple from outside, and cimple checking a repository whose crate it depends on.
- **The machine of a list is hard to read** when its commands hold quotes, since each `'` becomes `'\''`. It is exact, and no other way of writing it was looked for.
