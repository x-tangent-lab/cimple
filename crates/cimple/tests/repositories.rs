//! The tests that need a git repository: what git says changed, the
//! examples of the README, signal cancellation, and the mock repositories
//! of `examples/`, run with the command.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clic::{Clic, Outcome, ParseOptions};

/// A new repository, in the folder that tests keep under this name.
fn repository(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("the folder is made");
    git(&folder, &["init", "--quiet", "--initial-branch", "main"]);
    folder.canonicalize().expect("the folder is there")
}

/// A program that finds the git settings of no user.
fn alone(program: &str) -> Command {
    let mut program = Command::new(program);
    program.env("GIT_CONFIG_GLOBAL", "/dev/null");
    program.env("GIT_CONFIG_SYSTEM", "/dev/null");
    program
}

/// Asks git something in a folder, and gives what it writes.
fn git(folder: &Path, asked: &[&str]) -> String {
    let author = [
        "-c",
        "user.name=tests",
        "-c",
        "user.email=tests@example.invalid",
    ];
    let git = alone("git")
        .current_dir(folder)
        .args(author)
        .args(asked)
        .output();
    let git = git.expect("git starts");
    let errors = String::from_utf8_lossy(&git.stderr);
    assert!(git.status.success(), "git {asked:?}: {errors}");
    String::from_utf8(git.stdout).expect("git writes text")
}

/// Writes files in a folder, each with the folders that hold it.
fn write(folder: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = folder.join(path);
        fs::create_dir_all(file.parent().expect("a file is in a folder")).expect("is made");
        fs::write(file, text).expect("the file is written");
    }
}

/// Copies what a folder holds into another, over what is there.
///
/// Writes bytes via `fs::write` rather than `fs::copy` so macOS
/// `copyfile`/`clonefile` does not copy the source checkout's `mtime` onto an
/// overwritten same-size file and hide the edit from git's stat cache.
fn copy(from: &Path, to: &Path) {
    for (name, held) in held(from) {
        if held.is_dir() {
            copy(&held, &to.join(name));
        } else {
            fs::create_dir_all(to).expect("the folder is made");
            let bytes = fs::read(&held).expect("the file is read");
            fs::write(to.join(name), bytes).expect("the file is written");
        }
    }
}

/// What a folder holds, by name, in the order of the names.
fn held(folder: &Path) -> BTreeMap<String, PathBuf> {
    let held = fs::read_dir(folder)
        .expect("the folder is read")
        .map(|one| {
            let one = one.expect("the folder is read");
            (one.file_name().to_string_lossy().into_owned(), one.path())
        });
    held.collect()
}

/// Commits everything that a folder holds, and gives the commit.
fn commit(folder: &Path) -> String {
    git(folder, &["add", "--all"]);
    git(folder, &["commit", "--quiet", "--message", "A change"]);
    git(folder, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Runs the command in a folder.
fn cimple(folder: &Path, arguments: &[&str]) -> Output {
    let mut cimple = alone(env!("CARGO_BIN_EXE_cimple"));
    cimple.current_dir(folder).args(arguments);
    cimple.output().expect("the command starts")
}

/// The text of the first block of a language in the README.
fn block(language: &str) -> String {
    let readme = include_str!("../README.md");
    let (_, after) = readme
        .split_once(&format!("```{language}\n"))
        .expect("the README has such a block");
    let (block, _) = after.split_once("```").expect("the block ends");
    block.to_owned()
}

/// What changed is what differs from the commit where the work left the
/// base: committed or not, new, removed, and moved, at both paths. What
/// changed in the base since then does not count, nor what git ignores.
/// Git cannot say for a commit it does not know, nor for work that never
/// left the base.
#[test]
fn git_says_what_changed_since_the_work_left_a_commit() {
    let folder = repository("changed");
    assert_eq!(cimple::root(&folder), Ok(folder.clone()));
    write(
        &folder,
        &[
            ("kept.txt", "kept"),
            ("edited.txt", "first"),
            ("removed.txt", "removed"),
            ("moved.txt", "one\ntwo\nthree\n"),
            ("waiting.txt", "first"),
            (".gitignore", "ignored.txt\n"),
        ],
    );
    commit(&folder);
    git(&folder, &["checkout", "--quiet", "-b", "work"]);
    write(
        &folder,
        &[("edited.txt", "second"), ("deep/added.txt", "added")],
    );
    git(&folder, &["rm", "--quiet", "removed.txt"]);
    git(&folder, &["mv", "moved.txt", "later.txt"]);
    commit(&folder);
    git(&folder, &["checkout", "--quiet", "main"]);
    write(&folder, &[("elsewhere.txt", "in the base only")]);
    commit(&folder);
    git(&folder, &["checkout", "--quiet", "work"]);
    write(
        &folder,
        &[
            ("waiting.txt", "second"),
            ("new.txt", "new"),
            ("ignored.txt", "ignored"),
        ],
    );
    fs::create_dir(folder.join("inside")).expect("is made");
    let changed = [
        "deep/added.txt",
        "edited.txt",
        "later.txt",
        "moved.txt",
        "new.txt",
        "removed.txt",
        "waiting.txt",
    ];
    let expected = changed.map(str::to_owned).to_vec();
    let found = cimple::diff(&folder, "main").expect("diff succeeds");
    assert_eq!(found.files, expected);
    assert_eq!(found.merge_base.len(), 40);
    assert_eq!(cimple::changed(&folder, "main"), Ok(expected));
    assert_eq!(cimple::root(&folder.join("inside")), Ok(folder.clone()));

    assert!(
        cimple::changed(&folder, "nowhere")
            .unwrap_err()
            .contains("merge-base")
    );
    assert!(
        cimple::changed(&folder, "--all")
            .unwrap_err()
            .contains("cannot start with `-`")
    );
    git(&folder, &["checkout", "--quiet", "--orphan", "apart"]);
    commit(&folder);
    assert!(
        cimple::changed(&folder, "main")
            .unwrap_err()
            .contains("merge-base")
    );
}

/// Replaces an elapsed duration suffix like ` (12ms)` or ` (1.2s)` with
/// ` (<time>)`, returning whether a duration was found.
fn strip_duration(line: &str) -> (String, bool) {
    let (body, colon) = match line.strip_suffix(':') {
        Some(body) => (body, ":"),
        None => (line, ""),
    };
    if let Some((prefix, rest)) = body.rsplit_once(" (")
        && let Some(dur) = rest.strip_suffix(')')
        && !dur.is_empty()
        && dur.chars().next().is_some_and(|c| c.is_ascii_digit())
        && (dur.ends_with("ms") || dur.ends_with('s'))
    {
        return (format!("{prefix} (<time>){colon}"), true);
    }
    (line.to_owned(), false)
}

/// The README shows a description, the machine that the command prints for
/// it, and what a run says after a change. The header and summary must match
/// verbatim (modulo elapsed durations); concurrent step event blocks may
/// interleave in any order as long as each step's output stays attached to
/// its `==> <step> ...` line and every step starts before it ends.
#[test]
fn the_readme_shows_what_the_command_does() {
    let folder = repository("readme");
    write(
        &folder,
        &[
            ("ci.cimple", &block("cimple")),
            ("notes/index.md", "# Notes\n"),
            ("notes/intro.md", "The first note\n"),
            ("cover.txt", "A small book\n"),
            ("LICENCE", "Free\n"),
        ],
    );
    commit(&folder);
    let machine = cimple(&folder, &["machine", "-c", "ci.cimple", "--everything"]);
    assert_eq!(String::from_utf8_lossy(&machine.stdout), block("machine"));

    write(&folder, &[("notes/intro.md", "teh first note\n")]);
    let run = cimple(&folder, &["run", "-c", "ci.cimple", "--base", "main"]);
    assert_eq!(run.status.code(), Some(1));

    let split_run = |said: &str| {
        let mut lines = said.lines();
        let mut header = Vec::new();
        let mut events: Vec<String> = Vec::new();
        let mut summary_header = None;
        let mut ends = Vec::new();
        for line in lines.by_ref() {
            if line.starts_with("==> how each step ended") {
                let (norm, has_dur) = strip_duration(line);
                assert!(has_dur, "missing duration in `{line}`");
                summary_header = Some(norm);
                break;
            }
            if events.is_empty() && !(line.starts_with("==> ") && line.ends_with(" started")) {
                header.push(line.to_owned());
                continue;
            }
            if line.starts_with("==> ") {
                if line.ends_with(" started") {
                    events.push(line.to_owned());
                } else {
                    let (norm, has_dur) = strip_duration(line);
                    assert!(has_dur, "missing duration in `{line}`");
                    events.push(norm);
                }
            } else {
                let current = events.last_mut().expect("output follows an event header");
                current.push('\n');
                current.push_str(line);
            }
        }
        ends.extend(lines.map(str::to_owned));
        for step in ["links", "spelling"] {
            let start_pos = events
                .iter()
                .position(|block| block == &format!("==> {step} started"))
                .expect("step started");
            let end_pos = events
                .iter()
                .position(|block| {
                    block.starts_with(&format!("==> {step} passed"))
                        || block.starts_with(&format!("==> {step} failed"))
                })
                .expect("step ended");
            assert!(start_pos < end_pos, "{step} ended before it started");
        }
        events.sort();
        (header, events, summary_header.expect("has summary"), ends)
    };
    assert_eq!(
        split_run(&String::from_utf8_lossy(&run.stdout)),
        split_run(&block("text"))
    );
}

/// CLI end-to-end check for step controls (`exec`, `dir`, `env`, `timeout`,
/// `retries`) and run controls (`--jobs`, `--fail-fast`, `--stream`, `--logs`).
#[test]
fn cli_supports_step_and_run_controls() {
    let folder = repository("cli-controls");
    write(
        &folder,
        &[
            ("sub/hello.txt", "ok\n"),
            (
                "cimple.toml",
                "[step.no-shell]\n\
                 exec = [\"printf\", \"%s\\n\", \"$RAW\"]\n\
                 files = [\"**\"]\n\
                 \n\
                 [step.scoped]\n\
                 run = \"test -f hello.txt && echo $FLAG\"\n\
                 dir = \"sub\"\n\
                 env = { FLAG = \"set-from-toml\" }\n\
                 files = [\"**\"]\n\
                 \n\
                 [step.flaky]\n\
                 run = \"n=$(cat count 2>/dev/null || echo 0); n=$((n+1)); echo $n > count; test $n -ge 2\"\n\
                 retries = 2\n\
                 timeout = \"5s\"\n\
                 files = [\"**\"]\n",
            ),
        ],
    );
    commit(&folder);

    let run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--jobs",
            "2",
            "--stream",
            "--logs",
            "ci-logs",
        ],
    );
    assert_eq!(run.status.code(), Some(0));
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(out.contains("[no-shell] $RAW"), "{out}");
    assert!(out.contains("[scoped] set-from-toml"), "{out}");
    assert!(out.contains("retrying (1/3)"), "{out}");
    assert!(out.contains("flaky     passed"), "{out}");
    assert!(folder.join("ci-logs").is_dir());

    // `--fail-fast` prints `use std: fail-fast` in `cimple machine` and cancels slow siblings.
    write(
        &folder,
        &[(
            "fast.toml",
            "[step.boom]\nrun = \"exit 1\"\nfiles = [\"**\"]\n\
             [step.slow]\nrun = \"sleep 10\"\nfiles = [\"**\"]\n",
        )],
    );
    let m = cimple(
        &folder,
        &["machine", "-c", "fast.toml", "--everything", "--fail-fast"],
    );
    assert_eq!(m.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&m.stdout).contains("use std: fail-fast"));

    let t = Instant::now();
    let ff = cimple(
        &folder,
        &["run", "-c", "fast.toml", "--everything", "--fail-fast"],
    );
    assert_eq!(ff.status.code(), Some(1));
    assert!(t.elapsed().as_secs() < 3);
    let out = String::from_utf8_lossy(&ff.stdout);
    assert!(out.contains("boom  failed"), "{out}");
    assert!(out.contains("slow  blocked"), "{out}");

    // `[defaults]` provides shared dir, env, timeout, and retries, with per-step overrides.
    write(
        &folder,
        &[
            ("app/in-app.txt", "yes\n"),
            ("in-root.txt", "yes\n"),
            (
                "defaults.toml",
                "[defaults]\n\
                 dir = \"app\"\n\
                 env = { A = \"def-a\", B = \"def-b\" }\n\
                 timeout = \"5s\"\n\
                 retries = 1\n\
                 \n\
                 [step.inherited]\n\
                 run = \"test -f in-app.txt && echo $A:$B && exit 3\"\n\
                 files = [\"**\"]\n\
                 \n\
                 [step.overridden]\n\
                 run = \"test -f in-root.txt && echo $A:$B && exit 4\"\n\
                 dir = \".\"\n\
                 env = { B = \"step-b\" }\n\
                 retries = 0\n\
                 files = [\"**\"]\n",
            ),
        ],
    );
    let def_run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "defaults.toml",
            "--everything",
            "--results",
            "def-results.json",
        ],
    );
    assert_eq!(def_run.status.code(), Some(1));
    let out = String::from_utf8_lossy(&def_run.stdout);
    assert!(out.contains("def-a:def-b"), "{out}");
    assert!(out.contains("def-a:step-b"), "{out}");
    let report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("def-results.json")).expect("results written"),
    )
    .expect("valid report");
    assert_eq!(report.steps["inherited"].attempts, 2);
    assert_eq!(report.steps["inherited"].exit_status, Some(3));
    assert_eq!(report.steps["overridden"].attempts, 1);
    assert_eq!(report.steps["overridden"].exit_status, Some(4));
}

/// CLI end-to-end check for `cimple plan`, `--only` step subsetting (without
/// re-pulling excluded `needs`), and `--results` JSON reporting on empty,
/// passing, failing, and unwritable runs.
#[test]
fn cli_supports_plan_only_and_results() {
    let folder = repository("cli-plan-only-results");
    write(
        &folder,
        &[
            ("api/app.txt", "v1\n"),
            ("web/app.txt", "v1\n"),
            ("e2e/flow.txt", "v1\n"),
            (
                "cimple.toml",
                "[step.api-build]\n\
                 run = \"echo api-build >> ran.log\"\n\
                 files = [\"api/**\"]\n\
                 \n\
                 [step.web-build]\n\
                 run = \"echo web-build >> ran.log\"\n\
                 files = [\"web/**\"]\n\
                 \n\
                 [step.api-tests]\n\
                 run = \"echo api-tests >> ran.log\"\n\
                 files = [\"api/**\"]\n\
                 needs = \"api-build\"\n\
                 \n\
                 [step.end-to-end]\n\
                 run = \"echo end-to-end >> ran.log\"\n\
                 files = [\"api/**\", \"web/**\", \"e2e/**\"]\n\
                 needs = [\"api-build\", \"web-build\"]\n\
                 after = \"api-tests\"\n",
            ),
        ],
    );
    commit(&folder);

    // 1. Clean tree: `plan` returns valid empty JSON with no stderr noise.
    let empty_plan = cimple(&folder, &["plan", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(empty_plan.status.code(), Some(0));
    assert!(empty_plan.stderr.is_empty());
    let plan: cimple::Plan = serde_json::from_slice(&empty_plan.stdout).expect("valid plan JSON");
    assert!(plan.order.is_empty());
    assert!(plan.waves.is_empty());
    assert!(plan.steps.values().all(|step| !step.needed));
    assert!(!folder.join("ran.log").exists());

    // 2. Touch `e2e/flow.txt`: `plan` computes waves, reasons, and edges without running anything.
    write(&folder, &[("e2e/flow.txt", "v2\n")]);
    let changed_plan = cimple(&folder, &["plan", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(changed_plan.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&changed_plan.stdout).expect("valid plan JSON");
    assert_eq!(
        plan.selection,
        cimple::Selection::Changed {
            base: "main".to_owned(),
            files: vec!["e2e/flow.txt".to_owned()],
        }
    );
    assert_eq!(plan.order, ["api-build", "web-build", "end-to-end"]);
    assert_eq!(
        plan.waves,
        vec![
            vec!["api-build".to_owned(), "web-build".to_owned()],
            vec!["end-to-end".to_owned()],
        ]
    );
    assert_eq!(plan.steps["api-build"].pulled_by, ["end-to-end"]);
    assert_eq!(plan.steps["end-to-end"].files, ["e2e/flow.txt"]);
    assert_eq!(
        plan.steps["end-to-end"].waits_for,
        ["api-build", "web-build"]
    );
    assert!(!plan.steps["api-tests"].needed);
    assert!(!folder.join("ran.log").exists());

    // 3. `--only` restricts execution without re-pulling excluded `needs`, preserves
    //    DAG edges among remaining steps, and handles empty intersections.
    let sliced_machine = cimple(
        &folder,
        &[
            "machine",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--only",
            "api-build",
            "--only",
            "end-to-end",
        ],
    );
    assert_eq!(sliced_machine.status.code(), Some(0));
    let machine_text = String::from_utf8_lossy(&sliced_machine.stdout);
    assert!(
        machine_text.contains("check = all(api-build & end-to-end < api-build)"),
        "{machine_text}"
    );
    assert!(!machine_text.contains("web-build"), "{machine_text}");

    let e2e_only = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--only",
            "end-to-end",
            "--results",
            "out/nested/pass.json",
        ],
    );
    assert_eq!(e2e_only.status.code(), Some(0));
    let out = String::from_utf8_lossy(&e2e_only.stdout);
    assert!(out.contains("==> restricted to: end-to-end"), "{out}");
    assert_eq!(
        fs::read_to_string(folder.join("ran.log")).expect("log written"),
        "end-to-end\n"
    );
    let pass_report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/nested/pass.json")).expect("results written"),
    )
    .expect("valid report JSON");
    assert!(pass_report.passed);
    assert_eq!(
        pass_report.steps["end-to-end"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(pass_report.steps["end-to-end"].attempts, 1);
    assert_eq!(
        pass_report.steps["api-build"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(
        pass_report.steps["web-build"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(
        pass_report.steps["api-tests"].status,
        cimple::StepStatus::NotNeeded
    );

    // Empty intersection (`--only api-tests` when only `e2e/flow.txt` changed) still writes results.
    let empty_only = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--only",
            "api-tests",
            "--results",
            "out/empty.json",
        ],
    );
    assert_eq!(empty_only.status.code(), Some(0));
    let empty_report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/empty.json")).expect("empty results written"),
    )
    .expect("valid report JSON");
    assert!(empty_report.passed);
    assert!(
        empty_report
            .steps
            .values()
            .all(|s| s.status == cimple::StepStatus::NotNeeded)
    );

    // Unknown step in `--only` is refused with exit 125.
    let bad_only = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "ghost",
        ],
    );
    assert_eq!(bad_only.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&bad_only.stderr).contains("`only` names `ghost`"),
        "{}",
        String::from_utf8_lossy(&bad_only.stderr)
    );

    // 4. Failing run with retries, timeout, blocked, and not-needed still writes valid results and exits 1.
    write(
        &folder,
        &[(
            "fail.toml",
            "[step.ok]\nrun = \"true\"\nfiles = [\"**\"]\n\
             [step.bad]\nrun = \"exit 9\"\nretries = 1\nfiles = [\"**\"]\n\
             [step.after-bad]\nrun = \"true\"\nneeds = \"bad\"\nfiles = [\"**\"]\n\
             [step.slow]\nrun = \"sleep 5\"\ntimeout = \"100ms\"\nfiles = [\"**\"]\n\
             [step.left-out]\nrun = \"true\"\nfiles = [\"**\"]\n",
        )],
    );
    let fail_run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "fail.toml",
            "--everything",
            "--only",
            "ok",
            "--only",
            "bad",
            "--only",
            "after-bad",
            "--only",
            "slow",
            "--results",
            "out/fail.json",
        ],
    );
    assert_eq!(fail_run.status.code(), Some(1));
    let fail_report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/fail.json")).expect("fail results written"),
    )
    .expect("valid report JSON");
    assert!(!fail_report.passed);
    assert_eq!(fail_report.steps["ok"].status, cimple::StepStatus::Passed);
    assert_eq!(fail_report.steps["bad"].status, cimple::StepStatus::Failed);
    assert_eq!(fail_report.steps["bad"].attempts, 2);
    assert_eq!(fail_report.steps["bad"].exit_status, Some(9));
    assert_eq!(
        fail_report.steps["after-bad"].status,
        cimple::StepStatus::Blocked
    );
    assert_eq!(fail_report.steps["after-bad"].attempts, 0);
    assert_eq!(fail_report.steps["slow"].status, cimple::StepStatus::Failed);
    assert!(fail_report.steps["slow"].timed_out);
    assert_eq!(
        fail_report.steps["left-out"].status,
        cimple::StepStatus::NotNeeded
    );

    // 5. Unwritable `--results` path (pointing to an existing folder) exits 125.
    let bad_results = cimple(
        &folder,
        &[
            "run",
            "-c",
            "fail.toml",
            "--everything",
            "--only",
            "ok",
            "--results",
            "out",
        ],
    );
    assert_eq!(bad_results.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&bad_results.stderr).contains("could not write results"),
        "{}",
        String::from_utf8_lossy(&bad_results.stderr)
    );
}

/// CLI end-to-end check for matrix steps: plain lists and labeled tables,
/// lowercase `{{param}}` substitution, shared parameterized `machine`
/// definitions with labeled branches, per-instance `files`/`dir`/`env`,
/// and `--only` targeting either a template name or a single instance.
#[test]
fn cli_supports_matrix_steps() {
    let folder = repository("cli-matrix");
    write(
        &folder,
        &[
            ("pkg/auth/code.txt", "v1\n"),
            ("pkg/web/code.txt", "v1\n"),
            (
                "cimple.toml",
                "[step.build]\n\
                 run = \"echo build:{{pkg}}:$TAG\"\n\
                 dir = \"pkg/{{pkg}}\"\n\
                 env = { TAG = \"{{pkg}}\" }\n\
                 files = [\"pkg/{{pkg}}/**\"]\n\
                 [step.build.matrix.axes]\n\
                 pkg = [\"auth\", \"web\"]\n\
                 \n\
                 [step.test]\n\
                 run = \"echo test:{{pkg}}:{{flags}}\"\n\
                 files = [\"pkg/{{pkg}}/**\"]\n\
                 needs = \"build-{{pkg}}\"\n\
                 [step.test.matrix.axes]\n\
                 pkg = [\"auth\", \"web\"]\n\
                 [step.test.matrix.axes.flags]\n\
                 fast = \"--quick\"\n\
                 full = \"--all --strict\"\n\
                 \n\
                 [step.summary]\n\
                 run = \"echo all-done\"\n\
                 files = [\"release/**\"]\n\
                 pulls = \"test\"\n",
            ),
        ],
    );
    commit(&folder);

    // `cimple machine --everything` emits parameterized `build(PKG)` and `test(FLAGS, PKG)` once each.
    let m = cimple(&folder, &["machine", "-c", "cimple.toml", "--everything"]);
    assert_eq!(m.status.code(), Some(0));
    let m_text = String::from_utf8_lossy(&m.stdout);
    assert!(
        m_text.contains("build(PKG) = $ echo build:{{!PKG}}:$TAG"),
        "{m_text}"
    );
    assert!(
        m_text.contains("test(FLAGS, PKG) = $ echo test:{{!PKG}}:{{!FLAGS}}"),
        "{m_text}"
    );
    assert!(m_text.contains("build-auth: build(\"auth\")"), "{m_text}");
    assert!(
        m_text.contains("test-fast-auth: test(\"--quick\", \"auth\") < build-auth"),
        "{m_text}"
    );

    // Changing only `pkg/auth/code.txt` runs auth build + both auth test instances, skipping web.
    write(&folder, &[("pkg/auth/code.txt", "v2\n")]);
    let run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--results",
            "matrix-results.json",
        ],
    );
    assert_eq!(run.status.code(), Some(0));
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(out.contains("build:auth:auth"), "{out}");
    assert!(out.contains("test:auth:--quick"), "{out}");
    assert!(out.contains("test:auth:--all --strict"), "{out}");
    let report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("matrix-results.json")).expect("results written"),
    )
    .expect("valid report");
    assert!(report.passed);
    assert_eq!(
        report.steps["build-auth"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        report.steps["test-fast-auth"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        report.steps["test-full-auth"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        report.steps["build-web"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(
        report.steps["summary"].status,
        cimple::StepStatus::NotNeeded
    );

    // `--only test` expands template name to all scheduled `test-*` instances without `build-*`.
    let only_tmpl = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--only",
            "test",
        ],
    );
    assert_eq!(only_tmpl.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&only_tmpl.stdout).expect("valid plan");
    assert_eq!(plan.order, ["test-fast-auth", "test-full-auth"]);

    // `--only test-full-auth` targets a single expanded instance.
    let only_one = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--only",
            "test-full-auth",
        ],
    );
    assert_eq!(only_one.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&only_one.stdout).expect("valid plan");
    assert_eq!(plan.order, ["test-full-auth"]);

    // `matrix.exclude` filters partial and exact combinations via named tables.
    write(
        &folder,
        &[(
            "exclude-named.toml",
            "[step.combo]\n\
             run = \"echo {{os}}:{{arch}}:{{flags}}\"\n\
             files = [\"**\"]\n\
             [step.combo.matrix.axes]\n\
             os = [\"linux\", \"win\"]\n\
             arch = [\"x64\", \"arm64\"]\n\
             [step.combo.matrix.axes.flags]\n\
             fast = \"--quick\"\n\
             strict = \"--strict\"\n\
             [step.combo.matrix.exclude]\n\
             no-win-arm = { os = \"win\", arch = \"arm64\" }\n\
             no-linux-strict = { os = \"linux\", arch = \"x64\", flags = \"strict\" }\n",
        )],
    );
    let expected = [
        "combo-arm64-fast-linux",
        "combo-arm64-strict-linux",
        "combo-x64-fast-linux",
        "combo-x64-fast-win",
        "combo-x64-strict-win",
    ];
    let excl_plan = cimple(
        &folder,
        &["plan", "-c", "exclude-named.toml", "--everything"],
    );
    assert_eq!(
        excl_plan.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&excl_plan.stderr)
    );
    let plan: cimple::Plan = serde_json::from_slice(&excl_plan.stdout).expect("valid plan");
    assert_eq!(plan.order, expected);
}

/// CLI end-to-end check for `[finally.<name>]` end-of-run steps:
/// - on main pass: `always` runs after main, `failure` is `not-needed`;
/// - on main fail (including `--fail-fast`): both `always` and `failure` run in order;
/// - on main pass + `always` fail: exit code is 1 and `failure` stays `not-needed`;
/// - on main fail + `always` fail: `failure` step needing it is `blocked`;
/// - `cimple plan` places finally waves strictly after main waves and tags `finally_on`.
#[test]
fn cli_supports_finally_steps() {
    let folder = repository("cli-finally");
    write(
        &folder,
        &[
            ("app.txt", "v1\n"),
            (
                "cimple.toml",
                "[step.fast]\n\
                 run = \"echo main-fast >> trace.log && test ! -f fail.main\"\n\
                 files = [\"**\"]\n\
                 \n\
                 [step.slow]\n\
                 run = \"sleep 5\"\n\
                 files = [\"**\"]\n\
                 \n\
                 [finally.teardown]\n\
                 run = \"echo teardown >> trace.log && test ! -f fail.teardown\"\n\
                 files = [\"**\"]\n\
                 \n\
                 [finally.collect-logs]\n\
                 on = \"failure\"\n\
                 run = \"echo collect-logs >> trace.log\"\n\
                 needs = \"teardown\"\n\
                 files = [\"**\"]\n",
            ),
        ],
    );
    commit(&folder);

    // 1. `cimple plan` schedules finally waves strictly after main waves and records `finally_on`.
    let plan_out = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "fast",
            "--only",
            "teardown",
            "--only",
            "collect-logs",
        ],
    );
    assert_eq!(plan_out.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&plan_out.stdout).expect("valid plan");
    assert_eq!(plan.order, ["fast", "teardown", "collect-logs"]);
    assert_eq!(
        plan.waves,
        vec![
            vec!["fast".to_owned()],
            vec!["teardown".to_owned()],
            vec!["collect-logs".to_owned()],
        ]
    );
    assert_eq!(plan.steps["fast"].finally_on, None);
    assert_eq!(
        plan.steps["teardown"].finally_on,
        Some(cimple::FinallyOn::Always)
    );
    assert_eq!(
        plan.steps["collect-logs"].finally_on,
        Some(cimple::FinallyOn::Failure)
    );

    // 2. Main passes -> `teardown` runs after `fast`; `collect-logs` is `not-needed`.
    let pass = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "fast",
            "--only",
            "teardown",
            "--only",
            "collect-logs",
            "--results",
            "out/pass.json",
        ],
    );
    assert_eq!(pass.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(folder.join("trace.log")).expect("trace"),
        "main-fast\nteardown\n"
    );
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(folder.join("out/pass.json")).expect("results"))
            .expect("valid report");
    assert!(report.passed);
    assert_eq!(report.steps["fast"].status, cimple::StepStatus::Passed);
    assert_eq!(report.steps["teardown"].status, cimple::StepStatus::Passed);
    assert_eq!(
        report.steps["collect-logs"].status,
        cimple::StepStatus::NotNeeded
    );

    // 3. Main fails with `--fail-fast` -> `slow` is cancelled, then BOTH `teardown`
    //    and `collect-logs` run in order, and run exits 1.
    let _ = fs::remove_file(folder.join("trace.log"));
    write(&folder, &[("fail.main", "1\n")]);
    let t = Instant::now();
    let fail = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--fail-fast",
            "--results",
            "out/fail.json",
        ],
    );
    assert_eq!(fail.status.code(), Some(1));
    assert!(t.elapsed().as_secs() < 3, "fail-fast must cancel slow");
    assert_eq!(
        fs::read_to_string(folder.join("trace.log")).expect("trace"),
        "main-fast\nteardown\ncollect-logs\n"
    );
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(folder.join("out/fail.json")).expect("results"))
            .expect("valid report");
    assert!(!report.passed);
    assert_eq!(report.steps["fast"].status, cimple::StepStatus::Failed);
    assert_eq!(report.steps["slow"].status, cimple::StepStatus::Blocked);
    assert_eq!(report.steps["teardown"].status, cimple::StepStatus::Passed);
    assert_eq!(
        report.steps["collect-logs"].status,
        cimple::StepStatus::Passed
    );

    // 4. Main fails AND `teardown` fails -> `collect-logs` (needs `teardown`) is `blocked`.
    write(&folder, &[("fail.teardown", "1\n")]);
    let both_fail = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "fast",
            "--only",
            "teardown",
            "--only",
            "collect-logs",
            "--results",
            "out/both-fail.json",
        ],
    );
    assert_eq!(both_fail.status.code(), Some(1));
    let report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/both-fail.json")).expect("results"),
    )
    .expect("valid report");
    assert_eq!(report.steps["teardown"].status, cimple::StepStatus::Failed);
    assert_eq!(
        report.steps["collect-logs"].status,
        cimple::StepStatus::Blocked
    );

    // 5. Main passes AND `teardown` fails -> run fails (exit 1), `collect-logs` stays `not-needed`.
    let _ = fs::remove_file(folder.join("fail.main"));
    let td_fail = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "fast",
            "--only",
            "teardown",
            "--only",
            "collect-logs",
            "--results",
            "out/td-fail.json",
        ],
    );
    assert_eq!(td_fail.status.code(), Some(1));
    let report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/td-fail.json")).expect("results"),
    )
    .expect("valid report");
    assert!(!report.passed);
    assert_eq!(report.steps["fast"].status, cimple::StepStatus::Passed);
    assert_eq!(report.steps["teardown"].status, cimple::StepStatus::Failed);
    assert_eq!(
        report.steps["collect-logs"].status,
        cimple::StepStatus::NotNeeded
    );

    // 6. No main step scheduled (`--only collect-logs`) -> `on = "failure"` cannot trigger.
    let no_main = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "collect-logs",
        ],
    );
    assert_eq!(no_main.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&no_main.stdout).expect("valid plan");
    assert!(plan.order.is_empty());
    assert!(!plan.steps["collect-logs"].needed);
}

/// CLI end-to-end check for `allow_failure = true`:
/// - failing and timed-out advisory steps still retry, print `[allowed]`, and
///   report `allowed-failure` in `--results` without failing the run;
/// - they do not trigger `--fail-fast`, do not block downstream `needs`, and
///   do not trigger `[finally.*]` `on = "failure"` steps;
/// - works on both `[step.*]` and `[finally.*]`, including when every main step
///   sets `allow_failure = true`.
#[test]
fn cli_supports_allow_failure() {
    let folder = repository("cli-allow-failure");
    write(
        &folder,
        &[(
            "cimple.toml",
            "[step.advisory]\n\
             run = \"echo advisory-err && exit 5\"\n\
             retries = 1\n\
             allow_failure = true\n\
             files = [\"**\"]\n\
             \n\
             [step.slow-advisory]\n\
             run = \"sleep 5\"\n\
             timeout = \"100ms\"\n\
             allow_failure = true\n\
             files = [\"**\"]\n\
             \n\
             [step.downstream]\n\
             run = \"echo downstream-ran\"\n\
             needs = \"advisory\"\n\
             files = [\"**\"]\n\
             \n\
             [finally.metrics]\n\
             run = \"exit 3\"\n\
             allow_failure = true\n\
             files = [\"**\"]\n\
             \n\
             [finally.on-fail]\n\
             on = \"failure\"\n\
             run = \"echo should-not-run\"\n\
             files = [\"**\"]\n",
        )],
    );
    commit(&folder);

    let run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--fail-fast",
            "--results",
            "out/allow.json",
        ],
    );
    assert_eq!(
        run.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(
        out.contains("failed with status 5") && out.contains("[allowed]"),
        "{out}"
    );
    assert!(
        out.contains("timed out") && out.contains("[allowed]"),
        "{out}"
    );
    assert!(out.contains("downstream-ran"), "{out}");
    assert!(out.contains("failed (allowed)"), "{out}");
    assert!(!out.contains("should-not-run"), "{out}");

    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(folder.join("out/allow.json")).expect("results"))
            .expect("valid report");
    assert!(report.passed);
    assert_eq!(
        report.steps["advisory"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(report.steps["advisory"].attempts, 2);
    assert_eq!(report.steps["advisory"].exit_status, Some(5));
    assert_eq!(
        report.steps["slow-advisory"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert!(report.steps["slow-advisory"].timed_out);
    assert_eq!(
        report.steps["downstream"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        report.steps["metrics"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(
        report.steps["on-fail"].status,
        cimple::StepStatus::NotNeeded
    );

    // When every scheduled main step has `allow_failure = true`, two-phase `check`
    // omits the unreachable `finally-fail` state and still runs `metrics` cleanly.
    let all_allowed = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "advisory",
            "--only",
            "metrics",
            "--only",
            "on-fail",
            "--results",
            "out/all-allowed.json",
        ],
    );
    assert_eq!(all_allowed.status.code(), Some(0));
    let report: cimple::Report = serde_json::from_str(
        &fs::read_to_string(folder.join("out/all-allowed.json")).expect("results"),
    )
    .expect("valid report");
    assert!(report.passed);
    assert_eq!(
        report.steps["advisory"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(
        report.steps["metrics"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(
        report.steps["on-fail"].status,
        cimple::StepStatus::NotNeeded
    );
}

/// CLI end-to-end check for `[groups]` step groups:
/// - nested `@group` and matrix template expansion inside `[groups]`,
/// - `@group` in `needs`, `after`, and `--only` across `plan`, `machine`, and `run`,
/// - empty group in `--only` selects nothing rather than everything,
/// - unknown `@group` in `--only` is refused with exit 125.
#[test]
fn cli_supports_step_groups() {
    let folder = repository("cli-groups");
    write(
        &folder,
        &[(
            "cimple.toml",
            "[groups]\n\
             quick = [\"fmt\", \"lint\"]\n\
             ci = [\"@quick\", \"test\"]\n\
             empty = []\n\
             \n\
             [step.fmt]\n\
             run = \"echo fmt\"\n\
             files = [\"**\"]\n\
             \n\
             [step.lint]\n\
             run = \"echo lint\"\n\
             files = [\"**\"]\n\
             \n\
             [step.test]\n\
             run = \"echo test:{{mode}}\"\n\
             files = [\"**\"]\n\
             [step.test.matrix.axes]\n\
             mode = [\"fast\", \"full\"]\n\
             \n\
             [step.pack]\n\
             run = \"echo pack\"\n\
             files = [\"**\"]\n\
             needs = \"@ci\"\n",
        )],
    );
    commit(&folder);

    // `pack` expanded `needs = "@ci"` to `fmt`, `lint`, `test-fast`, `test-full`.
    let full_plan = cimple(&folder, &["plan", "-c", "cimple.toml", "--everything"]);
    assert_eq!(full_plan.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&full_plan.stdout).expect("valid plan");
    assert_eq!(
        plan.steps["pack"].waits_for,
        ["fmt", "lint", "test-fast", "test-full"]
    );

    // `--only @quick` runs only `fmt` and `lint`.
    let quick_run = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "@quick",
            "--results",
            "out/quick.json",
        ],
    );
    assert_eq!(quick_run.status.code(), Some(0));
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(folder.join("out/quick.json")).expect("results"))
            .expect("valid report");
    assert_eq!(report.steps["fmt"].status, cimple::StepStatus::Passed);
    assert_eq!(report.steps["lint"].status, cimple::StepStatus::Passed);
    assert_eq!(
        report.steps["test-fast"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(report.steps["pack"].status, cimple::StepStatus::NotNeeded);

    // `--only @ci` expands nested `@quick` + matrix template `test`.
    let ci_plan = cimple(
        &folder,
        &["plan", "-c", "cimple.toml", "--everything", "--only", "@ci"],
    );
    assert_eq!(ci_plan.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&ci_plan.stdout).expect("valid plan");
    assert_eq!(plan.order, ["fmt", "lint", "test-fast", "test-full"]);

    // `--only @empty` selects nothing (not everything!).
    let empty_plan = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "@empty",
        ],
    );
    assert_eq!(empty_plan.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&empty_plan.stdout).expect("valid plan");
    assert!(plan.order.is_empty());

    // Unknown `@ghost` in `--only` is refused with exit 125.
    let bad = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "@ghost",
        ],
    );
    assert_eq!(bad.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("`only` names `@ghost`"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
}

/// CLI edge cases: missing `base`, git-free `--everything`, running from a
/// subdirectory, multi-file TOML/JSON chains with `--unset` and overrides,
/// symlinked description files, `cimple machine` with nothing needed, and
/// usage refusals.
#[test]
fn cli_handles_edge_cases_and_refusals() {
    // 1. Non-git folder (outside this repository): fails without `--everything`,
    //    runs in `.` with `--everything`.
    let plain = std::env::temp_dir().join(format!("cimple-non-git-{}", std::process::id()));
    let _ = fs::remove_dir_all(&plain);
    fs::create_dir_all(&plain).expect("folder made");
    write(
        &plain,
        &[
            ("marker.txt", "ok\n"),
            (
                "cimple.toml",
                "[step.check-marker]\nrun = \"test -f marker.txt\"\nfiles = [\"**\"]\n",
            ),
        ],
    );
    let cimple_no_git = |arguments: &[&str]| {
        let mut cmd = alone(env!("CARGO_BIN_EXE_cimple"));
        cmd.current_dir(&plain)
            .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
            .args(arguments);
        cmd.output().expect("the command starts")
    };
    let no_base = cimple_no_git(&["run", "-c", "cimple.toml"]);
    assert_eq!(no_base.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&no_base.stderr).contains("`base` gives no commit"));

    let outside = cimple_no_git(&["run", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(outside.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&outside.stderr).contains("in no git repository"));

    let git_free = cimple_no_git(&["run", "-c", "cimple.toml", "--everything"]);
    assert_eq!(git_free.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&git_free.stdout).contains("check-marker  passed"));

    let bad_verb = cimple_no_git(&["bogus"]);
    assert_eq!(bad_verb.status.code(), Some(125));
    let _ = fs::remove_dir_all(&plain);

    // 2. Subdirectory inside a git repo: commands start at repo root, relative
    //    `-c ../cimple.toml` changes are detected, and `machine` with no changes
    //    prints nothing to stdout and exits 0.
    let folder = repository("cli-edges");
    write(
        &folder,
        &[
            ("root-only.txt", "here\n"),
            ("sub/file.txt", "v1\n"),
            (
                "cimple.toml",
                "[step.from-root]\nrun = \"test -f root-only.txt\"\nfiles = [\"sub/**\"]\n\
                 [step.dropped]\nrun = \"false\"\nfiles = [\"**\"]\n",
            ),
            (
                "override.json",
                "{\"step\": {\"from-root\": {\"run\": \"test -f root-only.txt && echo json-ok\"}}}\n",
            ),
        ],
    );
    commit(&folder);
    let sub = folder.join("sub");

    let empty_machine = cimple(
        &sub,
        &[
            "machine",
            "-c",
            "../cimple.toml",
            "--unset",
            "step.dropped",
            "--base",
            "main",
        ],
    );
    assert_eq!(empty_machine.status.code(), Some(0));
    assert!(empty_machine.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&empty_machine.stderr),
        "cimple: no step is needed, so there is no machine\n"
    );

    let sub_everything = cimple(
        &sub,
        &[
            "run",
            "-c",
            "../cimple.toml",
            "-c",
            "../override.json",
            "--unset",
            "step.dropped",
            "--everything",
        ],
    );
    assert_eq!(sub_everything.status.code(), Some(0));
    let out = String::from_utf8_lossy(&sub_everything.stdout);
    assert!(out.contains("json-ok"), "{out}");
    assert!(!out.contains("dropped"), "{out}");

    // Changing the second config file in the chain triggers every step.
    write(
        &folder,
        &[(
            "override.json",
            "{\"step\": {\"from-root\": {\"run\": \"test -f root-only.txt && echo edited\"}}}\n",
        )],
    );
    let second_changed = cimple(
        &sub,
        &[
            "run",
            "-c",
            "../cimple.toml",
            "-c",
            "../override.json",
            "--unset",
            "step.dropped",
            "--base",
            "main",
        ],
    );
    assert_eq!(second_changed.status.code(), Some(0));
    let out = String::from_utf8_lossy(&second_changed.stdout);
    assert!(
        out.contains("every step is needed: `override.json` of the description changed"),
        "{out}"
    );
    assert!(out.contains("edited"), "{out}");

    // 3. Symlinked config file retargeted to an unchanged file still triggers every step.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym = repository("cli-symlink");
        write(
            &sym,
            &[
                (
                    "a.toml",
                    "[step.one]\nrun = \"echo from-a\"\nfiles = [\"never/**\"]\n",
                ),
                (
                    "b.toml",
                    "[step.one]\nrun = \"echo from-b\"\nfiles = [\"never/**\"]\n",
                ),
            ],
        );
        symlink("a.toml", sym.join("cimple.toml")).expect("symlink created");
        commit(&sym);

        fs::remove_file(sym.join("cimple.toml")).expect("remove old link");
        symlink("b.toml", sym.join("cimple.toml")).expect("retarget symlink");
        let run = cimple(&sym, &["run", "-c", "cimple.toml", "--base", "main"]);
        assert_eq!(run.status.code(), Some(0));
        let out = String::from_utf8_lossy(&run.stdout);
        assert!(
            out.contains("every step is needed: `cimple.toml` of the description changed"),
            "{out}"
        );
        assert!(out.contains("from-b"), "{out}");
    }
}

/// CLI end-to-end test for `[defaults.meta]`, `[step.<name>.meta]`, matrix
/// metadata substitution, CLI overrides, and emission in `plan` and `--results`.
#[test]
fn cli_supports_step_meta() {
    let folder = repository("meta");
    write(
        &folder,
        &[
            (
                "cimple.toml",
                "[defaults.meta]\n\
                 pool = \"cpu\"\n\
                 tier = \"ci\"\n\
                 \n\
                 [step.lint]\n\
                 run = \"echo lint\"\n\
                 files = [\"src/**\"]\n\
                 \n\
                 [step.test]\n\
                 run = \"echo {{suite}}\"\n\
                 files = [\"src/**\", \"tests/**\"]\n\
                 [step.test.matrix.axes]\n\
                 suite = [\"fast\", \"heavy\"]\n\
                 [step.test.meta]\n\
                 pool = \"pool-{{suite}}\"\n",
            ),
            ("src/lib.txt", "v1\n"),
            ("tests/a.txt", "v1\n"),
        ],
    );
    commit(&folder);

    write(&folder, &[("tests/a.txt", "v2\n")]);
    let results_path = folder.join("report.json");

    // `cimple plan` includes resolved metadata and honours CLI overrides.
    let planned = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--step.lint.meta.pool=tiny",
        ],
    );
    assert_eq!(planned.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&planned.stdout).expect("valid plan JSON");
    assert_eq!(plan.steps["lint"].meta["pool"], "tiny");
    assert_eq!(plan.steps["lint"].meta["tier"], "ci");
    assert!(!plan.steps["lint"].needed);
    assert!(plan.steps["test-fast"].needed);
    assert_eq!(plan.steps["test-fast"].meta["pool"], "pool-fast");
    assert_eq!(plan.steps["test-fast"].meta["tier"], "ci");
    assert_eq!(plan.steps["test-heavy"].meta["pool"], "pool-heavy");

    // `cimple run --results` carries the same metadata into the JSON report.
    let ran = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--results",
            results_path.to_str().unwrap(),
        ],
    );
    assert_eq!(ran.status.code(), Some(0));
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(&results_path).expect("report file"))
            .expect("valid report JSON");
    assert!(report.passed);
    assert_eq!(report.steps["lint"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(report.steps["lint"].meta["pool"], "cpu");
    assert_eq!(report.steps["test-fast"].status, cimple::StepStatus::Passed);
    assert_eq!(report.steps["test-fast"].meta["pool"], "pool-fast");
    assert_eq!(report.steps["test-heavy"].meta["pool"], "pool-heavy");
}

/// CLI end-to-end test for `[step.<name>.matrix.rows.<label>]`, combining rows
/// with axes and `exclude`, CLI overrides of a row field, and nominal record
/// generation in `cimple machine`.
#[test]
fn cli_supports_coupled_matrix_rows() {
    let folder = repository("matrix-rows");
    write(
        &folder,
        &[
            (
                "cimple.toml",
                "[step.suite]\n\
                 run = \"echo {{os}}:{{markers}}:{{workers}}\"\n\
                 files = [\"src/**\"]\n\
                 [step.suite.meta]\n\
                 pool = \"{{pool}}\"\n\
                 [step.suite.matrix.axes]\n\
                 os = [\"linux\", \"mac\"]\n\
                 [step.suite.matrix.exclude]\n\
                 no-mac-gpu = { os = \"mac\", rows = \"gpu\" }\n\
                 [step.suite.matrix.rows.unit]\n\
                 markers = \"not slow\"\n\
                 workers = \"4\"\n\
                 pool = \"cpu\"\n\
                 [step.suite.matrix.rows.gpu]\n\
                 markers = \"gpu\"\n\
                 workers = \"1\"\n\
                 pool = \"accel\"\n",
            ),
            ("src/a.txt", "v1\n"),
        ],
    );
    commit(&folder);

    // `cimple machine` emits a nominal `type SuiteRow` record.
    let printed = cimple(&folder, &["machine", "-c", "cimple.toml", "--everything"]);
    assert_eq!(printed.status.code(), Some(0));
    let machine_text = String::from_utf8_lossy(&printed.stdout);
    assert!(machine_text.contains("type SuiteRow ="), "{machine_text}");

    // `cimple plan` resolves rows + meta and honours CLI field overrides.
    let planned = cimple(
        &folder,
        &[
            "plan",
            "-c",
            "cimple.toml",
            "--everything",
            "--step.suite.matrix.rows.gpu.workers=2",
        ],
    );
    assert_eq!(planned.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&planned.stdout).expect("valid plan JSON");
    assert_eq!(
        plan.order,
        ["suite-linux-gpu", "suite-linux-unit", "suite-mac-unit"]
    );
    assert_eq!(plan.steps["suite-linux-gpu"].meta["pool"], "accel");
    assert_eq!(plan.steps["suite-linux-unit"].meta["pool"], "cpu");

    // `cimple run` executes with the overridden row field.
    let ran = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--step.suite.matrix.rows.gpu.workers=2",
        ],
    );
    assert_eq!(ran.status.code(), Some(0));
    let out = String::from_utf8_lossy(&ran.stdout);
    assert!(out.contains("linux:gpu:2"), "{out}");
    assert!(out.contains("linux:not slow:4"), "{out}");
    assert!(out.contains("mac:not slow:4"), "{out}");
    assert!(!out.contains("suite-mac-gpu"), "{out}");
}

/// CLI end-to-end test for `[step.<name>.guard]` with guarded `files`,
/// `skip_on = ["output:false", "exit:1"]`, cascade skip through `needs`,
/// guard bypass when `step.files` changes, `plan`, and `--results`.
#[test]
fn cli_supports_runtime_guards() {
    let folder = repository("runtime-guard");
    write(
        &folder,
        &[
            (
                "cimple.toml",
                "[step.build-mod]\n\
                 run = \"echo built-mod\"\n\
                 files = [\"mod/**\"]\n\
                 [step.build-mod.guard]\n\
                 files = [\"deps.lock\"]\n\
                 run = \"cat flag.txt\"\n\
                 skip_on = [\"output:false\"]\n\
                 \n\
                 [step.pack-mod]\n\
                 run = \"echo packed-mod\"\n\
                 files = [\"pack/**\"]\n\
                 needs = [\"build-mod\"]\n\
                 \n\
                 [step.always-guarded]\n\
                 run = \"echo ran-precond\"\n\
                 files = [\"deps.lock\"]\n\
                 [step.always-guarded.guard]\n\
                 run = \"exit 1\"\n\
                 \n\
                 [step.after-precond]\n\
                 run = \"echo ran-after\"\n\
                 files = [\"deps.lock\"]\n\
                 needs = [\"always-guarded\"]\n\
                 \n\
                 [step.guard-only]\n\
                 run = \"echo ran-guard-only\"\n\
                 [step.guard-only.guard]\n\
                 files = [\"deps.lock\"]\n\
                 run = \"cat flag.txt\"\n\
                 skip_on = [\"output:false\"]\n",
            ),
            ("mod/a.txt", "v1\n"),
            ("pack/p.txt", "v1\n"),
            ("deps.lock", "v1\n"),
            ("flag.txt", "false\n"),
        ],
    );
    commit(&folder);

    // 1. Only `deps.lock` changed: `build-mod` is guarded (output "false" skips),
    //    `always-guarded` skips (default exit:1) and cascades to `after-precond`.
    write(&folder, &[("deps.lock", "v2\n")]);
    let planned = cimple(&folder, &["plan", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(planned.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&planned.stdout).expect("valid plan JSON");
    assert!(plan.steps["build-mod"].needed);
    assert!(plan.steps["build-mod"].guard_pending);
    assert!(plan.steps["build-mod"].conditional);
    assert!(!plan.steps["build-mod"].guarded);
    assert_eq!(plan.steps["build-mod"].guard_files, ["deps.lock"]);
    assert_eq!(plan.pending_guards, ["build-mod", "guard-only"]);
    assert!(plan.steps["pack-mod"].needed);
    assert!(plan.steps["pack-mod"].conditional);
    assert_eq!(plan.steps["pack-mod"].invalidated_by, ["build-mod"]);
    assert!(plan.steps["always-guarded"].guarded);
    assert!(!plan.steps["always-guarded"].guard_pending);

    // `cimple machine --phase guard` prints the Phase 0 guard-resolution machine,
    // while `--phase main` prints the optimistic main-phase machine.
    let guard_m = cimple(
        &folder,
        &[
            "machine",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--phase",
            "guard",
        ],
    );
    assert_eq!(guard_m.status.code(), Some(0));
    let guard_text = String::from_utf8_lossy(&guard_m.stdout);
    assert!(guard_text.contains("build-mod ->"), "{guard_text}");
    assert!(guard_text.contains("guard-only ->"), "{guard_text}");
    assert!(!guard_text.contains("always-guarded"), "{guard_text}");

    let main_m = cimple(
        &folder,
        &[
            "machine",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--phase",
            "main",
        ],
    );
    assert_eq!(main_m.status.code(), Some(0));
    let main_text = String::from_utf8_lossy(&main_m.stdout);
    assert!(main_text.contains("always-guarded ->"), "{main_text}");

    let results_path = folder.join("report.json");
    let ran = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--results",
            results_path.to_str().unwrap(),
        ],
    );
    assert_eq!(ran.status.code(), Some(0));
    let out = String::from_utf8_lossy(&ran.stdout);
    assert!(
        out.contains("==> build-mod is guarded by deps.lock"),
        "{out}"
    );
    assert!(!out.contains("built-mod"), "{out}");
    assert!(!out.contains("ran-precond"), "{out}");
    assert!(!out.contains("ran-after"), "{out}");
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(&results_path).expect("report"))
            .expect("valid report JSON");
    assert!(report.passed);
    assert_eq!(
        report.steps["build-mod"].status,
        cimple::StepStatus::Skipped
    );
    assert_eq!(
        report.steps["always-guarded"].status,
        cimple::StepStatus::Skipped
    );
    assert_eq!(
        report.steps["after-precond"].status,
        cimple::StepStatus::Skipped
    );
    assert_eq!(
        report.steps["pack-mod"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(
        report.steps["guard-only"].status,
        cimple::StepStatus::Skipped
    );

    // 2. Also edit `mod/a.txt` (matches `step.files`): `build-mod` bypasses its
    //    `guard.files` check and runs directly even though `flag.txt` is "false".
    write(&folder, &[("mod/a.txt", "v2\n")]);
    let ran_direct = cimple(&folder, &["run", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(ran_direct.status.code(), Some(0));
    let out = String::from_utf8_lossy(&ran_direct.stdout);
    assert!(out.contains("built-mod"), "{out}");

    // 3. Conditional guard receives `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and
    //    `CIMPLE_MATCHED_FILES` so real `git diff` inspection works, while
    //    unconditional guards distinguish pulling (`needs`/`pulls`) from
    //    non-pulling (`follows`/`after`) dependents.
    let mixed = repository("guard-env-and-mixed");
    write(
        &mixed,
        &[
            (
                "cimple.toml",
                "[step.lock-check]\n\
                 run = \"echo ran-lock-check\"\n\
                 files = [\"src/**\"]\n\
                 [step.lock-check.guard]\n\
                 files = [\"deps.lock\"]\n\
                 run = \"git diff --name-only \\\"$CIMPLE_MERGE_BASE\\\" -- deps.lock | grep -q deps.lock && printf 'base=%s files=%s\\n' \\\"$CIMPLE_BASE\\\" \\\"$CIMPLE_MATCHED_FILES\\\" && grep -q trigger deps.lock\"\n\
                 skip_on = [\"exit:1\"]\n\
                 \n\
                 [step.gate]\n\
                 run = \"echo ran-gate\"\n\
                 files = [\"gate/**\"]\n\
                 [step.gate.guard]\n\
                 run = \"exit 1\"\n\
                 \n\
                 [step.soft-follow]\n\
                 run = \"echo ran-soft-follow\"\n\
                 follows = \"gate\"\n\
                 \n\
                 [step.hard-need]\n\
                 run = \"echo ran-hard-need\"\n\
                 needs = \"gate\"\n",
            ),
            ("deps.lock", "v1\n"),
            ("gate/a.txt", "v1\n"),
        ],
    );
    commit(&mixed);
    write(
        &mixed,
        &[("deps.lock", "trigger\n"), ("gate/a.txt", "v2\n")],
    );
    let mixed_results = mixed.join("mixed-report.json");
    let ran_mixed = cimple(
        &mixed,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--base",
            "main",
            "--results",
            mixed_results.to_str().unwrap(),
        ],
    );
    assert_eq!(
        ran_mixed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ran_mixed.stderr)
    );
    let out = String::from_utf8_lossy(&ran_mixed.stdout);
    assert!(out.contains("ran-lock-check"), "{out}");
    assert!(out.contains("ran-soft-follow"), "{out}");
    assert!(!out.contains("ran-hard-need"), "{out}");
    let rep: cimple::Report =
        serde_json::from_str(&fs::read_to_string(&mixed_results).expect("report"))
            .expect("valid report");
    assert!(rep.passed);
    assert_eq!(rep.steps["lock-check"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["gate"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["soft-follow"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["hard-need"].status, cimple::StepStatus::Skipped);
}

/// CLI end-to-end test for `[step.<name>.each]` with both `format = "json-list"`
/// and `format = "json-records"` (including typed fields), `plan` (`dynamic: true`),
/// `machine` (`for E in ITEMS`), `run --results`, and format-mismatch error output.
#[test]
fn cli_supports_dynamic_each() {
    let folder = repository("dynamic-each");
    write(
        &folder,
        &[
            (
                "cimple.toml",
                "[step.shards]\n\
                 run = \"echo shard={{path}}:n={{workers}}\"\n\
                 files = [\"src/**\"]\n\
                 [step.shards.foreach]\n\
                 run = \"cat shards.json\"\n\
                 format = \"json-records\"\n\
                 [step.shards.foreach.fields]\n\
                 path = \"text\"\n\
                 workers = \"number\"\n\
                 \n\
                 [step.pkgs]\n\
                 run = \"echo pkg={{pkg}}\"\n\
                 files = [\"src/**\"]\n\
                 [step.pkgs.foreach]\n\
                 run = \"printf '[\\\"one\\\",\\\"two\\\"]'\"\n\
                 format = \"json-list\"\n\
                 item = \"pkg\"\n",
            ),
            ("src/a.txt", "v1\n"),
            (
                "shards.json",
                "[{\"path\":\"tests/a\",\"workers\":4},{\"path\":\"tests/b\",\"workers\":2}]\n",
            ),
        ],
    );
    commit(&folder);

    // `cimple plan` marks dynamic steps with `dynamic: true`.
    let planned = cimple(&folder, &["plan", "-c", "cimple.toml", "--everything"]);
    assert_eq!(planned.status.code(), Some(0));
    let plan: cimple::Plan = serde_json::from_slice(&planned.stdout).expect("valid plan JSON");
    assert!(plan.steps["shards"].dynamic);
    assert!(plan.steps["pkgs"].dynamic);

    // `cimple machine` emits nominal `type ShardsItem` and `for E in ITEMS`.
    let printed = cimple(&folder, &["machine", "-c", "cimple.toml", "--everything"]);
    assert_eq!(printed.status.code(), Some(0));
    let text = String::from_utf8_lossy(&printed.stdout);
    assert!(text.contains("type ShardsItem ="), "{text}");
    assert!(text.contains("for E in ITEMS"), "{text}");

    // `cimple run --results` executes every discovered item and passes.
    let results_path = folder.join("report.json");
    let ran = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--results",
            results_path.to_str().unwrap(),
        ],
    );
    assert_eq!(ran.status.code(), Some(0));
    let out = String::from_utf8_lossy(&ran.stdout);
    assert!(out.contains("shard=tests/a:n=4"), "{out}");
    assert!(out.contains("shard=tests/b:n=2"), "{out}");
    assert!(out.contains("pkg=one"), "{out}");
    assert!(out.contains("pkg=two"), "{out}");
    let report: cimple::Report =
        serde_json::from_str(&fs::read_to_string(&results_path).expect("report"))
            .expect("valid report JSON");
    assert!(report.passed);
    assert_eq!(report.steps["shards"].status, cimple::StepStatus::Passed);
    assert_eq!(report.steps["pkgs"].status, cimple::StepStatus::Passed);

    // Bad JSON type produces a clear format error and non-zero exit status.
    write(
        &folder,
        &[(
            "shards.json",
            "[{\"path\":\"tests/a\",\"workers\":\"bad\"}]\n",
        )],
    );
    let failed = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--only",
            "shards",
        ],
    );
    assert_eq!(failed.status.code(), Some(1));
    let out = String::from_utf8_lossy(&failed.stdout);
    assert!(
        out.contains("field `workers` expected integer, got string"),
        "{out}"
    );
}

/// CLI end-to-end test for composable `[template.<name>]` definitions:
/// multi-template `use`, nested inheritance, required `params` + defaulted `with`,
/// `files`/`needs`/`meta` merging, `allow_failure = false` override, template +
/// `matrix`, CLI `with` override, and refusal of missing required params.
#[test]
fn cli_supports_step_templates() {
    let folder = repository("step-templates");
    write(
        &folder,
        &[
            (
                "cimple.toml",
                "[defaults.meta]\n\
                 tier = \"ci\"\n\
                 \n\
                 [template.pkg-check]\n\
                 params = [\"pkg\"]\n\
                 with = { flags = \"--fast\" }\n\
                 run = \"echo check:{{pkg}}:{{flags}}\"\n\
                 files = [\"packages/{{pkg}}/**\"]\n\
                 allow_failure = true\n\
                 \n\
                 [template.gpu-runner]\n\
                 meta = { pool = \"gpu\" }\n\
                 timeout = \"10m\"\n\
                 \n\
                 [template.svc-check]\n\
                 use = \"pkg-check\"\n\
                 params = [\"svc\"]\n\
                 with = { pkg = \"svc-{{svc}}\" }\n\
                 \n\
                 [step.check-vision]\n\
                 use = [\"pkg-check\", \"gpu-runner\"]\n\
                 with = { pkg = \"vision\" }\n\
                 files = [\"shared/cuda/**\"]\n\
                 allow_failure = false\n\
                 \n\
                 [step.check-api]\n\
                 use = \"svc-check\"\n\
                 with = { svc = \"api\" }\n\
                 \n\
                 [step.check-matrix]\n\
                 use = \"pkg-check\"\n\
                 with = { pkg = \"{{pkg}}\" }\n\
                 [step.check-matrix.matrix.axes]\n\
                 pkg = [\"auth\", \"web\"]\n",
            ),
            ("packages/vision/a.txt", "v1\n"),
            ("packages/svc-api/a.txt", "v1\n"),
            ("packages/auth/a.txt", "v1\n"),
            ("packages/web/a.txt", "v1\n"),
            ("shared/cuda/k.txt", "v1\n"),
        ],
    );
    commit(&folder);

    // Changing `shared/cuda/k.txt` triggers only `check-vision` (appended `files`),
    // carrying merged `meta` (`tier = ci`, `pool = gpu`) and CLI `with.flags` override.
    write(&folder, &[("shared/cuda/k.txt", "v2\n")]);
    let planned = cimple(&folder, &["plan", "-c", "cimple.toml", "--base", "main"]);
    assert_eq!(
        planned.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&planned.stderr)
    );
    let plan: cimple::Plan = serde_json::from_slice(&planned.stdout).expect("valid plan JSON");
    assert_eq!(plan.order, ["check-vision"]);
    assert_eq!(plan.steps["check-vision"].meta["tier"], "ci");
    assert_eq!(plan.steps["check-vision"].meta["pool"], "gpu");

    // `run --everything` with CLI override on `with.flags` executes all expanded steps.
    let ran = cimple(
        &folder,
        &[
            "run",
            "-c",
            "cimple.toml",
            "--everything",
            "--step.check-vision.with.flags=--strict",
        ],
    );
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let out = String::from_utf8_lossy(&ran.stdout);
    assert!(out.contains("check:vision:--strict"), "{out}");
    assert!(out.contains("check:svc-api:--fast"), "{out}");
    assert!(out.contains("check:auth:--fast"), "{out}");
    assert!(out.contains("check:web:--fast"), "{out}");

    // Missing required parameter exits 125 with a clear diagnostic.
    write(
        &folder,
        &[(
            "bad.toml",
            "[template.t]\n\
             params = [\"pkg\"]\n\
             run = \"echo {{pkg}}\"\n\
             files = [\"**\"]\n\
             [step.broken]\n\
             use = \"t\"\n",
        )],
    );
    let bad = cimple(&folder, &["plan", "-c", "bad.toml", "--everything"]);
    assert_eq!(bad.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&bad.stderr)
            .contains("`broken` is missing required template parameter `pkg`"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
}

/// CLI end-to-end test for `check [--json]`, `show [--only ...]`, and
/// `schema [--target config|plan|report|show]`, verifying all three work
/// outside a git repository without `--base` or `--everything` and stamp
/// `schema_version = 1` on JSON outputs.
#[test]
fn cli_supports_check_show_and_schema_offline() {
    let plain = std::env::temp_dir().join(format!("cimple-offline-{}", std::process::id()));
    let _ = fs::remove_dir_all(&plain);
    fs::create_dir_all(&plain).expect("folder made");
    write(
        &plain,
        &[
            (
                "valid.toml",
                "[defaults]\n\
                 timeout = \"5m\"\n\
                 [defaults.meta]\n\
                 tier = \"ci\"\n\
                 \n\
                 [groups]\n\
                 checks = [\"lint\", \"pkg\"]\n\
                 \n\
                 [template.pkg-test]\n\
                 params = [\"name\"]\n\
                 run = \"echo test:{{name}}\"\n\
                 files = [\"packages/{{name}}/**\"]\n\
                 \n\
                 [step.lint]\n\
                 run = \"echo lint\"\n\
                 files = [\"**\"]\n\
                 \n\
                 [step.pkg]\n\
                 use = \"pkg-test\"\n\
                 with = { name = \"{{name}}\" }\n\
                 needs = \"lint\"\n\
                 [step.pkg.matrix.axes]\n\
                 name = [\"core\", \"web\"]\n\
                 \n\
                 [finally.clean]\n\
                 on = \"always\"\n\
                 run = \"echo clean\"\n\
                 files = [\"**\"]\n",
            ),
            (
                "invalid-semantic.toml",
                "[step.broken]\n\
                 use = \"nonexistent\"\n",
            ),
            (
                "invalid-schema.toml",
                "[step.bad]\n\
                 run = \"true\"\n\
                 files = [\"**\"]\n\
                 unknown_field = true\n",
            ),
        ],
    );
    let run_no_git = |args: &[&str]| {
        let mut cmd = alone(env!("CARGO_BIN_EXE_cimple"));
        cmd.current_dir(&plain)
            .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
            .args(args);
        cmd.output().expect("command starts")
    };

    // 1. `cimple check` valid (text + JSON), invalid semantic (text + JSON), invalid parse (JSON).
    let ok_text = run_no_git(&["check", "-c", "valid.toml"]);
    assert_eq!(ok_text.status.code(), Some(0));
    assert!(ok_text.stderr.is_empty());

    let ok_json = run_no_git(&["check", "--json", "-c", "valid.toml"]);
    assert_eq!(ok_json.status.code(), Some(0));
    let report: cimple::CheckReport =
        serde_json::from_slice(&ok_json.stdout).expect("valid check JSON");
    assert_eq!(report.schema_version, cimple::SCHEMA_VERSION);
    assert!(report.valid);
    assert_eq!(report.steps, ["clean", "lint", "pkg-core", "pkg-web"]);
    assert!(report.diagnostics.is_empty());

    let bad_text = run_no_git(&["check", "-c", "invalid-semantic.toml"]);
    assert_eq!(bad_text.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&bad_text.stderr).contains("uses template `nonexistent`"),
        "{}",
        String::from_utf8_lossy(&bad_text.stderr)
    );

    let bad_json = run_no_git(&["check", "--json", "-c", "invalid-semantic.toml"]);
    assert_eq!(bad_json.status.code(), Some(125));
    let bad_report: cimple::CheckReport =
        serde_json::from_slice(&bad_json.stdout).expect("valid error check JSON");
    assert_eq!(bad_report.schema_version, cimple::SCHEMA_VERSION);
    assert!(!bad_report.valid);
    assert!(
        bad_report
            .diagnostics
            .iter()
            .any(|d| d.contains("uses template `nonexistent`")),
        "{bad_report:?}"
    );

    let bad_schema = run_no_git(&["check", "--json", "-c", "invalid-schema.toml"]);
    assert_eq!(bad_schema.status.code(), Some(125));
    let parse_report: cimple::CheckReport =
        serde_json::from_slice(&bad_schema.stdout).expect("parse error still emits JSON");
    assert!(!parse_report.valid);
    assert!(!parse_report.diagnostics.is_empty());

    // 2. `cimple show` full and filtered with `--only`.
    let shown = run_no_git(&["show", "-c", "valid.toml"]);
    assert_eq!(shown.status.code(), Some(0));
    let resolved: cimple::Resolved =
        serde_json::from_slice(&shown.stdout).expect("valid resolved JSON");
    assert_eq!(resolved.schema_version, cimple::SCHEMA_VERSION);
    assert_eq!(resolved.steps.len(), 4);
    assert_eq!(resolved.steps["pkg-core"].run, ["echo test:core"]);
    assert_eq!(resolved.steps["pkg-core"].files, ["packages/core/**"]);
    assert_eq!(resolved.steps["pkg-core"].needs, ["lint"]);
    assert_eq!(resolved.steps["pkg-core"].timeout.as_deref(), Some("5m"));
    assert_eq!(resolved.steps["pkg-core"].meta["tier"], "ci");
    assert_eq!(
        resolved.steps["clean"].finally_on,
        Some(cimple::FinallyOn::Always)
    );

    let sliced = run_no_git(&["show", "-c", "valid.toml", "--only", "pkg"]);
    assert_eq!(sliced.status.code(), Some(0));
    let sliced_resolved: cimple::Resolved =
        serde_json::from_slice(&sliced.stdout).expect("valid sliced resolved JSON");
    let names: Vec<&str> = sliced_resolved.steps.keys().map(String::as_str).collect();
    assert_eq!(names, ["pkg-core", "pkg-web"]);

    // 3. `cimple schema` needs no `-c` config file and supports all four targets.
    for (args, expected_id) in [
        (&["schema"][..], "urn:cimple:schema:v1:config"),
        (
            &["schema", "--target", "config"][..],
            "urn:cimple:schema:v1:config",
        ),
        (
            &["schema", "--target", "plan"][..],
            "urn:cimple:schema:v1:plan",
        ),
        (
            &["schema", "--target", "report"][..],
            "urn:cimple:schema:v1:report",
        ),
        (
            &["schema", "--target", "show"][..],
            "urn:cimple:schema:v1:show",
        ),
    ] {
        let out = run_no_git(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let doc: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("valid JSON schema");
        assert_eq!(
            doc["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(doc["$id"], expected_id);
    }

    let _ = fs::remove_dir_all(&plain);
}

/// Sending `SIGTERM` to `cimple` stops the run with 143 and terminates the
/// child process tree of running steps without leaving orphans.
#[cfg(unix)]
#[test]
fn a_signal_stops_the_command_and_its_children() {
    const SIGTERM: i32 = 15;
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    let folder = repository("signal");
    let pid_file = folder.join("child.pid");
    write(
        &folder,
        &[(
            "cimple.toml",
            "[step.slow]\n\
             run = \"sleep 30 & echo $! > child.pid; wait\"\n\
             files = [\"**\"]\n",
        )],
    );
    commit(&folder);

    let mut child = alone(env!("CARGO_BIN_EXE_cimple"))
        .current_dir(&folder)
        .args(["run", "-c", "cimple.toml", "--everything"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the command starts");

    let deadline = Instant::now() + Duration::from_secs(5);
    let sleep_pid: i32 = loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "child pid file never appeared");
        thread::sleep(Duration::from_millis(20));
    };

    let cimple_pid = i32::try_from(child.id()).expect("valid pid");
    unsafe {
        kill(cimple_pid, SIGTERM);
    }
    let status = child.wait().expect("cimple exits");
    assert_eq!(status.code(), Some(128 + SIGTERM));

    let kill_deadline = Instant::now() + Duration::from_secs(2);
    while unsafe { kill(sleep_pid, 0) } == 0 {
        assert!(
            Instant::now() < kill_deadline,
            "grandchild process {sleep_pid} survived SIGTERM"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// What a change to an example must give.
#[derive(Clic)]
#[clic(no_env)]
struct Expected {
    /// What the change is about.
    about: String,
    /// What follows `-c cimple.toml` on the command line, in place of
    /// `--base <commit>`.
    chain: Option<Vec<String>>,
    /// The status that the command ends with.
    status: i32,
    /// What the command says when it cannot do what it is asked.
    refusal: Option<String>,
    /// How each step ends.
    #[clic(default)]
    ends: BTreeMap<String, String>,
}

/// Every change of every example ends as the example says: the status of
/// the command, how each step ended, and what it says when it cannot do
/// what it is asked, which is nothing otherwise. Each runs in a repository
/// of its own, which holds the example with the change committed over it,
/// and what the command says is shown under the name of the change.
#[test]
fn the_examples_end_as_they_say() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut wrong = Vec::new();
    for (example, folder) in held(&examples) {
        if !folder.is_dir() {
            continue;
        }
        for (change, changed) in held(&folder.join("changes")) {
            let expected_path = changed.join("expected.toml");
            let Outcome::Run(parsed) = Expected::parse_with(
                [OsStr::new("-c"), expected_path.as_os_str()],
                Vec::<(&str, &str)>::new(),
                ParseOptions::default(),
            )
            .expect("is read") else {
                panic!("expected Run");
            };
            let expected = parsed.value;
            let repository = repository(&format!("{example}-{change}"));
            copy(&folder.join("repository"), &repository);
            let base = commit(&repository);
            if changed.join("files").is_dir() {
                copy(&changed.join("files"), &repository);
                commit(&repository);
            }
            let chain = expected
                .chain
                .unwrap_or_else(|| vec!["--base".to_owned(), base]);
            let mut asked = vec!["run", "-c", "ci.cimple"];
            asked.extend(chain.iter().map(String::as_str));
            let run = cimple(&repository, &asked);
            let said = String::from_utf8_lossy(&run.stdout);
            let errors = String::from_utf8_lossy(&run.stderr);
            let status = run.status.code();
            println!("=== {example}: {change}\n{}\n", expected.about);
            println!("$ cimple {}\n{said}{errors}", asked.join(" "));
            let ended = status.map_or("a signal".to_owned(), |status| format!("status {status}"));
            println!("=== ended with {ended}\n");

            let ends = said
                .split_once("==> how each step ended")
                .and_then(|(_, rest)| rest.split_once('\n'))
                .map_or("", |(_, ends)| ends)
                .lines()
                .filter_map(|line| {
                    let (step, end) = line.trim().split_once(' ')?;
                    Some((step.to_owned(), end.trim().to_owned()))
                });
            let ends: BTreeMap<String, String> = ends.collect();
            let refusal_ok = match expected.refusal.as_deref() {
                None => errors.is_empty(),
                Some(refusal) => errors.starts_with(&format!("cimple: {refusal}")),
            };
            if status != Some(expected.status) || ends != expected.ends || !refusal_ok {
                wrong.push(format!(
                    "{example}: {change} must end with {}, {:?} and {:?}",
                    expected.status, expected.ends, expected.refusal
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Extracts every fenced `cimple` code block from a markdown document.
fn cimple_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut lines = markdown.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "```cimple" {
            let mut body = String::new();
            for next in lines.by_ref() {
                if next.trim() == "```" {
                    break;
                }
                body.push_str(next);
                body.push('\n');
            }
            blocks.push(body);
        }
    }
    blocks
}

/// Verifies multi-format `.cimple` + `.toml` + `.json` chaining via `-c`,
/// partial `.cimple` list clearing, exact `file:line:col` syntax errors,
/// `cimple fmt` (`--check`, in-place, `--indent`, stdin `-`, default `ci.cimple`),
/// and that every `.cimple` snippet in `README.md`, `docs/guide.md`, and `examples/`
/// parses cleanly and is already canonically formatted.
#[test]
fn cli_supports_cimple_dsl_layering_and_fmt() {
    let folder = repository("cimple-dsl-cli");
    write(
        &folder,
        &[
            (
                "ci.cimple",
                "step build [./src/**]:\n  retries = 2\n  $ echo build\n\nstep test [./tests/**] <(build)>:\n  $ echo test\n",
            ),
            (
                "local.cimple",
                "fail_fast = true\nstep test <()>:\n  retries = 0\n",
            ),
            (
                "override.toml",
                "[step.build]\n\
                 timeout = \"30s\"\n",
            ),
            (
                "patch.json",
                "{\"step\":{\"build\":{\"meta\":{\"env\":\"local\"}}}}\n",
            ),
            ("src/a.txt", "v1\n"),
            ("tests/t.txt", "v1\n"),
        ],
    );
    commit(&folder);

    // 1. Multi-format chain: `.cimple` + `.cimple` (clears `needs`) + `.toml` + `.json` + CLI override.
    let shown = cimple(
        &folder,
        &[
            "show",
            "-c",
            "ci.cimple",
            "-c",
            "local.cimple",
            "-c",
            "override.toml",
            "-c",
            "patch.json",
            "--step.build.retries=1",
        ],
    );
    assert_eq!(
        shown.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let resolved: cimple::Resolved =
        serde_json::from_slice(&shown.stdout).expect("valid resolved JSON");
    assert_eq!(resolved.steps["build"].retries, 1);
    assert_eq!(resolved.steps["build"].timeout.as_deref(), Some("30s"));
    assert_eq!(resolved.steps["build"].meta["env"], "local");
    assert!(
        resolved.steps["test"].needs.is_empty(),
        "empty `<()>` in local.cimple must clear inherited `needs`"
    );

    // 2. Syntax error in `.cimple` reports exact `file:line:col` and exits 125.
    write(
        &folder,
        &[("broken.cimple", "step p [./x]:\n  $ [ -f a ]\n")],
    );
    let broken = cimple(&folder, &["check", "-c", "broken.cimple"]);
    assert_eq!(broken.status.code(), Some(125));
    let err = String::from_utf8_lossy(&broken.stderr);
    assert!(err.contains("broken.cimple:2:7"), "{err}");
    assert!(err.contains("no-shell argv list"), "{err}");

    // 3. `cimple fmt --check` exits 1 on unformatted file, `cimple fmt` rewrites it,
    //    `cimple fmt --check` then exits 0, and `cimple fmt --indent 4` uses 4 spaces.
    write(
        &folder,
        &[(
            "messy.cimple",
            "step   a   [./a/**]:\n    run = [\"echo hi\"]\n",
        )],
    );
    let chk1 = cimple(&folder, &["fmt", "--check", "messy.cimple"]);
    assert_eq!(chk1.status.code(), Some(1));

    let fmt_ok = cimple(&folder, &["fmt", "messy.cimple"]);
    assert_eq!(fmt_ok.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(folder.join("messy.cimple")).unwrap(),
        "step a [./a/**]:\n  $ echo hi\n"
    );

    let chk2 = cimple(&folder, &["fmt", "--check", "messy.cimple"]);
    assert_eq!(chk2.status.code(), Some(0));

    let fmt4 = cimple(&folder, &["fmt", "--indent", "4", "messy.cimple"]);
    assert_eq!(fmt4.status.code(), Some(0));
    assert_eq!(
        fs::read_to_string(folder.join("messy.cimple")).unwrap(),
        "step a [./a/**]:\n    $ echo hi\n"
    );

    // 4. `cimple fmt` with no paths formats `ci.cimple` by default.
    let fmt_default = cimple(&folder, &["fmt", "--check"]);
    assert_eq!(fmt_default.status.code(), Some(0));

    // 5. `cimple fmt` refuses broken syntax without modifying the file.
    let before = fs::read_to_string(folder.join("broken.cimple")).unwrap();
    let fmt_broken = cimple(&folder, &["fmt", "broken.cimple"]);
    assert_eq!(fmt_broken.status.code(), Some(125));
    assert_eq!(
        fs::read_to_string(folder.join("broken.cimple")).unwrap(),
        before
    );

    // 6. `cimple fmt -` formats stdin to stdout.
    let mut cmd = alone(env!("CARGO_BIN_EXE_cimple"));
    cmd.current_dir(&folder)
        .args(["fmt", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawns fmt -");
    {
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"step  x  [./x]:\n    $ echo x\n")
            .unwrap();
    }
    let out = child.wait_with_output().expect("waits fmt -");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "step x [./x]:\n  $ echo x\n"
    );

    // 7. Every `.cimple` block in `README.md`, `docs/guide.md`, and every `ci.cimple` in `examples/`
    //    parses cleanly and is already canonically formatted.
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for doc in ["README.md", "docs/guide.md"] {
        let md = fs::read_to_string(repo_root.join(doc)).expect("doc exists");
        let blocks = cimple_blocks(&md);
        assert!(!blocks.is_empty(), "{doc} must contain cimple examples");
        for (idx, snippet) in blocks.iter().enumerate() {
            let formatted = cimple::format_dsl(snippet, &cimple::FormatOptions::default())
                .unwrap_or_else(|e| panic!("{doc} block #{idx} failed to parse: {e:?}\n{snippet}"));
            assert_eq!(
                &formatted, snippet,
                "{doc} block #{idx} is not canonically formatted"
            );
            let desc = cimple::parse_dsl(snippet)
                .unwrap_or_else(|e| panic!("{doc} block #{idx} failed to lower: {e:?}\n{snippet}"));
            // Full self-contained recipes (all except override-only Recipe 8) must also validate with Steps!
            if !snippet.contains("fast.cimple") {
                cimple::Steps::from_description(desc).unwrap_or_else(|e| {
                    panic!("{doc} block #{idx} failed Steps validation: {e:?}\n{snippet}")
                });
            }
        }
    }
    for rel in [
        "examples/one-project/repository/ci.cimple",
        "examples/one-project/changes/description/files/ci.cimple",
        "examples/monorepo/repository/ci.cimple",
        "examples/monorepo/changes/journey-beside-the-tests/files/ci.cimple",
        "examples/adaptive/repository/ci.cimple",
        "examples/platform/repository/ci.cimple",
    ] {
        let text = fs::read_to_string(repo_root.join(rel)).expect("example exists");
        let formatted = cimple::format_dsl(&text, &cimple::FormatOptions::default())
            .unwrap_or_else(|e| panic!("{rel} failed to parse: {e:?}"));
        assert_eq!(formatted, text, "{rel} is not canonically formatted");
    }
}
