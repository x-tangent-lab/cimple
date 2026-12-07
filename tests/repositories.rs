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
fn copy(from: &Path, to: &Path) {
    for (name, held) in held(from) {
        if held.is_dir() {
            copy(&held, &to.join(name));
        } else {
            fs::create_dir_all(to).expect("the folder is made");
            fs::copy(&held, to.join(name)).expect("the file is copied");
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
    let changed = Some(changed.map(str::to_owned).to_vec());
    assert_eq!(cimple::changed(&folder, "main"), Ok(changed));
    assert_eq!(cimple::root(&folder.join("inside")), Ok(folder.clone()));

    assert_eq!(cimple::changed(&folder, "nowhere"), Ok(None));
    assert_eq!(cimple::changed(&folder, "--all"), Ok(None));
    git(&folder, &["checkout", "--quiet", "--orphan", "apart"]);
    commit(&folder);
    assert_eq!(cimple::changed(&folder, "main"), Ok(None));
}

/// The README shows a description, the machine that the command prints for
/// it, and what a run says after a change. The steps that run at the same
/// time may tell in another order, so what a run says before its last part
/// is compared line by line, in any order.
#[test]
fn the_readme_shows_what_the_command_does() {
    let folder = repository("readme");
    write(
        &folder,
        &[
            ("check.toml", &block("toml")),
            ("notes/index.md", "# Notes\n"),
            ("notes/intro.md", "The first note\n"),
            ("cover.txt", "A small book\n"),
            ("LICENCE", "Free\n"),
        ],
    );
    commit(&folder);
    let machine = cimple(&folder, &["machine", "-c", "check.toml", "--everything"]);
    assert_eq!(String::from_utf8_lossy(&machine.stdout), block("machine"));

    write(&folder, &[("notes/intro.md", "teh first note\n")]);
    let run = cimple(&folder, &["run", "-c", "check.toml", "--base", "main"]);
    assert_eq!(run.status.code(), Some(1));
    let parts = |said: &str| {
        let (before, ends) = said
            .split_once("==> how each step ended:\n")
            .expect("has ends");
        let mut before: Vec<String> = before.lines().map(str::to_owned).collect();
        before.sort();
        (before, ends.to_owned())
    };
    assert_eq!(
        parts(&String::from_utf8_lossy(&run.stdout)),
        parts(&block("text"))
    );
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
            "[steps.slow]\n\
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
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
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
            let mut asked = vec!["run", "-c", "cimple.toml"];
            asked.extend(chain.iter().map(String::as_str));
            let run = cimple(&repository, &asked);
            let said = String::from_utf8_lossy(&run.stdout);
            let errors = String::from_utf8_lossy(&run.stderr);
            let status = run.status.code();
            println!("=== {example}: {change}\n{}\n", expected.about);
            println!("$ cimple {}\n{said}{errors}", asked.join(" "));
            let ended = status.map_or("a signal".to_owned(), |status| format!("status {status}"));
            println!("=== ended with {ended}\n");

            let ends = said.split_once("==> how each step ended:\n");
            let ends = ends
                .map_or("", |(_, ends)| ends)
                .lines()
                .filter_map(|line| {
                    let (step, end) = line.trim().split_once(' ')?;
                    Some((step.to_owned(), end.trim().to_owned()))
                });
            let ends: BTreeMap<String, String> = ends.collect();
            let refusal = expected
                .refusal
                .map_or_else(String::new, |refusal| format!("cimple: {refusal}\n"));
            if status != Some(expected.status) || ends != expected.ends || errors != refusal {
                wrong.push(format!(
                    "{example}: {change} must end with {}, {:?} and {refusal:?}",
                    expected.status, expected.ends
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
