//! The steps of a description: what each one says, what is refused when
//! they are read, and which of them a change needs.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

use crate::order::{self, Waits};
use crate::pattern::{Matcher, Pattern};

/// The name of the machine that the steps make, which no step takes.
pub(crate) const WHOLE: &str = "check";

/// The names that a machine file keeps for itself: the machine that runs
/// steps side by side, and the words of the language.
const KEPT: [&str; 4] = ["all", "use", "as", "type"];

/// A step, as a description gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Its commands, each a command line for the shell: one, or a list.
    /// They run in order in one shell, and the first that fails ends the
    /// step.
    #[serde(deserialize_with = "several")]
    pub run: Vec<String>,
    /// The patterns of the files that it reads, each from the root of the
    /// repository. `**` says every file.
    pub files: Vec<String>,
    /// The steps that must pass before it starts, by name.
    #[serde(default, deserialize_with = "several")]
    pub needs: Vec<String>,
}

/// Reads one text, or a list of texts.
fn several<'de, D: Deserializer<'de>>(data: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Several {
        One(String),
        List(Vec<String>),
    }
    Ok(match Several::deserialize(data)? {
        Several::One(one) => vec![one],
        Several::List(list) => list,
    })
}

/// The steps of a description, read and found sound: each has a name that a
/// machine can hold, commands, and needs that name other steps, with no
/// loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    steps: BTreeMap<String, Step>,
    patterns: BTreeMap<String, Vec<Pattern>>,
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
        let patterns = steps
            .iter()
            .map(|(name, step)| {
                let parsed = step
                    .files
                    .iter()
                    .map(|pattern| Pattern::parse(pattern))
                    .collect();
                (name.clone(), parsed)
            })
            .collect();
        Ok(Steps {
            steps,
            patterns,
            waits,
        })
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
        let paths: Vec<(&str, Vec<char>)> = changed
            .iter()
            .map(|file| (file.as_str(), file.chars().collect()))
            .collect();
        let mut matcher = Matcher::default();
        let mut needed = BTreeMap::new();
        for (name, patterns) in &self.patterns {
            let files: Vec<&str> = paths
                .iter()
                .filter_map(|(file, chars)| {
                    patterns
                        .iter()
                        .any(|pattern| matcher.matches(pattern, chars))
                        .then_some(*file)
                })
                .collect();
            if !files.is_empty() {
                needed.insert(name.as_str(), files);
            }
        }
        needed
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
    if step.run.is_empty() {
        wrong.push(format!("`{name}` has no command"));
    }
    if step.run.iter().any(|command| command.trim().is_empty()) {
        wrong.push(format!("`{name}` has an empty command"));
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{KEPT, Step, Steps, WHOLE};

    fn step(run: &[&str], files: &[&str], needs: &[&str]) -> Step {
        let own = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
        Step {
            run: own(run),
            files: own(files),
            needs: own(needs),
        }
    }

    #[test]
    fn refuses_empty_steps_and_bad_or_reserved_names() {
        assert_eq!(Steps::new(BTreeMap::new()).unwrap_err().len(), 1);

        for bad in ["", "Lint", "lint_rs", "1step", "a b", "a/b", "-a"] {
            let map = BTreeMap::from([(bad.to_owned(), step(&["true"], &["**"], &[]))]);
            let err = Steps::new(map).expect_err(&format!("must refuse `{bad}`"));
            assert!(
                err.iter()
                    .any(|msg| msg.contains("is not a name for a step")),
                "{bad}: {err:?}"
            );
        }

        for reserved in std::iter::once(WHOLE).chain(KEPT) {
            let map = BTreeMap::from([(reserved.to_owned(), step(&["true"], &["**"], &[]))]);
            let err = Steps::new(map).expect_err(&format!("must refuse `{reserved}`"));
            assert!(
                err.iter()
                    .any(|msg| msg.contains("the machine of the steps keeps it")),
                "{reserved}: {err:?}"
            );
        }
    }

    #[test]
    fn refuses_empty_commands_bad_patterns_unknown_needs_and_collects_all_at_once() {
        let map = BTreeMap::from([
            ("no-cmd".to_owned(), step(&[], &["**"], &[])),
            ("blank".to_owned(), step(&["true", "   \t "], &["**"], &[])),
            (
                "bad-pat".to_owned(),
                step(&["true"], &["", "/abs/path"], &["missing"]),
            ),
        ]);
        let err = Steps::new(map).expect_err("must collect all step faults");
        assert!(err.iter().any(|m| m.contains("`no-cmd` has no command")));
        assert!(
            err.iter()
                .any(|m| m.contains("`blank` has an empty command"))
        );
        assert!(err.iter().any(|m| m.contains("`bad-pat` reads ``")));
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` reads `/abs/path`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` needs `missing`, and no step has that name"))
        );
        assert_eq!(err.len(), 5, "{err:?}");
    }

    #[test]
    fn empty_files_list_is_valid_and_matches_nothing() {
        let map = BTreeMap::from([("nightly".to_owned(), step(&["true"], &[], &[]))]);
        let steps = Steps::new(map).expect("empty files list is sound");
        let changed = vec!["src/lib.rs".to_owned()];
        assert!(steps.needed(&changed).is_empty());
    }
}
