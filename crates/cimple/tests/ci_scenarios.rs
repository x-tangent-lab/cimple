//! Comprehensive end-to-end CI scenario and stress tests exercising the
//! compiled `cimple` CLI against real git repositories across simple, complex,
//! and adversarial workflows.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Creates a clean scratch git repository under `target/tmp/scenario-<name>`.
fn repo(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("scenario-{name}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("create scenario repo");
    git(&folder, &["init", "--initial-branch=main"]);
    git(&folder, &["config", "user.name", "Test"]);
    git(&folder, &["config", "user.email", "test@example.invalid"]);
    folder
}

/// Starts a command with git repository discovery variables cleared.
fn alone(program: &str) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
}

/// Runs `git` inside `folder` and returns trimmed stdout.
fn git(folder: &Path, args: &[&str]) -> String {
    let out = alone("git")
        .current_dir(folder)
        .args(args)
        .output()
        .expect("git starts");
    assert!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Writes relative files under `folder`, creating parent directories.
fn write(folder: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let full = folder.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&full, content).expect("write file");
    }
}

/// Stages everything in `folder` and creates a commit, returning its SHA.
fn commit(folder: &Path) -> String {
    git(folder, &["add", "--all"]);
    git(folder, &["commit", "--allow-empty", "-m", "change"]);
    git(folder, &["rev-parse", "HEAD"])
}

/// Runs the compiled `cimple` binary inside `folder`.
fn cimple(folder: &Path, args: &[&str]) -> Output {
    alone(env!("CARGO_BIN_EXE_cimple"))
        .current_dir(folder)
        .args(args)
        .output()
        .expect("cimple starts")
}

/// Runs `cimple run` writing `--results` and returns `(exit_code, stdout, stderr, Report)`.
fn run_report(folder: &Path, args: &[&str]) -> (i32, String, String, cimple::Report) {
    let results = folder.join(".cimple-report.json");
    let _ = fs::remove_file(&results);
    let mut full: Vec<&str> = vec!["run"];
    full.extend_from_slice(args);
    let results_str = results.to_str().expect("utf-8 path").to_owned();
    full.push("--results");
    full.push(&results_str);
    let out = cimple(folder, &full);
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let json = fs::read_to_string(&results).unwrap_or_else(|e| {
        panic!("results file missing ({e}); code={code}\nstdout:\n{stdout}\nstderr:\n{stderr}")
    });
    let report: cimple::Report = serde_json::from_str(&json).expect("valid report JSON");
    (code, stdout, stderr, report)
}

/// Runs `cimple plan` and returns parsed `Plan`.
fn run_plan(folder: &Path, args: &[&str]) -> cimple::Plan {
    let mut full: Vec<&str> = vec!["plan"];
    full.extend_from_slice(args);
    let out = cimple(folder, &full);
    assert_eq!(
        out.status.code(),
        Some(0),
        "plan failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid plan JSON")
}

// ---------------------------------------------------------------------------
// 1. Simple CI workflows, no-op runs, manual `[]` jobs, implicit `files`
// ---------------------------------------------------------------------------

#[test]
fn simple_workflows_noop_manual_and_implicit_files() {
    let r = repo("simple");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step lint [./src/**]:
  $ echo lint-ok

step build [./src/**] (lint):
  $ echo build-ok

step test <(build)>:
  $ echo test-ok

step nightly []:
  $ echo nightly-ok

finally implicit-cleanup:
  $ echo implicit-cleanup-ok

finally always-notify [./**]:
  $ echo always-notify-ok
",
            ),
            ("src/lib.txt", "v1\n"),
            ("notes/readme.txt", "v1\n"),
        ],
    );
    commit(&r);

    // 1. Unmatched doc-only change: zero main steps run -> `implicit-cleanup` stays
    //    `not-needed`, while explicit `[./**]` `always-notify` still runs.
    write(&r, &[("notes/readme.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["lint"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["build"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["test"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["nightly"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(
        rep.steps["implicit-cleanup"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(
        rep.steps["always-notify"].status,
        cimple::StepStatus::Passed
    );

    // 2. Source change: lint -> build -> test run, `nightly` (`[]`) stays not needed,
    //    and `implicit-cleanup` unlocks because main steps ran.
    write(&r, &[("src/lib.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["lint"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["test"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["nightly"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(
        rep.steps["implicit-cleanup"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        rep.steps["always-notify"].status,
        cimple::StepStatus::Passed
    );

    // 3. Scheduled manual job: `--everything --only nightly` runs ONLY `nightly`.
    let (code, _, _, rep) = run_report(
        &r,
        &["-c", "ci.cimple", "--everything", "--only", "nightly"],
    );
    assert_eq!(code, 0);
    assert_eq!(rep.steps["nightly"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["lint"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(
        rep.steps["implicit-cleanup"].status,
        cimple::StepStatus::NotNeeded
    );
}

// ---------------------------------------------------------------------------
// 2. Real git workflows: diverged base, deletes, renames, spaces, Unicode,
//    chained config changes, and strict exit-125 refusals
// ---------------------------------------------------------------------------

#[test]
fn git_workflows_diverged_branches_renames_unicode_spaces_and_strict_refusals() {
    let r = repo("git-workflows");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step api [./api/**]:
  $ echo api-ok

step web [./web/**]:
  $ echo web-ok

step notes [./\"release notes/**\", ./\"café/**\"]:
  $ echo notes-ok
",
            ),
            ("extra.cimple", "fail_fast = false\n"),
            (".gitignore", "ignored/**\n"),
            ("api/a.txt", "v1\n"),
            ("web/w.txt", "v1\n"),
            ("release notes/v1.md", "v1\n"),
            ("café/naïve.txt", "v1\n"),
        ],
    );
    commit(&r);

    // Create feature branch, then commit a `web` change ONLY on `main` (diverged base).
    git(&r, &["checkout", "-b", "feature"]);
    git(&r, &["checkout", "main"]);
    write(&r, &[("web/main-only.txt", "from-main\n")]);
    commit(&r);
    git(&r, &["checkout", "feature"]);

    // 1. On `feature` with no branch edits yet, main-only commit MUST NOT trigger `web`!
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert!(plan.order.is_empty(), "main-only commit leaked: {plan:?}");

    // 2. Git-ignored file triggers nothing.
    write(&r, &[("ignored/tmp.txt", "noise\n")]);
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert!(plan.order.is_empty());

    // 3. Rename `api/a.txt` -> `web/moved.txt` triggers BOTH `api` (old path) and `web` (new path).
    git(&r, &["mv", "api/a.txt", "web/moved.txt"]);
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(plan.order, ["api", "web"]);
    git(&r, &["reset", "--hard", "HEAD"]);

    // 4. Deletion of `api/a.txt` triggers `api`.
    fs::remove_file(r.join("api/a.txt")).expect("delete");
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(plan.order, ["api"]);
    git(&r, &["checkout", "--", "api/a.txt"]);

    // 5. Spaces and Unicode paths trigger `notes`.
    write(&r, &[("release notes/v1.md", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["notes"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["api"].status, cimple::StepStatus::NotNeeded);
    git(&r, &["checkout", "--", "release notes/v1.md"]);

    write(&r, &[("café/naïve.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["notes"].status, cimple::StepStatus::Passed);
    git(&r, &["checkout", "--", "café/naïve.txt"]);

    // 6. Modifying ANY file in a `-c` chain (`extra.cimple`) triggers `--everything`.
    write(&r, &[("extra.cimple", "fail_fast = true\n")]);
    let plan = run_plan(
        &r,
        &["-c", "ci.cimple", "-c", "extra.cimple", "--base", "main"],
    );
    assert_eq!(plan.order, ["api", "notes", "web"]);
    assert!(matches!(
        plan.selection,
        cimple::Selection::Everything { .. }
    ));
    git(&r, &["checkout", "--", "extra.cimple"]);

    // 7. Strict exit-125 refusals:
    //    (a) `--base -flag`
    let dash = cimple(&r, &["plan", "-c", "ci.cimple", "--base", "-n"]);
    assert_eq!(dash.status.code(), Some(125));
    //    (b) unknown commit
    let unknown = cimple(&r, &["plan", "-c", "ci.cimple", "--base", "does-not-exist"]);
    assert_eq!(unknown.status.code(), Some(125));
    //    (c) unrelated orphan branch (no merge-base with `main`)
    git(&r, &["checkout", "--orphan", "orphan-branch"]);
    write(&r, &[("ci.cimple", "step s [./**]:\n  $ true\n")]);
    commit(&r);
    let orphan = cimple(&r, &["plan", "-c", "ci.cimple", "--base", "main"]);
    assert_eq!(orphan.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&orphan.stderr).contains("merge-base"),
        "{}",
        String::from_utf8_lossy(&orphan.stderr)
    );

    //    (d) shallow clone without common ancestor with base ref
    let shallow = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scenario-shallow");
    let _ = fs::remove_dir_all(&shallow);
    git(&r, &["checkout", "main"]);
    write(&r, &[("web/c2.txt", "c2\n")]);
    commit(&r);
    write(&r, &[("web/c3.txt", "c3\n")]);
    let first_sha = git(&r, &["rev-list", "--max-parents=0", "main"]);
    commit(&r);
    let file_url = format!("file://{}", r.display());
    git(
        r.parent().unwrap(),
        &[
            "clone",
            "--depth=1",
            "--no-local",
            &file_url,
            shallow.to_str().unwrap(),
        ],
    );
    let sh_err = cimple(&shallow, &["plan", "-c", "ci.cimple", "--base", &first_sha]);
    assert_eq!(sh_err.status.code(), Some(125));
    // With `--everything`, shallow clone runs cleanly!
    let sh_ok = cimple(&shallow, &["plan", "-c", "ci.cimple", "--everything"]);
    assert_eq!(sh_ok.status.code(), Some(0));
}

// ---------------------------------------------------------------------------
// 3. Monorepo 4-edge diamond, failure isolation, allow_failure, and TRUE
//    wall-clock concurrency + `--jobs` cap instrumentation
// ---------------------------------------------------------------------------

#[test]
fn monorepo_four_edge_diamond_true_concurrency_and_isolation() {
    let r = repo("monorepo-diamond");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step shared-tests [./shared/**]:
  $ ! grep -q FAIL shared/lib.txt

step api-build [./api/**] <(shared-tests):
  $ ! grep -q FAIL api/code.txt

step web-build [./web/**] <(shared-tests):
  $ ! grep -q FAIL web/code.txt

step api-tests <(api-build)>:
  $ echo api-tests-ok

step web-tests <(web-build)>:
  $ echo web-tests-ok

step slow-bench [./bench/**] (api-build)>:
  $ echo slow-bench-ok

step end-to-end [./e2e/**] <(api-build, web-build)> (api-tests, web-tests):
  $ echo e2e-ok

step advisory [./api/**]:
  allow_failure = true
  $ ! grep -q WARN api/code.txt

step after-advisory [./api/**] (advisory):
  $ echo after-advisory-ok

finally on-fail on failure:
  $ echo on-fail-ran
",
            ),
            ("shared/lib.txt", "ok\n"),
            ("api/code.txt", "ok\n"),
            ("web/code.txt", "ok\n"),
            ("bench/b.txt", "ok\n"),
            ("e2e/e.txt", "ok\n"),
            ("README.md", "ok\n"),
        ],
    );
    commit(&r);

    // 1. `api` change with `WARN` (advisory fails allowed):
    //    `api-build` -> `api-tests`, `web-build` pulled (NOT `web-tests` or `shared-tests`
    //    or `slow-bench`), `end-to-end` runs, `advisory` is `allowed-failure`,
    //    `after-advisory` is NOT blocked, `on-fail` does NOT run, overall exit 0!
    write(&r, &[("api/code.txt", "WARN\n")]);
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(plan.steps["web-build"].pulled_by, ["end-to-end"]);
    assert_eq!(plan.steps["api-tests"].invalidated_by, ["api-build"]);
    assert!(!plan.steps["web-tests"].needed);
    assert!(!plan.steps["shared-tests"].needed);
    assert!(!plan.steps["slow-bench"].needed);

    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main", "--fail-fast"]);
    assert_eq!(code, 0);
    assert!(rep.passed);
    assert_eq!(
        rep.steps["advisory"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(
        rep.steps["after-advisory"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(rep.steps["api-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["web-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["api-tests"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["end-to-end"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["web-tests"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["on-fail"].status, cimple::StepStatus::NotNeeded);

    // 2. Both `api` (FAIL) and `web` change: `api-build` fails blocking `api-tests`
    //    and `end-to-end`, while `web-build` and `web-tests` still pass and `on-fail` runs!
    write(&r, &[("api/code.txt", "FAIL\n"), ("web/code.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["api-build"].status, cimple::StepStatus::Failed);
    assert_eq!(rep.steps["api-tests"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["end-to-end"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["web-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["web-tests"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["on-fail"].status, cimple::StepStatus::Passed);
    git(&r, &["checkout", "--", "api/code.txt", "web/code.txt"]);

    // 3. `bench` change: pulls `api-build` only (no Pass 1 re-trigger).
    write(&r, &[("bench/b.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["api-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["slow-bench"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["api-tests"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(
        rep.steps["end-to-end"].status,
        cimple::StepStatus::NotNeeded
    );

    // 4. Real wall-clock concurrency & strict `--jobs 2` cap test using per-worker slot dirs.
    let conc = repo("concurrency-cap");
    let worker_script = |name: &str| {
        format!(
            "    slot=\".slots/active-{name}\"\n\
             \x20   mkdir \"$slot\"\n\
             \x20   count=$(ls -1d .slots/active-* 2>/dev/null | wc -l)\n\
             \x20   echo \"$count\" >> .slots/counts.log\n\
             \x20   sleep 0.15\n\
             \x20   rmdir \"$slot\""
        )
    };
    write(
        &conc,
        &[
            (
                "ci.cimple",
                &format!(
                    "\
step w1 [./**]:
  $:
{}
step w2 [./**]:
  $:
{}
step w3 [./**]:
  $:
{}
step w4 [./**]:
  $:
{}
",
                    worker_script("w1"),
                    worker_script("w2"),
                    worker_script("w3"),
                    worker_script("w4"),
                ),
            ),
            ("a.txt", "v1\n"),
        ],
    );
    commit(&conc);

    // Without `--jobs`, all 4 run concurrently (peak active >= 2).
    fs::create_dir_all(conc.join(".slots")).expect("create .slots");
    let out = cimple(&conc, &["run", "-c", "ci.cimple", "--everything"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "unlimited concurrency run failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let peak_unlimited: usize = fs::read_to_string(conc.join(".slots/counts.log"))
        .expect("counts log")
        .lines()
        .filter_map(|l| l.trim().parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    assert!(
        peak_unlimited >= 2,
        "independent steps must actually run in parallel, peak={peak_unlimited}"
    );

    // With `--jobs 2`, peak active concurrency must NEVER exceed 2.
    let _ = fs::remove_dir_all(conc.join(".slots"));
    fs::create_dir_all(conc.join(".slots")).expect("recreate .slots");
    let out = cimple(
        &conc,
        &["run", "-c", "ci.cimple", "--everything", "--jobs", "2"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "`--jobs 2` concurrency run failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let peak_capped: usize = fs::read_to_string(conc.join(".slots/counts.log"))
        .expect("counts log")
        .lines()
        .filter_map(|l| l.trim().parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    assert!(
        (1..=2).contains(&peak_capped),
        "`--jobs 2` exceeded cap: peak={peak_capped}"
    );
}

// ---------------------------------------------------------------------------
// 4. Distributed multi-runner CI (`plan` -> `--only`) & `--only` guard bypass
// ---------------------------------------------------------------------------

#[test]
fn distributed_multi_runner_plan_partitioning_and_only_guard_bypass() {
    let r = repo("distributed-runners");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
groups:
  fast = [build, unit-a, unit-b]

step build [./src/**]:
  meta = { pool = \"standard\" }
  $ echo built > .built-marker

step unit [./src/**] <(build)>:
  meta = { pool = \"standard\" }
  matrix:
    axes:
      part = [a, b]
  $ test -f .built-marker && echo unit-{{part}}

step heavy [./src/**] <(build)>:
  meta = { pool = \"large\" }
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ touch .heavy-guard-ran && grep -q heavy deps.lock
  $ test -f .built-marker && echo heavy-ok

step light [./light/**]:
  meta = { pool = \"standard\" }
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ grep -q light deps.lock
  $ echo light-ok

finally cleanup:
  $ echo cleanup-ok
",
            ),
            ("src/a.txt", "v1\n"),
            ("light/l.txt", "v1\n"),
            ("deps.lock", "base\n"),
        ],
    );
    commit(&r);

    // 1. Source change: plan and partition by `meta.pool` across separate runners.
    write(&r, &[("src/a.txt", "v2\n")]);
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    let std_steps: Vec<String> = plan
        .order
        .iter()
        .filter(|s| plan.steps[*s].meta.get("pool").map(String::as_str) == Some("standard"))
        .cloned()
        .collect();
    let large_steps: Vec<String> = plan
        .order
        .iter()
        .filter(|s| plan.steps[*s].meta.get("pool").map(String::as_str) == Some("large"))
        .cloned()
        .collect();
    assert_eq!(std_steps, ["build", "unit-a", "unit-b"]);
    assert_eq!(large_steps, ["heavy"]);

    // Worker 1 executes `@fast` (`standard` pool): runs build -> unit-a & unit-b.
    let (code, _, _, rep1) = run_report(
        &r,
        &["-c", "ci.cimple", "--base", "main", "--only", "@fast"],
    );
    assert_eq!(code, 0);
    assert_eq!(rep1.steps["build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep1.steps["unit-a"].status, cimple::StepStatus::Passed);
    assert_eq!(rep1.steps["unit-b"].status, cimple::StepStatus::Passed);
    assert_eq!(rep1.steps["heavy"].status, cimple::StepStatus::NotNeeded);

    // Worker 2 executes `--only heavy` (`large` pool): does NOT re-pull `build`!
    let (code, _, _, rep2) = run_report(
        &r,
        &["-c", "ci.cimple", "--base", "main", "--only", "heavy"],
    );
    assert_eq!(code, 0);
    assert_eq!(rep2.steps["heavy"].status, cimple::StepStatus::Passed);
    assert_eq!(rep2.steps["build"].status, cimple::StepStatus::NotNeeded);

    // 2. `--only` conditional-guard bypass: only `deps.lock` changes; with `--only light`,
    //    `heavy`'s conditional guard cannot affect `light` and MUST NOT even execute!
    git(&r, &["checkout", "--", "src/a.txt"]);
    let _ = fs::remove_file(r.join(".heavy-guard-ran"));
    write(&r, &[("deps.lock", "base\nlight\n")]);
    let (code, _, _, rep3) = run_report(
        &r,
        &["-c", "ci.cimple", "--base", "main", "--only", "light"],
    );
    assert_eq!(code, 0);
    assert_eq!(rep3.steps["light"].status, cimple::StepStatus::Passed);
    assert!(
        !r.join(".heavy-guard-ran").exists(),
        "`heavy` guard must be bypassed when `--only light` cannot reach it"
    );

    // 3. `--only cleanup` (implicit `finally`): when main static bound is empty and `deps.lock`
    //    changes, main conditional guards STILL run to determine whether any main step unlocks
    //    `cleanup`!
    let (code, _, _, rep4) = run_report(
        &r,
        &["-c", "ci.cimple", "--base", "main", "--only", "cleanup"],
    );
    assert_eq!(code, 0);
    assert_eq!(rep4.steps["cleanup"].status, cimple::StepStatus::Passed);
}

// ---------------------------------------------------------------------------
// 5. Phase 0 conditional guards: env context, Traces D/E/F, failures, fail-fast
// ---------------------------------------------------------------------------

#[test]
fn conditional_guards_traces_d_e_f_env_context_and_phase0_failures() {
    // Part A: `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, multi-file `CIMPLE_MATCHED_FILES`,
    //         and Trace E (expensive upstream `build` skipped when downstream guard skips).
    let r = repo("cond-guards-env-and-e");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step build [./src/**]:
  $ touch .build-ran && echo built

step test [./tests/**] <(build)>:
  guard [./a.lock, ./b.lock]:
    skip_on = [exit 1]
    $:
      printf '%s\\n' \"$CIMPLE_BASE\" > .seen-base
      printf '%s\\n' \"$CIMPLE_MERGE_BASE\" > .seen-mb
      printf '%s\\n' \"$CIMPLE_MATCHED_FILES\" > .seen-files
      git diff \"$CIMPLE_MERGE_BASE\" -- a.lock b.lock | grep -q trigger
  $ echo tested
",
            ),
            ("src/a.txt", "v1\n"),
            ("tests/t.txt", "v1\n"),
            ("a.lock", "v1\n"),
            ("b.lock", "v1\n"),
        ],
    );
    let expected_mb = commit(&r);

    // Edit both locks with irrelevant text -> Trace E: `test` guard skips, `build` NEVER runs!
    write(&r, &[("a.lock", "v2\n"), ("b.lock", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["test"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["build"].status, cimple::StepStatus::NotNeeded);
    assert!(
        !r.join(".build-ran").exists(),
        "Trace E: build must not run"
    );
    assert_eq!(
        fs::read_to_string(r.join(".seen-base")).unwrap().trim(),
        "main"
    );
    assert_eq!(
        fs::read_to_string(r.join(".seen-mb")).unwrap().trim(),
        expected_mb
    );
    assert_eq!(
        fs::read_to_string(r.join(".seen-files")).unwrap().trim(),
        "a.lock\nb.lock"
    );

    // Part B: Trace D (all 4 combinations of chained conditional guards on `build` and `test`).
    let rd = repo("cond-trace-d");
    write(
        &rd,
        &[
            (
                "ci.cimple",
                "\
step build [./src/**]:
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ grep -q build deps.lock
  $ echo built

step test [./tests/**] <(build)>:
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ grep -q test deps.lock
  $ echo tested
",
            ),
            ("deps.lock", "none\n"),
        ],
    );
    commit(&rd);

    for (lock_body, exp_build, exp_test) in [
        (
            "neither\n",
            cimple::StepStatus::Skipped,
            cimple::StepStatus::Skipped,
        ),
        (
            "build\n",
            cimple::StepStatus::Passed,
            cimple::StepStatus::Passed,
        ),
        (
            "test\n",
            cimple::StepStatus::Passed,
            cimple::StepStatus::Passed,
        ),
        (
            "build test\n",
            cimple::StepStatus::Passed,
            cimple::StepStatus::Passed,
        ),
    ] {
        write(&rd, &[("deps.lock", lock_body)]);
        let (code, _, _, rep) = run_report(&rd, &["-c", "ci.cimple", "--base", "main"]);
        assert_eq!(code, 0, "Trace D case {lock_body:?}");
        assert_eq!(rep.steps["build"].status, exp_build, "case {lock_body:?}");
        assert_eq!(rep.steps["test"].status, exp_test, "case {lock_body:?}");
    }

    // Part C: Trace F (pulled step with conditional guard + sibling dependent).
    let rf = repo("cond-trace-f");
    write(
        &rf,
        &[
            (
                "ci.cimple",
                "\
step api-build [./api/**]:
  $ echo api-built

step web-build [./web/**]:
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ grep -q web deps.lock
  $ echo web-built

step web-tests <(web-build)>:
  $ echo web-tested

step end-to-end [./e2e/**] <(api-build, web-build)>:
  $ echo e2e-ok
",
            ),
            ("api/a.txt", "v1\n"),
            ("web/w.txt", "v1\n"),
            ("deps.lock", "base\n"),
        ],
    );
    commit(&rf);

    // `api` + `deps.lock` (no `web`): `web-build` guard skips, `web-build` STILL runs (pulled),
    // `web-tests` stays `not-needed`.
    write(&rf, &[("api/a.txt", "v2\n"), ("deps.lock", "other\n")]);
    let (code, _, _, rep) = run_report(&rf, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["web-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["web-tests"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["end-to-end"].status, cimple::StepStatus::Passed);

    // `api` + `deps.lock` (contains `web`): `web-build` guard triggers -> `web-tests` runs too!
    write(&rf, &[("deps.lock", "web\n")]);
    let (code, _, _, rep) = run_report(&rf, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["web-build"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["web-tests"].status, cimple::StepStatus::Passed);

    // Part D: Phase 0 guard failure + `--fail-fast` + `finally on always` & `on failure`
    //         + `allow_failure` on guarded step.
    let rp = repo("cond-phase0-fail");
    write(
        &rp,
        &[
            (
                "ci.cimple",
                "\
step bad-guard [./a/**]:
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ exit 2
  $ echo should-never-run

step downstream <(bad-guard)>:
  $ echo downstream-never-runs

step unrelated [./u/**]:
  $ echo unrelated-ran

step allowed-guard [./b/**]:
  allow_failure = true
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ exit 2
  $ echo allowed-never-runs

finally cleanup:
  $ echo cleanup-ran

finally dump on failure (cleanup):
  $ echo dump-ran
",
            ),
            ("deps.lock", "v1\n"),
            ("u/u.txt", "v1\n"),
        ],
    );
    commit(&rp);
    write(&rp, &[("deps.lock", "v2\n"), ("u/u.txt", "v2\n")]);

    // Check `--phase guard` vs `--phase main` offline.
    let gm = cimple(
        &rp,
        &[
            "machine",
            "-c",
            "ci.cimple",
            "--base",
            "main",
            "--phase",
            "guard",
        ],
    );
    assert_eq!(gm.status.code(), Some(0));
    let gm_text = String::from_utf8_lossy(&gm.stdout);
    assert!(gm_text.contains("bad-guard ->"), "{gm_text}");
    assert!(gm_text.contains("allowed-guard ->"), "{gm_text}");
    assert!(!gm_text.contains("unrelated"), "{gm_text}");

    // Without `--fail-fast`: `bad-guard` fails -> `downstream` blocked, `unrelated` passes,
    // `allowed-guard` is `allowed-failure`, both `finally` steps pass.
    let (code, _, _, rep) = run_report(&rp, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["bad-guard"].status, cimple::StepStatus::Failed);
    assert_eq!(rep.steps["downstream"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["unrelated"].status, cimple::StepStatus::Passed);
    assert_eq!(
        rep.steps["allowed-guard"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(rep.steps["cleanup"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["dump"].status, cimple::StepStatus::Passed);

    // With `--fail-fast`: Phase 0 failure cancels `unrelated` too, while `finally` still runs!
    let (code, _, _, rep) = run_report(&rp, &["-c", "ci.cimple", "--base", "main", "--fail-fast"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["bad-guard"].status, cimple::StepStatus::Failed);
    assert_eq!(rep.steps["unrelated"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["cleanup"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["dump"].status, cimple::StepStatus::Passed);
}

// ---------------------------------------------------------------------------
// 6. Unconditional inline guards: multi-hop mixed hard/soft skip vs fail
//    + foreach & retries interaction
// ---------------------------------------------------------------------------

#[test]
fn unconditional_guards_mixed_hard_soft_multihop_and_controls() {
    let r = repo("uncond-mixed-multihop");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step gate [./**]:
  guard:
    skip_on = [exit 1]
    $ exit $(cat gate.code)
  $ echo gate-ran

step mid-pull [./**] <(gate)>:
  $ echo mid-pull-ran

step leaf-hard [./**] <(mid-pull)>:
  $ echo leaf-hard-ran

step leaf-soft [./**] (mid-pull):
  $ echo leaf-soft-ran

step direct-follow [./**] <(gate):
  $ echo direct-follow-ran

step direct-after [./**] (gate):
  $ echo direct-after-ran

step direct-pull [./**] (gate)>:
  $ echo direct-pull-ran

step guarded-foreach [./**]:
  guard:
    skip_on = [exit 1]
    $ exit $(cat gate.code)
  foreach:
    format = json-list
    $ touch .foreach-discover-ran && printf '[\"one\"]'
  $ echo item-{{item}}
",
            ),
            ("gate.code", "1\n"),
        ],
    );
    commit(&r);

    // 1. Gate skips (exit 1): pulling chain (`mid-pull`, `leaf-hard`, `direct-pull`) skips,
    //    while EVERY non-pulling waiter (`leaf-soft`, `direct-follow`, `direct-after`) PASSES!
    //    And `guarded-foreach` skips BEFORE running `foreach` discovery!
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["gate"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["mid-pull"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-hard"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["direct-pull"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-soft"].status, cimple::StepStatus::Passed);
    assert_eq!(
        rep.steps["direct-follow"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(rep.steps["direct-after"].status, cimple::StepStatus::Passed);
    assert_eq!(
        rep.steps["guarded-foreach"].status,
        cimple::StepStatus::Skipped
    );
    assert!(
        !r.join(".foreach-discover-ran").exists(),
        "skipped guard must prevent foreach discovery from running"
    );

    // 2. Gate fails (exit 2): EVERY downstream waiter (hard AND soft!) is blocked!
    write(&r, &[("gate.code", "2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["gate"].status, cimple::StepStatus::Failed);
    for dep in [
        "mid-pull",
        "leaf-hard",
        "leaf-soft",
        "direct-follow",
        "direct-after",
        "direct-pull",
    ] {
        assert_eq!(
            rep.steps[dep].status,
            cimple::StepStatus::Blocked,
            "{dep} must be blocked on gate failure"
        );
    }

    // 3. Gate passes (exit 0): ALL steps pass and `foreach` discovery executes!
    write(&r, &[("gate.code", "0\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("item-one"), "{stdout}");
    assert!(r.join(".foreach-discover-ran").exists());
    for res in rep.steps.values() {
        assert_eq!(res.status, cimple::StepStatus::Passed);
    }
}

// ---------------------------------------------------------------------------
// 7. Dynamic `foreach`: matrix x foreach, empty [], per-item retries,
//    --fail-fast cancellation, --jobs cap, discovery timeout & schema errors
// ---------------------------------------------------------------------------

#[test]
fn dynamic_foreach_matrix_cartesian_shards_controls_and_errors() {
    let r = repo("foreach-stress");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step matrix-shards [./**]:
  matrix:
    axes:
      env = [alpha, beta]
  retries = 1
  foreach:
    format = json-records
    fields = { name = text, weight = number }
    $ cat shards-{{env}}.json
  $:
    marker=\".flaky-{{env}}-{{name}}\"
    if [ \"{{name}}\" = \"flaky\" ] && [ ! -f \"$marker\" ]; then
      touch \"$marker\"
      exit 1
    fi
    echo \"done:{{env}}:{{name}}:{{weight}}\"

step empty-fanout [./**]:
  foreach:
    format = json-list
    item = unit
    $ printf '[]'
  $ echo \"should-not-run:{{unit}}\"
",
            ),
            (
                "shards-alpha.json",
                "[{\"name\":\"fast\",\"weight\":1},{\"name\":\"flaky\",\"weight\":2}]\n",
            ),
            ("shards-beta.json", "[{\"name\":\"ok\",\"weight\":3}]\n"),
        ],
    );
    commit(&r);

    // 1. Matrix x foreach + per-item retry recovery + empty `[]` fan-out.
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("done:alpha:fast:1"), "{stdout}");
    assert!(stdout.contains("done:alpha:flaky:2"), "{stdout}");
    assert!(stdout.contains("done:beta:ok:3"), "{stdout}");
    assert!(!stdout.contains("should-not-run"), "{stdout}");
    assert_eq!(
        rep.steps["matrix-shards-alpha"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        rep.steps["matrix-shards-beta"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(rep.steps["empty-fanout"].status, cimple::StepStatus::Passed);

    // 2. `--fail-fast` inside `foreach` cancels slow sibling shard quickly.
    write(
        &r,
        &[(
            "ff.cimple",
            "\
step shards [./**]:
  foreach:
    format = json-list
    item = shard
    $ printf '[\"boom\",\"slow\"]'
  $:
    if [ \"{{shard}}\" = \"boom\" ]; then
      exit 1
    fi
    sleep 15
",
        )],
    );
    let started = Instant::now();
    let (code, _, _, rep) = run_report(&r, &["-c", "ff.cimple", "--everything", "--fail-fast"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["shards"].status, cimple::StepStatus::Failed);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "fail-fast must cancel slow foreach shard quickly (took {:?})",
        started.elapsed()
    );

    // 3. Discovery timeout fails cleanly with timeout diagnostic.
    write(
        &r,
        &[(
            "disc-timeout.cimple",
            "\
step slow-disc [./**]:
  foreach:
    format = json-list
    timeout = 200ms
    $ sleep 5
  $ echo {{item}}
",
        )],
    );
    let (code, _, _, rep) = run_report(&r, &["-c", "disc-timeout.cimple", "--everything"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["slow-disc"].status, cimple::StepStatus::Failed);
    assert!(rep.steps["slow-disc"].timed_out);

    // 4. Schema mismatch diagnostic on malformed / mistyped JSON.
    write(
        &r,
        &[(
            "bad-json.cimple",
            "\
step bad [./**]:
  foreach:
    format = json-records
    fields = { name = text, count = number }
    $ printf '[{\"name\":\"a\",\"count\":\"not-a-number\"}]'
  $ echo {{name}}:{{count}}
",
        )],
    );
    let (code, stdout, _, rep) = run_report(&r, &["-c", "bad-json.cimple", "--everything"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["bad"].status, cimple::StepStatus::Failed);
    assert!(stdout.contains("expected integer"), "{stdout}");
}

// ---------------------------------------------------------------------------
// 8. Diamond template inheritance, explicit matrix passthrough, overrides,
//    `{{{{` escaping, and 4-layer `.cimple`/`.toml`/`.json`/CLI merging
// ---------------------------------------------------------------------------

#[test]
fn templates_diamond_inheritance_matrices_and_multiformat_layering() {
    let r = repo("templates-and-layering");
    write(
        &r,
        &[
            (
                "base.cimple",
                "\
defaults:
  dir = ./sub
  timeout = 5m
  retries = 3
  env = { BASE = \"1\", OVER = \"default\" }
  meta = { tier = \"base\" }

template root params svc with { tag = \"v1\" } [./services/{{svc}}/**]:
  env = { SVC = \"{{svc}}\", TAG = \"{{tag}}\", OVER = \"root\" }
  meta = { owner = \"core\" }
  $ echo \"root:{{svc}}:{{tag}}:{{{{lit}}:$OVER\"

template left use root with { tag = \"left\" }:
  allow_failure = true
  env = { LEFT = \"yes\" }

template right use root with { tag = \"right\" }:
  env = { RIGHT = \"yes\" }

template combined use left, right:
  meta = { diamond = \"ok\" }

step svc use combined with { svc = \"{{svc}}\" }:
  dir = ./
  retries = 0
  allow_failure = false
  matrix:
    axes:
      svc = [api, web]

step exec-override use root with { svc = \"api\" }:
  dir = ./
  $ [\"printf\", \"%s\\n\", \"exec-wins:$SVC\"]
",
            ),
            (
                "override.cimple",
                "\
step svc:
  meta = { layer = \"cimple\" }
",
            ),
            ("env.toml", "[step.svc.env]\nOVER = \"toml\"\n"),
            (
                "meta.json",
                "{\"step\":{\"svc\":{\"meta\":{\"from_json\":\"yes\"}}}}\n",
            ),
            ("sub/marker.txt", "ok\n"),
            ("services/api/a.txt", "v1\n"),
            ("services/web/w.txt", "v1\n"),
        ],
    );
    commit(&r);

    // 4-format merge + CLI override + `--unset defaults.timeout`.
    let shown = cimple(
        &r,
        &[
            "show",
            "-c",
            "base.cimple",
            "-c",
            "override.cimple",
            "-c",
            "env.toml",
            "-c",
            "meta.json",
            "--unset",
            "defaults.timeout",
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
    let api = &resolved.steps["svc-api"];
    assert_eq!(api.dir.as_deref(), Some("."));
    assert_eq!(api.retries, 0);
    assert!(!api.allow_failure);
    assert_eq!(
        api.timeout, None,
        "`--unset defaults.timeout` must clear timeout"
    );
    assert_eq!(api.env["OVER"], "toml");
    assert_eq!(api.env["LEFT"], "yes");
    assert_eq!(api.env["RIGHT"], "yes");
    assert_eq!(api.meta["tier"], "base");
    assert_eq!(api.meta["owner"], "core");
    assert_eq!(api.meta["diamond"], "ok");
    assert_eq!(api.meta["layer"], "cimple");
    assert_eq!(api.meta["from_json"], "yes");

    // Run and verify output (`right` wins over `left` for `tag`, `{{{{lit}}}}` becomes `{{lit}}`,
    // `exec-override` replaces template `run` with no-shell `exec` preserving literal `$SVC`).
    let (code, stdout, _, rep) = run_report(
        &r,
        &[
            "-c",
            "base.cimple",
            "-c",
            "override.cimple",
            "-c",
            "env.toml",
            "-c",
            "meta.json",
            "--everything",
        ],
    );
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.contains("root:api:right:{{lit}}:toml"), "{stdout}");
    assert!(stdout.contains("root:web:right:{{lit}}:toml"), "{stdout}");
    assert!(stdout.contains("exec-wins:$SVC"), "{stdout}");
    assert!(rep.passed);
}

// ---------------------------------------------------------------------------
// 9. Execution hygiene: `$`, `$:`, `$ [...]`, `run = [...]`, process-group
//    timeout cleanup (zero orphans), retries/attempts, logs, stream, finally DAG
// ---------------------------------------------------------------------------

#[test]
fn execution_hygiene_commands_timeouts_process_groups_logs_and_finally() {
    let r = repo("hygiene");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step shell-state [./**]:
  $ X=hello
  $ cd sub
  $ test -f in-sub.txt && echo \"$X-from-sub\"

step bang-stops [./**]:
  $ ! true
  $ echo must-not-reach

step multiline-script [./**]:
  $:
    false
    cat <<'EOF'
    \tindented-heredoc
    EOF

step exec-literal [./**]:
  $ [\"printf\", \"%s\\n\", \"$RAW with spaces\"]

step invisible-ws [./**]:
  run = [\"printf '%s|' 'keep' \"]

step flaky [./**]:
  retries = 2
  $:
    n=$(cat .tries 2>/dev/null || echo 0)
    n=$((n + 1))
    echo \"$n\" > .tries
    test \"$n\" -ge 2

step timeout-tree [./**]:
  timeout = 250ms
  $:
    sleep 30 &
    echo $! > .grandchild.pid
    wait

finally clean-a:
  $ echo clean-a-fails && exit 1

finally clean-b <(clean-a)>:
  $ echo clean-b-must-be-blocked
",
            ),
            ("sub/in-sub.txt", "ok\n"),
        ],
    );
    commit(&r);

    let (code, stdout, _, rep) = run_report(
        &r,
        &[
            "-c",
            "ci.cimple",
            "--everything",
            "--stream",
            "--logs",
            "run-logs",
        ],
    );
    assert_eq!(code, 1);

    // Stateful `$` passes; `! true` stops immediately; `$:` continues past `false` and keeps tab;
    // `$ [...]` keeps literal `$RAW`; `run = [...]` keeps trailing space; `flaky` succeeds on attempt 2.
    assert_eq!(rep.steps["shell-state"].status, cimple::StepStatus::Passed);
    assert!(stdout.contains("[shell-state] hello-from-sub"), "{stdout}");
    assert_eq!(rep.steps["bang-stops"].status, cimple::StepStatus::Failed);
    assert!(!stdout.contains("must-not-reach"), "{stdout}");
    assert_eq!(
        rep.steps["multiline-script"].status,
        cimple::StepStatus::Passed
    );
    assert!(
        stdout.contains("[multiline-script] \tindented-heredoc"),
        "{stdout}"
    );
    assert_eq!(rep.steps["exec-literal"].status, cimple::StepStatus::Passed);
    assert!(
        stdout.contains("[exec-literal] $RAW with spaces"),
        "{stdout}"
    );
    assert_eq!(rep.steps["invisible-ws"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["flaky"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["flaky"].attempts, 2);

    // Timeout killed BOTH the shell AND its background grandchild `sleep 30`!
    assert_eq!(rep.steps["timeout-tree"].status, cimple::StepStatus::Failed);
    assert!(rep.steps["timeout-tree"].timed_out);
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let pid: i32 = fs::read_to_string(r.join(".grandchild.pid"))
            .expect("grandchild pid recorded")
            .trim()
            .parse()
            .expect("valid pid");
        let deadline = Instant::now() + Duration::from_secs(2);
        while unsafe { kill(pid, 0) } == 0 {
            assert!(
                Instant::now() < deadline,
                "grandchild process {pid} survived step timeout!"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // `--logs` wrote per-step logs directory.
    assert!(r.join("run-logs").is_dir());

    // `finally` DAG: `clean-a` fails -> `clean-b` is blocked!
    assert_eq!(rep.steps["clean-a"].status, cimple::StepStatus::Failed);
    assert_eq!(rep.steps["clean-b"].status, cimple::StepStatus::Blocked);
}

// ---------------------------------------------------------------------------
// 10. Schema conformance & adversarial `.cimple` formatting round-trip
// ---------------------------------------------------------------------------

#[test]
fn schema_conformance_and_adversarial_dsl_roundtrip() {
    let r = repo("schema-and-dsl");
    let adversarial_dsl = "\
# Leading file comment

files:  # files header
    # comment inside files
    wide = [
        ./alpha/**,
        ./\"path with spaces/and:colon/**\",
        not ./alpha/ignored/**,
        # trailing in wide
    ]  # after wide

defaults:
    timeout = 1h30m
    meta:
        # keep block form because of this comment
        \"k.1\" = \"unicode-日本語-🚀\"
        plain = \"val\"

step   long-step   [wide, ./beta/one/**, ./beta/two/**, ./beta/three/**, ./beta/four/**, ./beta/five/**]   <(dep)>:  # hdr
    env = { A = \"1\", \"B.C\" = \"2\" }
    matrix:
        rows:
            r1:
                x = \"1\"
                y = \"with \\\"quotes\\\" and \\\\slash\"
    $:  # multi-line script with blank line and tabs
        echo \"{{x}}-{{y}}\"

        printf '\\tstill-here\\n'

step dep [./dep/**]:
    $ [\"echo\", \"dep-ok\"]
# EOF comment
";
    write(&r, &[("ci.cimple", adversarial_dsl), ("dep/a.txt", "v1\n")]);
    commit(&r);

    // 1. Formatting is idempotent, preserves Description, and `cimple check --json` validates it.
    let fmt1 = cimple::format_dsl(adversarial_dsl, &cimple::FormatOptions::default())
        .expect("adversarial DSL formats");
    let fmt2 = cimple::format_dsl(&fmt1, &cimple::FormatOptions::default()).expect("reformats");
    assert_eq!(fmt1, fmt2, "formatter must be idempotent");
    assert_eq!(
        cimple::parse_dsl(adversarial_dsl).unwrap(),
        cimple::parse_dsl(&fmt1).unwrap(),
        "formatting must preserve Description identically"
    );

    let chk = cimple(&r, &["check", "--json", "-c", "ci.cimple"]);
    assert_eq!(chk.status.code(), Some(0));
    let check_rep: cimple::CheckReport =
        serde_json::from_slice(&chk.stdout).expect("valid check report");
    assert!(check_rep.valid);
    assert_eq!(check_rep.schema_version, cimple::SCHEMA_VERSION);

    // 2. Verify live `plan`, `show`, and `results` outputs contain every `required` property
    //    declared by `cimple schema --target plan|show|report`.
    let plan_schema: serde_json::Value =
        serde_json::from_slice(&cimple(&r, &["schema", "--target", "plan"]).stdout)
            .expect("plan schema");
    let show_schema: serde_json::Value =
        serde_json::from_slice(&cimple(&r, &["schema", "--target", "show"]).stdout)
            .expect("show schema");
    let report_schema: serde_json::Value =
        serde_json::from_slice(&cimple(&r, &["schema", "--target", "report"]).stdout)
            .expect("report schema");

    let plan_val: serde_json::Value =
        serde_json::from_slice(&cimple(&r, &["plan", "-c", "ci.cimple", "--everything"]).stdout)
            .expect("plan JSON");
    let show_val: serde_json::Value =
        serde_json::from_slice(&cimple(&r, &["show", "-c", "ci.cimple"]).stdout)
            .expect("show JSON");
    let (_, _, _, report) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    let report_val: serde_json::Value = serde_json::to_value(&report).expect("report JSON value");

    for (label, schema, doc) in [
        ("plan", &plan_schema, &plan_val),
        ("show", &show_schema, &show_val),
        ("report", &report_schema, &report_val),
    ] {
        let required: BTreeSet<&str> = schema["required"]
            .as_array()
            .expect("schema has required")
            .iter()
            .map(|v| v.as_str().expect("string"))
            .collect();
        let props: BTreeSet<&str> = schema["properties"]
            .as_object()
            .expect("schema has properties")
            .keys()
            .map(String::as_str)
            .collect();
        let obj = doc.as_object().expect("JSON object");
        for req in &required {
            assert!(obj.contains_key(*req), "{label} missing required `{req}`");
        }
        for key in obj.keys() {
            assert!(
                props.contains(key.as_str()),
                "{label} emitted undeclared key `{key}`"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 11. Complex `finally` interactions (conditional guard, unconditional guard
//     with mixed hard/soft dependents, `foreach`, all-allowed main phase)
//     and retry-after-timeout recovery / exhaustion
// ---------------------------------------------------------------------------

#[test]
fn finally_with_guards_foreach_matrix_and_retry_timeout_interactions() {
    let r = repo("finally-and-retry-timeout");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step allowed-only [./src/**]:
  allow_failure = true
  $ exit 1

step flaky-timeout [./timeout/**]:
  timeout = 200ms
  retries = 1
  $:
    if [ ! -f .timed-once ]; then
      touch .timed-once
      sleep 5
    fi
    echo recovered-after-timeout

step always-timeout [./hard-timeout/**]:
  timeout = 150ms
  retries = 1
  $ sleep 5

finally fin-cond:
  guard [./fin.lock]:
    skip_on = [exit 1]
    $ grep -q trigger fin.lock
  $ echo fin-cond-ran

finally fin-gate [./**]:
  guard:
    skip_on = [exit 1]
    $ exit 1
  $ echo fin-gate-ran

finally fin-hard [./**] <(fin-gate)>:
  $ echo fin-hard-ran

finally fin-soft [./**] (fin-gate):
  $ echo fin-soft-ran

finally fin-foreach [./**]:
  foreach:
    format = json-list
    item = target
    $ printf '[\"x\",\"y\"]'
  $ echo fin-each-{{target}}

finally fin-on-fail on failure [./**]:
  $ echo fin-on-fail-ran
",
            ),
            ("src/a.txt", "v1\n"),
            ("timeout/t.txt", "v1\n"),
            ("hard-timeout/h.txt", "v1\n"),
            ("fin.lock", "base\n"),
        ],
    );
    commit(&r);

    // 1. All-allowed main failure + `fin.lock` triggering `fin-cond` + unconditional
    //    `fin-gate` skipping `fin-hard` while letting `fin-soft` pass + `fin-foreach`
    //    + `fin-on-fail` NOT running!
    write(&r, &[("src/a.txt", "v2\n"), ("fin.lock", "trigger\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0, "stdout:\n{stdout}");
    assert_eq!(
        rep.steps["allowed-only"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(rep.steps["fin-cond"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["fin-gate"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["fin-hard"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["fin-soft"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["fin-foreach"].status, cimple::StepStatus::Passed);
    assert!(stdout.contains("fin-each-x"), "{stdout}");
    assert!(stdout.contains("fin-each-y"), "{stdout}");
    assert_eq!(
        rep.steps["fin-on-fail"].status,
        cimple::StepStatus::NotNeeded
    );

    // 2. Retry recovering after an initial timeout: attempt 1 times out, attempt 2 passes!
    git(&r, &["checkout", "--", "src/a.txt", "fin.lock"]);
    write(&r, &[("timeout/t.txt", "v2\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0, "stdout:\n{stdout}");
    assert_eq!(
        rep.steps["flaky-timeout"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(rep.steps["flaky-timeout"].attempts, 2);
    assert!(!rep.steps["flaky-timeout"].timed_out);
    assert!(stdout.contains("recovered-after-timeout"), "{stdout}");

    // 3. Exhausting retries on timeout: attempts = 2, timed_out = true, `fin-on-fail` runs!
    git(&r, &["checkout", "--", "timeout/t.txt"]);
    write(&r, &[("hard-timeout/h.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 1);
    assert_eq!(
        rep.steps["always-timeout"].status,
        cimple::StepStatus::Failed
    );
    assert_eq!(rep.steps["always-timeout"].attempts, 2);
    assert!(rep.steps["always-timeout"].timed_out);
    assert_eq!(rep.steps["fin-on-fail"].status, cimple::StepStatus::Passed);
}

// ---------------------------------------------------------------------------
// 12. Keyword-named steps, special characters in matrix values, and running
//     `cimple` from a nested subdirectory with relative `-c` and `--results`
// ---------------------------------------------------------------------------

#[test]
fn keyword_step_names_special_matrix_chars_and_subdir_invocation() {
    let r = repo("keywords-and-subdir");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
files:
  not = [./a/**]

step step [not]:
  $ echo step-ok

step files [./b/**] <(step)>:
  $ echo files-ok

step guard [./c/**] (files):
  $ echo guard-ok

step foreach [./d/**]:
  $ echo foreach-ok

step matrix [./e/**]:
  $ echo matrix-ok

step defaults [./f/**]:
  $ echo defaults-ok

step jobs [./g/**]:
  $ echo jobs-ok

step run [./h/**]:
  $ echo run-ok

step on [./i/**]:
  $ echo on-ok

step with [./j/**]:
  $ echo with-ok

step params [./k/**]:
  $ echo params-ok

step quoted-matrix [./m/**]:
  matrix:
    rows:
      tricky = { msg = \"it's a $LITERAL | test; ok\" }
  $ [\"printf\", \"%s\\n\", \"{{msg}}\"]
",
            ),
            ("nested/dir/marker.txt", "ok\n"),
            ("m/x.txt", "v1\n"),
        ],
    );
    commit(&r);

    // Run from a deeply nested subdirectory with relative `-c ../../ci.cimple` and `--results`.
    let nested = r.join("nested/dir");
    let out = cimple(
        &nested,
        &[
            "run",
            "-c",
            "../../ci.cimple",
            "--everything",
            "--results",
            "sub-report.json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("it's a $LITERAL | test; ok"), "{stdout}");
    let rep: cimple::Report = serde_json::from_str(
        &fs::read_to_string(nested.join("sub-report.json")).expect("report written in subdir"),
    )
    .expect("valid report");
    assert!(rep.passed);
    assert_eq!(rep.steps.len(), 12);
    for res in rep.steps.values() {
        assert_eq!(res.status, cimple::StepStatus::Passed);
    }
}

// ---------------------------------------------------------------------------
// 13. Triple/quadruple-feature combinations:
//     - `matrix` + conditional `guard [./...]` + `foreach` + `dir` + `env`
//     - coupled `matrix.rows` + unconditional `guard:` + `retries` + `allow_failure`
//       + mixed pulling/non-pulling dependents
//     - `finally` conditional guard skipping with 0 main steps
//     - layered `guard []:` turning a conditional guard into an unconditional guard
// ---------------------------------------------------------------------------

#[test]
fn quadruple_feature_interactions_matrix_guard_foreach_dir_env_and_layering() {
    let r = repo("quad-interactions");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step triple [./services/{{svc}}/**]:
  dir = ./services/{{svc}}
  env = { TAG = \"svc-{{svc}}\" }
  matrix:
    axes:
      svc = [api, web]
  guard [./deps.lock]:
    skip_on = [exit 1]
    $:
      test -f local.marker
      test \"$TAG\" = \"svc-{{svc}}\"
      test -n \"$CIMPLE_MERGE_BASE\"
      grep -q \"{{svc}}\" ../../deps.lock
  foreach:
    format = json-list
    item = shard
    $ test -f local.marker && test \"$TAG\" = \"svc-{{svc}}\" && cat shards.json
  $ echo \"triple:$TAG:{{shard}}\"

step coupled-guarded [./coupled/**]:
  allow_failure = true
  retries = 1
  timeout = 5s
  matrix:
    rows:
      skip-row = { mode = \"skip\", flag = \"s\" }
      fail-row = { mode = \"fail\", flag = \"f\" }
      retry-row = { mode = \"retry\", flag = \"r\" }
  guard:
    skip_on = [exit 1]
    $:
      if [ \"{{mode}}\" = \"skip\" ]; then exit 1; fi
      if [ \"{{mode}}\" = \"fail\" ]; then exit 2; fi
      exit 0
  $:
    if [ \"{{mode}}\" = \"retry\" ] && [ ! -f .retried ]; then
      touch .retried
      exit 1
    fi
    echo \"coupled:{{mode}}:{{flag}}\"

step hard-on-coupled [./coupled/**] <(coupled-guarded-skip-row)>:
  $ echo hard-must-skip

step soft-on-coupled [./coupled/**] (coupled-guarded-skip-row):
  $ echo soft-must-run

step after-allowed-fail [./coupled/**] <(coupled-guarded-fail-row)>:
  $ echo after-allowed-must-run

finally fin-cond:
  guard [./fin.lock]:
    skip_on = [exit 1]
    $ grep -q run-fin fin.lock
  $ echo fin-cond-ran

finally fin-implicit:
  $ echo fin-implicit-ran
",
            ),
            ("services/api/local.marker", "ok\n"),
            ("services/api/shards.json", "[\"a1\",\"a2\"]\n"),
            ("services/web/local.marker", "ok\n"),
            ("services/web/shards.json", "[\"w1\"]\n"),
            ("deps.lock", "base\n"),
            ("coupled/c.txt", "v1\n"),
            ("fin.lock", "base\n"),
        ],
    );
    commit(&r);

    // 1. `deps.lock` touches only `api`:
    //    - `triple-api` guard inherits `dir` (`services/api`), `env` (`TAG=svc-api`), and
    //      receives `CIMPLE_MERGE_BASE` -> passes -> `foreach` inherits `dir` & `env` -> fans out!
    //    - `triple-web` guard skips cleanly (`Skipped`), never runs `foreach`!
    //    - `fin-implicit` runs because `triple-api` ran.
    write(&r, &[("deps.lock", "base\napi\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0, "stdout:\n{stdout}");
    assert_eq!(rep.steps["triple-api"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["triple-web"].status, cimple::StepStatus::Skipped);
    assert!(stdout.contains("triple:svc-api:a1"), "{stdout}");
    assert!(stdout.contains("triple:svc-api:a2"), "{stdout}");
    assert!(!stdout.contains("triple:svc-web"), "{stdout}");
    assert_eq!(rep.steps["fin-implicit"].status, cimple::StepStatus::Passed);

    // 2. Coupled `matrix.rows` + unconditional `guard:` + `retries` + `allow_failure` +
    //    mixed pulling/non-pulling dependents:
    //    - `skip-row` skips -> `hard-on-coupled` cascade-skips, `soft-on-coupled` PASSES!
    //    - `fail-row` guard fails with exit 2 -> `AllowedFailure` (because `allow_failure = true`)
    //      -> `after-allowed-fail` is NOT blocked and PASSES!
    //    - `retry-row` guard passes -> main command fails attempt 1, succeeds attempt 2!
    git(&r, &["checkout", "--", "deps.lock"]);
    write(&r, &[("coupled/c.txt", "v2\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0, "stdout:\n{stdout}");
    assert_eq!(
        rep.steps["coupled-guarded-skip-row"].status,
        cimple::StepStatus::Skipped
    );
    assert_eq!(
        rep.steps["coupled-guarded-fail-row"].status,
        cimple::StepStatus::AllowedFailure
    );
    assert_eq!(
        rep.steps["coupled-guarded-retry-row"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(rep.steps["coupled-guarded-retry-row"].attempts, 2);
    assert_eq!(
        rep.steps["hard-on-coupled"].status,
        cimple::StepStatus::Skipped
    );
    assert_eq!(
        rep.steps["soft-on-coupled"].status,
        cimple::StepStatus::Passed
    );
    assert_eq!(
        rep.steps["after-allowed-fail"].status,
        cimple::StepStatus::Passed
    );
    assert!(stdout.contains("coupled:retry:r"), "{stdout}");

    // 3. Only `fin.lock` changes (without `run-fin`): 0 main steps run, `fin-cond` guard
    //    runs and skips (`Skipped`), while `fin-implicit` stays `NotNeeded`!
    git(&r, &["checkout", "--", "coupled/c.txt"]);
    write(&r, &[("fin.lock", "noop\n")]);
    let (code, stdout, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0, "stdout:\n{stdout}");
    assert_eq!(rep.steps["fin-cond"].status, cimple::StepStatus::Skipped);
    assert_eq!(
        rep.steps["fin-implicit"].status,
        cimple::StepStatus::NotNeeded
    );

    // 4. Layered `guard []:` clears inherited `guard.files`, turning a conditional guard
    //    into an unconditional guard!
    write(
        &r,
        &[(
            "uncond-override.cimple",
            "\
step triple [./services/{{svc}}/**]:
  guard []:
    skip_on = [exit 1]
    $ exit 1
",
        )],
    );
    let shown = cimple(
        &r,
        &["show", "-c", "ci.cimple", "-c", "uncond-override.cimple"],
    );
    assert_eq!(
        shown.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let resolved: cimple::Resolved =
        serde_json::from_slice(&shown.stdout).expect("valid resolved JSON");
    assert!(
        resolved.steps["triple-api"]
            .guard
            .as_ref()
            .unwrap()
            .files
            .is_empty(),
        "empty `guard []:` override must clear inherited `guard.files`"
    );
}

// ---------------------------------------------------------------------------
// 14. Multi-gate mixed hard/soft join (`mid` pulls two independent guarded
//     gates and feeds both a soft and a hard leaf) + explicit `[]` invalidated
//     by `<(a)>` and pulling `(b)>`
// ---------------------------------------------------------------------------

#[test]
fn multi_gate_join_mixed_edges_and_empty_files_with_needs_pulls() {
    let r = repo("multi-gate-join");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
step gate-a [./**]:
  guard:
    skip_on = [exit 1]
    $ exit $(cat gate-a.code)
  $ echo gate-a-ran

step gate-b [./**]:
  guard:
    skip_on = [exit 1]
    $ exit $(cat gate-b.code)
  $ echo gate-b-ran

step mid [./**] <(gate-a, gate-b)>:
  $ echo mid-ran

step leaf-hard [./**] <(mid)>:
  $ echo leaf-hard-ran

step leaf-soft [./**] (mid):
  $ echo leaf-soft-ran
",
            ),
            ("gate-a.code", "0\n"),
            ("gate-b.code", "1\n"),
        ],
    );
    commit(&r);

    // Case 1: gate-a passes, gate-b skips -> mid skips, leaf-hard skips, leaf-soft PASSES!
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["gate-a"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["gate-b"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["mid"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-hard"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-soft"].status, cimple::StepStatus::Passed);

    // Case 2: gate-a skips, gate-b passes -> mid skips, leaf-hard skips, leaf-soft PASSES!
    write(&r, &[("gate-a.code", "1\n"), ("gate-b.code", "0\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["gate-a"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["gate-b"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["mid"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-hard"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["leaf-soft"].status, cimple::StepStatus::Passed);

    // Case 3: gate-a skips, gate-b FAILS -> mid blocked, leaf-hard blocked, leaf-soft BLOCKED!
    write(&r, &[("gate-a.code", "1\n"), ("gate-b.code", "2\n")]);
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(code, 1);
    assert_eq!(rep.steps["gate-a"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["gate-b"].status, cimple::StepStatus::Failed);
    assert_eq!(rep.steps["mid"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["leaf-hard"].status, cimple::StepStatus::Blocked);
    assert_eq!(rep.steps["leaf-soft"].status, cimple::StepStatus::Blocked);

    // Case 4: explicit `[]` step invalidated by `<(a)` and pulling `(b)>`.
    let re = repo("empty-files-bridge");
    write(
        &re,
        &[
            (
                "ci.cimple",
                "\
step a [./a/**]:
  $ echo a-ok

step b [./b/**]:
  $ echo b-ok

step bridge [] <(a) (b)>:
  $ echo bridge-ok
",
            ),
            ("a/x.txt", "v1\n"),
            ("b/y.txt", "v1\n"),
            ("other.txt", "v1\n"),
        ],
    );
    commit(&re);

    // `other.txt` triggers nothing.
    write(&re, &[("other.txt", "v2\n")]);
    assert!(
        run_plan(&re, &["-c", "ci.cimple", "--base", "main"])
            .order
            .is_empty()
    );

    // `a/x.txt` triggers `a` -> invalidates `bridge` (`<(a)`) -> `bridge` pulls `b` (`(b)>`)!
    write(&re, &[("a/x.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&re, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["a"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["b"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["bridge"].status, cimple::StepStatus::Passed);

    // `b/y.txt` alone runs ONLY `b` (`(b)>` does NOT invalidate `bridge`!).
    git(&re, &["checkout", "--", "a/x.txt", "other.txt"]);
    write(&re, &[("b/y.txt", "v2\n")]);
    let (code, _, _, rep) = run_report(&re, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["b"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["a"].status, cimple::StepStatus::NotNeeded);
    assert_eq!(rep.steps["bridge"].status, cimple::StepStatus::NotNeeded);
}

// ============================================================================
// Scenario 15: Repository-root `ci.cimple` self-dogfooding validation
// ============================================================================

#[test]
fn repo_root_ci_cimple_is_valid_canonically_formatted_and_selective() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci_file = repo_root.join("ci.cimple");
    let raw = fs::read_to_string(&ci_file).expect("read repo-root ci.cimple");

    // 1. Offline check (`cimple check --json`), canonical formatting (`cimple fmt --check`),
    //    `cimple show`, `cimple plan --everything`, and `cimple machine --everything`.
    let out = cimple(&repo_root, &["check", "--json", "-c", "ci.cimple"]);
    assert!(
        out.status.success(),
        "ci.cimple check failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let check_json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("check JSON");
    assert_eq!(check_json["valid"], serde_json::Value::Bool(true));

    let out = cimple(&repo_root, &["fmt", "--check", "ci.cimple"]);
    assert!(
        out.status.success(),
        "ci.cimple is not canonically formatted: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let out = cimple(&repo_root, &["show", "-c", "ci.cimple"]);
    assert!(
        out.status.success(),
        "cimple show failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let resolved: cimple::Resolved =
        serde_json::from_slice(&out.stdout).expect("parse resolved JSON");
    let expected_steps: BTreeSet<&str> = [
        "cargo-deny",
        "clippy-default",
        "clippy-no-default",
        "docs-default",
        "docs-no-default",
        "examples",
        "fmt-cimple",
        "fmt-rust",
        "llms-full",
        "package",
        "test-doc-default",
        "test-doc-no-default",
        "test-musl",
        "test-release-default",
        "test-release-no-default",
        "test-repositories",
        "test-scenarios",
        "test-unit-default",
        "test-unit-no-default",
    ]
    .into_iter()
    .collect();
    let actual_steps: BTreeSet<&str> = resolved.steps.keys().map(String::as_str).collect();
    assert_eq!(actual_steps, expected_steps);

    let plan = run_plan(&repo_root, &["-c", "ci.cimple", "--everything"]);
    assert_eq!(plan.order.len(), expected_steps.len());
    assert_eq!(plan.waves.len(), 5);
    assert_eq!(
        plan.waves[0],
        vec!["cargo-deny", "fmt-cimple", "fmt-rust", "llms-full"]
    );
    assert_eq!(plan.waves[1], vec!["clippy-default", "clippy-no-default"]);
    assert_eq!(plan.waves[3], vec!["examples"]);
    assert_eq!(
        plan.waves[4],
        vec!["test-release-default", "test-release-no-default"]
    );

    let out = cimple(&repo_root, &["machine", "-c", "ci.cimple", "--everything"]);
    assert!(
        out.status.success(),
        "cimple machine failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let machine_text = String::from_utf8_lossy(&out.stdout);
    assert!(machine_text.contains("check = all("));

    // 2. Semantic selection invariants for representative repository changes.
    let desc = cimple::parse_dsl(&raw).expect("parse ci.cimple");
    let steps = cimple::Steps::from_description(desc).expect("validate ci.cimple");
    let needed_for = |changed: &[&str]| -> BTreeSet<String> {
        let owned: Vec<String> = changed.iter().map(|s| (*s).to_owned()).collect();
        steps
            .needed(&owned)
            .into_keys()
            .map(str::to_owned)
            .collect()
    };

    assert!(needed_for(&["GOVERNANCE.md"]).is_empty());
    assert_eq!(
        needed_for(&["docs/spec.md"]),
        ["llms-full"].into_iter().map(String::from).collect()
    );
    assert_eq!(
        needed_for(&["README.md"]),
        [
            "docs-default",
            "docs-no-default",
            "llms-full",
            "package",
            "test-doc-default",
            "test-doc-no-default",
            "test-musl",
            "test-repositories",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    );
    assert_eq!(
        needed_for(&["docs/guide.md"]),
        ["llms-full", "test-musl", "test-repositories"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    assert_eq!(
        needed_for(&["examples/platform/repository/ci.cimple"]),
        ["examples", "fmt-cimple", "test-musl", "test-repositories"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    assert_eq!(
        needed_for(&["crates/cimple/tests/ci_scenarios.rs"]),
        [
            "clippy-default",
            "clippy-no-default",
            "fmt-rust",
            "test-musl",
            "test-scenarios",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    );
    let mut crate_steps: BTreeSet<String> = expected_steps.into_iter().map(String::from).collect();
    for excluded in [
        "cargo-deny",
        "fmt-cimple",
        "llms-full",
        "test-release-default",
        "test-release-no-default",
    ] {
        crate_steps.remove(excluded);
    }
    assert_eq!(needed_for(&["crates/cimple/src/lib.rs"]), crate_steps);
}

// ============================================================================
// Scenario 16: Monorepo using template-inherited matrices, overrides, and guards
// ============================================================================

#[test]
fn template_matrix_monorepo_selective_guard_and_per_runner_sharding() {
    let r = repo("template-matrix-monorepo");
    write(
        &r,
        &[
            (
                "ci.cimple",
                "\
files:
  common = [./shared.cfg]

template pkg params name with { runner = \"linux\", mode = \"cpu\" } [common, ./pkgs/{{name}}/**]:
  meta = { runner = \"{{runner}}\", pkg = \"{{name}}\", mode = \"{{mode}}\" }
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ git diff -U0 \"$CIMPLE_MERGE_BASE\" -- deps.lock | grep -q '^[+-]{{name}}='
  $ echo \"{{name}}:{{runner}}:{{mode}}\"

template dual-pkg use pkg with { runner = \"{{runner}}\" }:
  matrix:
    axes:
      runner = { linux = \"u24\", macos = \"m15\" }

step core use dual-pkg with { name = \"core\" }

step net use dual-pkg with { name = \"net\" } <(core)

step sim use dual-pkg with { name = \"sim\", mode = \"{{mode}}\" } <(net):
  matrix:
    rows:
      linux = { runner = \"u24\", mode = \"cpu\" }
      macos = { runner = \"m15\", mode = \"cpu\" }
      gpu = { runner = \"t4\", mode = \"cuda\" }
",
            ),
            ("shared.cfg", "v1\n"),
            ("deps.lock", "core=1\nnet=1\nsim=1\n"),
            ("pkgs/core/lib.txt", "v1\n"),
            ("pkgs/net/lib.txt", "v1\n"),
            ("pkgs/sim/lib.txt", "v1\n"),
        ],
    );
    commit(&r);

    // 1. Canonical format + offline check pass cleanly.
    assert!(
        cimple(&r, &["fmt", "--check", "ci.cimple"])
            .status
            .success()
    );
    assert!(
        cimple(&r, &["check", "--json", "-c", "ci.cimple"])
            .status
            .success()
    );

    // 2. Edit `pkgs/core/lib.txt`: transitive `<(dep)` invalidates `net` and `sim` (all 7 steps).
    write(&r, &[("pkgs/core/lib.txt", "v2\n")]);
    let plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    let needed: BTreeSet<String> = plan.order.iter().cloned().collect();
    let expected_all: BTreeSet<String> = [
        "core-linux",
        "core-macos",
        "net-linux",
        "net-macos",
        "sim-linux",
        "sim-macos",
        "sim-gpu",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(needed, expected_all);
    // Partition by `meta.runner` just as a multi-runner CI dispatcher does.
    let linux_only: Vec<&str> = plan
        .steps
        .iter()
        .filter(|(_, s)| s.needed && s.meta.get("runner").map(String::as_str) == Some("u24"))
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(linux_only, vec!["core-linux", "net-linux", "sim-linux"]);

    let (code, _, _, rep) = run_report(
        &r,
        &[
            "-c",
            "ci.cimple",
            "--base",
            "main",
            "--only",
            "core-linux",
            "--only",
            "net-linux",
            "--only",
            "sim-linux",
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(rep.steps["core-linux"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["net-linux"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["sim-linux"].status, cimple::StepStatus::Passed);
    assert_eq!(
        rep.steps["core-macos"].status,
        cimple::StepStatus::NotNeeded
    );
    assert_eq!(rep.steps["sim-gpu"].status, cimple::StepStatus::NotNeeded);

    // 3. Edit ONLY `deps.lock` changing `net=2`:
    //    - Offline `cimple plan` reports pending guards for all 7 steps.
    //    - `cimple plan --resolve-guards` evaluates Phase 0 guards once and emits pure JSON on
    //      stdout with `pending_guards == []` and ONLY `net-*` + `sim-*` (zero `core-*`), even
    //      under `--stream` (guard output goes to stderr).
    git(&r, &["checkout", "--", "pkgs/core/lib.txt"]);
    write(&r, &[("deps.lock", "core=1\nnet=2\nsim=1\n")]);
    let offline_plan = run_plan(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(offline_plan.pending_guards.len(), 7);

    let out = cimple(
        &r,
        &[
            "plan",
            "--resolve-guards",
            "--stream",
            "-c",
            "ci.cimple",
            "--base",
            "main",
        ],
    );
    assert!(
        out.status.success(),
        "plan --resolve-guards failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let resolved_plan: cimple::Plan =
        serde_json::from_slice(&out.stdout).expect("stdout must remain pure Plan JSON");
    assert!(resolved_plan.pending_guards.is_empty());
    let resolved_set: BTreeSet<String> = resolved_plan.order.iter().cloned().collect();
    let expected_net_sim: BTreeSet<String> = [
        "net-linux",
        "net-macos",
        "sim-linux",
        "sim-macos",
        "sim-gpu",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(resolved_set, expected_net_sim);

    // 4. Full `cimple run` on the same `deps.lock` diff matches `plan --resolve-guards` exactly!
    let (code, _, _, rep) = run_report(&r, &["-c", "ci.cimple", "--base", "main"]);
    assert_eq!(code, 0);
    assert_eq!(rep.steps["core-linux"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["core-macos"].status, cimple::StepStatus::Skipped);
    assert_eq!(rep.steps["net-linux"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["net-macos"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["sim-linux"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["sim-macos"].status, cimple::StepStatus::Passed);
    assert_eq!(rep.steps["sim-gpu"].status, cimple::StepStatus::Passed);

    // 5. A failing (non-skip) conditional guard makes `plan --resolve-guards` exit 1 with empty
    //    stdout and diagnostics on stderr (so multi-runner planners fail loudly rather than
    //    silently skipping steps).
    let rf = repo("plan-resolve-guards-fail");
    write(
        &rf,
        &[
            (
                "ci.cimple",
                "\
step verify [./src/**]:
  guard [./deps.lock]:
    skip_on = [exit 1]
    $ echo 'lockfile corrupt' >&2; exit 2
  $ echo ran
",
            ),
            ("deps.lock", "v1\n"),
            ("src/a.txt", "v1\n"),
        ],
    );
    commit(&rf);
    write(&rf, &[("deps.lock", "v2\n")]);
    let fail_out = cimple(
        &rf,
        &[
            "plan",
            "--resolve-guards",
            "-c",
            "ci.cimple",
            "--base",
            "main",
        ],
    );
    let stderr = String::from_utf8_lossy(&fail_out.stderr);
    assert_eq!(fail_out.status.code(), Some(1), "stderr:\n{stderr}");
    assert!(
        fail_out.stdout.is_empty(),
        "stdout must stay empty on guard failure: {}",
        String::from_utf8_lossy(&fail_out.stdout)
    );
    assert!(stderr.contains("lockfile corrupt"), "{stderr}");
    assert!(stderr.contains("failed with status 2"), "{stderr}");
}
