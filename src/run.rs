//! A run of the machine of the needed steps: what it tells as it goes, and
//! how each step ended.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use machine::syntax::Head;
use machine::{RunOptions, Running, ShellOptions, Val};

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

/// How a step of a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Its command ended with status 0.
    Passed,
    /// Its command ended with another status, was ended by a signal, or
    /// could not start.
    Failed,
    /// A step that it waits for failed, so it never started.
    Blocked,
}

/// What a run tells, as it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told<'a> {
    /// A step starts.
    Started { step: &'a str },
    /// A step ended, with what its command wrote, each without its last
    /// line break, and the status of a command that failed.
    Ended {
        step: &'a str,
        end: End,
        status: Option<i64>,
        output: &'a str,
        errors: &'a str,
    },
}

impl Made {
    /// Runs the machine, with the command of each step as its work, in the
    /// folder where the program is. Steps with no order between them run at
    /// the same time, and a step that fails stops only the steps that wait
    /// for it. `tell` is told when a step starts and when it ends, one thing
    /// at a time. Gives how each step of the machine ended.
    pub fn run(&self, tell: impl FnMut(Told) + Send) -> Result<BTreeMap<String, End>, String> {
        self.run_in(None, None, tell)
    }

    /// Like [`Made::run`], running every command in `dir` when given (without
    /// changing the process working directory) and stopping active child
    /// process groups when `cancel` is triggered.
    pub fn run_in(
        &self,
        dir: Option<&Path>,
        cancel: Option<&Cancel>,
        tell: impl FnMut(Told) + Send,
    ) -> Result<BTreeMap<String, End>, String> {
        let running = Running {
            show: false,
            dir: dir.map(Path::to_path_buf),
            ..Running::default()
        };
        let options = RunOptions {
            concurrency: None,
            cancel: cancel.map(|handle| handle.0.clone()),
        };
        // Held while one thing is told, so that two steps never tell at once.
        let state = Mutex::new((BTreeMap::new(), tell));
        let held = || state.lock().unwrap_or_else(PoisonError::into_inner);
        let start = self.flat.start().map_err(|refused| refused.to_string())?;
        let ran = self.flat.run_with(
            start,
            &options,
            |task, ctx| {
                // A step is a machine of one state, which has its name.
                let step = task.state.rsplit('/').next().unwrap_or_default();
                {
                    let mut locked = held();
                    (locked.1)(Told::Started { step });
                }
                let shell = ShellOptions {
                    cancel: Some(&ctx.cancel),
                    ..ShellOptions::default()
                };
                let outcome = running.shell_with(task, &shell);
                if ctx.cancel.is_cancelled() {
                    return outcome;
                }
                let (passed, values) = match &outcome {
                    Val::Outcome { head, values } => (*head == Head::Ok, &values[..]),
                    _ => (false, &[][..]),
                };
                let mut texts = values.iter().filter_map(|value| match value {
                    Val::Text(text) => Some(text.as_str()),
                    _ => None,
                });
                let end = if passed { End::Passed } else { End::Failed };
                let mut locked = held();
                (locked.1)(Told::Ended {
                    step,
                    end,
                    status: values.iter().find_map(|value| match value {
                        Val::Number(status) => Some(*status),
                        _ => None,
                    }),
                    output: texts.next().unwrap_or_default(),
                    errors: texts.next().unwrap_or_default(),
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
    use std::process::Command;

    use crate::steps::{Step, Steps};
    use crate::{End, Told};

    /// How the one step of a description ends when it runs, with its status
    /// when it fails, and what it writes as output.
    fn ran(run: &[&str]) -> (End, Option<i64>, String) {
        let step = Step {
            run: run.iter().map(|&command| command.to_owned()).collect(),
            files: Vec::new(),
            needs: Vec::new(),
            after: Vec::new(),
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
}
