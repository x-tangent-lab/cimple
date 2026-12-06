//! A run of the machine of the needed steps: what it tells as it goes, and
//! how each step ended.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use machine::syntax::Head;
use machine::{Running, Val};

use crate::made::Made;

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
    pub fn run(&self, tell: impl Fn(Told) + Sync) -> Result<BTreeMap<String, End>, String> {
        let running = Running {
            show: false,
            logs: None,
            prefix: Vec::new(),
            before: None,
            after: None,
        };
        // Held while one thing is told, so that two steps never tell at once.
        let ends = Mutex::new(BTreeMap::new());
        let held = || ends.lock().unwrap_or_else(PoisonError::into_inner);
        let start = self.flat.start().map_err(|refused| refused.to_string())?;
        let ran = self.flat.run(
            start,
            |task| {
                // A step is a machine of one state, which has its name.
                let step = task.state.rsplit('/').next().unwrap_or_default();
                {
                    let _one = held();
                    tell(Told::Started { step });
                }
                let outcome = running.shell(task);
                let (passed, values) = match &outcome {
                    Val::Outcome { head, values } => (*head == Head::Ok, &values[..]),
                    _ => (false, &[][..]),
                };
                let mut texts = values.iter().filter_map(|value| match value {
                    Val::Text(text) => Some(text.as_str()),
                    _ => None,
                });
                let end = if passed { End::Passed } else { End::Failed };
                let mut ends = held();
                tell(Told::Ended {
                    step,
                    end,
                    status: values.iter().find_map(|value| match value {
                        Val::Number(status) => Some(*status),
                        _ => None,
                    }),
                    output: texts.next().unwrap_or_default(),
                    errors: texts.next().unwrap_or_default(),
                });
                ends.insert(step.to_owned(), end);
                drop(ends);
                outcome
            },
            |_| None,
        );
        ran.map_err(|stopped| stopped.to_string())?;
        let mut ends = ends.into_inner().unwrap_or_else(PoisonError::into_inner);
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
    use std::sync::Mutex;

    use crate::steps::{Run, Step, Steps};
    use crate::{End, Told};

    /// What the one step of a description writes as output, when it runs.
    fn written(run: Run) -> String {
        let step = Step {
            run,
            files: Vec::new(),
            needs: Vec::new(),
        };
        let steps = Steps::new(BTreeMap::from([("one".to_owned(), step)])).expect("is sound");
        let made = steps
            .machine(["one"])
            .expect("is written")
            .expect("holds a step");
        let output = Mutex::new(String::new());
        let ends = made.run(|told| {
            if let Told::Ended { output: wrote, .. } = told {
                *output.lock().expect("is whole") = wrote.to_owned();
            }
        });
        assert_eq!(ends, Ok(BTreeMap::from([("one".to_owned(), End::Passed)])));
        output.into_inner().expect("is whole")
    }

    /// What a program writes as output, without its last line break.
    fn output(program: &mut Command) -> String {
        let output = program.output().expect("starts").stdout;
        let output = String::from_utf8(output).expect("is text");
        output.strip_suffix('\n').unwrap_or(&output).to_owned()
    }

    /// A command reaches its program as the description wrote it, whatever
    /// the machine language reads in a special way: braces, quotes,
    /// backslashes, line breaks, tabs, and what starts a comment.
    #[test]
    fn a_command_runs_as_it_is_written() {
        let lines = [
            "printf '%s' '{{x}} {{{y}}} {{{{z}}}} {{!A}}'",
            "printf '%s\\n' \"a\\\\b\" # not a comment",
            "printf 'one\\n'\nprintf 'two'",
            "printf '%s' 'tab\there' \"quote\\\"d\" 'é'",
            "printf '%s' joined\\\n-up",
            "printf '%s' last; true \\",
        ];
        for line in lines {
            let expected = output(Command::new("/bin/sh").args(["-c", line]));
            assert_eq!(written(Run::Line(line.to_owned())), expected, "{line}");
        }
        let arguments = ["%s", "{{x}} \"q\" \\ \n tab\t # $HOME", "é"];
        let expected = output(Command::new("printf").args(arguments));
        let mut list = vec!["printf".to_owned()];
        list.extend(arguments.map(str::to_owned));
        assert_eq!(written(Run::Arguments(list)), expected);
    }
}
