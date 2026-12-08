//! The steps of a description: what each one says, named file sets, what is
//! refused when they are read, and which of them a change needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::order::{self, Waits};
use crate::pattern::{Matcher, Pattern, Rule};

/// The name of the machine that the steps make, which no step takes.
pub(crate) const WHOLE: &str = "check";

/// The names that a machine file keeps for itself: the standard combinators
/// `cimple` imports, and the words of the language.
const KEPT: [&str; 5] = ["all", "fail-fast", "use", "as", "type"];

/// One step of a description, before validation by [`Steps::new`] or
/// [`Steps::with_files`].
///
/// # Execution mode
///
/// A step specifies **exactly one** of [`run`](Self::run) (one or more shell
/// commands run sequentially in a single `/bin/sh`, stopping at the first
/// failure) or [`exec`](Self::exec) (a program and its arguments run directly
/// without a shell). When deserialized with `serde`, `run`, `needs`, and
/// `after` accept either a single string or a list of strings.
///
/// # File matching rules
///
/// Entries in [`files`](Self::files) are evaluated in order against repository-root
/// relative paths using `/` separators:
/// - `*` matches any characters except `/`.
/// - `**` matches any characters including `/`.
/// - `**/` at a path segment boundary matches zero or more directories.
/// - `!pattern` excludes matching paths (later positive entries can re-include).
/// - `@group` unions a named file set from `[files]`; `!@group` subtracts it.
///
/// # Ordering and prerequisites
///
/// - [`needs`](Self::needs): hard prerequisites. Whenever this step is needed,
///   every step in `needs` (transitively) is pulled into the run and must pass
///   before this step starts.
/// - [`after`](Self::after): soft ordering gates. If a step in `after` is also
///   needed, it must pass before this step starts; if it is not needed, it is
///   skipped without blocking anything, while preserving transitive order
///   through it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Its shell commands: one, or a list run in order in one shell, ending
    /// at the first that fails. Mutually exclusive with `exec`.
    #[serde(default, deserialize_with = "several")]
    pub run: Vec<String>,
    /// A program and its arguments, run with no shell. Mutually exclusive
    /// with `run`.
    #[serde(default)]
    pub exec: Vec<String>,
    /// The patterns of the files that it reads, each from the root of the
    /// repository, evaluated in order. `**` says every file, `!` excludes
    /// matching paths, and `@name` (or `!@name`) references a named file set.
    pub files: Vec<String>,
    /// Hard prerequisites: if this step is needed, these steps are pulled
    /// into the run too and must pass before it starts.
    #[serde(default, deserialize_with = "several")]
    pub needs: Vec<String>,
    /// Soft ordering gates: if these steps are also needed, they must pass
    /// before this step starts; otherwise they are skipped and block nothing.
    #[serde(default, deserialize_with = "several")]
    pub after: Vec<String>,
    /// Optional working directory relative to the repository root.
    #[serde(default)]
    pub dir: Option<String>,
    /// Optional environment variables applied to this step.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional time limit for one attempt (e.g. `"30s"`, `"10m"`, `"1h30m"`).
    /// Inherits [`Defaults::timeout`] when `None`.
    #[serde(default)]
    pub timeout: Option<String>,
    /// Number of retries after an initial failure or timeout (`Some(0)` = run
    /// once, overriding any [`Defaults::retries`]; `None` inherits the default
    /// or `0`).
    #[serde(default)]
    pub retries: Option<u32>,
}

/// Shared default settings inherited by every [`Step`] that leaves the
/// corresponding field unset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    /// Default working directory relative to the repository root.
    #[serde(default)]
    pub dir: Option<String>,
    /// Default environment variables merged under each step's own `env`
    /// (step keys win on conflict).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Default time limit for one attempt (e.g. `"30s"`, `"10m"`, `"1h30m"`).
    #[serde(default)]
    pub timeout: Option<String>,
    /// Default number of retries after an initial failure or timeout.
    #[serde(default)]
    pub retries: Option<u32>,
}

/// Full unvalidated description passed to [`Steps::from_description`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Description {
    /// Named reusable file pattern sets (`[files]`).
    pub files: BTreeMap<String, Vec<String>>,
    /// Shared default settings inherited by steps (`[defaults]`).
    pub defaults: Defaults,
    /// Steps, keyed by name (`[step.<name>]`).
    pub steps: BTreeMap<String, Step>,
}

/// Why a change needs a step, returned by [`Steps::needed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need<'a> {
    /// Changed files that directly matched the step's `files` rules, in input order.
    pub files: Vec<&'a str>,
    /// Needed steps that directly pulled this step in through hard `needs`,
    /// sorted by step name.
    pub steps: Vec<&'a str>,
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

/// Parses a positive compact duration (`500ms`, `30s`, `10m`, `1h30m`, `2d`)
/// matching the `machine` language's duration tokens.
pub(crate) fn parse_duration(text: &str) -> Option<Duration> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut at = 0;
    let mut total = Duration::ZERO;
    while at < bytes.len() {
        let num_start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at == num_start {
            return None;
        }
        let value: u64 = trimmed[num_start..at].parse().ok()?;
        let unit_start = at;
        while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
            at += 1;
        }
        if at == unit_start {
            return None;
        }
        let piece = match &trimmed[unit_start..at] {
            "d" => Duration::from_secs(value.checked_mul(86_400)?),
            "h" => Duration::from_secs(value.checked_mul(3_600)?),
            "m" => Duration::from_secs(value.checked_mul(60)?),
            "s" => Duration::from_secs(value),
            "ms" => Duration::from_millis(value),
            "us" => Duration::from_micros(value),
            "ns" => Duration::from_nanos(value),
            _ => return None,
        };
        total = total.checked_add(piece)?;
    }
    (!total.is_zero()).then_some(total)
}

/// A validated collection of [`Step`] definitions and optional named file sets.
///
/// Constructing a `Steps` value guarantees:
/// - At least one step is present.
/// - Every step and file-set name matches `[a-z][a-z0-9-]*`, and no step uses
///   a reserved machine name (`check`, `all`, `fail-fast`, `use`, `as`, `type`).
/// - Every step specifies exactly one of `run` or `exec`, with valid `dir`,
///   `env`, `timeout`, and `files` entries.
/// - Both `[files]` group references and the combined `needs` + `after` graph
///   are acyclic.
/// - All glob patterns are pre-compiled for linear-time matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    steps: BTreeMap<String, Step>,
    files: BTreeMap<String, Vec<String>>,
    defaults: Defaults,
    rules: BTreeMap<String, Vec<Rule>>,
    timeouts: BTreeMap<String, Duration>,
    waits: Waits,
}

impl Steps {
    /// Validates steps by name with no named file sets or defaults.
    ///
    /// Equivalent to [`Steps::from_description`] with empty `files` and
    /// default [`Defaults`].
    ///
    /// # Errors
    ///
    /// Returns every validation fault found, one sentence per issue.
    pub fn new(steps: BTreeMap<String, Step>) -> Result<Steps, Vec<String>> {
        Steps::from_description(Description {
            steps,
            ..Description::default()
        })
    }

    /// Validates steps and named file sets (`[files]`), by name.
    ///
    /// Equivalent to [`Steps::from_description`] with default [`Defaults`].
    ///
    /// # Errors
    ///
    /// Returns every validation fault found, one sentence per issue.
    pub fn with_files(
        steps: BTreeMap<String, Step>,
        files: BTreeMap<String, Vec<String>>,
    ) -> Result<Steps, Vec<String>> {
        Steps::from_description(Description {
            files,
            steps,
            ..Description::default()
        })
    }

    /// Validates a full [`Description`] (named `[files]`, shared `[defaults]`,
    /// and `[step.<name>]` definitions), resolving defaults onto every step.
    ///
    /// Individual default, step, and file-set errors are collected and
    /// reported all at once. Once all entries are valid on their own, cycles
    /// in `[files]` references and in the combined `needs` + `after` graph are
    /// checked.
    ///
    /// # Errors
    ///
    /// Returns every validation fault found, one sentence per issue.
    pub fn from_description(description: Description) -> Result<Steps, Vec<String>> {
        let Description {
            files,
            defaults,
            mut steps,
        } = description;
        let mut wrong = Vec::new();
        for (name, entries) in &files {
            if !valid_name(name) {
                wrong.push(format!(
                    "`{name}` is not a name for a file set: a lowercase letter, then lowercase \
                     letters, digits and `-`"
                ));
            }
            for entry in entries {
                check_file_entry(&format!("@{name}"), entry, &files, &mut wrong);
            }
        }
        check_controls(
            "defaults",
            defaults.dir.as_deref(),
            &defaults.env,
            defaults.timeout.as_deref(),
            defaults.retries,
            &mut wrong,
        );
        if steps.is_empty() {
            wrong.push("no step is described".to_owned());
        }
        for (name, step) in &steps {
            wrong.extend(refused(name, step, &steps, &files));
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }

        let group_refs: BTreeMap<String, Vec<String>> = files
            .iter()
            .map(|(name, entries)| {
                let refs = entries
                    .iter()
                    .filter_map(|entry| group_ref(entry).map(|(_, group)| group.to_owned()))
                    .collect();
                (name.clone(), refs)
            })
            .collect();
        let group_closure = order::closure(&group_refs, "includes", "a file set includes itself")
            .map_err(|loops| vec![loops])?;

        // Compile named file sets in topological order (increasing transitive
        // reference count) so every referenced group is already compiled.
        let mut group_order: Vec<&String> = files.keys().collect();
        group_order.sort_by_key(|name| group_closure[*name].len());
        let mut compiled_groups: BTreeMap<String, Vec<Rule>> = BTreeMap::new();
        for name in group_order {
            let compiled = compile_entries(&files[name], &compiled_groups);
            compiled_groups.insert(name.clone(), compiled);
        }

        let combined: BTreeMap<String, Vec<String>> = steps
            .iter()
            .map(|(name, step)| {
                let mut edges = step.needs.clone();
                edges.extend(step.after.iter().cloned());
                (name.clone(), edges)
            })
            .collect();
        let waits = order::waits(&combined).map_err(|loops| vec![loops])?;

        let mut timeouts = BTreeMap::new();
        for (name, step) in &mut steps {
            if step.dir.is_none() {
                step.dir = defaults.dir.clone();
            }
            if !defaults.env.is_empty() {
                let mut merged = defaults.env.clone();
                merged.extend(std::mem::take(&mut step.env));
                step.env = merged;
            }
            if step.timeout.is_none() {
                step.timeout = defaults.timeout.clone();
            }
            if step.retries.is_none() {
                step.retries = defaults.retries;
            }
            if let Some(raw) = &step.timeout
                && let Some(duration) = parse_duration(raw)
            {
                timeouts.insert(name.clone(), duration);
            }
        }

        let rules = steps
            .iter()
            .map(|(name, step)| (name.clone(), compile_entries(&step.files, &compiled_groups)))
            .collect();
        Ok(Steps {
            steps,
            files,
            defaults,
            rules,
            timeouts,
            waits,
        })
    }

    /// Returns the validated steps (with [`Defaults`] resolved), keyed by name.
    pub fn all(&self) -> &BTreeMap<String, Step> {
        &self.steps
    }

    /// Returns the validated named file sets (`[files]`), keyed by name.
    pub fn files(&self) -> &BTreeMap<String, Vec<String>> {
        &self.files
    }

    /// Returns the validated shared step defaults (`[defaults]`).
    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// Parsed timeout duration for a step, if set.
    pub(crate) fn timeout(&self, name: &str) -> Option<Duration> {
        self.timeouts.get(name).copied()
    }

    /// Every step that each step waits for: those it needs or comes after,
    /// and those they wait for.
    pub(crate) fn waits(&self) -> &Waits {
        &self.waits
    }

    /// Determines which steps a change needs from repository-relative file
    /// paths (`/`-separated).
    ///
    /// A step is included if at least one path in `changed` matches its `files`
    /// rules, or if another needed step pulls it in transitively through hard
    /// `needs`. Steps referenced only via soft `after` are not pulled in.
    ///
    /// For full topological ordering, parallel waves, and `only` subsetting,
    /// see [`Steps::plan`].
    pub fn needed<'a>(&'a self, changed: &'a [String]) -> BTreeMap<&'a str, Need<'a>> {
        let paths: Vec<(&str, Vec<char>)> = changed
            .iter()
            .map(|file| (file.as_str(), file.chars().collect()))
            .collect();
        let mut matcher = Matcher::default();
        let mut matched: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
        for (name, rules) in &self.rules {
            let files: Vec<&'a str> = paths
                .iter()
                .filter_map(|(file, chars)| matcher.matches_rules(rules, chars).then_some(*file))
                .collect();
            if !files.is_empty() {
                matched.insert(name.as_str(), files);
            }
        }

        let mut selected: BTreeSet<&'a str> = matched.keys().copied().collect();
        let mut queue: Vec<&'a str> = selected.iter().copied().collect();
        let mut pulled_by: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
        while let Some(step) = queue.pop() {
            for needed in &self.steps[step].needs {
                let req = self
                    .steps
                    .get_key_value(needed)
                    .expect("validated")
                    .0
                    .as_str();
                pulled_by.entry(req).or_default().insert(step);
                if selected.insert(req) {
                    queue.push(req);
                }
            }
        }

        selected
            .into_iter()
            .map(|name| {
                let files = matched.remove(name).unwrap_or_default();
                let steps = pulled_by
                    .remove(name)
                    .map(|set| set.into_iter().collect())
                    .unwrap_or_default();
                (name, Need { files, steps })
            })
            .collect()
    }
}

/// Whether `name` is a valid lowercase identifier (`a-z`, then `a-z`, `0-9`, `-`).
fn valid_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|one| one.is_ascii_lowercase() || one.is_ascii_digit() || one == '-')
}

/// Parses a file-set reference (`@name` or `!@name`), returning `(negated, name)`.
fn group_ref(entry: &str) -> Option<(bool, &str)> {
    let (negated, rest) = match entry.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, entry),
    };
    rest.strip_prefix('@').map(|name| (negated, name))
}

/// Validates one entry of a step's `files` list or a named file set.
fn check_file_entry(
    owner: &str,
    entry: &str,
    files: &BTreeMap<String, Vec<String>>,
    wrong: &mut Vec<String>,
) {
    let body = entry.strip_prefix('!').unwrap_or(entry);
    if let Some(group) = body.strip_prefix('@') {
        if group.is_empty() || !files.contains_key(group) {
            wrong.push(format!(
                "`{owner}` reads `@{group}`, and no file set has that name"
            ));
        }
        return;
    }
    if body.is_empty() || body.starts_with('/') {
        wrong.push(format!(
            "`{owner}` reads `{entry}`, which matches no file: a pattern starts at the \
             root of the repository, with no `/` before it"
        ));
    }
}

/// Compiles validated pattern and file-set entries into ordered `Rule`s.
fn compile_entries(entries: &[String], groups: &BTreeMap<String, Vec<Rule>>) -> Vec<Rule> {
    entries
        .iter()
        .map(|entry| {
            let (negated, body) = match entry.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, entry.as_str()),
            };
            if let Some(group) = body.strip_prefix('@') {
                let compiled = groups[group].clone();
                if negated {
                    Rule::ExcludeGroup(compiled)
                } else {
                    Rule::IncludeGroup(compiled)
                }
            } else {
                let parsed = Pattern::parse(body);
                if negated {
                    Rule::Exclude(parsed)
                } else {
                    Rule::Include(parsed)
                }
            }
        })
        .collect()
}

/// Validates shared execution controls (`dir`, `env`, `timeout`, `retries`)
/// on either `defaults` or a named step.
fn check_controls(
    owner: &str,
    dir: Option<&str>,
    env: &BTreeMap<String, String>,
    timeout: Option<&str>,
    retries: Option<u32>,
    wrong: &mut Vec<String>,
) {
    if let Some(dir) = dir
        && (dir.is_empty() || Path::new(dir).is_absolute())
    {
        wrong.push(format!(
            "`{owner}` has `dir = \"{dir}\"`: a working directory must be relative to the \
             repository root"
        ));
    }
    for key in env.keys() {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            wrong.push(format!(
                "`{owner}` has an invalid environment variable name `{key}`"
            ));
        }
    }
    if let Some(raw) = timeout
        && parse_duration(raw).is_none()
    {
        wrong.push(format!(
            "`{owner}` has `timeout = \"{raw}\"`: expected a positive duration such as `30s`, \
             `10m`, or `1h30m`"
        ));
    }
    if retries == Some(u32::MAX) {
        wrong.push(format!("`{owner}` has too many retries"));
    }
}

/// What is wrong with one step, on its own or in what it needs or comes after.
fn refused(
    name: &str,
    step: &Step,
    steps: &BTreeMap<String, Step>,
    files: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut wrong = Vec::new();
    if !valid_name(name) {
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
    match (step.run.is_empty(), step.exec.is_empty()) {
        (true, true) => {
            wrong.push(format!("`{name}` has no command: give `run` or `exec`"));
        }
        (false, false) => {
            wrong.push(format!(
                "`{name}` gives both `run` and `exec`: give one only"
            ));
        }
        (false, true) => {
            if step.run.iter().any(|command| command.trim().is_empty()) {
                wrong.push(format!("`{name}` has an empty command"));
            }
        }
        (true, false) => {
            if step.exec[0].trim().is_empty() {
                wrong.push(format!("`{name}` has an empty program in `exec`"));
            }
        }
    }
    check_controls(
        name,
        step.dir.as_deref(),
        &step.env,
        step.timeout.as_deref(),
        step.retries,
        &mut wrong,
    );
    for pattern in &step.files {
        check_file_entry(name, pattern, files, &mut wrong);
    }
    for needed in &step.needs {
        if !steps.contains_key(needed) {
            wrong.push(format!(
                "`{name}` needs `{needed}`, and no step has that name"
            ));
        }
    }
    for after in &step.after {
        if !steps.contains_key(after) {
            wrong.push(format!(
                "`{name}` comes after `{after}`, and no step has that name"
            ));
        }
    }
    wrong
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::{Defaults, Description, KEPT, Need, Step, Steps, WHOLE, parse_duration};

    fn step(run: &[&str], files: &[&str], needs: &[&str], after: &[&str]) -> Step {
        let own = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
        Step {
            run: own(run),
            files: own(files),
            needs: own(needs),
            after: own(after),
            ..Step::default()
        }
    }

    #[test]
    fn parses_durations_and_refuses_zero_or_invalid() {
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("10m"), Some(Duration::from_secs(600)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5_400)));
        assert_eq!(parse_duration("2d"), Some(Duration::from_secs(172_800)));
        for bad in ["", "0s", "10", "s", "-5s", "10w", "1h 30m"] {
            assert_eq!(parse_duration(bad), None, "must reject `{bad}`");
        }
    }

    #[test]
    fn refuses_empty_steps_and_bad_or_reserved_names() {
        assert_eq!(Steps::new(BTreeMap::new()).unwrap_err().len(), 1);

        for bad in ["", "Lint", "lint_rs", "1step", "a b", "a/b", "-a"] {
            let map = BTreeMap::from([(bad.to_owned(), step(&["true"], &["**"], &[], &[]))]);
            let err = Steps::new(map).expect_err(&format!("must refuse `{bad}`"));
            assert!(
                err.iter()
                    .any(|msg| msg.contains("is not a name for a step")),
                "{bad}: {err:?}"
            );
        }

        for reserved in std::iter::once(WHOLE).chain(KEPT) {
            let map = BTreeMap::from([(reserved.to_owned(), step(&["true"], &["**"], &[], &[]))]);
            let err = Steps::new(map).expect_err(&format!("must refuse `{reserved}`"));
            assert!(
                err.iter()
                    .any(|msg| msg.contains("the machine of the steps keeps it")),
                "{reserved}: {err:?}"
            );
        }
    }

    #[test]
    fn refuses_step_option_faults_and_collects_all_at_once() {
        let mut both = step(&["true"], &["**"], &[], &[]);
        both.exec = vec!["true".to_owned()];
        both.dir = Some("/etc".to_owned());
        both.env.insert("BAD=KEY".to_owned(), "1".to_owned());
        both.timeout = Some("0s".to_owned());

        let mut bad_exec = step(&[], &["**"], &[], &[]);
        bad_exec.exec = vec!["  ".to_owned()];

        let map = BTreeMap::from([
            ("no-cmd".to_owned(), step(&[], &["**"], &[], &[])),
            (
                "blank".to_owned(),
                step(&["true", "   \t "], &["**"], &[], &[]),
            ),
            ("both".to_owned(), both),
            ("bad-exec".to_owned(), bad_exec),
            (
                "bad-pat".to_owned(),
                step(
                    &["true"],
                    &["", "!", "/abs/path", "!/abs", "@nope"],
                    &["missing"],
                    &["ghost"],
                ),
            ),
        ]);
        let err = Steps::new(map).expect_err("must collect all step faults");
        assert!(err.iter().any(|m| m.contains("`no-cmd` has no command")));
        assert!(
            err.iter()
                .any(|m| m.contains("`blank` has an empty command"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`both` gives both `run` and `exec`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`both` has `dir = \"/etc\"`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`both` has an invalid environment variable name `BAD=KEY`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`both` has `timeout = \"0s\"`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-exec` has an empty program in `exec`"))
        );
        assert!(err.iter().any(|m| m.contains("`bad-pat` reads ``")));
        assert!(err.iter().any(|m| m.contains("`bad-pat` reads `!`")));
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` reads `/abs/path`"))
        );
        assert!(err.iter().any(|m| m.contains("`bad-pat` reads `!/abs`")));
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` reads `@nope`, and no file set has that name"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` needs `missing`, and no step has that name"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-pat` comes after `ghost`, and no step has that name"))
        );
        assert_eq!(err.len(), 14, "{err:?}");
    }

    #[test]
    fn refuses_file_set_cycles_and_cross_needs_after_cycles() {
        let files = BTreeMap::from([
            ("a".to_owned(), vec!["@b".to_owned()]),
            ("b".to_owned(), vec!["!@a".to_owned()]),
        ]);
        let map = BTreeMap::from([("one".to_owned(), step(&["true"], &["@a"], &[], &[]))]);
        let err = Steps::with_files(map, files).unwrap_err();
        assert_eq!(
            err,
            vec!["`a` includes `b` includes `a`: a file set includes itself"]
        );

        let cross = BTreeMap::from([
            ("a".to_owned(), step(&["true"], &["**"], &["b"], &[])),
            ("b".to_owned(), step(&["true"], &["**"], &[], &["a"])),
        ]);
        let err = Steps::new(cross).unwrap_err();
        assert_eq!(
            err,
            vec!["`a` waits for `b` waits for `a`: a step waits for itself"]
        );
    }

    #[test]
    fn needs_pulls_in_prerequisites_while_after_does_not() {
        let files = BTreeMap::from([
            (
                "docs".to_owned(),
                vec!["docs/**".to_owned(), "*.md".to_owned()],
            ),
            (
                "code".to_owned(),
                vec!["**".to_owned(), "!@docs".to_owned(), "!e2e/**".to_owned()],
            ),
        ]);
        let map = BTreeMap::from([
            ("lint".to_owned(), step(&["true"], &["@code"], &[], &[])),
            (
                "build".to_owned(),
                step(&["true"], &["src/**"], &[], &["lint"]),
            ),
            (
                "test".to_owned(),
                step(&["true"], &["tests/**"], &["build"], &["lint"]),
            ),
            (
                "e2e".to_owned(),
                step(&["true"], &["e2e/**"], &["build"], &["test"]),
            ),
        ]);
        let steps = Steps::with_files(map, files).expect("sound");

        // Docs-only change matches nothing (`!@docs` excludes it from `lint`).
        assert!(steps.needed(&["docs/guide.md".to_owned()]).is_empty());

        // `e2e` pulls in `build` via `needs`, but does NOT pull in `test` or `lint` (`after`).
        let e2e_changed = ["e2e/flow.txt".to_owned()];
        let needed = steps.needed(&e2e_changed);
        assert_eq!(
            needed,
            BTreeMap::from([
                (
                    "build",
                    Need {
                        files: vec![],
                        steps: vec!["e2e"],
                    },
                ),
                (
                    "e2e",
                    Need {
                        files: vec!["e2e/flow.txt"],
                        steps: vec![],
                    },
                ),
            ])
        );
    }

    #[test]
    fn empty_files_list_is_valid_and_matches_nothing() {
        let map = BTreeMap::from([("nightly".to_owned(), step(&["true"], &[], &[], &[]))]);
        let steps = Steps::new(map).expect("empty files list is sound");
        let changed = vec!["src/lib.rs".to_owned()];
        assert!(steps.needed(&changed).is_empty());
    }

    #[test]
    fn defaults_are_validated_inherited_and_overridable() {
        // Invalid defaults are reported together with step errors.
        let bad = Steps::from_description(Description {
            defaults: Defaults {
                dir: Some("/abs".to_owned()),
                env: BTreeMap::from([("NO=EQ".to_owned(), "1".to_owned())]),
                timeout: Some("0s".to_owned()),
                retries: Some(u32::MAX),
            },
            steps: BTreeMap::from([("ok".to_owned(), step(&["true"], &["**"], &[], &[]))]),
            ..Description::default()
        })
        .expect_err("must refuse bad defaults");
        assert!(bad.iter().any(|m| m.contains("`defaults` has `dir")));
        assert!(bad.iter().any(|m| m.contains("`defaults` has an invalid")));
        assert!(bad.iter().any(|m| m.contains("`defaults` has `timeout")));
        assert!(bad.iter().any(|m| m.contains("`defaults` has too many")));
        assert_eq!(bad.len(), 4, "{bad:?}");

        // Valid defaults inherit into unset fields and allow per-step overrides,
        // including `retries = Some(0)`, `dir = "."`, and partial `env` merge.
        let defaults = Defaults {
            dir: Some("app".to_owned()),
            env: BTreeMap::from([
                ("A".to_owned(), "default-a".to_owned()),
                ("B".to_owned(), "default-b".to_owned()),
            ]),
            timeout: Some("5m".to_owned()),
            retries: Some(2),
        };
        let mut custom = step(&["true"], &["**"], &[], &[]);
        custom.dir = Some(".".to_owned());
        custom.env = BTreeMap::from([
            ("B".to_owned(), "step-b".to_owned()),
            ("C".to_owned(), "step-c".to_owned()),
        ]);
        custom.timeout = Some("30s".to_owned());
        custom.retries = Some(0);

        let steps = Steps::from_description(Description {
            defaults: defaults.clone(),
            steps: BTreeMap::from([
                ("inherited".to_owned(), step(&["true"], &["**"], &[], &[])),
                ("overridden".to_owned(), custom),
            ]),
            ..Description::default()
        })
        .expect("sound");

        assert_eq!(steps.defaults(), &defaults);
        let inh = &steps.all()["inherited"];
        assert_eq!(inh.dir.as_deref(), Some("app"));
        assert_eq!(inh.env["A"], "default-a");
        assert_eq!(inh.env["B"], "default-b");
        assert_eq!(inh.timeout.as_deref(), Some("5m"));
        assert_eq!(inh.retries, Some(2));
        assert_eq!(steps.timeout("inherited"), Some(Duration::from_secs(300)));

        let ov = &steps.all()["overridden"];
        assert_eq!(ov.dir.as_deref(), Some("."));
        assert_eq!(ov.env["A"], "default-a");
        assert_eq!(ov.env["B"], "step-b");
        assert_eq!(ov.env["C"], "step-c");
        assert_eq!(ov.timeout.as_deref(), Some("30s"));
        assert_eq!(ov.retries, Some(0));
        assert_eq!(steps.timeout("overridden"), Some(Duration::from_secs(30)));
    }
}
