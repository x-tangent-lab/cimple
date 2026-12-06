//! The steps of a description: what each one says, what is refused when
//! they are read, and which of them a change needs.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

use crate::order::{self, Waits};
use crate::pattern;

/// The name of the machine that the steps make, which no step takes.
pub(crate) const WHOLE: &str = "check";

/// The names that a machine file keeps for itself: the machine that runs
/// steps side by side, and the words of the language.
const KEPT: [&str; 4] = ["all", "use", "as", "type"];

/// A step, as a description gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Its command.
    pub run: Run,
    /// The patterns of the files that it reads, each from the root of the
    /// repository. `**` says every file.
    pub files: Vec<String>,
    /// The steps that must pass before it starts, by name.
    #[serde(default, deserialize_with = "names")]
    pub needs: Vec<String>,
}

/// The command of a step.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Run {
    /// A command line, given to the shell.
    Line(String),
    /// A program and its arguments, run with no shell.
    Arguments(Vec<String>),
}

/// Reads one name, or a list of names.
fn names<'de, D: Deserializer<'de>>(data: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        One(String),
        Several(Vec<String>),
    }
    Ok(match Names::deserialize(data)? {
        Names::One(name) => vec![name],
        Names::Several(names) => names,
    })
}

/// The steps of a description, read and found sound: each has a name that a
/// machine can hold, a command, and needs that name other steps, with no
/// loop and nothing that a machine cannot say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    steps: BTreeMap<String, Step>,
    waits: Waits,
}

impl Steps {
    /// Reads steps, by name. Everything wrong with them is an error, one
    /// sentence for each thing.
    pub fn new(steps: BTreeMap<String, Step>) -> Result<Steps, Vec<String>> {
        let mut wrong = Vec::new();
        if steps.is_empty() {
            wrong.push("no step is described".to_owned());
        }
        for (name, step) in &steps {
            wrong.extend(refused(name, step, &steps));
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }
        let needs = steps
            .iter()
            .map(|(name, step)| (name.clone(), step.needs.clone()));
        let waits = order::waits(&needs.collect()).map_err(|loops| vec![loops])?;
        let all = steps.keys().map(String::as_str).collect();
        order::written(&all, &waits).map_err(|crossed| vec![crossed])?;
        Ok(Steps { steps, waits })
    }

    /// The steps, by name.
    pub fn all(&self) -> &BTreeMap<String, Step> {
        &self.steps
    }

    /// Every step that each step waits for: those it needs, and those they
    /// wait for.
    pub(crate) fn waits(&self) -> &Waits {
        &self.waits
    }

    /// The steps that a change needs, each with the files among `changed`
    /// that match one of its patterns, in their order. `changed` holds
    /// paths from the root of the repository, with `/` between folders.
    pub fn needed<'a>(&'a self, changed: &'a [String]) -> BTreeMap<&'a str, Vec<&'a str>> {
        let needed = self.steps.iter().filter_map(|(name, step)| {
            let reads = |file: &&String| {
                let mut patterns = step.files.iter();
                patterns.any(|pattern| pattern::matches(pattern, file))
            };
            let files: Vec<&str> = changed.iter().filter(reads).map(String::as_str).collect();
            (!files.is_empty()).then_some((name.as_str(), files))
        });
        needed.collect()
    }
}

/// What is wrong with one step, on its own or in what it needs.
fn refused(name: &str, step: &Step, steps: &BTreeMap<String, Step>) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut characters = name.chars();
    let lowercase = characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|one| one.is_ascii_lowercase() || one.is_ascii_digit() || one == '-');
    if !lowercase {
        wrong.push(format!(
            "`{name}` is not a name for a step: a lowercase letter, then lowercase letters, \
             digits and `-`"
        ));
    }
    if name == WHOLE || KEPT.contains(&name) {
        wrong.push(format!(
            "`{name}` is not a name for a step: the machine of the steps keeps it"
        ));
    }
    let empty = match &step.run {
        Run::Line(line) => line.trim().is_empty(),
        Run::Arguments(arguments) => arguments.first().is_none_or(String::is_empty),
    };
    if empty {
        wrong.push(format!("`{name}` has no command"));
    }
    for pattern in &step.files {
        if pattern.is_empty() || pattern.starts_with('/') {
            wrong.push(format!(
                "`{name}` reads `{pattern}`, which matches no file: a pattern starts at the \
                 root of the repository, with no `/` before it"
            ));
        }
    }
    for needed in &step.needs {
        if !steps.contains_key(needed) {
            wrong.push(format!(
                "`{name}` needs `{needed}`, and no step has that name"
            ));
        }
    }
    wrong
}
