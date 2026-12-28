# cimple

[![CI](https://github.com/x-tangent-lab/cimple/actions/workflows/ci.yml/badge.svg)](https://github.com/x-tangent-lab/cimple/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/x-tangent-lab-cimple)](https://crates.io/crates/x-tangent-lab-cimple)
[![docs.rs](https://img.shields.io/docsrs/x-tangent-lab-cimple)](https://docs.rs/x-tangent-lab-cimple)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-0f766e)](https://github.com/x-tangent-lab/cimple/blob/main/LICENSE-MIT)

Run only the steps a change needs — a language-agnostic, host-agnostic selective CI planner, `.cimple` DSL, Rust library, and CLI built on [`machine`](https://github.com/x-tangent-lab/machine) and [`clic`](https://github.com/x-tangent-lab/clic).

![cimple architecture](https://raw.githubusercontent.com/x-tangent-lab/cimple/main/docs/architecture.svg)

## Install

```toml
[dependencies]
cimple = { package = "x-tangent-lab-cimple", version = "0.1.0" }
```

```bash
cargo install x-tangent-lab-cimple
```

Prebuilt Linux (`x86_64-unknown-linux-musl`) and macOS (`aarch64-apple-darwin`) binaries are attached to [GitHub Releases](https://github.com/x-tangent-lab/cimple/releases). Requires a Unix system with `git` and `/bin/sh`.

## Quick Start

`cargo test` runs these examples.

Describe the steps of a small book in `ci.cimple`:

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

`cimple machine -c ci.cimple --everything` prints the compiled static `machine` graph. `licence`, `links`, and `spelling` run in parallel, and `book` starts once `links` and `spelling` pass:

```machine
use std: all

book = $ cat notes/*.md | wc -l
licence = ["test", "-s", "LICENCE"]
links = $ eval 'cd notes' && eval 'test -e index.md'
spelling = $ ! grep --line-number 'teh' notes/*.md
check = all(licence & links & spelling & book < (links, spelling))
```

After a change to one note that misspells a word, `cimple run -c ci.cimple --base main` runs only the needed steps and exits with `1` (concurrent steps may report in either order):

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

## Scope

- **Four-edge two-pass selection:** ordered include/exclude file globs (`not` / `!` and named `files:` sets), `groups:`, shared `defaults:`, composable `template`s (`use`/`with`), static `matrix` (`axes`, coupled `rows`, named `exclude`), and four orthogonal dependency edges — `(u)` (`after`), `(u)>` (`pulls`), `<(u)` (`follows`), and `<(u)>` (`needs`) — evaluated via a pure boolean two-pass model.
- **Two-phase guards, dynamic fan-out, and teardown:** bypassable Phase 0 conditional `guard [files]` checks (injecting `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, `CIMPLE_MATCHED_FILES`), inline unconditional runtime `guard:` gates with hard/soft `skipped` propagation, dynamic `foreach` fan-out (`json-list` and typed `json-records`), `allow_failure`, opaque `meta` labels, and `finally` (`on = "always" | "failure"`).
- **Compiled `machine` execution & strict hygiene:** lowers `.cimple`, `.toml`, and `.json` chains identically via `clic`, compiles scheduled DAGs into verified static `machine` graphs, supports `--jobs`, `--fail-fast`, `--stream`, `--logs`, `--results`, `--only`, per-step `dir`/`env`/`timeout`/`retries`, and Unix `SIGINT`/`SIGTERM` process-group cleanup.
- **Zero host coupling & versioned contracts:** knows no language and no CI host (`no_env`), refuses unresolvable git merge-bases loudly with exit code `125`, stamps `schema_version = 1` on all JSON outputs, and ships offline Draft 2020-12 JSON Schemas.

## Cargo Features

| Feature | Default | Purpose |
|---|---|---|
| `--no-default-features` | — | Full library (`parse_dsl`, `format_dsl`, `Steps`, `Plan`, `Made`, `Report`, `check_description`, `schema`, `diff`/`root`) depending only on `machine` (`run`), `serde`, and `serde_json` |
| `command` | On | `cimple` CLI binary and `CimpleFormat` (`clic::ConfigFormat`) |

## CLI Subcommands

| Command | Purpose |
|---|---|
| `cimple run` | Diff against `--base` (or `--everything`), resolve conditional guards, run main + `finally` phases, and optionally write `--results <file>` |
| `cimple plan [--resolve-guards]` | Print the versioned JSON execution `Plan` (offline by default, or resolving Phase 0 conditional guards first for distributed schedulers) |
| `cimple machine [--phase main\|guard]` | Print the compiled `.machine` graph for the change |
| `cimple check [--json]` | Validate configuration and compiled `machine` graphs offline without git or `--base` |
| `cimple show [--only ...]` | Print fully resolved concrete steps (templates, defaults, groups, and matrices expanded) as JSON |
| `cimple schema [--target config\|plan\|report\|show]` | Emit canonical Draft 2020-12 JSON Schema offline |
| `cimple fmt [--check] [--indent <n>] [files...]` | Format `.cimple` files canonically, preserving comments and command bytes |

## Documentation

- **Documentation index & guide:** [`docs/README.md`](https://github.com/x-tangent-lab/cimple/blob/main/docs/README.md), [`docs/guide.md`](https://github.com/x-tangent-lab/cimple/blob/main/docs/guide.md)
- **Normative specification & ADRs:** [`docs/spec.md`](https://github.com/x-tangent-lab/cimple/blob/main/docs/spec.md), [`docs/adr/`](https://github.com/x-tangent-lab/cimple/blob/main/docs/adr)
- **Formal selection model:** [`docs/reference/model.md`](https://github.com/x-tangent-lab/cimple/blob/main/docs/reference/model.md)
- **Mock repository examples:** [`examples/README.md`](https://github.com/x-tangent-lab/cimple/blob/main/examples/README.md)
- **Agent-readable documentation:** [`llms.txt`](https://github.com/x-tangent-lab/cimple/blob/main/llms.txt) and [`llms-full.txt`](https://github.com/x-tangent-lab/cimple/blob/main/llms-full.txt)
- **Changelog & security:** [`CHANGELOG.md`](https://github.com/x-tangent-lab/cimple/blob/main/CHANGELOG.md), [`SECURITY.md`](https://github.com/x-tangent-lab/cimple/blob/main/SECURITY.md)

## Contributing & License

`cimple` welcomes bug reports and feature requests via GitHub Issues and does not accept external pull requests (see [`CONTRIBUTING.md`](https://github.com/x-tangent-lab/cimple/blob/main/CONTRIBUTING.md)). Dual-licensed under [`MIT`](https://github.com/x-tangent-lab/cimple/blob/main/LICENSE-MIT) or [`Apache-2.0`](https://github.com/x-tangent-lab/cimple/blob/main/LICENSE-APACHE).
