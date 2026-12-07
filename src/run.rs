//! A run of the machine of the needed steps: what it tells as it goes, and
//! how each step ended.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use machine::syntax::Head;
use machine::{RunOptions as MachineRunOptions, Running, ShellOptions, Val};

use crate::made::Made;

/// A cloneable, thread-safe handle that cancels a run and terminates any
/// active child process groups.
#[derive(Clone, Default)]
pub struct Cancel(machine::Cancel);

impl Cancel {
    /// Creates a new cancellation handle.
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Triggers cancellation and terminates active child process groups.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Whether cancellation has been triggered.
    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// Which output stream of a step produced a streamed line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Execution options for [`Made::run_with`].
#[derive(Default)]
pub struct RunOptions<'a> {
    /// Base working directory (repository root). Defaults to the current folder.
    pub dir: Option<&'a Path>,
    /// Maximum number of steps running at once (`None` or `Some(0)` = unlimited).
    pub jobs: Option<usize>,
    /// Folder where each step's stdout and stderr are written as log files.
    pub logs: Option<&'a Path>,
    /// Whether to emit [`Told::Line`] events live as steps write lines.
    pub stream: bool,
    /// Optional handle that cancels the run and terminates child process trees.
    pub cancel: Option<&'a Cancel>,
}

/// How a step of a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Its command ended with status 0.
    Passed,
    /// Its command ended with another status, timed out, was ended by a
    /// signal, or could not start.
    Failed,
    /// A step that it waits for failed, or `fail_fast` stopped the run
    /// before it finished.
    Blocked,
}

/// What a run tells, as it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told<'a> {
    /// A step starts (1-based `attempt` counter).
    Started { step: &'a str, attempt: u32 },
    /// One line written by a running step (emitted only when `stream` is true).
    Line {
        step: &'a str,
        stream: Stream,
        line: &'a str,
    },
    /// An attempt failed or timed out and will be retried.
    Retrying {
        step: &'a str,
        attempt: u32,
        max_attempts: u32,
        timed_out: bool,
        status: Option<i64>,
        duration: Duration,
    },
    /// A step ended, with what its command wrote, each without its last
    /// line break, whether it timed out, the status of a command that failed,
    /// and how long the final attempt ran.
    Ended {
        step: &'a str,
        end: End,
        timed_out: bool,
        status: Option<i64>,
        output: &'a str,
        errors: &'a str,
        duration: Duration,
    },
}

impl Made {
    /// Runs the machine, with the command of each step as its work, in the
    /// folder where the program is. Steps with no order between them run at
    /// the same time, and a step that fails stops only the steps that wait
    /// for it. `tell` is told when a step starts and when it ends, one thing
    /// at a time. Gives how each step of the machine ended.
    pub fn run(&self, tell: impl FnMut(Told) + Send) -> Result<BTreeMap<String, End>, String> {
        self.run_with(&RunOptions::default(), tell)
    }

    /// Runs the machine with explicit [`RunOptions`] (working directory,
    /// concurrency limit, log folder, live streaming, and cancellation).
    pub fn run_with(
        &self,
        options: &RunOptions<'_>,
        tell: impl FnMut(Told) + Send,
    ) -> Result<BTreeMap<String, End>, String> {
        let machine_options = MachineRunOptions {
            concurrency: options.jobs,
            cancel: options.cancel.map(|handle| handle.0.clone()),
        };
        // Held while one thing is told, so that two steps never tell at once.
        let state = Mutex::new((BTreeMap::new(), tell));
        let held = || state.lock().unwrap_or_else(PoisonError::into_inner);
        let start = self.flat.start().map_err(|refused| refused.to_string())?;
        let ran = self.flat.run_with(
            start,
            &machine_options,
            |task, ctx| {
                let step = self
                    .state_steps
                    .get(&task.state)
                    .map(String::as_str)
                    .unwrap_or_else(|| task.state.rsplit('/').next().unwrap_or_default());
                let meta = &self.step_meta[step];
                let max_attempts = meta.retries.saturating_add(1);
                let attempt = task.entry;
                {
                    let mut locked = held();
                    (locked.1)(Told::Started { step, attempt });
                }
                let step_dir = match (options.dir, &meta.dir) {
                    (Some(base), Some(rel)) => Some(base.join(rel)),
                    (Some(base), None) => Some(base.to_path_buf()),
                    (None, Some(rel)) => Some(PathBuf::from(rel)),
                    (None, None) => None,
                };
                let running = Running {
                    show: false,
                    logs: options.logs.map(Path::to_path_buf),
                    dir: step_dir,
                    env: meta.env.clone(),
                    ..Running::default()
                };
                let on_output = |_state: &str, stream: machine::Stream, line: &str| {
                    let stream = match stream {
                        machine::Stream::Stdout => Stream::Stdout,
                        machine::Stream::Stderr => Stream::Stderr,
                    };
                    let mut locked = held();
                    (locked.1)(Told::Line { step, stream, line });
                };
                let shell = ShellOptions {
                    cancel: Some(&ctx.cancel),
                    tag: false,
                    on_output: options
                        .stream
                        .then_some(&on_output as &machine::OutputHook<'_>),
                };
                let started_at = Instant::now();
                let outcome = running.shell_with(task, &shell);
                let duration = started_at.elapsed();
                if ctx.cancel.is_cancelled() {
                    return outcome;
                }
                let (passed, timed_out, values) = match &outcome {
                    Val::Outcome { head, values } => {
                        (*head == Head::Ok, *head == Head::Timeout, &values[..])
                    }
                    _ => (false, false, &[][..]),
                };
                let status = values.iter().find_map(|value| match value {
                    Val::Number(status) => Some(*status),
                    _ => None,
                });
                if !passed && attempt < max_attempts {
                    let mut locked = held();
                    (locked.1)(Told::Retrying {
                        step,
                        attempt,
                        max_attempts,
                        timed_out,
                        status,
                        duration,
                    });
                    return outcome;
                }
                let mut texts = values.iter().filter_map(|value| match value {
                    Val::Text(text) => Some(text.as_str()),
                    _ => None,
                });
                let end = if passed { End::Passed } else { End::Failed };
                let mut locked = held();
                (locked.1)(Told::Ended {
                    step,
                    end,
                    timed_out,
                    status,
                    output: texts.next().unwrap_or_default(),
                    errors: texts.next().unwrap_or_default(),
                    duration,
                });
                locked.0.insert(step.to_owned(), end);
                drop(locked);
                outcome
            },
            |_, _| None,
        );
        ran.map_err(|stopped| stopped.to_string())?;
        let (mut ends, _) = state.into_inner().unwrap_or_else(PoisonError::into_inner);
        for step in &self.steps {
            ends.entry(step.clone()).or_insert(End::Blocked);
        }
        Ok(ends)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::process::Command;

    use crate::steps::{Step, Steps};
    use crate::{End, RunOptions, Stream, Told};

    /// How the one step of a description ends when it runs, with its status
    /// when it fails, and what it writes as output.
    fn ran(run: &[&str]) -> (End, Option<i64>, String) {
        let step = Step {
            run: run.iter().map(|&command| command.to_owned()).collect(),
            ..Step::default()
        };
        let steps = Steps::new(BTreeMap::from([("one".to_owned(), step)])).expect("is sound");
        let made = steps
            .machine(["one"])
            .expect("is written")
            .expect("holds a step");
        let mut ended = None;
        let ends = made.run(|told| {
            if let Told::Ended {
                end,
                status,
                output,
                ..
            } = told
            {
                ended = Some((end, status, output.to_owned()));
            }
        });
        assert!(ends.is_ok());
        ended.expect("the step ended")
    }

    /// What a program writes as output, without its last line break.
    fn output(program: &mut Command) -> String {
        let output = program.output().expect("starts").stdout;
        let output = String::from_utf8(output).expect("is text");
        output.strip_suffix('\n').unwrap_or(&output).to_owned()
    }

    /// A command reaches the shell as the description wrote it, whatever
    /// the machine language reads in a special way: braces, quotes,
    /// backslashes, line breaks, tabs, leading/trailing spaces, and what
    /// starts a comment.
    #[test]
    fn a_command_runs_as_it_is_written() {
        let lines = [
            "printf '%s' '{{x}} {{{y}}} {{{{z}}}} {{!A}}'",
            "printf '%s\\n' \"a\\\\b\" # not a comment",
            "printf 'one\\n'\nprintf 'two'",
            "printf '%s' 'tab\there' \"quote\\\"d\" 'é'",
            "printf '%s' joined\\\n-up",
            "printf '%s' last; true \\",
            "printf '%s|' a\\ ",
            "  printf '%s' trimmed  ",
        ];
        for line in lines {
            let expected = output(Command::new("/bin/sh").args(["-c", line]));
            assert_eq!(ran(&[line]), (End::Passed, None, expected), "{line}");
        }
    }

    /// Several commands run in order in one shell, each read whole and as
    /// it is written, and the first that fails ends the step with its
    /// status. A command sees what a command alone sees.
    #[test]
    fn several_commands_end_at_the_first_that_fails() {
        let passed = |output: &str| (End::Passed, None, output.to_owned());
        let failed = |status: i64, output: &str| (End::Failed, Some(status), output.to_owned());
        let cases: [(&[&str], _); 9] = [
            // A folder and a variable hold for the next command.
            (&["x=1", "cd /", "printf '%s' \"$x $PWD\""], passed("1 /")),
            // A failure ends the step, and one that `sh -e` would pass over.
            (&["printf a", "! true", "printf b"], failed(1, "a")),
            (&["printf a", "exit 3", "printf b"], failed(3, "a")),
            (&["printf a", "false", "printf b"], failed(1, "a")),
            // A command that fails inside and ends well goes on.
            (&["false || true", "printf ok"], passed("ok")),
            // A command of several lines, and one that ends in a comment.
            (
                &[
                    "printf 'one\\n'\nprintf 'two\\n'",
                    "printf three # && exit 1",
                    "printf !",
                ],
                passed("one\ntwo\nthree!"),
            ),
            // What the machine language and the shell read in a special way.
            (
                &[
                    "printf '%s' '{{x}}' \"it's\" 'a\\b'",
                    "printf '%s' \" {{{{y}}}} \\\"q\\\"\"",
                ],
                passed("{{x}}it'sa\\b {{{{y}}}} \"q\""),
            ),
            // Leading `-` is not parsed as an `eval` option.
            (&["true", "-e"], failed(127, "")),
            // No argument, and no variable of the layer.
            (
                &["true", "printf '%s' \"$# $0 ${1-none}\""],
                passed("0 /bin/sh none"),
            ),
        ];
        for (run, expected) in cases {
            assert_eq!(ran(run), expected, "{run:?}");
        }
        // A command is read alone: two halves do not make one.
        let (end, _, output) = ran(&["printf a", "printf \"b", "printf c\""]);
        assert_eq!((end, output.as_str()), (End::Failed, "a"));
    }

    /// `exec` runs with no shell, per-step `dir` and `env` isolate work,
    /// `timeout` kills timed-out steps, `retries` re-runs flaky steps, and
    /// `fail_fast`, `stream`, `jobs`, and `logs` work together.
    #[test]
    fn step_and_run_controls_work() {
        let dir = std::env::temp_dir().join(format!("cimple-controls-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).expect("dir made");
        let logs = dir.join("logs");

        // 1. `exec` (no shell expansion!), `dir`, `env`, `stream`, `logs`.
        let step_exec = Step {
            exec: vec![
                "printf".to_owned(),
                "%s".to_owned(),
                "$HOME {{raw}}".to_owned(),
            ],
            ..Step::default()
        };
        let step_env_dir = Step {
            run: vec!["printf '%s:%s\n' \"$GREET\" \"$(basename \"$PWD\")\"".to_owned()],
            dir: Some("sub".to_owned()),
            env: BTreeMap::from([("GREET".to_owned(), "hello".to_owned())]),
            ..Step::default()
        };
        let steps = Steps::new(BTreeMap::from([
            ("no-shell".to_owned(), step_exec),
            ("scoped".to_owned(), step_env_dir),
        ]))
        .expect("sound");
        let made = steps
            .machine(["no-shell", "scoped"])
            .expect("written")
            .expect("non-empty");
        let mut lines = Vec::new();
        let mut outputs = BTreeMap::new();
        let ends = made
            .run_with(
                &RunOptions {
                    dir: Some(&dir),
                    jobs: Some(1),
                    logs: Some(&logs),
                    stream: true,
                    cancel: None,
                },
                |told| match told {
                    Told::Line { step, stream, line } => {
                        lines.push((step.to_owned(), stream, line.to_owned()));
                    }
                    Told::Ended { step, output, .. } => {
                        outputs.insert(step.to_owned(), output.to_owned());
                    }
                    _ => {}
                },
            )
            .expect("runs");
        assert_eq!(ends["no-shell"], End::Passed);
        assert_eq!(ends["scoped"], End::Passed);
        assert_eq!(outputs["no-shell"], "$HOME {{raw}}");
        assert_eq!(outputs["scoped"], "hello:sub");
        assert!(lines.contains(&("scoped".to_owned(), Stream::Stdout, "hello:sub".to_owned())));
        assert!(logs.exists());

        // 2. `timeout` marks step timed out and fails.
        let timed = Step {
            run: vec!["sleep 5".to_owned()],
            timeout: Some("100ms".to_owned()),
            ..Step::default()
        };
        let steps = Steps::new(BTreeMap::from([("slow".to_owned(), timed)])).expect("sound");
        let made = steps.machine(["slow"]).expect("written").expect("step");
        let mut saw_timeout = false;
        let ends = made
            .run(|told| {
                if let Told::Ended { timed_out, .. } = told {
                    saw_timeout = timed_out;
                }
            })
            .expect("runs");
        assert_eq!(ends["slow"], End::Failed);
        assert!(saw_timeout);

        // 3. `retries` retries a flaky step until it passes, and preserves last
        //    failure status when retries exhaust.
        let flaky_script = format!(
            "count=$(cat {0}/n 2>/dev/null || echo 0); count=$((count + 1)); \
             echo $count > {0}/n; test $count -ge 2",
            dir.display()
        );
        let flaky = Step {
            run: vec![flaky_script],
            retries: 2,
            ..Step::default()
        };
        let always_bad = Step {
            run: vec!["exit 7".to_owned()],
            retries: 1,
            ..Step::default()
        };
        let steps = Steps::new(BTreeMap::from([
            ("flaky".to_owned(), flaky),
            ("bad".to_owned(), always_bad),
        ]))
        .expect("sound");
        let made = steps
            .machine(["flaky", "bad"])
            .expect("written")
            .expect("steps");
        let mut retries_seen = Vec::new();
        let mut bad_status = None;
        let ends = made
            .run(|told| match told {
                Told::Retrying {
                    step,
                    attempt,
                    max_attempts,
                    ..
                } => retries_seen.push((step.to_owned(), attempt, max_attempts)),
                Told::Ended {
                    step: "bad",
                    status,
                    ..
                } => bad_status = status,
                _ => {}
            })
            .expect("runs");
        assert_eq!(ends["flaky"], End::Passed);
        assert_eq!(ends["bad"], End::Failed);
        assert_eq!(bad_status, Some(7));
        assert!(retries_seen.contains(&("flaky".to_owned(), 1, 3)));
        assert!(retries_seen.contains(&("bad".to_owned(), 1, 2)));

        // 4. `fail_fast` cancels slow parallel siblings immediately on failure.
        let steps = Steps::new(BTreeMap::from([
            (
                "fast-fail".to_owned(),
                Step {
                    run: vec!["exit 1".to_owned()],
                    ..Step::default()
                },
            ),
            (
                "slow-ok".to_owned(),
                Step {
                    run: vec!["sleep 10".to_owned()],
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let made = steps
            .machine_with(["fast-fail", "slow-ok"], true)
            .expect("written")
            .expect("steps");
        assert!(made.text.contains("use std: fail-fast"));
        let start = std::time::Instant::now();
        let ends = made.run(|_| ()).expect("runs");
        assert!(
            start.elapsed().as_secs() < 3,
            "fail_fast must cancel slow-ok"
        );
        assert_eq!(ends["fast-fail"], End::Failed);
        assert_eq!(ends["slow-ok"], End::Blocked);

        let _ = fs::remove_dir_all(&dir);
    }
}
