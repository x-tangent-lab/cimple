//! The steps of a description: what each one says, named file sets, what is
//! refused when they are read, and which of them a change needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::order::{self, Waits};
use crate::pattern::{Matcher, Pattern, Rule};
use crate::schema::{SCHEMA_VERSION, default_schema_version};

/// The name of the machine that the steps make, which no step takes.
pub(crate) const WHOLE: &str = "check";

/// The names that a machine file keeps for itself: the standard combinators
/// `cimple` imports, and the words of the language.
const KEPT: [&str; 5] = ["all", "fail-fast", "use", "as", "type"];

/// One axis of a step's `matrix`: either a plain list of values (where each
/// value is also its lowercase step-name suffix) or a map of explicit
/// `label -> value` entries (allowing arbitrary strings such as flags, spaces,
/// or paths).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum MatrixAxis {
    /// Plain list of values; each value is both the step-name suffix and the
    /// substituted value (for example `["linux", "mac"]`).
    Values(Vec<String>),
    /// Labeled values mapping each lowercase step-name suffix to an arbitrary
    /// string (for example `{ default = "--level=1", strict = "--level=3" }`).
    Labeled(BTreeMap<String, String>),
}

/// Parameter matrix on a [`Step`] or [`FinallyStep`]: independent Cartesian
/// [`axes`](Self::axes), named coupled [`rows`](Self::rows), and named
/// [`exclude`](Self::exclude) combinations dropped from the expanded product.
///
/// Every key inside `[step.<name>.matrix]` must be one of `axes`, `rows`, or
/// `exclude`:
/// - `axes` maps each lowercase parameter name to a [`MatrixAxis`].
/// - `rows` maps each lowercase step-name suffix to a coupled table of
///   `param = "value"` bindings (every row must declare the same parameter
///   names, disjoint from any axis names).
/// - `exclude` maps each exclusion name to a partial or exact `axis = "label"`
///   (or `rows = "<row-label>"`) table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matrix {
    /// Independent Cartesian parameter axes, keyed by lowercase parameter name.
    #[serde(default)]
    pub axes: BTreeMap<String, MatrixAxis>,
    /// Named coupled parameter rows, mapping each lowercase step-name suffix
    /// to its parameter bindings (`param -> value`).
    #[serde(default)]
    pub rows: BTreeMap<String, BTreeMap<String, String>>,
    /// Named combinations excluded from the expanded product, mapping each
    /// exclusion name to a partial or exact `param -> label` (or `rows -> label`) map.
    #[serde(default)]
    pub exclude: BTreeMap<String, BTreeMap<String, String>>,
}

impl Matrix {
    /// Returns `true` when this matrix defines no axes, no rows, and no exclusions.
    pub fn is_empty(&self) -> bool {
        self.axes.is_empty() && self.rows.is_empty() && self.exclude.is_empty()
    }
}

/// Expected JSON output format of a step's dynamic [`Foreach`] discovery command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum ForeachFormat {
    /// A JSON array of strings (for example `["pkg-a", "pkg-b"]`), bound to
    /// [`Foreach::item`] (default `"item"`).
    JsonList,
    /// A JSON array of objects (for example `[{"path": "a", "workers": 4}]`)
    /// whose keys and types match [`Foreach::fields`].
    JsonRecords,
}

/// Type of a field inside a [`ForeachFormat::JsonRecords`] JSON object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum FieldType {
    /// JSON string (`Text` in `machine`).
    #[default]
    Text,
    /// Signed 64-bit JSON integer (`Number` in `machine`).
    Number,
}

/// Dynamic runtime fan-out configuration on a [`Step`] or [`FinallyStep`]
/// (`[step.<name>.foreach]` / `[finally.<name>.foreach]`).
///
/// Runs a discovery command (`run` or `exec`) whose stdout is parsed according
/// to [`format`](Self::format), then fans out the step's command across every
/// item in parallel via `machine`'s `for ITEM in LIST`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Foreach {
    /// Shell command(s) printing the JSON item list to stdout. Mutually
    /// exclusive with `exec`.
    #[serde(
        default,
        deserialize_with = "several",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub run: Vec<String>,
    /// Program and arguments (no shell) printing the JSON item list to stdout.
    /// Mutually exclusive with `run`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<String>,
    /// Expected JSON output format (`"json-list"` or `"json-records"`).
    pub format: ForeachFormat,
    /// Placeholder parameter name for `"json-list"` items (defaults to `"item"`).
    /// Must be `None` when `format` is `"json-records"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Declared object fields for `"json-records"`, mapping each field name to
    /// its explicit [`FieldType`] (`"text"` or `"number"`). Required and
    /// non-empty for `"json-records"`; must be empty for `"json-list"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldType>,
    /// Optional time limit for the discovery command itself (e.g. `"30s"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
}

impl Foreach {
    /// Returns the placeholder parameter name bound by a `json-list` fan-out.
    pub fn item_name(&self) -> &str {
        self.item.as_deref().unwrap_or("item")
    }

    /// Returns every placeholder parameter name declared by this `foreach` block.
    pub(crate) fn param_names(&self) -> Vec<&str> {
        match self.format {
            ForeachFormat::JsonList => vec![self.item_name()],
            ForeachFormat::JsonRecords => self.fields.keys().map(String::as_str).collect(),
        }
    }
}

/// Runtime guard evaluated before a step's command executes.
///
/// When the guard command matches [`skip_on`](Self::skip_on), the step is
/// skipped cleanly (`End::Skipped` / `StepStatus::Skipped`) without running
/// its main command, and downstream steps that `need` it cascade-skip while
/// the overall run still passes. Any non-matching non-zero exit code or guard
/// timeout fails the step (or becomes `allowed-failure` when the step sets
/// `allow_failure = true`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// Shell command(s) for the guard, run in one `/bin/sh`. Mutually exclusive
    /// with `exec`.
    #[serde(
        default,
        deserialize_with = "several",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub run: Vec<String>,
    /// Program and arguments for the guard, run with no shell. Mutually
    /// exclusive with `run`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<String>,
    /// Optional guarded file triggers. When non-empty, changes matching only
    /// these patterns (and neither `step.files` nor a hard `needs` pull) run
    /// the guard to decide; when empty, the guard runs whenever the step is
    /// selected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Optional time limit for the guard command itself (e.g. `"30s"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    /// Rules controlling when the guard skips the step:
    /// - `"exit:<n>"` (positive exit status `n >= 1`)
    /// - `"exit:1+"` (any non-zero exit status)
    /// - `"output:<text>"` (exact stdout on exit `0`, trailing newline stripped)
    ///
    /// When empty, defaults to `["exit:1"]`. When only `output:...` rules are
    /// specified, non-zero exit statuses fail the step instead of skipping.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_on: Vec<String>,
}

/// Validated, deduplicated `skip_on` match rules for a [`Guard`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SkipOn {
    /// Skip on any non-zero exit status (`exit:1+`).
    pub(crate) exit_any_nonzero: bool,
    /// Specific positive exit statuses that trigger a skip (`exit:<n>`).
    pub(crate) exit_codes: BTreeSet<i64>,
    /// Exact stdout values on exit 0 (trailing newline stripped) that trigger a skip.
    pub(crate) outputs: Vec<String>,
}

/// Parses a `guard.skip_on` list into deduplicated [`SkipOn`] rules.
fn parse_skip_on(owner: &str, raw: &[String], wrong: &mut Vec<String>) -> SkipOn {
    if raw.is_empty() {
        return SkipOn {
            exit_any_nonzero: false,
            exit_codes: BTreeSet::from([1]),
            outputs: Vec::new(),
        };
    }
    let mut skip = SkipOn::default();
    let mut seen_outputs = BTreeSet::new();
    for entry in raw {
        if entry == "exit:1+" {
            skip.exit_any_nonzero = true;
        } else if let Some(code_str) = entry.strip_prefix("exit:") {
            match code_str.parse::<i64>() {
                Ok(code) if code >= 1 => {
                    skip.exit_codes.insert(code);
                }
                Ok(0) => wrong.push(format!(
                    "`{owner}` guard `skip_on` entry `exit:0` is invalid: exit 0 runs unless \
                     matched by `output:<text>`"
                )),
                _ => wrong.push(format!(
                    "`{owner}` guard `skip_on` entry `{entry}` is invalid: expected `exit:<n>` \
                     (with n >= 1), `exit:1+`, or `output:<text>`"
                )),
            }
        } else if let Some(text) = entry.strip_prefix("output:") {
            if seen_outputs.insert(text.to_owned()) {
                skip.outputs.push(text.to_owned());
            }
        } else {
            wrong.push(format!(
                "`{owner}` guard `skip_on` entry `{entry}` is invalid: expected `exit:<n>` (with \
                 n >= 1), `exit:1+`, or `output:<text>`"
            ));
        }
    }
    skip
}

/// A reusable, composable step template declared under `[template.<name>]`.
///
/// Templates hold any subset of step fields (`run`, `exec`, `files`, `needs`,
/// `follows`, `pulls`, `after`, `dir`, `env`, `timeout`, `retries`, `matrix`,
/// `allow_failure`, `meta`, `guard`, `foreach`), declare explicit required
/// [`params`](Self::params) and optional defaulted [`with`](Self::with)
/// parameters, and can inherit other templates via
/// [`use_templates`](Self::use_templates) (`use` in TOML/JSON).
///
/// Steps and `finally` steps opt into one or more templates via `use` (applied
/// left-to-right, with deduplicated ancestor-first linearization for shared
/// parent templates):
/// - **Scalars and sub-tables** (`dir`, `timeout`, `retries`, `matrix`,
///   `allow_failure`, `guard`, `foreach`, and `run`/`exec` replacement)
///   override earlier layers.
/// - **Maps** (`env`, `meta`, `with`) merge by key, with later layers winning.
/// - **Lists** (`files`, `needs`, `follows`, `pulls`, `after`) append in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// Other templates inherited by this template, applied left-to-right before
    /// this template's own fields. Accepts one name or a list in TOML/JSON.
    #[serde(default, rename = "use", deserialize_with = "several")]
    pub use_templates: Vec<String>,
    /// Required parameter names that callers must provide explicitly via `with`
    /// when using this template.
    #[serde(default)]
    pub params: Vec<String>,
    /// Optional parameters with default values, overridable by child templates
    /// or steps via `with`.
    #[serde(default)]
    pub with: BTreeMap<String, String>,
    /// Shell command(s). Mutually exclusive with `exec` within one template.
    #[serde(default, deserialize_with = "several")]
    pub run: Vec<String>,
    /// Program and arguments (no shell). Mutually exclusive with `run` within one template.
    #[serde(default)]
    pub exec: Vec<String>,
    /// File patterns contributed by this template (appended when composed).
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// Bidirectional prerequisites (`<(u)>`: wait, invalidated by, and pulls).
    #[serde(default, deserialize_with = "several")]
    pub needs: Vec<String>,
    /// Soft invalidation predecessors (`<(u)`: wait and invalidated by, no pull).
    #[serde(default, deserialize_with = "several")]
    pub follows: Vec<String>,
    /// Pull-only prerequisites (`(u)>`: wait and pulls, no invalidation).
    #[serde(default, deserialize_with = "several")]
    pub pulls: Vec<String>,
    /// Soft ordering gates (`(u)`: wait only, neither invalidates nor pulls).
    #[serde(default, deserialize_with = "several")]
    pub after: Vec<String>,
    /// Optional working directory relative to the repository root.
    #[serde(default)]
    pub dir: Option<String>,
    /// Environment variables merged by key.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional time limit for one attempt (e.g. `"30s"`, `"10m"`).
    #[serde(default)]
    pub timeout: Option<String>,
    /// Optional retry count after an initial failure or timeout.
    #[serde(default)]
    pub retries: Option<u32>,
    /// Optional parameter matrix inherited by steps that omit `matrix` (a step
    /// or later template with a non-empty `matrix` replaces this whole).
    #[serde(default)]
    pub matrix: Matrix,
    /// Optional `allow_failure` setting (`Some(false)` overrides an inherited `true`).
    #[serde(default)]
    pub allow_failure: Option<bool>,
    /// Opaque metadata merged by key.
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
    /// Optional runtime [`Guard`] evaluated before the step runs.
    #[serde(default)]
    pub guard: Option<Guard>,
    /// Optional dynamic fan-out ([`Foreach`]).
    #[serde(default)]
    pub foreach: Option<Foreach>,
}

/// One step of a description, before validation by [`Steps::from_description`],
/// [`Steps::new`], or [`Steps::with_files`].
///
/// # Templates
///
/// A step may opt into one or more [`Template`]s via [`use_templates`](Self::use_templates)
/// (`use` in TOML/JSON) and supply parameter values explicitly via
/// [`with`](Self::with) (which may pass through `matrix` parameters such as
/// `with = { svc = "{{svc}}" }`). Precedence is `[defaults]` < templates (in
/// `use` order) < step, with scalars overriding, maps (`env`, `meta`, `with`)
/// merging by key, and lists (`files`, `needs`, `follows`, `pulls`, `after`)
/// appending in order.
///
/// # Execution mode
///
/// A step specifies (directly or via a template) **exactly one** of
/// [`run`](Self::run) (one or more shell commands run sequentially in a single
/// `/bin/sh`, stopping at the first failure) or [`exec`](Self::exec) (a program
/// and its arguments run directly without a shell). When deserialized with
/// `serde`, `use`, `run`, `needs`, `follows`, `pulls`, and `after` accept
/// either a single string or a list of strings.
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
/// When `files` is `None` (and not supplied by a template), it defaults to `[]`
/// if the step has a conditional `guard.files` or an invalidating dependency
/// (`needs` / `follows`), and to `["**"]` otherwise.
///
/// # Ordering and dependencies
///
/// All four dependency fields establish execution order when both steps run:
/// - [`needs`](Self::needs) (`<(u)>`): upstream invalidates this step (Pass 1)
///   **and** this step pulls upstream in (Pass 2, cascading `skipped`).
/// - [`follows`](Self::follows) (`<(u)`): upstream invalidates this step
///   (Pass 1) without pulling upstream in or cascading `skipped`.
/// - [`pulls`](Self::pulls) (`(u)>`): this step pulls upstream in (Pass 2,
///   cascading `skipped`) without upstream invalidating this step.
/// - [`after`](Self::after) (`(u)`): wait only when both run; neither pulls
///   nor invalidates nor cascades `skipped`.
///
/// # Matrix expansion
///
/// When [`matrix`](Self::matrix) is non-empty, the step acts as a template
/// expanded across the Cartesian product of its axes (ordered alphabetically
/// by parameter name). Each instance is named `<step>-<label1>-<label2>...`,
/// and `{{param}}` placeholders in `run`, `exec`, `files`, `needs`, `follows`,
/// `pulls`, `after`, `dir`, `env`, `meta`, `guard`, and `foreach` values are
/// substituted with that instance's values. Use `{{{{` to write a literal `{{`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Reusable [`Template`] names applied left-to-right before this step's
    /// own fields (`use` in TOML/JSON). Accepts one name or a list.
    #[serde(default, rename = "use", deserialize_with = "several")]
    pub use_templates: Vec<String>,
    /// Parameter values supplied explicitly to used templates.
    #[serde(default)]
    pub with: BTreeMap<String, String>,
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
    /// When `None` (and not supplied by a template), defaults to `[]` if a
    /// conditional `guard.files`, `needs`, or `follows` is present, and to
    /// `["**"]` otherwise. `Some(vec![])` explicitly matches no file directly.
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// Bidirectional hard prerequisites (`<(u)>`): upstream invalidates this
    /// step and this step pulls upstream in (cascading `skipped`).
    #[serde(default, deserialize_with = "several")]
    pub needs: Vec<String>,
    /// Soft invalidating predecessors (`<(u)`): upstream invalidates this step
    /// and runs before it, without pulling upstream in or cascading `skipped`.
    #[serde(default, deserialize_with = "several")]
    pub follows: Vec<String>,
    /// Pull-only hard prerequisites (`(u)>`): this step pulls upstream in and
    /// cascades `skipped`, without upstream invalidating this step.
    #[serde(default, deserialize_with = "several")]
    pub pulls: Vec<String>,
    /// Soft ordering gates (`(u)`): if these steps are also scheduled, they
    /// run before this step; neither pulls nor invalidates nor cascades `skipped`.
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
    /// Optional parameter matrix expanding this step into `<step>-<label>...`
    /// instances with `{{param}}` substitution and optional `exclude` entries.
    #[serde(default)]
    pub matrix: Matrix,
    /// When `Some(true)`, failure or timeout of this step does not fail the run,
    /// trigger `--fail-fast`, trigger `finally` `on = "failure"` steps, or
    /// block downstream dependents. `Some(false)` explicitly overrides an
    /// inherited template's `allow_failure = true`.
    #[serde(default)]
    pub allow_failure: Option<bool>,
    /// Optional opaque string metadata attached to this step, merged over
    /// [`Defaults::meta`] and forwarded verbatim to [`Plan`](crate::Plan) and
    /// [`Report`](crate::Report) JSON.
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
    /// Optional runtime [`Guard`] evaluated before this step's command runs.
    #[serde(default)]
    pub guard: Option<Guard>,
    /// Optional dynamic fan-out ([`Foreach`]) discovering items at runtime and
    /// running this step's command in parallel for each item.
    #[serde(default)]
    pub foreach: Option<Foreach>,
}

impl Step {
    /// Returns whether failure or timeout of this step is allowed (`false` when unset).
    pub fn allows_failure(&self) -> bool {
        self.allow_failure.unwrap_or(false)
    }

    /// Returns this step's file trigger patterns (empty when `None` or empty).
    pub fn file_patterns(&self) -> &[String] {
        self.files.as_deref().unwrap_or(&[])
    }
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
    /// Default opaque string metadata merged under each step's own `meta`
    /// (step keys win on conflict).
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

/// When an end-of-run `[finally.<name>]` step runs after the main phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum FinallyOn {
    /// Run after the main phase finishes whether it passed or failed (default).
    #[default]
    Always,
    /// Run after the main phase finishes only if the main phase failed.
    Failure,
}

/// An end-of-run step declared under `[finally.<name>]`, executed in a
/// post-run phase after the main `[step.<name>]` DAG completes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinallyStep {
    /// When this step runs after the main phase (`always` by default, or `failure`).
    #[serde(default)]
    pub on: FinallyOn,
    /// Reusable [`Template`] names applied left-to-right before this step's
    /// own fields (`use` in TOML/JSON). Accepts one name or a list.
    #[serde(default, rename = "use", deserialize_with = "several")]
    pub use_templates: Vec<String>,
    /// Parameter values supplied to used templates.
    #[serde(default)]
    pub with: BTreeMap<String, String>,
    /// Its shell commands: one, or a list run in order in one shell, ending
    /// at the first that fails. Mutually exclusive with `exec`.
    #[serde(default, deserialize_with = "several")]
    pub run: Vec<String>,
    /// A program and its arguments, run with no shell. Mutually exclusive
    /// with `run`.
    #[serde(default)]
    pub exec: Vec<String>,
    /// The patterns of the files that it reads, each from the root of the
    /// repository, evaluated in order. May be `None` when inherited from a
    /// template or when `guard.files` is non-empty.
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// Bidirectional hard prerequisites (`<(u)>`) among other `[finally.<name>]` steps.
    #[serde(default, deserialize_with = "several")]
    pub needs: Vec<String>,
    /// Soft invalidating predecessors (`<(u)`) among other `[finally.<name>]` steps.
    #[serde(default, deserialize_with = "several")]
    pub follows: Vec<String>,
    /// Pull-only hard prerequisites (`(u)>`) among other `[finally.<name>]` steps.
    #[serde(default, deserialize_with = "several")]
    pub pulls: Vec<String>,
    /// Soft ordering gates (`(u)`) among other `[finally.<name>]` steps.
    #[serde(default, deserialize_with = "several")]
    pub after: Vec<String>,
    /// Optional working directory relative to the repository root.
    #[serde(default)]
    pub dir: Option<String>,
    /// Optional environment variables applied to this step.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional time limit for one attempt. Inherits [`Defaults::timeout`] when `None`.
    #[serde(default)]
    pub timeout: Option<String>,
    /// Number of retries after an initial failure or timeout.
    #[serde(default)]
    pub retries: Option<u32>,
    /// Optional parameter matrix expanding this step into `<step>-<label>...`
    /// instances with `{{param}}` substitution and optional `exclude` entries.
    #[serde(default)]
    pub matrix: Matrix,
    /// When `Some(true)`, failure or timeout of this step does not fail the run
    /// or block downstream `finally` dependents. `Some(false)` overrides a template.
    #[serde(default)]
    pub allow_failure: Option<bool>,
    /// Optional opaque string metadata attached to this step, merged over
    /// [`Defaults::meta`] and forwarded verbatim to [`Plan`](crate::Plan) and
    /// [`Report`](crate::Report) JSON.
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
    /// Optional runtime [`Guard`] evaluated before this step's command runs.
    #[serde(default)]
    pub guard: Option<Guard>,
    /// Optional dynamic fan-out ([`Foreach`]) discovering items at runtime and
    /// running this step's command in parallel for each item.
    #[serde(default)]
    pub foreach: Option<Foreach>,
}

impl FinallyStep {
    /// Splits this end-of-run step into its [`FinallyOn`] trigger and underlying [`Step`].
    fn into_step(self) -> (FinallyOn, Step) {
        (
            self.on,
            Step {
                use_templates: self.use_templates,
                with: self.with,
                run: self.run,
                exec: self.exec,
                files: self.files,
                needs: self.needs,
                follows: self.follows,
                pulls: self.pulls,
                after: self.after,
                dir: self.dir,
                env: self.env,
                timeout: self.timeout,
                retries: self.retries,
                matrix: self.matrix,
                allow_failure: self.allow_failure,
                meta: self.meta,
                guard: self.guard,
                foreach: self.foreach,
            },
        )
    }
}

/// Full unvalidated description passed to [`Steps::from_description`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Description {
    /// Named reusable file pattern sets (`[files]`).
    pub files: BTreeMap<String, Vec<String>>,
    /// Named reusable step groups (`[groups]`), referenced as `@name` in
    /// `needs`, `after`, other groups, and `only`.
    pub groups: BTreeMap<String, Vec<String>>,
    /// Shared default settings inherited by steps (`[defaults]`).
    pub defaults: Defaults,
    /// Composable step templates (`[template.<name>]`), applied via `use` and `with`.
    pub templates: BTreeMap<String, Template>,
    /// Main steps, keyed by name (`[step.<name>]`).
    pub steps: BTreeMap<String, Step>,
    /// End-of-run steps executed after the main phase, keyed by name (`[finally.<name>]`).
    pub finally: BTreeMap<String, FinallyStep>,
}

/// Fully resolved concrete definition of one step (with `[defaults]`,
/// `[template.*]`, `[groups]`, and `matrix` expanded), serializable as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ResolvedStep {
    /// Shell command(s) run in one `/bin/sh` (omitted from JSON when `exec` is used).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    /// Program and arguments run with no shell (omitted from JSON when `run` is used).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exec: Vec<String>,
    /// Resolved ordered file trigger patterns.
    #[serde(default)]
    pub files: Vec<String>,
    /// Concrete bidirectional prerequisites (`needs`, matrix names and `@group` expanded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// Concrete soft invalidating predecessors (`follows`, matrix names and `@group` expanded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<String>,
    /// Concrete pull-only prerequisites (`pulls`, matrix names and `@group` expanded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<String>,
    /// Concrete soft ordering gates (`after`, matrix names and `@group` expanded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// Effective working directory relative to the repository root, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Effective environment variables (`[defaults.env]` < templates < step).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Effective attempt timeout, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    /// Effective retry count (`0` when unset; omitted from JSON when `0`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub retries: u32,
    /// Whether failure or timeout is allowed (omitted from JSON when `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_failure: bool,
    /// Effective opaque metadata (`[defaults.meta]` < templates < step).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
    /// Effective runtime guard, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Guard>,
    /// Effective dynamic fan-out configuration, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreach: Option<Foreach>,
    /// End-of-run trigger when declared under `[finally.<name>]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finally_on: Option<FinallyOn>,
}

/// Complete resolved view of a validated description, returned by
/// [`Steps::resolved`] and printed by `cimple show`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Resolved {
    /// Wire-format schema version ([`SCHEMA_VERSION`]).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Concrete resolved steps keyed by step name.
    pub steps: BTreeMap<String, ResolvedStep>,
}

impl Resolved {
    /// Formats the resolved steps as pretty-printed JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Why a change needs a step, returned by [`Steps::needed`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Need<'a> {
    /// Changed files that directly matched the step's `files` rules, in input order.
    pub files: Vec<&'a str>,
    /// Changed files that directly matched the step's `guard.files` rules, in input order.
    pub guard_files: Vec<&'a str>,
    /// Affected upstream steps that directly invalidated this step through
    /// `needs` or `follows`, sorted by step name.
    pub invalidated_by: Vec<&'a str>,
    /// Required downstream steps that directly pulled this step in through
    /// `needs` or `pulls`, sorted by step name.
    pub steps: Vec<&'a str>,
    /// Whether this step has an unconditional runtime `guard` (no `guard.files`)
    /// that will execute inline before its command.
    pub guarded: bool,
    /// Whether this step has an undecided conditional `guard` (`guard.files`
    /// matched and cannot be bypassed statically).
    pub guard_pending: bool,
    /// Whether this step is required only if pending conditional guard(s)
    /// return `run` (not yet statically required under $R_0$).
    pub conditional: bool,
}

/// Complete offline or post-guard selection evaluation returned internally by
/// [`Steps::evaluate_selection`].
pub(crate) struct Evaluated<'a> {
    /// Selected steps (optimistic bound $R_{\max}$ when offline, or exact $R$
    /// once conditional guards are resolved).
    pub(crate) needed: BTreeMap<&'a str, Need<'a>>,
    /// Sorted names of steps in the exact undecided conditional guard set $U$
    /// (empty once conditional guards are resolved).
    pub(crate) pending_guards: Vec<&'a str>,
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

/// One piece of a template string scanned for `cimple`'s `{{param}}`
/// placeholders (`{{{{` is [`Segment::Escaped`] and unescapes to literal `{{`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Segment<'a> {
    Literal(&'a str),
    Escaped,
    Param(&'a str),
}

/// Scans `text` for `cimple`'s `{{param}}` placeholders where `param` matches
/// `valid_name`. `{{{{` yields [`Segment::Escaped`]; any other `{{...` (such as
/// `{{.Field}}` or `{{UPPER}}`) stays literal.
pub(crate) fn parse_template(text: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("{{") {
        if at > 0 {
            out.push(Segment::Literal(&rest[..at]));
        }
        let after = &rest[at + 2..];
        if let Some(more) = after.strip_prefix("{{") {
            out.push(Segment::Escaped);
            rest = more;
            continue;
        }
        if let Some(close) = after.find("}}") {
            let candidate = &after[..close];
            if valid_name(candidate) {
                out.push(Segment::Param(candidate));
                rest = &after[close + 2..];
                continue;
            }
        }
        out.push(Segment::Literal("{{"));
        rest = after;
    }
    if !rest.is_empty() {
        out.push(Segment::Literal(rest));
    }
    out
}

/// Substitutes `{{param}}` placeholders in `text` using `values`. When
/// `keep_escapes` is `true`, `{{{{` is kept as `{{{{` so a subsequent matrix
/// or `each` pass does not mistake it for a placeholder.
fn substitute_template(
    text: &str,
    values: &BTreeMap<String, String>,
    keep_escapes: bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    for seg in parse_template(text) {
        match seg {
            Segment::Literal(lit) => out.push_str(lit),
            Segment::Escaped => out.push_str(if keep_escapes { "{{{{" } else { "{{" }),
            Segment::Param(name) => match values.get(name) {
                Some(val) => out.push_str(val),
                None => {
                    out.push_str("{{");
                    out.push_str(name);
                    out.push_str("}}");
                }
            },
        }
    }
    out
}

/// Template metadata retained for compiling matrix steps into parameterized
/// `machine` definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TemplateSpec {
    /// Original `run` commands (still containing `{{param}}` placeholders).
    pub(crate) run: Vec<String>,
    /// Original `exec` arguments (still containing `{{param}}` placeholders).
    pub(crate) exec: Vec<String>,
    /// Sorted parameter names supplied by `matrix.rows` (empty when the matrix
    /// uses only independent axes).
    pub(crate) row_params: Vec<String>,
    /// Resolved timeout duration (including `[defaults]`).
    pub(crate) timeout: Option<Duration>,
    /// Resolved retry count (including `[defaults]`).
    pub(crate) retries: u32,
    /// Whether failure is allowed without failing the run or blocking dependents.
    pub(crate) allow_failure: bool,
}

/// Binding from one expanded concrete step back to its matrix template and
/// concrete parameter values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstanceBinding {
    pub(crate) template: String,
    pub(crate) args: BTreeMap<String, String>,
}

/// A validated collection of [`Step`] definitions, optional named file sets,
/// shared [`Defaults`], and expanded matrix templates.
///
/// Constructing a `Steps` value guarantees:
/// - At least one step is present.
/// - Every step, matrix template, matrix parameter, and file-set name matches
///   `[a-z][a-z0-9-]*`, and no step uses a reserved machine name (`check`,
///   `all`, `fail-fast`, `use`, `as`, `type`).
/// - Every matrix axis is non-empty with valid, non-colliding expanded step
///   names and no unknown `{{param}}` placeholders.
/// - Every step specifies exactly one of `run` or `exec`, with valid `dir`,
///   `env`, `timeout`, and `files` entries.
/// - Both `[files]` group references and the combined `needs` + `after` graph
///   are acyclic.
/// - All glob patterns are pre-compiled for linear-time matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    steps: BTreeMap<String, Step>,
    finally_on: BTreeMap<String, FinallyOn>,
    implicit_star: BTreeSet<String>,
    files: BTreeMap<String, Vec<String>>,
    groups: BTreeMap<String, Vec<String>>,
    defaults: Defaults,
    templates: BTreeMap<String, Vec<String>>,
    template_specs: BTreeMap<String, TemplateSpec>,
    bindings: BTreeMap<String, InstanceBinding>,
    rules: BTreeMap<String, Vec<Rule>>,
    guard_rules: BTreeMap<String, Vec<Rule>>,
    timeouts: BTreeMap<String, Duration>,
    guard_timeouts: BTreeMap<String, Duration>,
    guard_skips: BTreeMap<String, SkipOn>,
    foreach_timeouts: BTreeMap<String, Duration>,
    waits: Waits,
    inv_closure: Waits,
    pull_closure: Waits,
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
    /// main `[step.<name>]` definitions, and end-of-run `[finally.<name>]`
    /// definitions including any `matrix` expansions), resolving defaults and
    /// matrix templates onto concrete steps.
    ///
    /// Individual default, step, finally, matrix, and file-set errors are
    /// collected and reported all at once. Once all entries are valid on their
    /// own, cycles in `[files]` references and in the combined `needs` +
    /// `after` graph are checked.
    ///
    /// # Errors
    ///
    /// Returns every validation fault found, one sentence per issue.
    pub fn from_description(description: Description) -> Result<Steps, Vec<String>> {
        let Description {
            files,
            groups: raw_groups,
            defaults,
            templates: raw_templates,
            steps: raw_steps,
            finally: raw_finally,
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
            &defaults.meta,
            &mut wrong,
        );
        if raw_steps.is_empty() && raw_finally.is_empty() {
            wrong.push("no step is described".to_owned());
        }

        // Collect all raw names across both phases so collisions are caught cleanly.
        let mut all_raw_names: BTreeSet<String> = raw_steps.keys().cloned().collect();
        for name in raw_finally.keys() {
            if !all_raw_names.insert(name.clone()) {
                wrong.push(format!(
                    "`{name}` is declared in both `step` and `finally`: step names must be unique"
                ));
            }
        }

        // Convert `[finally.<name>]` entries into `(name, Option<FinallyOn>, Step)`
        // so both phases share one validation, template, and matrix expansion path.
        let mut raw_entries: Vec<(String, Option<FinallyOn>, Step)> = raw_steps
            .into_iter()
            .map(|(name, step)| (name, None, step))
            .collect();
        for (name, fstep) in raw_finally {
            let (on, step) = fstep.into_step();
            raw_entries.push((name, Some(on), step));
        }

        // Phase 0: validate `[template.<name>]` definitions, check inheritance
        // cycles and parameter usage, resolve templates onto raw steps, and
        // apply the implicit `files` rule.
        let (skip_step_checks, raw_implicit_star) =
            resolve_templates(&raw_templates, &mut raw_entries, &mut wrong);

        // Phase 1: validate raw step names and matrix definitions, and expand
        // matrix templates into concrete steps.
        let mut expanded: BTreeMap<String, Step> = BTreeMap::new();
        let mut finally_on: BTreeMap<String, FinallyOn> = BTreeMap::new();
        let mut implicit_star: BTreeSet<String> = BTreeSet::new();
        let mut matrix_templates: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut template_specs: BTreeMap<String, TemplateSpec> = BTreeMap::new();
        let mut bindings: BTreeMap<String, InstanceBinding> = BTreeMap::new();
        let mut owners: BTreeMap<String, String> = BTreeMap::new();
        let mut skip_cmd_check: BTreeSet<String> = BTreeSet::new();

        for (name, phase, step) in &raw_entries {
            if !valid_name(name) {
                wrong.push(format!(
                    "`{name}` is not a name for a step: a lowercase letter, then lowercase \
                     letters, digits and `-`"
                ));
            }
            if name == WHOLE || KEPT.contains(&name.as_str()) {
                wrong.push(format!(
                    "`{name}` is not a name for a step: the machine of the steps keeps it"
                ));
            }
            if skip_step_checks.contains(name) {
                continue;
            }
            let is_implicit_star = raw_implicit_star.contains(name);
            if step.matrix.is_empty() {
                if !owners.contains_key(name) {
                    owners.insert(name.clone(), name.clone());
                    if let Some(on) = *phase {
                        finally_on.insert(name.clone(), on);
                    }
                    if is_implicit_star {
                        implicit_star.insert(name.clone());
                    }
                    expanded.insert(name.clone(), step.clone());
                }
                continue;
            }

            if step.run.is_empty() && step.exec.is_empty() {
                wrong.push(format!("`{name}` has no command: give `run` or `exec`"));
                skip_cmd_check.insert(name.clone());
            } else if !step.run.is_empty() && !step.exec.is_empty() {
                wrong.push(format!(
                    "`{name}` gives both `run` and `exec`: give one only"
                ));
                skip_cmd_check.insert(name.clone());
            }
            let Some(checked) = check_matrix(name, step, &mut wrong) else {
                continue;
            };
            let combos: Vec<_> = expand_matrix(&checked)
                .into_iter()
                .filter(|combo| !is_excluded(&combo.labels, &step.matrix.exclude))
                .collect();
            if combos.is_empty() {
                wrong.push(format!(
                    "`{name}` excludes every combination in its `matrix`"
                ));
                continue;
            }
            let mut instances = Vec::with_capacity(combos.len());
            for combo in combos {
                let suffix = combo
                    .labels
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect::<Vec<_>>()
                    .join("-");
                let concrete_name = format!("{name}-{suffix}");
                if concrete_name == WHOLE || KEPT.contains(&concrete_name.as_str()) {
                    wrong.push(format!(
                        "`{name}` expands to `{concrete_name}`, which the machine of the steps \
                         keeps"
                    ));
                    continue;
                }
                if all_raw_names.contains(&concrete_name) {
                    wrong.push(format!(
                        "`{name}` expands to `{concrete_name}`, which collides with another step \
                         of that name"
                    ));
                    continue;
                }
                if let Some(other) = owners.get(&concrete_name) {
                    wrong.push(format!(
                        "`{name}` expands to `{concrete_name}`, which collides with `{other}`"
                    ));
                    continue;
                }
                let args = combo.args;
                let concrete = instantiate_step(step, &args);
                owners.insert(concrete_name.clone(), name.clone());
                instances.push(concrete_name.clone());
                if let Some(on) = *phase {
                    finally_on.insert(concrete_name.clone(), on);
                }
                if is_implicit_star {
                    implicit_star.insert(concrete_name.clone());
                }
                bindings.insert(
                    concrete_name.clone(),
                    InstanceBinding {
                        template: name.clone(),
                        args,
                    },
                );
                expanded.insert(concrete_name, concrete);
            }
            instances.sort();
            let resolved_timeout = step
                .timeout
                .as_deref()
                .or(defaults.timeout.as_deref())
                .and_then(parse_duration);
            let resolved_retries = step.retries.or(defaults.retries).unwrap_or(0);
            template_specs.insert(
                name.clone(),
                TemplateSpec {
                    run: step.run.clone(),
                    exec: step.exec.clone(),
                    row_params: checked.row_params,
                    timeout: resolved_timeout,
                    retries: resolved_retries,
                    allow_failure: step.allows_failure(),
                },
            );
            matrix_templates.insert(name.clone(), instances);
        }

        // Phase 2: validate `[groups]`, expand acyclic valid groups, and
        // validate concrete steps (collecting all faults together).
        let mut groups_valid = true;
        for (group, entries) in &raw_groups {
            if !valid_name(group) {
                wrong.push(format!(
                    "`{group}` is not a name for a step group: a lowercase letter, then lowercase \
                     letters, digits and `-`"
                ));
                groups_valid = false;
            }
            for entry in entries {
                if let Some(target) = entry.strip_prefix('@') {
                    if target.is_empty() || !raw_groups.contains_key(target) {
                        wrong.push(format!(
                            "`@{group}` includes `@{target}`, and no step group has that name"
                        ));
                        groups_valid = false;
                    }
                } else if !expanded.contains_key(entry) && !matrix_templates.contains_key(entry) {
                    wrong.push(format!(
                        "`@{group}` includes `{entry}`, and no step has that name"
                    ));
                    groups_valid = false;
                }
            }
        }

        let mut expanded_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if groups_valid {
            let step_group_refs: BTreeMap<String, Vec<String>> = raw_groups
                .iter()
                .map(|(name, entries)| {
                    let refs = entries
                        .iter()
                        .filter_map(|entry| entry.strip_prefix('@').map(str::to_owned))
                        .collect();
                    (name.clone(), refs)
                })
                .collect();
            match order::closure(&step_group_refs, "includes", "a step group includes itself") {
                Ok(step_group_closure) => {
                    let mut step_group_order: Vec<&String> = raw_groups.keys().collect();
                    step_group_order.sort_by_key(|name| step_group_closure[*name].len());
                    for group in step_group_order {
                        let mut members: BTreeSet<String> = BTreeSet::new();
                        for entry in &raw_groups[group] {
                            if let Some(target) = entry.strip_prefix('@') {
                                members.extend(expanded_groups[target].iter().cloned());
                            } else if let Some(instances) = matrix_templates.get(entry) {
                                members.extend(instances.iter().cloned());
                            } else {
                                members.insert(entry.clone());
                            }
                        }
                        expanded_groups.insert(group.clone(), members.into_iter().collect());
                    }
                }
                Err(loops) => wrong.push(loops),
            }
        }

        for (name, step) in &expanded {
            let skip_cmd = bindings
                .get(name)
                .is_some_and(|b| skip_cmd_check.contains(&b.template));
            wrong.extend(refused_concrete(
                name,
                step,
                &expanded,
                &matrix_templates,
                &raw_groups,
                &files,
                skip_cmd,
            ));
            let my_phase = finally_on.get(name).copied();
            for (verb, list) in [
                ("needs", &step.needs),
                ("follows", &step.follows),
                ("pulls", &step.pulls),
                ("comes after", &step.after),
            ] {
                let mut checked = BTreeSet::new();
                for raw_dep in list {
                    let concrete_deps: Vec<&str> = if let Some(group) = raw_dep.strip_prefix('@') {
                        expanded_groups
                            .get(group)
                            .map(|m| m.iter().map(String::as_str).collect())
                            .unwrap_or_default()
                    } else if let Some(instances) = matrix_templates.get(raw_dep) {
                        instances.iter().map(String::as_str).collect()
                    } else if expanded.contains_key(raw_dep) {
                        vec![raw_dep.as_str()]
                    } else {
                        Vec::new()
                    };
                    for dep in concrete_deps {
                        if !checked.insert(dep) {
                            continue;
                        }
                        match (my_phase, finally_on.get(dep).copied()) {
                            (None, Some(_)) => wrong.push(format!(
                                "`{name}` {verb} `{dep}`, which is a `finally` step"
                            )),
                            (Some(_), None) => wrong.push(format!(
                                "`{name}` is a `finally` step and cannot wait for main step `{dep}`"
                            )),
                            (Some(FinallyOn::Always), Some(FinallyOn::Failure)) => {
                                wrong.push(format!(
                                    "`{name}` (`on = \"always\"`) cannot wait for `{dep}` (`on = \
                                     \"failure\"`)"
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }

        // Expand `@group` and template names inside all 4 dependency lists.
        for step in expanded.values_mut() {
            step.needs = expand_refs(&step.needs, &matrix_templates, &expanded_groups);
            step.follows = expand_refs(&step.follows, &matrix_templates, &expanded_groups);
            step.pulls = expand_refs(&step.pulls, &matrix_templates, &expanded_groups);
            step.after = expand_refs(&step.after, &matrix_templates, &expanded_groups);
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

        let combined: BTreeMap<String, Vec<String>> = expanded
            .iter()
            .map(|(name, step)| {
                let mut edges = step.needs.clone();
                edges.extend(step.follows.iter().cloned());
                edges.extend(step.pulls.iter().cloned());
                edges.extend(step.after.iter().cloned());
                (name.clone(), edges)
            })
            .collect();
        let waits = order::waits(&combined).map_err(|loops| vec![loops])?;
        let inv_edges: BTreeMap<String, Vec<String>> = expanded
            .iter()
            .map(|(name, step)| {
                let mut edges = step.needs.clone();
                edges.extend(step.follows.iter().cloned());
                (name.clone(), edges)
            })
            .collect();
        let inv_closure = order::closure(&inv_edges, "follows", "a step follows itself")
            .map_err(|loops| vec![loops])?;
        let pull_edges: BTreeMap<String, Vec<String>> = expanded
            .iter()
            .map(|(name, step)| {
                let mut edges = step.needs.clone();
                edges.extend(step.pulls.iter().cloned());
                (name.clone(), edges)
            })
            .collect();
        let pull_closure = order::closure(&pull_edges, "pulls", "a step pulls itself")
            .map_err(|loops| vec![loops])?;

        let mut timeouts = BTreeMap::new();
        let mut guard_timeouts = BTreeMap::new();
        let mut guard_skips = BTreeMap::new();
        let mut foreach_timeouts = BTreeMap::new();
        for (name, step) in &mut expanded {
            if step.dir.is_none() {
                step.dir = defaults.dir.clone();
            }
            if !defaults.env.is_empty() {
                let mut merged = defaults.env.clone();
                merged.extend(std::mem::take(&mut step.env));
                step.env = merged;
            }
            if !defaults.meta.is_empty() {
                let mut merged = defaults.meta.clone();
                merged.extend(std::mem::take(&mut step.meta));
                step.meta = merged;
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
            if let Some(guard) = &step.guard {
                if let Some(raw) = &guard.timeout
                    && let Some(duration) = parse_duration(raw)
                {
                    guard_timeouts.insert(name.clone(), duration);
                }
                let mut unused = Vec::new();
                guard_skips.insert(
                    name.clone(),
                    parse_skip_on(name, &guard.skip_on, &mut unused),
                );
            }
            if let Some(foreach) = &step.foreach
                && let Some(raw) = &foreach.timeout
                && let Some(duration) = parse_duration(raw)
            {
                foreach_timeouts.insert(name.clone(), duration);
            }
        }

        let rules = expanded
            .iter()
            .map(|(name, step)| {
                (
                    name.clone(),
                    compile_entries(step.file_patterns(), &compiled_groups),
                )
            })
            .collect();
        let guard_rules = expanded
            .iter()
            .filter_map(|(name, step)| {
                let guard = step.guard.as_ref()?;
                (!guard.files.is_empty()).then(|| {
                    (
                        name.clone(),
                        compile_entries(&guard.files, &compiled_groups),
                    )
                })
            })
            .collect();
        Ok(Steps {
            steps: expanded,
            finally_on,
            implicit_star,
            files,
            groups: expanded_groups,
            defaults,
            templates: matrix_templates,
            template_specs,
            bindings,
            rules,
            guard_rules,
            timeouts,
            guard_timeouts,
            guard_skips,
            foreach_timeouts,
            waits,
            inv_closure,
            pull_closure,
        })
    }

    /// Returns the validated concrete steps (both main and `finally`, with
    /// [`Defaults`] and `matrix` templates resolved), keyed by step name.
    pub fn all(&self) -> &BTreeMap<String, Step> {
        &self.steps
    }

    /// Returns the [`FinallyOn`] trigger for `step` if it was declared under
    /// `[finally.<name>]`, or `None` for normal `[step.<name>]` steps.
    pub fn finally_on(&self, step: &str) -> Option<FinallyOn> {
        self.finally_on.get(step).copied()
    }

    /// Returns the validated named file sets (`[files]`), keyed by name.
    pub fn files(&self) -> &BTreeMap<String, Vec<String>> {
        &self.files
    }

    /// Returns the expanded named step groups (`[groups]`), mapping each group
    /// name to its sorted concrete step names.
    pub fn groups(&self) -> &BTreeMap<String, Vec<String>> {
        &self.groups
    }

    /// Returns the validated shared step defaults (`[defaults]`).
    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// Returns each matrix template name mapped to its sorted concrete step names.
    pub fn templates(&self) -> &BTreeMap<String, Vec<String>> {
        &self.templates
    }

    /// Expands an `only` filter (step names, matrix names, and `@group`
    /// references) into concrete step names, returning `Ok(None)` when `only`
    /// is empty or `Err` listing every unknown entry.
    pub(crate) fn resolve_only<'a>(
        &self,
        only: impl IntoIterator<Item = &'a str>,
    ) -> Result<Option<BTreeSet<&str>>, Vec<String>> {
        let mut wrong = Vec::new();
        let mut has_only = false;
        let mut filter: BTreeSet<&str> = BTreeSet::new();
        for name in only {
            has_only = true;
            if let Some(group) = name.strip_prefix('@') {
                if let Some(members) = self.groups.get(group) {
                    for member in members {
                        filter.insert(member.as_str());
                    }
                } else {
                    wrong.push(format!(
                        "`only` names `@{group}`, and no step group has that name"
                    ));
                }
            } else if let Some((known, _)) = self.steps.get_key_value(name) {
                filter.insert(known.as_str());
            } else if let Some(instances) = self.templates.get(name) {
                for instance in instances {
                    filter.insert(instance.as_str());
                }
            } else {
                wrong.push(format!("`only` names `{name}`, and no step has that name"));
            }
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }
        Ok(has_only.then_some(filter))
    }

    /// Returns a JSON-serializable [`Resolved`] view of every concrete step
    /// (with `[defaults]`, `[template.*]`, `[groups]`, and `matrix` expanded),
    /// optionally restricted to `only`.
    ///
    /// # Errors
    ///
    /// Returns an error listing every unknown name in `only`.
    pub fn resolved<'a>(
        &self,
        only: impl IntoIterator<Item = &'a str>,
    ) -> Result<Resolved, Vec<String>> {
        let filter = self.resolve_only(only)?;
        let steps = self
            .steps
            .iter()
            .filter(|(name, _)| filter.as_ref().is_none_or(|f| f.contains(name.as_str())))
            .map(|(name, step)| {
                (
                    name.clone(),
                    ResolvedStep {
                        run: step.run.clone(),
                        exec: step.exec.clone(),
                        files: step.file_patterns().to_vec(),
                        needs: step.needs.clone(),
                        follows: step.follows.clone(),
                        pulls: step.pulls.clone(),
                        after: step.after.clone(),
                        dir: step.dir.clone(),
                        env: step.env.clone(),
                        timeout: step.timeout.clone(),
                        retries: step.retries.unwrap_or(0),
                        allow_failure: step.allows_failure(),
                        meta: step.meta.clone(),
                        guard: step.guard.clone(),
                        foreach: step.foreach.clone(),
                        finally_on: self.finally_on(name),
                    },
                )
            })
            .collect();
        Ok(Resolved {
            schema_version: SCHEMA_VERSION,
            steps,
        })
    }

    /// Returns the matrix instance binding for `step`, if it came from a template.
    pub(crate) fn binding(&self, step: &str) -> Option<&InstanceBinding> {
        self.bindings.get(step)
    }

    /// Returns the original template specification for `template`.
    pub(crate) fn template_spec(&self, template: &str) -> Option<&TemplateSpec> {
        self.template_specs.get(template)
    }

    /// Parsed timeout duration for a step, if set.
    pub(crate) fn timeout(&self, name: &str) -> Option<Duration> {
        self.timeouts.get(name).copied()
    }

    /// Parsed timeout duration for a step's guard, if set.
    pub(crate) fn guard_timeout(&self, name: &str) -> Option<Duration> {
        self.guard_timeouts.get(name).copied()
    }

    /// Validated `skip_on` rules for a step's guard, if guarded.
    pub(crate) fn guard_skip(&self, name: &str) -> Option<&SkipOn> {
        self.guard_skips.get(name)
    }

    /// Parsed timeout duration for a step's `foreach` discovery command, if set.
    pub(crate) fn foreach_timeout(&self, name: &str) -> Option<Duration> {
        self.foreach_timeouts.get(name).copied()
    }

    /// Whether `name` declares an unconditional guard (a `guard` with empty `guard.files`).
    pub(crate) fn has_unconditional_guard(&self, name: &str) -> bool {
        self.steps
            .get(name)
            .and_then(|step| step.guard.as_ref())
            .is_some_and(|guard| guard.files.is_empty())
    }

    /// Every step that each step waits for across all four dependency edges
    /// (`needs`, `follows`, `pulls`, `after`), transitively.
    pub(crate) fn waits(&self) -> &Waits {
        &self.waits
    }

    /// Every step that each step pulls transitively through `needs` and `pulls`.
    pub(crate) fn pulls_closure(&self) -> &Waits {
        &self.pull_closure
    }

    /// Evaluates the pure boolean two-pass selection equations (`L`, Pass 1 `D`
    /// along `needs`/`follows`, Pass 2 `R` along `needs`/`pulls`), computing
    /// either:
    /// - Offline (`guard_results = None`): the static lower bound `R_0`, the
    ///   exact undecided conditional guard set `U` (filtered by `only`
    ///   reachability), and the optimistic bound `R_max` assuming `U` triggers.
    /// - Post-guard (`guard_results = Some(resolved)`): the exact final set `R`
    ///   using the resolved conditional guard outcomes (`pending_guards` empty).
    pub(crate) fn evaluate_selection<'a>(
        &'a self,
        changed: &'a [String],
        only: Option<&BTreeSet<&'a str>>,
        guard_results: Option<&BTreeMap<String, bool>>,
        prior_main_activity: bool,
    ) -> Evaluated<'a> {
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
        let mut guard_matched: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
        for (name, rules) in &self.guard_rules {
            let files: Vec<&'a str> = paths
                .iter()
                .filter_map(|(file, chars)| matcher.matches_rules(rules, chars).then_some(*file))
                .collect();
            if !files.is_empty() {
                guard_matched.insert(name.as_str(), files);
            }
        }

        let two_pass = |local_dirty: &BTreeSet<&'a str>, force_main_active: bool| {
            // Main phase: Pass 1 (downstream along I = needs U follows),
            // then Pass 2 (upstream pull along P = needs U pulls).
            let mut affected: BTreeSet<&'a str> = BTreeSet::new();
            let mut required: BTreeSet<&'a str> = BTreeSet::new();

            let mut main_affected: BTreeSet<&'a str> = BTreeSet::new();
            for name in self.steps.keys() {
                let s = name.as_str();
                if self.finally_on.contains_key(s) {
                    continue;
                }
                if local_dirty.contains(s)
                    || self.inv_closure[s]
                        .iter()
                        .any(|u| local_dirty.contains(u.as_str()))
                {
                    main_affected.insert(s);
                }
            }
            let mut main_required: BTreeSet<&'a str> = main_affected.clone();
            for &d in &main_affected {
                for u in &self.pull_closure[d] {
                    if let Some((key, _)) = self.steps.get_key_value(u.as_str()) {
                        main_required.insert(key.as_str());
                    }
                }
            }
            affected.extend(&main_affected);
            required.extend(&main_required);

            // Finally phase: suppress implicit `["**"]` when zero main steps
            // actually ran (or failed).
            let main_active = force_main_active || !main_required.is_empty();
            let mut fin_local: BTreeSet<&'a str> = BTreeSet::new();
            for name in self.steps.keys() {
                let s = name.as_str();
                if !self.finally_on.contains_key(s) {
                    continue;
                }
                if local_dirty.contains(s) && (main_active || !self.implicit_star.contains(s)) {
                    fin_local.insert(s);
                }
            }
            let mut fin_affected: BTreeSet<&'a str> = BTreeSet::new();
            for name in self.steps.keys() {
                let s = name.as_str();
                if !self.finally_on.contains_key(s) {
                    continue;
                }
                if fin_local.contains(s)
                    || self.inv_closure[s]
                        .iter()
                        .any(|u| fin_local.contains(u.as_str()))
                {
                    fin_affected.insert(s);
                }
            }
            let mut fin_required: BTreeSet<&'a str> = fin_affected.clone();
            for &d in &fin_affected {
                for u in &self.pull_closure[d] {
                    if let Some((key, _)) = self.steps.get_key_value(u.as_str()) {
                        fin_required.insert(key.as_str());
                    }
                }
            }
            affected.extend(&fin_affected);
            required.extend(&fin_required);
            (affected, required)
        };

        let (affected_final, required_final, required_static, pending_set) = if let Some(resolved) =
            guard_results
        {
            let mut local: BTreeSet<&'a str> = matched.keys().copied().collect();
            for (name, &passed) in resolved {
                if passed
                    && let Some((key, _)) = self.steps.get_key_value(name.as_str())
                    && guard_matched.contains_key(key.as_str())
                {
                    local.insert(key.as_str());
                }
            }
            let (aff, req) = two_pass(&local, prior_main_activity);
            (aff, req.clone(), req, BTreeSet::new())
        } else {
            let local_0: BTreeSet<&'a str> = matched.keys().copied().collect();
            let (_aff_0, req_0) = two_pass(&local_0, prior_main_activity);
            let main_0_empty =
                !prior_main_activity && !req_0.iter().any(|s| !self.finally_on.contains_key(*s));
            let has_unreq_implicit_finally_in_scope = main_0_empty
                && self.implicit_star.iter().any(|f| {
                    let fs = f.as_str();
                    self.finally_on.contains_key(fs)
                        && matched.contains_key(fs)
                        && !req_0.contains(fs)
                        && only.is_none_or(|o| {
                            o.iter().any(|&x| {
                                !req_0.contains(x)
                                    && (x == fs
                                        || self.inv_closure.iter().any(|(d, ancs)| {
                                            (d.as_str() == fs || ancs.contains(fs))
                                                && (d.as_str() == x
                                                    || self.pull_closure[d.as_str()].contains(x))
                                        }))
                            })
                        })
                });

            // Exact bypass theorem (MODEL.md §3):
            // s in U iff G(s) != {} && m_G(s) == 1 && exists d >=_I s with R_0(d) == 0
            // (with --only: exists x in only with x <=_P d && R_0(x) == 0,
            //  or s is a main step unlocking an implicit `finally` step in scope).
            let mut undecided: BTreeSet<&'a str> = BTreeSet::new();
            for &s in guard_matched.keys() {
                let unlocks_implicit_finally =
                    !self.finally_on.contains_key(s) && has_unreq_implicit_finally_in_scope;
                let can_change_required = unlocks_implicit_finally
                    || self.steps.keys().any(|d_key| {
                        let d = d_key.as_str();
                        let s_le_i_d = d == s || self.inv_closure[d].contains(s);
                        if !s_le_i_d {
                            return false;
                        }
                        match only {
                            None => !req_0.contains(d),
                            Some(only_set) => only_set.iter().any(|&x| {
                                !req_0.contains(x) && (x == d || self.pull_closure[d].contains(x))
                            }),
                        }
                    });
                if can_change_required {
                    undecided.insert(s);
                }
            }

            let mut local_max = local_0;
            local_max.extend(&undecided);
            let (aff_max, req_max) = two_pass(&local_max, prior_main_activity);
            (aff_max, req_max, req_0, undecided)
        };

        // Compute direct invalidators (Pass 1) and direct pullers (Pass 2) for explanations.
        let mut invalidated_by: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
        let mut pulled_by: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
        for &s in &required_final {
            let step = &self.steps[s];
            for u_name in step.needs.iter().chain(&step.follows) {
                let u = self
                    .steps
                    .get_key_value(u_name.as_str())
                    .expect("validated")
                    .0
                    .as_str();
                if affected_final.contains(u) {
                    invalidated_by.entry(s).or_default().insert(u);
                }
            }
            for u_name in step.needs.iter().chain(&step.pulls) {
                let u = self
                    .steps
                    .get_key_value(u_name.as_str())
                    .expect("validated")
                    .0
                    .as_str();
                if required_final.contains(u) && !affected_final.contains(u) {
                    pulled_by.entry(u).or_default().insert(s);
                }
            }
        }

        let needed = required_final
            .into_iter()
            .map(|name| {
                let files = matched.get(name).cloned().unwrap_or_default();
                let guard_files = guard_matched.get(name).cloned().unwrap_or_default();
                let inv: Vec<&'a str> = invalidated_by
                    .remove(name)
                    .map(|set| set.into_iter().collect())
                    .unwrap_or_default();
                let steps: Vec<&'a str> = pulled_by
                    .remove(name)
                    .map(|set| set.into_iter().collect())
                    .unwrap_or_default();
                let guarded = self.has_unconditional_guard(name);
                let guard_pending = pending_set.contains(name);
                let conditional = !required_static.contains(name);
                (
                    name,
                    Need {
                        files,
                        guard_files,
                        invalidated_by: inv,
                        steps,
                        guarded,
                        guard_pending,
                        conditional,
                    },
                )
            })
            .collect();
        let pending_guards = pending_set.into_iter().collect();
        Evaluated {
            needed,
            pending_guards,
        }
    }

    /// Determines which steps a change needs from repository-relative file
    /// paths (`/`-separated) using the two-pass selection equations:
    /// - Pass 1 propagates local file (and pending conditional guard) matches
    ///   downstream along `needs` and `follows`.
    /// - Pass 2 pulls prerequisites upstream along `needs` and `pulls` without
    ///   re-triggering Pass 1.
    ///
    /// For full topological ordering, parallel waves, undecided conditional
    /// guard tracking, and `only` subsetting, see [`Steps::plan`].
    pub fn needed<'a>(&'a self, changed: &'a [String]) -> BTreeMap<&'a str, Need<'a>> {
        self.evaluate_selection(changed, None, None, false).needed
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

/// Whether `suffix` is a valid lowercase step-name suffix (`a-z`, `0-9`, `-`, non-empty).
fn valid_suffix(suffix: &str) -> bool {
    !suffix.is_empty()
        && suffix
            .chars()
            .all(|one| one.is_ascii_lowercase() || one.is_ascii_digit() || one == '-')
}

/// Whether `field` is a valid `each.fields` record field name usable directly
/// in `machine` record definitions and `{{ITEM.field}}` interpolation
/// (lowercase letter followed by lowercase letters/digits, not `use`/`as`/`type`).
fn valid_record_field(field: &str) -> bool {
    let mut chars = field.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|one| one.is_ascii_lowercase() || one.is_ascii_digit())
        && !matches!(field, "use" | "as" | "type")
}

/// Validated matrix axes and coupled rows ready for expansion.
struct CheckedMatrix {
    axes: Vec<(String, Vec<(String, String)>)>,
    rows: Vec<(String, BTreeMap<String, String>)>,
    row_params: Vec<String>,
}

/// One expanded combination from a step's matrix: ordered `(dimension, label)`
/// pairs (forming the step suffix and checked by `exclude`) plus the resolved
/// `param -> value` substitution map.
struct MatrixCombo {
    labels: Vec<(String, String)>,
    args: BTreeMap<String, String>,
}

/// Validates a `matrix`'s axes, coupled `rows`, and `exclude` structure,
/// returning validated expansion data and known matrix parameter names when
/// sound. When `allow_template_values` is `true` (on a `[template.*]` before
/// template parameter substitution), unlabeled `Values` entries containing
/// `{{...}}` defer suffix validation until step instantiation.
fn check_matrix_structure<'a>(
    owner: &str,
    matrix: &'a Matrix,
    allow_template_values: bool,
    wrong: &mut Vec<String>,
) -> (Option<CheckedMatrix>, BTreeSet<&'a str>) {
    let mut ok = true;
    if matrix.axes.is_empty() && matrix.rows.is_empty() && !matrix.exclude.is_empty() {
        wrong.push(format!(
            "{owner} gives `matrix.exclude` with no matrix axes or rows"
        ));
        return (None, BTreeSet::new());
    }
    let mut axes = Vec::with_capacity(matrix.axes.len());
    let mut labels_by_dim: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut dynamic_value_dims: BTreeSet<&str> = BTreeSet::new();
    let mut known_params: BTreeSet<&str> = BTreeSet::new();
    for (param, axis) in &matrix.axes {
        if !matrix.rows.is_empty() && param == "rows" {
            wrong.push(format!(
                "{owner} cannot use `rows` as a matrix axis name when `matrix.rows` is set"
            ));
            ok = false;
        } else if !valid_name(param) {
            wrong.push(format!(
                "{owner} has matrix parameter `{param}`, which is not a valid name: a lowercase \
                 letter, then lowercase letters, digits and `-`"
            ));
            ok = false;
        } else {
            known_params.insert(param.as_str());
        }
        let mut valid_labels = BTreeSet::new();
        let pairs: Vec<(String, String)> = match axis {
            MatrixAxis::Values(list) => {
                if list.is_empty() {
                    wrong.push(format!("{owner} has an empty matrix axis `{param}`"));
                    ok = false;
                }
                let mut seen = BTreeSet::new();
                let mut out = Vec::with_capacity(list.len());
                for val in list {
                    if allow_template_values && val.contains("{{") {
                        dynamic_value_dims.insert(param.as_str());
                        out.push((val.clone(), val.clone()));
                    } else if !valid_suffix(val) {
                        wrong.push(format!(
                            "{owner} has matrix value `{val}` for `{param}`, which is not a \
                             valid step suffix (lowercase letters, digits and `-`); use a \
                             labeled table for other values"
                        ));
                        ok = false;
                    } else if !seen.insert(val.as_str()) {
                        wrong.push(format!(
                            "{owner} lists matrix value `{val}` more than once for `{param}`"
                        ));
                        ok = false;
                    } else {
                        valid_labels.insert(val.as_str());
                        out.push((val.clone(), val.clone()));
                    }
                }
                out
            }
            MatrixAxis::Labeled(map) => {
                if map.is_empty() {
                    wrong.push(format!("{owner} has an empty matrix axis `{param}`"));
                    ok = false;
                }
                let mut out = Vec::with_capacity(map.len());
                for (label, val) in map {
                    if !valid_suffix(label) {
                        wrong.push(format!(
                            "{owner} has matrix label `{label}` for `{param}`, which is not a \
                             valid step suffix (lowercase letters, digits and `-`)"
                        ));
                        ok = false;
                    } else {
                        valid_labels.insert(label.as_str());
                        out.push((label.clone(), val.clone()));
                    }
                }
                out
            }
        };
        labels_by_dim.insert(param.as_str(), valid_labels);
        axes.push((param.clone(), pairs));
    }

    let mut rows = Vec::with_capacity(matrix.rows.len());
    let mut row_param_set: BTreeSet<&str> = BTreeSet::new();
    if !matrix.rows.is_empty() {
        let mut valid_row_labels = BTreeSet::new();
        let mut bad_row_params = BTreeSet::new();
        let mut colliding_params = BTreeSet::new();
        for (label, fields) in &matrix.rows {
            if !valid_suffix(label) {
                wrong.push(format!(
                    "{owner} has matrix row `{label}`, which is not a valid step suffix \
                     (lowercase letters, digits and `-`)"
                ));
                ok = false;
            } else {
                valid_row_labels.insert(label.as_str());
            }
            if fields.is_empty() {
                wrong.push(format!("{owner} has an empty matrix row `{label}`"));
                ok = false;
            }
            for param in fields.keys() {
                if param == "rows" {
                    if bad_row_params.insert(param.as_str()) {
                        wrong.push(format!(
                            "{owner} uses `rows` as a matrix parameter name, which is reserved \
                             for `matrix.rows`"
                        ));
                    }
                    ok = false;
                } else if !valid_name(param) {
                    if bad_row_params.insert(param.as_str()) {
                        wrong.push(format!(
                            "{owner} has matrix parameter `{param}`, which is not a valid name: \
                             a lowercase letter, then lowercase letters, digits and `-`"
                        ));
                    }
                    ok = false;
                } else if matrix.axes.contains_key(param) {
                    if colliding_params.insert(param.as_str()) {
                        wrong.push(format!(
                            "{owner} uses `{param}` in both `matrix` axes and `matrix.rows`"
                        ));
                    }
                    ok = false;
                } else {
                    row_param_set.insert(param.as_str());
                    known_params.insert(param.as_str());
                }
            }
            rows.push((label.clone(), fields.clone()));
        }
        // Every row must declare the exact same set of parameter keys.
        for (label, fields) in &matrix.rows {
            if fields.is_empty() {
                continue;
            }
            for &param in &row_param_set {
                if !fields.contains_key(param) {
                    wrong.push(format!(
                        "{owner} matrix row `{label}` is missing parameter `{param}`"
                    ));
                    ok = false;
                }
            }
        }
        labels_by_dim.insert("rows", valid_row_labels);
    }

    for (excl_name, entry) in &matrix.exclude {
        if !valid_name(excl_name) {
            wrong.push(format!(
                "{owner} has matrix exclusion `{excl_name}`, which is not a valid name: a \
                 lowercase letter, then lowercase letters, digits and `-`"
            ));
            ok = false;
        }
        if entry.is_empty() {
            wrong.push(format!(
                "{owner} has an empty entry `{excl_name}` in `matrix.exclude`"
            ));
            ok = false;
            continue;
        }
        for (dim_name, label) in entry {
            match labels_by_dim.get(dim_name.as_str()) {
                None => {
                    wrong.push(format!(
                        "{owner} excludes `{dim_name}`, which is not a parameter in its `matrix`"
                    ));
                    ok = false;
                }
                Some(labels)
                    if !dynamic_value_dims.contains(dim_name.as_str())
                        && !labels.contains(label.as_str()) =>
                {
                    wrong.push(format!(
                        "{owner} excludes `{dim_name} = \"{label}\"`, which is not a label of \
                         `{dim_name}`"
                    ));
                    ok = false;
                }
                Some(_) => {}
            }
        }
    }

    let checked = CheckedMatrix {
        axes,
        rows,
        row_params: row_param_set.into_iter().map(str::to_owned).collect(),
    };
    if ok && allow_template_values && dynamic_value_dims.is_empty() {
        let surviving = expand_matrix(&checked)
            .into_iter()
            .filter(|combo| !is_excluded(&combo.labels, &matrix.exclude))
            .count();
        if surviving == 0 {
            wrong.push(format!(
                "{owner} excludes every combination in its `matrix`"
            ));
            ok = false;
        }
    }
    (ok.then_some(checked), known_params)
}

/// Validates a step's `matrix` axes, coupled `rows`, `exclude` entries, and
/// placeholder references, returning validated expansion data when sound.
fn check_matrix(name: &str, step: &Step, wrong: &mut Vec<String>) -> Option<CheckedMatrix> {
    let owner = format!("`{name}`");
    let (checked, known_params) = check_matrix_structure(&owner, &step.matrix, false, wrong);
    if step.matrix.axes.is_empty() && step.matrix.rows.is_empty() {
        return None;
    }
    let mut ok = checked.is_some();

    // Dynamic `foreach` parameters cannot collide with static `matrix` parameters,
    // and are allowed inside `step.run` / `step.exec` when `foreach` is set.
    let mut foreach_params: BTreeSet<&str> = BTreeSet::new();
    if let Some(foreach) = &step.foreach {
        for param in foreach.param_names() {
            if known_params.contains(param) {
                wrong.push(format!(
                    "`{name}` uses `{param}` in both `matrix` and `foreach`"
                ));
                ok = false;
            } else {
                foreach_params.insert(param);
            }
        }
    }

    // Check every `{{param}}` placeholder used in template fields against known parameters.
    let mut bad_params: BTreeSet<&str> = BTreeSet::new();
    for text in step.run.iter().chain(&step.exec) {
        for seg in parse_template(text) {
            if let Segment::Param(p) = seg
                && !known_params.contains(p)
                && !foreach_params.contains(p)
                && bad_params.insert(p)
            {
                wrong.push(format!(
                    "`{name}` references `{{{{{p}}}}}`, which is not in its `matrix`"
                ));
                ok = false;
            }
        }
    }
    for text in step_non_cmd_texts(step) {
        for seg in parse_template(text) {
            if let Segment::Param(p) = seg
                && !known_params.contains(p)
                && bad_params.insert(p)
            {
                wrong.push(format!(
                    "`{name}` references `{{{{{p}}}}}`, which is not in its `matrix`"
                ));
                ok = false;
            }
        }
    }
    if ok { checked } else { None }
}

/// Whether `labels` matches any `exclude` entry (partial or exact `dim -> label`).
fn is_excluded(
    labels: &[(String, String)],
    exclude: &BTreeMap<String, BTreeMap<String, String>>,
) -> bool {
    exclude.values().any(|rule| {
        rule.iter()
            .all(|(dim, label)| labels.iter().any(|(d, l)| d == dim && l == label))
    })
}

/// Expands validated matrix axes and/or coupled rows into ordered combinations.
fn expand_matrix(checked: &CheckedMatrix) -> Vec<MatrixCombo> {
    let mut acc: Vec<MatrixCombo> = vec![MatrixCombo {
        labels: Vec::new(),
        args: BTreeMap::new(),
    }];
    for (param, pairs) in &checked.axes {
        let mut next = Vec::with_capacity(acc.len() * pairs.len());
        for prefix in &acc {
            for (label, value) in pairs {
                let mut labels = prefix.labels.clone();
                labels.push((param.clone(), label.clone()));
                let mut args = prefix.args.clone();
                args.insert(param.clone(), value.clone());
                next.push(MatrixCombo { labels, args });
            }
        }
        acc = next;
    }
    if !checked.rows.is_empty() {
        let mut next = Vec::with_capacity(acc.len() * checked.rows.len());
        for prefix in &acc {
            for (row_label, row_fields) in &checked.rows {
                let mut labels = prefix.labels.clone();
                labels.push(("rows".to_owned(), row_label.clone()));
                let mut args = prefix.args.clone();
                args.extend(row_fields.iter().map(|(k, v)| (k.clone(), v.clone())));
                next.push(MatrixCombo { labels, args });
            }
        }
        acc = next;
    }
    acc
}

/// Iterates over every non-command string field on `step` that supports
/// `{{param}}` substitution (`files`, `needs`, `follows`, `pulls`, `after`,
/// `dir`, `env` values, `meta` values, `guard` strings, and `foreach`
/// discovery commands).
fn step_non_cmd_texts(step: &Step) -> impl Iterator<Item = &str> {
    let guard_texts = step.guard.iter().flat_map(|g| {
        g.run
            .iter()
            .chain(&g.exec)
            .chain(&g.files)
            .chain(&g.skip_on)
    });
    let foreach_texts = step
        .foreach
        .iter()
        .flat_map(|e| e.run.iter().chain(&e.exec));
    step.file_patterns()
        .iter()
        .chain(&step.needs)
        .chain(&step.follows)
        .chain(&step.pulls)
        .chain(&step.after)
        .chain(step.dir.iter())
        .chain(step.env.values())
        .chain(step.meta.values())
        .chain(guard_texts)
        .chain(foreach_texts)
        .map(String::as_str)
}

/// Appends unique items from `more` onto `dst`, preserving first-seen order.
fn extend_unique(dst: &mut Vec<String>, more: &[String]) {
    for item in more {
        if !dst.iter().any(|existing| existing == item) {
            dst.push(item.clone());
        }
    }
}

/// Collects every matrix parameter name declared by `matrix` (axis names and
/// coupled row parameter keys).
fn matrix_param_names(matrix: &Matrix) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = matrix.axes.keys().cloned().collect();
    for row in matrix.rows.values() {
        out.extend(row.keys().cloned());
    }
    out
}

/// Iterates over every value string inside `matrix` (`axes` values and `rows`
/// parameter values) that may hold template `{{param}}` placeholders.
fn matrix_value_texts(matrix: &Matrix) -> impl Iterator<Item = &str> {
    let axis_vals = matrix.axes.values().flat_map(|axis| match axis {
        MatrixAxis::Values(list) => list.iter().collect::<Vec<_>>(),
        MatrixAxis::Labeled(map) => map.values().collect::<Vec<_>>(),
    });
    let row_vals = matrix.rows.values().flat_map(|row| row.values());
    axis_vals.chain(row_vals).map(String::as_str)
}

/// Whether `text` contains a `{{param}}` placeholder naming `target`.
fn references_param(text: &str, target: &str) -> bool {
    parse_template(text)
        .into_iter()
        .any(|seg| matches!(seg, Segment::Param(p) if p == target))
}

/// Substitutes template `args` across every value string inside `matrix`.
fn substitute_matrix(
    matrix: &Matrix,
    args: &BTreeMap<String, String>,
    keep_escapes: bool,
) -> Matrix {
    let sub = |text: &String| substitute_template(text, args, keep_escapes);
    Matrix {
        axes: matrix
            .axes
            .iter()
            .map(|(k, axis)| {
                let next = match axis {
                    MatrixAxis::Values(list) => MatrixAxis::Values(list.iter().map(sub).collect()),
                    MatrixAxis::Labeled(map) => {
                        MatrixAxis::Labeled(map.iter().map(|(l, v)| (l.clone(), sub(v))).collect())
                    }
                };
                (k.clone(), next)
            })
            .collect(),
        rows: matrix
            .rows
            .iter()
            .map(|(label, row)| {
                (
                    label.clone(),
                    row.iter().map(|(k, v)| (k.clone(), sub(v))).collect(),
                )
            })
            .collect(),
        exclude: matrix.exclude.clone(),
    }
}

/// Shared view of fields merged from a [`Template`] or [`Step`] layer.
struct Layer<'a> {
    run: &'a [String],
    exec: &'a [String],
    files: Option<&'a [String]>,
    needs: &'a [String],
    follows: &'a [String],
    pulls: &'a [String],
    after: &'a [String],
    dir: Option<&'a str>,
    env: &'a BTreeMap<String, String>,
    timeout: Option<&'a str>,
    retries: Option<u32>,
    matrix: &'a Matrix,
    allow_failure: Option<bool>,
    meta: &'a BTreeMap<String, String>,
    guard: Option<&'a Guard>,
    foreach: Option<&'a Foreach>,
}

/// Merges one template or step layer onto `acc`:
/// - scalars and sub-tables (`dir`, `timeout`, `retries`, `matrix`,
///   `allow_failure`, `guard`, `foreach`, and `run`/`exec` replacement) override;
/// - maps (`env`, `meta`) merge by key;
/// - lists (`files`, `needs`, `follows`, `pulls`, `after`) append in order.
fn merge_layer(acc: &mut Step, layer: Layer<'_>) {
    match (!layer.run.is_empty(), !layer.exec.is_empty()) {
        (true, true) => {
            acc.run = layer.run.to_vec();
            acc.exec = layer.exec.to_vec();
        }
        (true, false) => {
            acc.run = layer.run.to_vec();
            acc.exec.clear();
        }
        (false, true) => {
            acc.exec = layer.exec.to_vec();
            acc.run.clear();
        }
        (false, false) => {}
    }
    if let Some(files) = layer.files {
        acc.files
            .get_or_insert_with(Vec::new)
            .extend(files.iter().cloned());
    }
    extend_unique(&mut acc.needs, layer.needs);
    extend_unique(&mut acc.follows, layer.follows);
    extend_unique(&mut acc.pulls, layer.pulls);
    extend_unique(&mut acc.after, layer.after);
    if let Some(dir) = layer.dir {
        acc.dir = Some(dir.to_owned());
    }
    acc.env
        .extend(layer.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Some(timeout) = layer.timeout {
        acc.timeout = Some(timeout.to_owned());
    }
    if let Some(retries) = layer.retries {
        acc.retries = Some(retries);
    }
    if !layer.matrix.is_empty() {
        acc.matrix = layer.matrix.clone();
    }
    if let Some(allow_failure) = layer.allow_failure {
        acc.allow_failure = Some(allow_failure);
    }
    acc.meta
        .extend(layer.meta.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Some(guard) = layer.guard {
        acc.guard = Some(guard.clone());
    }
    if let Some(foreach) = layer.foreach {
        acc.foreach = Some(foreach.clone());
    }
}

/// Linearizes a template `use` list in deduplicated ancestor-first post-order.
fn linearize_templates<'a>(
    roots: &[String],
    templates: &'a BTreeMap<String, Template>,
) -> Vec<&'a str> {
    fn visit<'a>(
        name: &'a str,
        templates: &'a BTreeMap<String, Template>,
        seen: &mut BTreeSet<&'a str>,
        out: &mut Vec<&'a str>,
    ) {
        if !seen.insert(name) {
            return;
        }
        for parent in &templates[name].use_templates {
            let key = templates
                .get_key_value(parent)
                .expect("validated")
                .0
                .as_str();
            visit(key, templates, seen, out);
        }
        out.push(name);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for root in roots {
        let key = templates.get_key_value(root).expect("validated").0.as_str();
        visit(key, templates, &mut seen, &mut out);
    }
    out
}

/// Merges a linearized list of templates, returning the accumulated step
/// fields, remaining required parameter names, effective parameter defaults,
/// and the name of the template that supplied the winning `matrix` (if any).
fn merge_template_chain<'a>(
    chain: &[&'a str],
    templates: &BTreeMap<String, Template>,
) -> (
    Step,
    BTreeSet<String>,
    BTreeMap<String, String>,
    Option<&'a str>,
) {
    let mut acc = Step::default();
    let mut required: BTreeSet<String> = BTreeSet::new();
    let mut defaults: BTreeMap<String, String> = BTreeMap::new();
    let mut matrix_source: Option<&'a str> = None;
    for &tname in chain {
        let tmpl = &templates[tname];
        for p in &tmpl.params {
            defaults.remove(p);
            required.insert(p.clone());
        }
        for (k, v) in &tmpl.with {
            required.remove(k);
            defaults.insert(k.clone(), v.clone());
        }
        if !tmpl.matrix.is_empty() {
            matrix_source = Some(tname);
        }
        merge_layer(
            &mut acc,
            Layer {
                run: &tmpl.run,
                exec: &tmpl.exec,
                files: tmpl.files.as_deref(),
                needs: &tmpl.needs,
                follows: &tmpl.follows,
                pulls: &tmpl.pulls,
                after: &tmpl.after,
                dir: tmpl.dir.as_deref(),
                env: &tmpl.env,
                timeout: tmpl.timeout.as_deref(),
                retries: tmpl.retries,
                matrix: &tmpl.matrix,
                allow_failure: tmpl.allow_failure,
                meta: &tmpl.meta,
                guard: tmpl.guard.as_ref(),
                foreach: tmpl.foreach.as_ref(),
            },
        );
    }
    (acc, required, defaults, matrix_source)
}

/// Resolves inter-parameter `{{param}}` references inside `bindings`, checking
/// for unknown references (not in `bindings`, `external`, or `matrix_params`)
/// and cycles. A binding `k = "...{{k}}..."` where `k` is in `matrix_params`
/// is treated as an explicit matrix passthrough rather than a self-cycle.
fn resolve_with_bindings(
    owner: &str,
    bindings: &BTreeMap<String, String>,
    external: &BTreeSet<String>,
    matrix_params: &BTreeSet<String>,
    keep_escapes: bool,
    wrong: &mut Vec<String>,
) -> Option<BTreeMap<String, String>> {
    let mut ok = true;
    let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    for (key, value) in bindings {
        let mut edges = Vec::new();
        for seg in parse_template(value) {
            if let Segment::Param(p) = seg {
                if p == key && matrix_params.contains(p) {
                    // Explicit matrix passthrough (`with = { runner = "{{runner}}" }`).
                } else if bindings.contains_key(p) {
                    edges.push(p.to_owned());
                } else if !external.contains(p) && !matrix_params.contains(p) && unknown.insert(p) {
                    wrong.push(format!(
                        "{owner} references `{{{{{p}}}}}` in `with.{key}`, which is not a \
                         declared parameter"
                    ));
                    ok = false;
                }
            }
        }
        refs.insert(key.clone(), edges);
    }
    let closure = match order::closure(
        &refs,
        "references",
        "template parameter defaults reference themselves",
    ) {
        Ok(c) => c,
        Err(cycle) => {
            wrong.push(format!("{owner}: {cycle}"));
            return None;
        }
    };
    if !ok {
        return None;
    }
    let mut keys: Vec<&String> = bindings.keys().collect();
    keys.sort_by_key(|k| closure[*k].len());
    let mut resolved = BTreeMap::new();
    for key in keys {
        let val = substitute_template(&bindings[key], &resolved, keep_escapes);
        resolved.insert(key.clone(), val);
    }
    Some(resolved)
}

/// Applies the implicit `files` rule when `step.files` is `None`:
/// - If a conditional `guard.files` or an invalidating edge (`needs` or
///   `follows`) is present, `files` defaults to `[]` (triggered by guard /
///   invalidators only).
/// - Otherwise, `files` defaults to `["**"]` (matches any change), returning
///   `true` so `finally` steps know their `["**"]` was implicit.
fn apply_implicit_files(step: &mut Step) -> bool {
    if step.files.is_some() {
        return false;
    }
    let has_cond_guard = step.guard.as_ref().is_some_and(|g| !g.files.is_empty());
    let has_invalidator = !step.needs.is_empty() || !step.follows.is_empty();
    if has_cond_guard || has_invalidator {
        step.files = Some(Vec::new());
        false
    } else {
        step.files = Some(vec!["**".to_owned()]);
        true
    }
}

/// Validates all `[template.<name>]` definitions, resolves templates onto
/// raw steps before matrix expansion, and applies the implicit `files` rule.
/// Returns `(skip_step_checks, implicit_star_names)`.
fn resolve_templates(
    templates: &BTreeMap<String, Template>,
    raw_entries: &mut [(String, Option<FinallyOn>, Step)],
    wrong: &mut Vec<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut template_graph_ok = true;
    let mut bad_matrix_templates: BTreeSet<String> = BTreeSet::new();
    for (tname, tmpl) in templates {
        if !valid_name(tname) {
            wrong.push(format!(
                "`{tname}` is not a name for a template: a lowercase letter, then lowercase \
                 letters, digits and `-`"
            ));
        }
        for target in &tmpl.use_templates {
            if !templates.contains_key(target) {
                wrong.push(format!(
                    "template `{tname}` uses `{target}`, and no template has that name"
                ));
                template_graph_ok = false;
            }
        }
        let mut seen_params = BTreeSet::new();
        for p in &tmpl.params {
            if !valid_name(p) {
                wrong.push(format!(
                    "template `{tname}` has parameter `{p}`, which is not a valid name: a \
                     lowercase letter, then lowercase letters, digits and `-`"
                ));
            } else if !seen_params.insert(p.as_str()) {
                wrong.push(format!(
                    "template `{tname}` lists parameter `{p}` more than once in `params`"
                ));
            }
        }
        for k in tmpl.with.keys() {
            if !valid_name(k) {
                wrong.push(format!(
                    "template `{tname}` has parameter `{k}` in `with`, which is not a valid name: \
                     a lowercase letter, then lowercase letters, digits and `-`"
                ));
            } else if seen_params.contains(k.as_str()) {
                wrong.push(format!(
                    "template `{tname}` declares `{k}` in both `params` and `with`"
                ));
            }
        }
        match (tmpl.run.is_empty(), tmpl.exec.is_empty()) {
            (false, false) => wrong.push(format!(
                "template `{tname}` gives both `run` and `exec`: give one only"
            )),
            (false, true) if tmpl.run.iter().any(|cmd| cmd.trim().is_empty()) => {
                wrong.push(format!("template `{tname}` has an empty command"));
            }
            (true, false) if tmpl.exec[0].trim().is_empty() => {
                wrong.push(format!("template `{tname}` has an empty program in `exec`"));
            }
            _ => {}
        }
        check_controls(
            &format!("template.{tname}"),
            tmpl.dir.as_deref(),
            &tmpl.env,
            tmpl.timeout.as_deref(),
            tmpl.retries,
            &tmpl.meta,
            wrong,
        );
        if !tmpl.matrix.is_empty() {
            let owner = format!("template `{tname}`");
            let (checked, _) = check_matrix_structure(&owner, &tmpl.matrix, true, wrong);
            if checked.is_none() {
                bad_matrix_templates.insert(tname.clone());
            }
        }
    }

    if template_graph_ok && !templates.is_empty() {
        let refs: BTreeMap<String, Vec<String>> = templates
            .iter()
            .map(|(name, tmpl)| (name.clone(), tmpl.use_templates.clone()))
            .collect();
        if let Err(cycle) = order::closure(&refs, "uses", "a template uses itself") {
            wrong.push(cycle);
            template_graph_ok = false;
        }
    }

    // Validate each template's effective placeholders and parameter usage once acyclic.
    if template_graph_ok {
        for (tname, tmpl) in templates {
            let chain = linearize_templates(std::slice::from_ref(tname), templates);
            let (merged, required, defaults, _) = merge_template_chain(&chain, templates);
            let declared: BTreeSet<String> =
                required.iter().chain(defaults.keys()).cloned().collect();
            let tmpl_matrix_params = matrix_param_names(&merged.matrix);

            // Check collisions between template parameters and inherited/own `matrix` parameters.
            for p in &required {
                if tmpl_matrix_params.contains(p) {
                    wrong.push(format!(
                        "template `{tname}` declares `{p}` in both `params` and `matrix`"
                    ));
                }
            }
            for (k, val) in &defaults {
                if tmpl_matrix_params.contains(k) && !references_param(val, k) {
                    wrong.push(format!(
                        "template `{tname}` defines matrix parameter `{k}` that collides with \
                         template parameter `{k}` (forward it explicitly with \
                         `with = {{ {k} = \"{{{{{k}}}}}\" }}` or rename the matrix parameter)"
                    ));
                }
            }

            let mut foreach_params: BTreeSet<String> = BTreeSet::new();
            if let Some(foreach) = &merged.foreach {
                for p in foreach.param_names() {
                    if declared.contains(p) {
                        wrong.push(format!(
                            "template `{tname}` uses `{p}` in both template parameters and `foreach`"
                        ));
                    } else if tmpl_matrix_params.contains(p) {
                        wrong.push(format!(
                            "template `{tname}` uses `{p}` in both `matrix` and `foreach`"
                        ));
                    } else {
                        foreach_params.insert(p.to_owned());
                    }
                }
            }
            let mut bad = BTreeSet::new();
            let mut field_refs: BTreeSet<String> = BTreeSet::new();
            for text in merged.run.iter().chain(&merged.exec) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg {
                        if declared.contains(p) {
                            field_refs.insert(p.to_owned());
                        } else if !tmpl_matrix_params.contains(p)
                            && !foreach_params.contains(p)
                            && bad.insert(p)
                        {
                            wrong.push(format!(
                                "template `{tname}` references `{{{{{p}}}}}`, which is not \
                                 declared in its `params` or `with`"
                            ));
                        }
                    }
                }
            }
            for text in step_non_cmd_texts(&merged) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg {
                        if declared.contains(p) {
                            field_refs.insert(p.to_owned());
                        } else if !tmpl_matrix_params.contains(p) && bad.insert(p) {
                            wrong.push(format!(
                                "template `{tname}` references `{{{{{p}}}}}`, which is not \
                                 declared in its `params` or `with`"
                            ));
                        }
                    }
                }
            }
            for text in matrix_value_texts(&merged.matrix) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg {
                        if declared.contains(p) {
                            field_refs.insert(p.to_owned());
                        } else if bad.insert(p) {
                            wrong.push(format!(
                                "template `{tname}` references `{{{{{p}}}}}` in `matrix`, which \
                                 is not declared in its `params` or `with`"
                            ));
                        }
                    }
                }
            }
            // Check `defaults` values for undeclared placeholders and cycles.
            let _ = resolve_with_bindings(
                &format!("template `{tname}`"),
                &defaults,
                &required,
                &tmpl_matrix_params,
                true,
                wrong,
            );
            // Reachability BFS from step fields through `defaults` so transitive
            // parameters (e.g. `with = { pkg = "svc-{{svc}}" }`) count as used
            // while dead chains in `with` alone are flagged unused.
            let mut reachable = field_refs.clone();
            let mut queue: Vec<String> = field_refs.into_iter().collect();
            while let Some(p) = queue.pop() {
                if let Some(val) = defaults.get(&p) {
                    for seg in parse_template(val) {
                        if let Segment::Param(q) = seg
                            && q != p
                            && declared.contains(q)
                            && reachable.insert(q.to_owned())
                        {
                            queue.push(q.to_owned());
                        }
                    }
                }
            }
            let mut checked_own = BTreeSet::new();
            for p in tmpl.params.iter().chain(tmpl.with.keys()) {
                if valid_name(p) && checked_own.insert(p.as_str()) && !reachable.contains(p) {
                    wrong.push(format!(
                        "template `{tname}` declares parameter `{p}`, which is never referenced"
                    ));
                }
            }
        }
    }

    // Apply templates onto every raw step and apply the implicit `files` rule.
    let mut skip_steps = BTreeSet::new();
    let mut implicit_star = BTreeSet::new();
    for (name, _, step) in raw_entries.iter_mut() {
        if step.use_templates.is_empty() {
            for k in step.with.keys() {
                wrong.push(format!(
                    "`{name}` sets `with.{k}`, but does not `use` any template"
                ));
            }
            if apply_implicit_files(step) {
                implicit_star.insert(name.clone());
            }
            continue;
        }

        let mut all_found = true;
        for target in &step.use_templates {
            if !templates.contains_key(target) {
                wrong.push(format!(
                    "`{name}` uses template `{target}`, and no template has that name"
                ));
                all_found = false;
            }
        }
        if !all_found || !template_graph_ok {
            skip_steps.insert(name.clone());
            continue;
        }

        let chain = linearize_templates(&step.use_templates, templates);
        let (tmpl_acc, required, defaults, matrix_source) = merge_template_chain(&chain, templates);
        if step.matrix.is_empty()
            && matrix_source.is_some_and(|src| bad_matrix_templates.contains(src))
        {
            skip_steps.insert(name.clone());
            continue;
        }
        let declared: BTreeSet<String> = required.iter().chain(defaults.keys()).cloned().collect();

        let effective_matrix = if !step.matrix.is_empty() {
            &step.matrix
        } else {
            &tmpl_acc.matrix
        };
        let matrix_params = matrix_param_names(effective_matrix);
        let tmpl_matrix_params = matrix_param_names(&tmpl_acc.matrix);

        // Check `foreach` parameter collisions against template parameters.
        let effective_foreach = step.foreach.as_ref().or(tmpl_acc.foreach.as_ref());
        let mut foreach_params: BTreeSet<String> = BTreeSet::new();
        if let Some(foreach) = effective_foreach {
            for p in foreach.param_names() {
                if declared.contains(p) {
                    wrong.push(format!(
                        "`{name}` uses `{p}` in both template parameters and `foreach`"
                    ));
                } else {
                    foreach_params.insert(p.to_owned());
                }
            }
        }

        // Validate explicit `step.with` bindings:
        // - Every key must be a declared template parameter.
        // - Values evaluate in the step's outer scope (`matrix_params`),
        //   allowing explicit matrix passthrough like `with = { svc = "{{svc}}" }`.
        let mut step_with_ok = true;
        let mut bad_with_refs = BTreeSet::new();
        for (k, v) in &step.with {
            if !declared.contains(k) {
                wrong.push(format!(
                    "`{name}` passes `with.{k}`, which is not a parameter of its template(s)"
                ));
                step_with_ok = false;
                continue;
            }
            for seg in parse_template(v) {
                if let Segment::Param(p) = seg
                    && !matrix_params.contains(p)
                    && bad_with_refs.insert(p)
                {
                    wrong.push(format!(
                        "`{name}` references `{{{{{p}}}}}` in `with.{k}`, which is not a \
                         declared matrix parameter"
                    ));
                    step_with_ok = false;
                }
            }
        }

        // Every required template parameter MUST be bound explicitly in `step.with`
        // (no implicit capture from `matrix`).
        for req in &required {
            if !step.with.contains_key(req) {
                wrong.push(format!(
                    "`{name}` is missing required template parameter `{req}`"
                ));
            }
        }

        let has_matrix = !effective_matrix.is_empty();
        let has_foreach = effective_foreach.is_some();

        // Resolve template defaults (those not overridden by `step.with`) using
        // `step.with` as external inputs so `with = { svc = "{{svc}}" }` never
        // self-cycles and propagates cleanly into dependent defaults like
        // `pkg = "svc-{{svc}}"`. Include inherited template matrix params so an
        // overriding step matrix without one of those axes surfaces a clear
        // missing-matrix-parameter error instead of a false self-cycle.
        let remaining_defaults: BTreeMap<String, String> = defaults
            .into_iter()
            .filter(|(k, _)| !step.with.contains_key(k))
            .collect();
        let mut ext_for_defaults: BTreeSet<String> = step.with.keys().cloned().collect();
        ext_for_defaults.extend(required.iter().cloned());
        let mut default_matrix_params = matrix_params.clone();
        default_matrix_params.extend(tmpl_matrix_params);
        let resolved_defaults = if step_with_ok {
            let mut base = resolve_with_bindings(
                &format!("`{name}`"),
                &remaining_defaults,
                &ext_for_defaults,
                &default_matrix_params,
                true,
                wrong,
            )
            .unwrap_or_default();
            for val in base.values_mut() {
                *val = substitute_template(val, &step.with, has_matrix);
            }
            base
        } else {
            BTreeMap::new()
        };
        let mut all_bindings = resolved_defaults;
        for (k, v) in &step.with {
            if declared.contains(k) {
                all_bindings.insert(k.clone(), v.clone());
            }
        }

        // Substitute template parameters into template fields FIRST, then
        // substitute non-matrix template parameters into the step's own fields
        // before merging — so a step with `matrix.axes.svc` and
        // `with = { svc = "prefix-{{svc}}" }` keeps `{{svc}}` in the step's
        // own body bound to the matrix axis while still letting the step
        // reference template parameters that don't clash with matrix axes.
        let mut acc = substitute_step(
            &tmpl_acc,
            &all_bindings,
            has_matrix || has_foreach,
            has_matrix,
            false,
        );
        let step_only_bindings: BTreeMap<String, String> = all_bindings
            .iter()
            .filter(|(k, _)| !matrix_params.contains(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        // Check step's own `matrix` values for undeclared template placeholders.
        if !step.matrix.is_empty() {
            let mut bad_mat = BTreeSet::new();
            for text in matrix_value_texts(&step.matrix) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg
                        && !declared.contains(p)
                        && bad_mat.insert(p)
                    {
                        wrong.push(format!(
                            "`{name}` references `{{{{{p}}}}}` in `matrix`, which is not a \
                             declared template parameter"
                        ));
                    }
                }
            }
        }

        // Check step's own overrides for undeclared placeholders when no matrix
        // will run its own placeholder check next.
        if !has_matrix {
            let mut bad = BTreeSet::new();
            for text in step.run.iter().chain(&step.exec) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg
                        && !declared.contains(p)
                        && !foreach_params.contains(p)
                        && bad.insert(p)
                    {
                        wrong.push(format!(
                            "`{name}` references `{{{{{p}}}}}`, which is not a declared template \
                             parameter"
                        ));
                    }
                }
            }
            for text in step_non_cmd_texts(step) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg
                        && !declared.contains(p)
                        && bad.insert(p)
                    {
                        wrong.push(format!(
                            "`{name}` references `{{{{{p}}}}}`, which is not a declared template \
                             parameter"
                        ));
                    }
                }
            }
        }

        let step_sub = substitute_step(
            step,
            &step_only_bindings,
            has_matrix || has_foreach,
            has_matrix,
            false,
        );
        merge_layer(
            &mut acc,
            Layer {
                run: &step_sub.run,
                exec: &step_sub.exec,
                files: step_sub.files.as_deref(),
                needs: &step_sub.needs,
                follows: &step_sub.follows,
                pulls: &step_sub.pulls,
                after: &step_sub.after,
                dir: step_sub.dir.as_deref(),
                env: &step_sub.env,
                timeout: step_sub.timeout.as_deref(),
                retries: step_sub.retries,
                matrix: &step_sub.matrix,
                allow_failure: step_sub.allow_failure,
                meta: &step_sub.meta,
                guard: step_sub.guard.as_ref(),
                foreach: step_sub.foreach.as_ref(),
            },
        );

        if apply_implicit_files(&mut acc) {
            implicit_star.insert(name.clone());
        }
        *step = acc;
    }
    (skip_steps, implicit_star)
}

/// Substitutes `args` across every templated field of `step`.
fn substitute_step(
    step: &Step,
    args: &BTreeMap<String, String>,
    keep_cmd_escapes: bool,
    keep_other_escapes: bool,
    clear_matrix: bool,
) -> Step {
    let sub_cmd = |text: &String| substitute_template(text, args, keep_cmd_escapes);
    let sub = |text: &String| substitute_template(text, args, keep_other_escapes);
    Step {
        use_templates: Vec::new(),
        with: BTreeMap::new(),
        run: step.run.iter().map(sub_cmd).collect(),
        exec: step.exec.iter().map(sub_cmd).collect(),
        files: step.files.as_ref().map(|fs| fs.iter().map(sub).collect()),
        needs: step.needs.iter().map(sub).collect(),
        follows: step.follows.iter().map(sub).collect(),
        pulls: step.pulls.iter().map(sub).collect(),
        after: step.after.iter().map(sub).collect(),
        dir: step.dir.as_ref().map(sub),
        env: step.env.iter().map(|(k, v)| (k.clone(), sub(v))).collect(),
        timeout: step.timeout.clone(),
        retries: step.retries,
        matrix: if clear_matrix {
            Matrix::default()
        } else {
            substitute_matrix(&step.matrix, args, keep_other_escapes)
        },
        allow_failure: step.allow_failure,
        meta: step.meta.iter().map(|(k, v)| (k.clone(), sub(v))).collect(),
        guard: step.guard.as_ref().map(|g| Guard {
            run: g.run.iter().map(sub).collect(),
            exec: g.exec.iter().map(sub).collect(),
            files: g.files.iter().map(sub).collect(),
            timeout: g.timeout.clone(),
            skip_on: g.skip_on.iter().map(sub).collect(),
        }),
        foreach: step.foreach.as_ref().map(|e| Foreach {
            run: e.run.iter().map(sub).collect(),
            exec: e.exec.iter().map(sub).collect(),
            format: e.format,
            item: e.item.clone(),
            fields: e.fields.clone(),
            timeout: e.timeout.clone(),
        }),
    }
}

/// Instantiates one concrete [`Step`] from a matrix template and parameter values.
fn instantiate_step(template: &Step, args: &BTreeMap<String, String>) -> Step {
    substitute_step(template, args, template.foreach.is_some(), false, true)
}

/// Expands `@group` and matrix template references inside `refs` into concrete step names.
fn expand_refs(
    refs: &[String],
    templates: &BTreeMap<String, Vec<String>>,
    groups: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for name in refs {
        if let Some(group) = name.strip_prefix('@') {
            for member in &groups[group] {
                if seen.insert(member.as_str()) {
                    out.push(member.clone());
                }
            }
        } else if let Some(instances) = templates.get(name) {
            for instance in instances {
                if seen.insert(instance.as_str()) {
                    out.push(instance.clone());
                }
            }
        } else if seen.insert(name.as_str()) {
            out.push(name.clone());
        }
    }
    out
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

/// Validates shared execution controls (`dir`, `env`, `timeout`, `retries`,
/// `meta`) on either `defaults` or a named step.
fn check_controls(
    owner: &str,
    dir: Option<&str>,
    env: &BTreeMap<String, String>,
    timeout: Option<&str>,
    retries: Option<u32>,
    meta: &BTreeMap<String, String>,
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
    if meta.contains_key("") {
        wrong.push(format!("`{owner}` has an empty metadata key in `meta`"));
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

/// What is wrong with one concrete step (after matrix expansion), on its own
/// or in what it needs or comes after.
fn refused_concrete(
    name: &str,
    step: &Step,
    steps: &BTreeMap<String, Step>,
    templates: &BTreeMap<String, Vec<String>>,
    groups: &BTreeMap<String, Vec<String>>,
    files: &BTreeMap<String, Vec<String>>,
    skip_cmd_presence: bool,
) -> Vec<String> {
    let mut wrong = Vec::new();
    match (step.run.is_empty(), step.exec.is_empty()) {
        (true, true) => {
            if !skip_cmd_presence {
                wrong.push(format!("`{name}` has no command: give `run` or `exec`"));
            }
        }
        (false, false) => {
            if !skip_cmd_presence {
                wrong.push(format!(
                    "`{name}` gives both `run` and `exec`: give one only"
                ));
            }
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
        &step.meta,
        &mut wrong,
    );
    for pattern in step.file_patterns() {
        check_file_entry(name, pattern, files, &mut wrong);
    }
    if let Some(guard) = &step.guard {
        match (guard.run.is_empty(), guard.exec.is_empty()) {
            (true, true) => {
                wrong.push(format!(
                    "`{name}` guard has no command: give `run` or `exec`"
                ));
            }
            (false, false) => {
                wrong.push(format!(
                    "`{name}` guard gives both `run` and `exec`: give one only"
                ));
            }
            (false, true) => {
                if guard.run.iter().any(|command| command.trim().is_empty()) {
                    wrong.push(format!("`{name}` guard has an empty command"));
                }
            }
            (true, false) => {
                if guard.exec[0].trim().is_empty() {
                    wrong.push(format!("`{name}` guard has an empty program in `exec`"));
                }
            }
        }
        if let Some(raw) = &guard.timeout
            && parse_duration(raw).is_none()
        {
            wrong.push(format!(
                "`{name}` guard has `timeout = \"{raw}\"`: expected a positive duration such as \
                 `30s`, `10m`, or `1h30m`"
            ));
        }
        for pattern in &guard.files {
            check_file_entry(&format!("{name}.guard"), pattern, files, &mut wrong);
        }
        let _ = parse_skip_on(name, &guard.skip_on, &mut wrong);
    }
    if let Some(foreach) = &step.foreach {
        match (foreach.run.is_empty(), foreach.exec.is_empty()) {
            (true, true) => {
                wrong.push(format!(
                    "`{name}` `foreach` has no command: give `run` or `exec`"
                ));
            }
            (false, false) => {
                wrong.push(format!(
                    "`{name}` `foreach` gives both `run` and `exec`: give one only"
                ));
            }
            (false, true) => {
                if foreach.run.iter().any(|command| command.trim().is_empty()) {
                    wrong.push(format!("`{name}` `foreach` has an empty command"));
                }
            }
            (true, false) => {
                if foreach.exec[0].trim().is_empty() {
                    wrong.push(format!("`{name}` `foreach` has an empty program in `exec`"));
                }
            }
        }
        if let Some(raw) = &foreach.timeout
            && parse_duration(raw).is_none()
        {
            wrong.push(format!(
                "`{name}` `foreach` has `timeout = \"{raw}\"`: expected a positive duration such \
                 as `30s`, `10m`, or `1h30m`"
            ));
        }
        let mut declared: BTreeSet<&str> = BTreeSet::new();
        let mut schema_ok = true;
        match foreach.format {
            ForeachFormat::JsonList => {
                if !foreach.fields.is_empty() {
                    wrong.push(format!(
                        "`{name}` `foreach` with `format = \"json-list\"` cannot also declare \
                         `fields`"
                    ));
                    schema_ok = false;
                }
                let item = foreach.item_name();
                if !valid_name(item) {
                    wrong.push(format!(
                        "`{name}` `foreach` item name `{item}` is not valid: a lowercase letter, \
                         then lowercase letters, digits and `-`"
                    ));
                    schema_ok = false;
                } else {
                    declared.insert(item);
                }
            }
            ForeachFormat::JsonRecords => {
                if foreach.item.is_some() {
                    wrong.push(format!(
                        "`{name}` `foreach` with `format = \"json-records\"` cannot also set `item`"
                    ));
                    schema_ok = false;
                }
                if foreach.fields.is_empty() {
                    wrong.push(format!(
                        "`{name}` `foreach` with `format = \"json-records\"` must declare at least \
                         one field in `fields`"
                    ));
                    schema_ok = false;
                }
                for field in foreach.fields.keys() {
                    if !valid_record_field(field) {
                        wrong.push(format!(
                            "`{name}` `foreach` field `{field}` is invalid: record fields must \
                             start with a lowercase letter, contain only lowercase letters and \
                             digits, and not be `use`, `as`, or `type`"
                        ));
                        schema_ok = false;
                    } else {
                        declared.insert(field.as_str());
                    }
                }
            }
        }
        if schema_ok {
            let mut used_any = false;
            let mut bad_params = BTreeSet::new();
            for text in step.run.iter().chain(&step.exec) {
                for seg in parse_template(text) {
                    if let Segment::Param(p) = seg {
                        if declared.contains(p) {
                            used_any = true;
                        } else if bad_params.insert(p) {
                            wrong.push(format!(
                                "`{name}` references `{{{{{p}}}}}`, which is not declared in \
                                 `foreach`"
                            ));
                        }
                    }
                }
            }
            if !used_any && (!step.run.is_empty() || !step.exec.is_empty()) {
                wrong.push(format!(
                    "`{name}` declares `foreach` but its command never references its item \
                     parameter"
                ));
            }
        }
    }
    for (verb, list) in [
        ("needs", &step.needs),
        ("follows", &step.follows),
        ("pulls", &step.pulls),
        ("comes after", &step.after),
    ] {
        for dep in list {
            if let Some(group) = dep.strip_prefix('@') {
                if group.is_empty() || !groups.contains_key(group) {
                    wrong.push(format!(
                        "`{name}` {verb} `@{group}`, and no step group has that name"
                    ));
                }
            } else if !steps.contains_key(dep) && !templates.contains_key(dep) {
                wrong.push(format!(
                    "`{name}` {verb} `{dep}`, and no step has that name"
                ));
            }
        }
    }
    wrong
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::{
        Defaults, Description, FieldType, FinallyOn, FinallyStep, Foreach, ForeachFormat, Guard,
        KEPT, Matrix, MatrixAxis, Need, Step, Steps, Template, WHOLE, parse_duration,
    };

    fn step(run: &[&str], files: &[&str], needs: &[&str], after: &[&str]) -> Step {
        let own = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
        Step {
            run: own(run),
            files: Some(own(files)),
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
                        guard_files: vec![],
                        invalidated_by: vec![],
                        steps: vec!["e2e"],
                        guarded: false,
                        guard_pending: false,
                        conditional: false,
                    },
                ),
                (
                    "e2e",
                    Need {
                        files: vec!["e2e/flow.txt"],
                        guard_files: vec![],
                        invalidated_by: vec![],
                        steps: vec![],
                        guarded: false,
                        guard_pending: false,
                        conditional: false,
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
                ..Defaults::default()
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
            ..Defaults::default()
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

    #[test]
    fn matrix_validates_expands_and_resolves_template_refs() {
        // Invalid matrix params, empty axes, bad suffixes, duplicate values,
        // unknown placeholders, reserved expansions, and collisions are refused.
        let mut bad_step = step(&["echo {{mode}} {{typo}}"], &["**"], &[], &[]);
        bad_step.matrix.axes = BTreeMap::from([
            ("MODE".to_owned(), MatrixAxis::Values(vec![])),
            (
                "mode".to_owned(),
                MatrixAxis::Values(vec![
                    "fast".to_owned(),
                    "fast".to_owned(),
                    "BAD VALUE".to_owned(),
                ]),
            ),
            (
                "flags".to_owned(),
                MatrixAxis::Labeled(BTreeMap::from([("Bad_Label".to_owned(), "-x".to_owned())])),
            ),
        ]);
        let mut reserved_exp = step(&["true"], &["**"], &[], &[]);
        reserved_exp.matrix.axes =
            BTreeMap::from([("x".to_owned(), MatrixAxis::Values(vec!["fast".to_owned()]))]);
        let mut collider = step(&["true"], &["**"], &[], &[]);
        collider.matrix.axes =
            BTreeMap::from([("x".to_owned(), MatrixAxis::Values(vec!["one".to_owned()]))]);
        let err = Steps::new(BTreeMap::from([
            ("bad".to_owned(), bad_step),
            ("fail".to_owned(), reserved_exp),
            ("dup".to_owned(), collider),
            ("dup-one".to_owned(), step(&["true"], &["**"], &[], &[])),
        ]))
        .expect_err("must refuse matrix faults");
        assert!(err.iter().any(|m| m.contains("matrix parameter `MODE`")));
        assert!(err.iter().any(|m| m.contains("empty matrix axis `MODE`")));
        assert!(err.iter().any(|m| m.contains("more than once")));
        assert!(err.iter().any(|m| m.contains("BAD VALUE")));
        assert!(err.iter().any(|m| m.contains("Bad_Label")));
        assert!(err.iter().any(|m| m.contains("`{{typo}}`")));
        assert!(err.iter().any(|m| m.contains("expands to `fail-fast`")));
        assert!(err.iter().any(|m| m.contains("expands to `dup-one`")));

        // Valid monorepo-style matrix with per-package files, dir, env, and
        // both parameterized `needs = "build-{{pkg}}"` and whole-template `needs = "test"`.
        let mut build = step(&["echo build {{pkg}}"], &["pkg/{{pkg}}/**"], &[], &[]);
        build.matrix.axes = BTreeMap::from([(
            "pkg".to_owned(),
            MatrixAxis::Values(vec!["auth".to_owned(), "web".to_owned()]),
        )]);
        let mut test = step(
            &["echo test {{pkg}} {{flags}}"],
            &["pkg/{{pkg}}/**"],
            &["build-{{pkg}}"],
            &[],
        );
        test.dir = Some("pkg/{{pkg}}".to_owned());
        test.env.insert("PKG".to_owned(), "{{pkg}}".to_owned());
        test.matrix.axes = BTreeMap::from([
            (
                "pkg".to_owned(),
                MatrixAxis::Values(vec!["auth".to_owned(), "web".to_owned()]),
            ),
            (
                "flags".to_owned(),
                MatrixAxis::Labeled(BTreeMap::from([
                    ("fast".to_owned(), "--quick".to_owned()),
                    ("full".to_owned(), "--all --strict".to_owned()),
                ])),
            ),
        ]);
        let package = step(&["echo pack"], &["release/**"], &["test"], &[]);

        let steps = Steps::new(BTreeMap::from([
            ("build".to_owned(), build),
            ("test".to_owned(), test),
            ("package".to_owned(), package),
        ]))
        .expect("sound");

        assert_eq!(steps.templates()["build"], ["build-auth", "build-web"]);
        assert_eq!(
            steps.templates()["test"],
            [
                "test-fast-auth",
                "test-fast-web",
                "test-full-auth",
                "test-full-web"
            ]
        );
        // `test-fast-auth` depends only on `build-auth`, not `build-web`.
        assert_eq!(steps.all()["test-fast-auth"].needs, ["build-auth"]);
        assert_eq!(
            steps.all()["test-fast-auth"].dir.as_deref(),
            Some("pkg/auth")
        );
        assert_eq!(steps.all()["test-fast-auth"].env["PKG"], "auth");
        // `package` expanded `needs = "test"` to all four instances.
        assert_eq!(
            steps.all()["package"].needs,
            [
                "test-fast-auth",
                "test-fast-web",
                "test-full-auth",
                "test-full-web"
            ]
        );

        // Changing `pkg/auth/lib.txt` selects `build-auth`, `test-*-auth`, AND
        // invalidates `package` (which has bidirectional `needs = ["test"]`),
        // pulling in `test-*-web` and `build-web` via Pass 2.
        let changed = ["pkg/auth/lib.txt".to_owned()];
        let needed = steps.needed(&changed);
        let keys: Vec<&str> = needed.keys().copied().collect();
        assert_eq!(
            keys,
            [
                "build-auth",
                "build-web",
                "package",
                "test-fast-auth",
                "test-fast-web",
                "test-full-auth",
                "test-full-web",
            ]
        );

        // Changing `release/notes.txt` matches `package`, pulling in all `test-*` and `build-*`.
        let release = ["release/notes.txt".to_owned()];
        let needed_release = steps.needed(&release);
        let keys: Vec<&str> = needed_release.keys().copied().collect();
        assert_eq!(
            keys,
            [
                "build-auth",
                "build-web",
                "package",
                "test-fast-auth",
                "test-fast-web",
                "test-full-auth",
                "test-full-web",
            ]
        );
    }

    #[test]
    fn finally_steps_validate_phase_rules_and_collisions() {
        let fstep = |on: FinallyOn, needs: &[&str]| FinallyStep {
            on,
            run: vec!["true".to_owned()],
            files: Some(vec!["**".to_owned()]),
            needs: needs.iter().map(|&s| s.to_owned()).collect(),
            ..FinallyStep::default()
        };

        let err = Steps::from_description(Description {
            steps: BTreeMap::from([
                ("dup".to_owned(), step(&["true"], &["**"], &[], &[])),
                (
                    "main-bad".to_owned(),
                    step(&["true"], &["**"], &["down"], &[]),
                ),
            ]),
            finally: BTreeMap::from([
                ("dup".to_owned(), fstep(FinallyOn::Always, &[])),
                ("down".to_owned(), fstep(FinallyOn::Always, &["dump"])),
                ("dump".to_owned(), fstep(FinallyOn::Failure, &["main-bad"])),
            ]),
            ..Description::default()
        })
        .expect_err("must refuse cross-phase edges and collisions");

        assert!(
            err.iter()
                .any(|m| m.contains("declared in both `step` and `finally`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`main-bad` needs `down`, which is a `finally` step"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`down` (`on = \"always\"`) cannot wait for `dump`"))
        );
        assert!(err.iter().any(|m| {
            m.contains("`dump` is a `finally` step and cannot wait for main step `main-bad`")
        }));

        // Valid: `failure` finally step may wait on `always` finally step.
        let ok = Steps::from_description(Description {
            steps: BTreeMap::from([("run-it".to_owned(), step(&["true"], &["**"], &[], &[]))]),
            finally: BTreeMap::from([
                ("down".to_owned(), fstep(FinallyOn::Always, &[])),
                ("dump".to_owned(), fstep(FinallyOn::Failure, &["down"])),
            ]),
            ..Description::default()
        })
        .expect("sound");
        assert_eq!(ok.finally_on("run-it"), None);
        assert_eq!(ok.finally_on("down"), Some(FinallyOn::Always));
        assert_eq!(ok.finally_on("dump"), Some(FinallyOn::Failure));
    }

    #[test]
    fn matrix_exclude_filters_partial_and_exact_and_refuses_invalid() {
        let mut bad_excl = step(&["echo {{os}} {{arch}}"], &["**"], &[], &[]);
        bad_excl.matrix = Matrix {
            axes: BTreeMap::from([
                (
                    "os".to_owned(),
                    MatrixAxis::Values(vec!["linux".to_owned(), "windows".to_owned()]),
                ),
                (
                    "arch".to_owned(),
                    MatrixAxis::Values(vec!["x64".to_owned(), "arm64".to_owned()]),
                ),
            ]),
            exclude: BTreeMap::from([
                ("Bad_Name".to_owned(), BTreeMap::new()),
                (
                    "bad-axis".to_owned(),
                    BTreeMap::from([("ghost".to_owned(), "linux".to_owned())]),
                ),
                (
                    "bad-val".to_owned(),
                    BTreeMap::from([("os".to_owned(), "bsd".to_owned())]),
                ),
            ]),
            ..Matrix::default()
        };
        let mut excl_all = step(&["echo {{os}}"], &["**"], &[], &[]);
        excl_all.matrix = Matrix {
            axes: BTreeMap::from([(
                "os".to_owned(),
                MatrixAxis::Values(vec!["linux".to_owned()]),
            )]),
            exclude: BTreeMap::from([(
                "all".to_owned(),
                BTreeMap::from([("os".to_owned(), "linux".to_owned())]),
            )]),
            ..Matrix::default()
        };
        let mut no_axes = step(&["true"], &["**"], &[], &[]);
        no_axes.matrix.exclude = BTreeMap::from([(
            "only".to_owned(),
            BTreeMap::from([("os".to_owned(), "linux".to_owned())]),
        )]);

        let err = Steps::new(BTreeMap::from([
            ("bad".to_owned(), bad_excl),
            ("all-gone".to_owned(), excl_all),
            ("no-axes".to_owned(), no_axes),
        ]))
        .expect_err("must refuse bad exclude entries");
        assert!(
            err.iter()
                .any(|m| m.contains("matrix exclusion `Bad_Name`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("empty entry `Bad_Name` in `matrix.exclude`"))
        );
        assert!(err.iter().any(|m| m.contains("excludes `ghost`")));
        assert!(err.iter().any(|m| m.contains("`os = \"bsd\"`")));
        assert!(err.iter().any(|m| m.contains("excludes every combination")));
        assert!(err.iter().any(|m| m.contains("no matrix axes")));

        // Partial + exact exclusions drop matching slices while keeping the rest.
        let mut mat = step(&["echo {{os}} {{arch}} {{mode}}"], &["**"], &[], &[]);
        mat.matrix = Matrix {
            axes: BTreeMap::from([
                (
                    "os".to_owned(),
                    MatrixAxis::Values(vec![
                        "linux".to_owned(),
                        "mac".to_owned(),
                        "win".to_owned(),
                    ]),
                ),
                (
                    "arch".to_owned(),
                    MatrixAxis::Values(vec!["x64".to_owned(), "arm64".to_owned()]),
                ),
                (
                    "mode".to_owned(),
                    MatrixAxis::Values(vec!["fast".to_owned(), "full".to_owned()]),
                ),
            ]),
            exclude: BTreeMap::from([
                // Partial: removes both `fast` and `full` for win + arm64 (2 combos).
                (
                    "no-win-arm".to_owned(),
                    BTreeMap::from([
                        ("os".to_owned(), "win".to_owned()),
                        ("arch".to_owned(), "arm64".to_owned()),
                    ]),
                ),
                // Exact: removes mac + x64 + full (1 combo).
                (
                    "no-mac-x64-full".to_owned(),
                    BTreeMap::from([
                        ("os".to_owned(), "mac".to_owned()),
                        ("arch".to_owned(), "x64".to_owned()),
                        ("mode".to_owned(), "full".to_owned()),
                    ]),
                ),
            ]),
            ..Matrix::default()
        };
        let steps = Steps::new(BTreeMap::from([("test".to_owned(), mat)])).expect("sound");
        assert_eq!(steps.templates()["test"].len(), 3 * 2 * 2 - 3);
        assert!(!steps.all().contains_key("test-arm64-fast-win"));
        assert!(!steps.all().contains_key("test-arm64-full-win"));
        assert!(!steps.all().contains_key("test-x64-full-mac"));
        assert!(steps.all().contains_key("test-x64-fast-mac"));
        assert!(steps.all().contains_key("test-arm64-full-linux"));
    }

    #[test]
    fn step_groups_expand_validate_cycles_and_enforce_phase_rules() {
        // Invalid group names, unknown members, unknown `@group` refs refused together.
        let bad = Steps::from_description(Description {
            groups: BTreeMap::from([
                ("Bad".to_owned(), vec!["ok".to_owned()]),
                (
                    "broken".to_owned(),
                    vec!["missing".to_owned(), "@nope".to_owned()],
                ),
            ]),
            steps: BTreeMap::from([("ok".to_owned(), step(&["true"], &["**"], &["@ghost"], &[]))]),
            ..Description::default()
        })
        .expect_err("must refuse bad step groups");
        assert!(
            bad.iter()
                .any(|m| m.contains("`Bad` is not a name for a step group"))
        );
        assert!(
            bad.iter()
                .any(|m| m.contains("`@broken` includes `missing`"))
        );
        assert!(bad.iter().any(|m| m.contains("`@broken` includes `@nope`")));
        assert!(bad.iter().any(|m| m.contains("`ok` needs `@ghost`")));

        // Group cycles are refused cleanly.
        let cyclic = Steps::from_description(Description {
            groups: BTreeMap::from([
                ("a".to_owned(), vec!["@b".to_owned()]),
                ("b".to_owned(), vec!["@a".to_owned()]),
            ]),
            steps: BTreeMap::from([("ok".to_owned(), step(&["true"], &["**"], &[], &[]))]),
            ..Description::default()
        })
        .expect_err("must refuse group cycle");
        assert_eq!(
            cyclic,
            vec!["`a` includes `b` includes `a`: a step group includes itself"]
        );

        // Cross-phase reference through `@group` is refused.
        let cross = Steps::from_description(Description {
            groups: BTreeMap::from([("teardown".to_owned(), vec!["stop".to_owned()])]),
            steps: BTreeMap::from([(
                "app".to_owned(),
                step(&["true"], &["**"], &[], &["@teardown"]),
            )]),
            finally: BTreeMap::from([(
                "stop".to_owned(),
                FinallyStep {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect_err("must refuse cross-phase via group");
        assert!(
            cross
                .iter()
                .any(|m| m.contains("`app` comes after `stop`, which is a `finally` step"))
        );

        // Valid nested groups + matrix template expansion + `@group` in `needs`/`after`.
        let mut mat = step(&["echo {{m}}"], &["**"], &[], &[]);
        mat.matrix.axes = BTreeMap::from([(
            "m".to_owned(),
            MatrixAxis::Values(vec!["a".to_owned(), "b".to_owned()]),
        )]);
        let steps = Steps::from_description(Description {
            groups: BTreeMap::from([
                (
                    "quick".to_owned(),
                    vec!["fmt".to_owned(), "lint".to_owned()],
                ),
                ("ci".to_owned(), vec!["@quick".to_owned(), "mat".to_owned()]),
                ("empty".to_owned(), vec![]),
            ]),
            steps: BTreeMap::from([
                ("fmt".to_owned(), step(&["true"], &["**"], &[], &[])),
                ("lint".to_owned(), step(&["true"], &["**"], &[], &[])),
                ("mat".to_owned(), mat),
                (
                    "pack".to_owned(),
                    step(&["true"], &["**"], &["@ci"], &["@quick"]),
                ),
            ]),
            ..Description::default()
        })
        .expect("sound");
        assert_eq!(steps.groups()["quick"], ["fmt", "lint"]);
        assert_eq!(steps.groups()["ci"], ["fmt", "lint", "mat-a", "mat-b"]);
        assert!(steps.groups()["empty"].is_empty());
        assert_eq!(steps.all()["pack"].needs, ["fmt", "lint", "mat-a", "mat-b"]);
        assert_eq!(steps.all()["pack"].after, ["fmt", "lint"]);
    }

    #[test]
    fn meta_validates_inherits_overrides_and_substitutes_matrix_params() {
        // Empty metadata key is refused in both defaults and steps.
        let mut bad_step = step(&["true"], &["**"], &[], &[]);
        bad_step.meta.insert(String::new(), "x".to_owned());
        let bad = Steps::from_description(Description {
            defaults: Defaults {
                meta: BTreeMap::from([(String::new(), "d".to_owned())]),
                ..Defaults::default()
            },
            steps: BTreeMap::from([("a".to_owned(), bad_step)]),
            ..Description::default()
        })
        .expect_err("must refuse empty meta keys");
        assert!(
            bad.iter()
                .any(|m| m.contains("`defaults` has an empty metadata key"))
        );
        assert!(
            bad.iter()
                .any(|m| m.contains("`a` has an empty metadata key"))
        );

        // Unknown matrix placeholder inside `meta` is refused.
        let mut bad_mat = step(&["echo {{x}}"], &["**"], &[], &[]);
        bad_mat.matrix.axes =
            BTreeMap::from([("x".to_owned(), MatrixAxis::Values(vec!["a".to_owned()]))]);
        bad_mat
            .meta
            .insert("pool".to_owned(), "{{nope}}".to_owned());
        let bad = Steps::new(BTreeMap::from([("m".to_owned(), bad_mat)]))
            .expect_err("must refuse unknown placeholder in meta");
        assert!(bad.iter().any(|m| m.contains("`{{nope}}`")));

        // Valid defaults merge, per-step override, matrix substitution, and finally meta.
        let mut override_step = step(&["true"], &["**"], &[], &[]);
        override_step
            .meta
            .insert("pool".to_owned(), "fast".to_owned());
        let mut mat = step(&["echo {{os}}"], &["**"], &[], &[]);
        mat.matrix.axes = BTreeMap::from([(
            "os".to_owned(),
            MatrixAxis::Values(vec!["linux".to_owned(), "mac".to_owned()]),
        )]);
        mat.meta.insert("pool".to_owned(), "{{os}}-pool".to_owned());
        let steps = Steps::from_description(Description {
            defaults: Defaults {
                meta: BTreeMap::from([
                    ("pool".to_owned(), "default".to_owned()),
                    ("tier".to_owned(), "ci".to_owned()),
                ]),
                ..Defaults::default()
            },
            steps: BTreeMap::from([
                ("plain".to_owned(), step(&["true"], &["**"], &[], &[])),
                ("over".to_owned(), override_step),
                ("mat".to_owned(), mat),
            ]),
            finally: BTreeMap::from([(
                "clean".to_owned(),
                FinallyStep {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    meta: BTreeMap::from([("role".to_owned(), "teardown".to_owned())]),
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("sound");

        assert_eq!(
            steps.all()["plain"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "default".to_owned()),
                ("tier".to_owned(), "ci".to_owned()),
            ])
        );
        assert_eq!(
            steps.all()["over"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "fast".to_owned()),
                ("tier".to_owned(), "ci".to_owned()),
            ])
        );
        assert_eq!(
            steps.all()["mat-linux"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "linux-pool".to_owned()),
                ("tier".to_owned(), "ci".to_owned()),
            ])
        );
        assert_eq!(
            steps.all()["mat-mac"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "mac-pool".to_owned()),
                ("tier".to_owned(), "ci".to_owned()),
            ])
        );
        assert_eq!(
            steps.all()["clean"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "default".to_owned()),
                ("role".to_owned(), "teardown".to_owned()),
                ("tier".to_owned(), "ci".to_owned()),
            ])
        );
    }

    #[test]
    fn matrix_rows_validate_expand_combine_with_axes_and_exclude() {
        // Validation errors: bad row label, empty row, mismatched keys, axis/row
        // parameter collision, reserved parameter name, unknown placeholder.
        let mut bad_rows = step(&["echo {{a}} {{missing}}"], &["**"], &[], &[]);
        bad_rows.matrix = Matrix {
            axes: BTreeMap::from([("a".to_owned(), MatrixAxis::Values(vec!["x".to_owned()]))]),
            rows: BTreeMap::from([
                ("Bad_Label".to_owned(), BTreeMap::new()),
                (
                    "first".to_owned(),
                    BTreeMap::from([
                        ("a".to_owned(), "dup".to_owned()),
                        ("rows".to_owned(), "reserved".to_owned()),
                        ("k".to_owned(), "1".to_owned()),
                        ("extra".to_owned(), "2".to_owned()),
                    ]),
                ),
                (
                    "second".to_owned(),
                    BTreeMap::from([("k".to_owned(), "3".to_owned())]),
                ),
            ]),
            exclude: BTreeMap::new(),
        };
        let err = Steps::new(BTreeMap::from([("bad".to_owned(), bad_rows)]))
            .expect_err("must refuse bad matrix.rows");
        assert!(err.iter().any(|m| m.contains("matrix row `Bad_Label`")));
        assert!(
            err.iter()
                .any(|m| m.contains("empty matrix row `Bad_Label`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("uses `a` in both `matrix` axes and `matrix.rows`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("uses `rows` as a matrix parameter name"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("row `second` is missing parameter `extra`"))
        );
        assert!(err.iter().any(|m| m.contains("`{{missing}}`")));

        // Standalone coupled rows expand to `<step>-<row>` and substitute everywhere.
        let mut rows_only = step(&["run {{suite}} {{workers}}"], &["{{dir}}/**"], &[], &[]);
        rows_only
            .meta
            .insert("pool".to_owned(), "{{pool}}".to_owned());
        rows_only.matrix.rows = BTreeMap::from([
            (
                "unit".to_owned(),
                BTreeMap::from([
                    ("suite".to_owned(), "not slow".to_owned()),
                    ("workers".to_owned(), "4".to_owned()),
                    ("dir".to_owned(), "core".to_owned()),
                    ("pool".to_owned(), "cpu".to_owned()),
                ]),
            ),
            (
                "heavy".to_owned(),
                BTreeMap::from([
                    ("suite".to_owned(), "heavy".to_owned()),
                    ("workers".to_owned(), "1".to_owned()),
                    ("dir".to_owned(), "accel".to_owned()),
                    ("pool".to_owned(), "gpu".to_owned()),
                ]),
            ),
        ]);

        // Combined axis + rows + `exclude` referencing `rows=<label>`.
        let mut combined = step(&["echo {{os}} {{flag}} {{workers}}"], &["**"], &[], &[]);
        combined.matrix = Matrix {
            axes: BTreeMap::from([(
                "os".to_owned(),
                MatrixAxis::Values(vec!["linux".to_owned(), "mac".to_owned()]),
            )]),
            rows: BTreeMap::from([
                (
                    "fast".to_owned(),
                    BTreeMap::from([
                        ("flag".to_owned(), "-q".to_owned()),
                        ("workers".to_owned(), "4".to_owned()),
                    ]),
                ),
                (
                    "gpu".to_owned(),
                    BTreeMap::from([
                        ("flag".to_owned(), "--gpu".to_owned()),
                        ("workers".to_owned(), "1".to_owned()),
                    ]),
                ),
            ]),
            exclude: BTreeMap::from([(
                "no-mac-gpu".to_owned(),
                BTreeMap::from([
                    ("os".to_owned(), "mac".to_owned()),
                    ("rows".to_owned(), "gpu".to_owned()),
                ]),
            )]),
        };

        let steps = Steps::new(BTreeMap::from([
            ("test".to_owned(), rows_only),
            ("run-os".to_owned(), combined),
        ]))
        .expect("sound");

        assert_eq!(steps.templates()["test"], ["test-heavy", "test-unit"]);
        assert_eq!(steps.all()["test-unit"].run, ["run not slow 4"]);
        assert_eq!(steps.all()["test-unit"].file_patterns(), ["core/**"]);
        assert_eq!(steps.all()["test-unit"].meta["pool"], "cpu");
        assert_eq!(steps.all()["test-heavy"].meta["pool"], "gpu");
        assert_eq!(
            steps.templates()["run-os"],
            ["run-os-linux-fast", "run-os-linux-gpu", "run-os-mac-fast"]
        );
    }

    #[test]
    fn guard_validates_skip_on_files_matrix_and_selection() {
        // Validation errors on guard commands, timeout, files, skip_on, and matrix placeholders.
        let mut no_cmd = step(&["true"], &["**"], &[], &[]);
        no_cmd.guard = Some(Guard {
            timeout: Some("0s".to_owned()),
            files: vec!["/abs".to_owned(), "@ghost".to_owned()],
            skip_on: vec!["exit:0".to_owned(), "exit:-1".to_owned(), "bad".to_owned()],
            ..Guard::default()
        });
        let mut both_cmd = step(&["true"], &["**"], &[], &[]);
        both_cmd.guard = Some(Guard {
            run: vec!["true".to_owned()],
            exec: vec!["true".to_owned()],
            ..Guard::default()
        });
        let mut bad_mat = step(&["echo {{x}}"], &["**"], &[], &[]);
        bad_mat.matrix.axes =
            BTreeMap::from([("x".to_owned(), MatrixAxis::Values(vec!["a".to_owned()]))]);
        bad_mat.guard = Some(Guard {
            run: vec!["check {{unknown}}".to_owned()],
            ..Guard::default()
        });

        let err = Steps::new(BTreeMap::from([
            ("no-cmd".to_owned(), no_cmd),
            ("both".to_owned(), both_cmd),
            ("mat".to_owned(), bad_mat),
        ]))
        .expect_err("must refuse invalid guards");
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd` guard has no command"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd` guard has `timeout"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd.guard` reads `/abs`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd.guard` reads `@ghost`"))
        );
        assert!(err.iter().any(|m| m.contains("entry `exit:0` is invalid")));
        assert!(err.iter().any(|m| m.contains("entry `exit:-1` is invalid")));
        assert!(err.iter().any(|m| m.contains("entry `bad` is invalid")));
        assert!(err.iter().any(|m| m.contains("`both` guard gives both")));
        assert!(err.iter().any(|m| m.contains("`{{unknown}}`")));

        // Selection semantics for `guard.files` vs unconditional `guard`:
        let mut guarded_files = step(&["run-v"], &["vision/**"], &[], &[]);
        guarded_files.guard = Some(Guard {
            run: vec!["dep-check vision".to_owned()],
            files: vec!["deps.lock".to_owned()],
            ..Guard::default()
        });
        let downstream = step(&["run-e2e"], &["e2e/**"], &["vision"], &[]);
        let mut precond = step(&["run-gpu"], &["gpu/**"], &[], &[]);
        precond.guard = Some(Guard {
            exec: vec!["test".to_owned(), "-e".to_owned(), "/dev/accel".to_owned()],
            ..Guard::default()
        });
        let steps = Steps::new(BTreeMap::from([
            ("vision".to_owned(), guarded_files),
            ("e2e".to_owned(), downstream),
            ("gpu".to_owned(), precond),
        ]))
        .expect("sound");

        // 1. Only `deps.lock` changed -> `vision` is selected with conditional guard pending
        //    (and `e2e` is conditionally invalidated by `vision` via `needs`).
        let lock_only = vec!["deps.lock".to_owned()];
        let needed = steps.needed(&lock_only);
        assert!(needed["vision"].guard_pending);
        assert!(needed["vision"].conditional);
        assert!(!needed["vision"].guarded);
        assert_eq!(needed["vision"].guard_files, ["deps.lock"]);
        assert!(needed["vision"].files.is_empty());
        assert!(needed["e2e"].conditional);
        assert_eq!(needed["e2e"].invalidated_by, ["vision"]);

        // 2. Both `vision/a.txt` and `deps.lock` changed -> `vision` runs without guard.
        let both = vec!["vision/a.txt".to_owned(), "deps.lock".to_owned()];
        let needed = steps.needed(&both);
        assert!(!needed["vision"].guard_pending);
        assert!(!needed["vision"].conditional);
        assert_eq!(needed["vision"].files, ["vision/a.txt"]);

        // 3. `e2e/t.txt` + `deps.lock` -> `e2e` pulls `vision` unconditionally (guard bypassed).
        let pulled = vec!["e2e/t.txt".to_owned(), "deps.lock".to_owned()];
        let needed = steps.needed(&pulled);
        assert!(!needed["vision"].guard_pending);
        assert!(!needed["vision"].conditional);
        assert_eq!(needed["vision"].steps, ["e2e"]);

        // 4. `gpu/a.txt` -> unconditional guard always runs inline (`guarded: true`).
        let gpu_only = vec!["gpu/a.txt".to_owned()];
        let needed = steps.needed(&gpu_only);
        assert!(needed["gpu"].guarded);
        assert!(!needed["gpu"].guard_pending);
        assert!(needed["gpu"].guard_files.is_empty());

        // 5. `--everything` bypasses `guard.files` guards, but keeps unconditional guards.
        let plan = steps
            .plan(
                crate::Selection::Everything {
                    reason: "`everything` is set".to_owned(),
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert!(!plan.steps["vision"].guarded);
        assert!(!plan.steps["vision"].guard_pending);
        assert!(plan.steps["gpu"].guarded);
    }

    #[test]
    fn each_validates_format_fields_placeholders_and_matrix_combination() {
        // Invalid `each` definitions are all collected cleanly.
        let mut no_cmd = step(&["echo '{{item}}'"], &["**"], &[], &[]);
        no_cmd.foreach = Some(Foreach {
            run: Vec::new(),
            exec: Vec::new(),
            format: ForeachFormat::JsonList,
            item: Some("BadName".to_owned()),
            fields: BTreeMap::from([("x".to_owned(), FieldType::Text)]),
            timeout: Some("0s".to_owned()),
        });
        let mut bad_records = step(&["echo '{{nope}}'"], &["**"], &[], &[]);
        bad_records.foreach = Some(Foreach {
            run: vec!["echo '[]'".to_owned()],
            exec: vec!["true".to_owned()],
            format: ForeachFormat::JsonRecords,
            item: Some("x".to_owned()),
            fields: BTreeMap::new(),
            timeout: None,
        });
        let mut bad_field = step(&["echo hi"], &["**"], &[], &[]);
        bad_field.foreach = Some(Foreach {
            run: vec!["echo '[]'".to_owned()],
            exec: Vec::new(),
            format: ForeachFormat::JsonRecords,
            item: None,
            fields: BTreeMap::from([
                ("bad-hyphen".to_owned(), FieldType::Text),
                ("type".to_owned(), FieldType::Number),
            ]),
            timeout: None,
        });
        let mut unused_item = step(&["echo plain"], &["**"], &[], &[]);
        unused_item.foreach = Some(Foreach {
            run: vec!["echo '[]'".to_owned()],
            exec: Vec::new(),
            format: ForeachFormat::JsonList,
            item: None,
            fields: BTreeMap::new(),
            timeout: None,
        });
        let mut unknown_param = step(&["echo '{{item}}' '{{ghost}}'"], &["**"], &[], &[]);
        unknown_param.foreach = Some(Foreach {
            run: vec!["echo '[]'".to_owned()],
            exec: Vec::new(),
            format: ForeachFormat::JsonList,
            item: None,
            fields: BTreeMap::new(),
            timeout: None,
        });
        let mut mat_collide = step(&["echo '{{pkg}}'"], &["**"], &[], &[]);
        mat_collide.matrix.axes =
            BTreeMap::from([("pkg".to_owned(), MatrixAxis::Values(vec!["a".to_owned()]))]);
        mat_collide.foreach = Some(Foreach {
            run: vec!["echo '[]'".to_owned()],
            exec: Vec::new(),
            format: ForeachFormat::JsonList,
            item: Some("pkg".to_owned()),
            fields: BTreeMap::new(),
            timeout: None,
        });

        let err = Steps::new(BTreeMap::from([
            ("no-cmd".to_owned(), no_cmd),
            ("bad-rec".to_owned(), bad_records),
            ("bad-field".to_owned(), bad_field),
            ("unused".to_owned(), unused_item),
            ("unknown".to_owned(), unknown_param),
            ("collide".to_owned(), mat_collide),
        ]))
        .expect_err("must refuse invalid each definitions");
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd` `foreach` has no command"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`no-cmd` `foreach` has `timeout"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("cannot also declare `fields`"))
        );
        assert!(err.iter().any(|m| m.contains("item name `BadName`")));
        assert!(
            err.iter()
                .any(|m| m.contains("`bad-rec` `foreach` gives both"))
        );
        assert!(err.iter().any(|m| m.contains("cannot also set `item`")));
        assert!(
            err.iter()
                .any(|m| m.contains("must declare at least one field"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("field `bad-hyphen` is invalid"))
        );
        assert!(err.iter().any(|m| m.contains("field `type` is invalid")));
        assert!(
            err.iter()
                .any(|m| m.contains("never references its item parameter"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("`{{ghost}}`, which is not declared in `foreach`"))
        );
        assert!(
            err.iter()
                .any(|m| m.contains("uses `pkg` in both `matrix` and `foreach`"))
        );

        // Valid static matrix + dynamic `each` preserves `{{shard}}` while substituting `{{os}}`.
        let mut combined = step(&["echo '{{os}}:{{shard}}'"], &["**"], &[], &[]);
        combined.matrix.axes = BTreeMap::from([(
            "os".to_owned(),
            MatrixAxis::Values(vec!["linux".to_owned(), "mac".to_owned()]),
        )]);
        combined.foreach = Some(Foreach {
            run: vec!["echo '[\"{{os}}-1\"]'".to_owned()],
            exec: Vec::new(),
            format: ForeachFormat::JsonList,
            item: Some("shard".to_owned()),
            fields: BTreeMap::new(),
            timeout: Some("10s".to_owned()),
        });
        let ok = Steps::new(BTreeMap::from([("run".to_owned(), combined)])).expect("sound");
        assert_eq!(ok.all()["run-linux"].run, ["echo 'linux:{{shard}}'"]);
        assert_eq!(
            ok.all()["run-linux"].foreach.as_ref().unwrap().run,
            ["echo '[\"linux-1\"]'"]
        );
        let plan = ok
            .plan(
                crate::Selection::Everything {
                    reason: "`everything` is set".to_owned(),
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert!(plan.steps["run-linux"].dynamic);
        assert!(plan.steps["run-mac"].dynamic);
    }

    #[test]
    fn tightened_schema_deserialization_contracts() {
        // Explicit `matrix.axes` + named `matrix.exclude` succeeds.
        let ok: Step = serde_json::from_str(
            r#"{
                "run": "echo {{os}} {{arch}}",
                "files": ["**"],
                "matrix": {
                    "axes": { "os": ["linux", "win"], "arch": ["x64", "arm64"] },
                    "exclude": { "no-win-arm": { "os": "win", "arch": "arm64" } }
                }
            }"#,
        )
        .expect("explicit matrix schema parses");
        assert_eq!(ok.matrix.axes.len(), 2);
        assert_eq!(ok.matrix.exclude.len(), 1);

        // Old implicit top-level axis inside `matrix` is refused.
        let err = serde_json::from_str::<Step>(
            r#"{
                "run": "echo {{os}}",
                "files": ["**"],
                "matrix": { "os": ["linux"] }
            }"#,
        )
        .expect_err("implicit axis under matrix must fail");
        assert!(err.to_string().contains("unknown field `os`"), "{err}");

        // Old string-list `matrix.exclude` mini-DSL is refused.
        let err = serde_json::from_str::<Step>(
            r#"{
                "run": "echo {{os}}",
                "files": ["**"],
                "matrix": {
                    "axes": { "os": ["linux", "win"] },
                    "exclude": ["os=win"]
                }
            }"#,
        )
        .expect_err("string-list matrix.exclude must fail");
        assert!(err.to_string().contains("invalid type"), "{err}");

        // Old untyped list form of `foreach.fields` is refused; typed map succeeds.
        let err = serde_json::from_str::<Step>(
            r#"{
                "run": "echo {{path}}",
                "files": ["**"],
                "foreach": {
                    "run": "echo []",
                    "format": "json-records",
                    "fields": ["path"]
                }
            }"#,
        )
        .expect_err("untyped list foreach.fields must fail");
        assert!(err.to_string().contains("invalid type"), "{err}");

        let ok_each: Step = serde_json::from_str(
            r#"{
                "run": "echo {{path}} {{n}}",
                "files": ["**"],
                "foreach": {
                    "run": "echo []",
                    "format": "json-records",
                    "fields": { "path": "text", "n": "number" }
                }
            }"#,
        )
        .expect("typed map foreach.fields parses");
        assert_eq!(
            ok_each.foreach.unwrap().fields,
            BTreeMap::from([
                ("n".to_owned(), FieldType::Number),
                ("path".to_owned(), FieldType::Text),
            ])
        );

        // Implicit `files` rule:
        // - Conditional guard or invalidating edge (`needs`/`follows`) defaults `files` to `[]`.
        // - Standalone step or `finally` omitting `files` defaults to `["**"]`.
        let guarded_step: Step = serde_json::from_str(
            r#"{
                "run": "true",
                "guard": { "run": "true", "files": ["deps.lock"] }
            }"#,
        )
        .expect("files may be omitted when guard.files is set");
        let standalone_step: Step = serde_json::from_str(r#"{ "run": "true" }"#).expect("parses");
        let standalone_finally: FinallyStep =
            serde_json::from_str(r#"{ "run": "true" }"#).expect("parses");
        let consumer_step: Step =
            serde_json::from_str(r#"{ "run": "true", "needs": ["g"] }"#).expect("parses");

        let validated = Steps::from_description(Description {
            steps: BTreeMap::from([
                ("g".to_owned(), guarded_step),
                ("s".to_owned(), standalone_step),
                ("c".to_owned(), consumer_step),
            ]),
            finally: BTreeMap::from([("f".to_owned(), standalone_finally)]),
            ..Description::default()
        })
        .expect("implicit files validate cleanly");
        assert!(validated.all()["g"].file_patterns().is_empty());
        assert!(validated.all()["c"].file_patterns().is_empty());
        assert_eq!(validated.all()["s"].file_patterns(), ["**"]);
        assert_eq!(validated.all()["f"].file_patterns(), ["**"]);
        // Implicit `["**"]` on `finally` stays `not-needed` when zero main steps match.
        let fin_only = Steps::from_description(Description {
            steps: BTreeMap::from([("src".to_owned(), step(&["true"], &["src/**"], &[], &[]))]),
            finally: BTreeMap::from([(
                "cleanup".to_owned(),
                FinallyStep {
                    run: vec!["true".to_owned()],
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("sound");
        assert!(
            fin_only.needed(&["docs/typo.md".to_owned()]).is_empty(),
            "implicit finally must stay not-needed when zero main steps run"
        );
        assert!(
            fin_only
                .needed(&["src/lib.txt".to_owned()])
                .contains_key("cleanup"),
            "implicit finally runs once a main step runs"
        );
    }

    #[test]
    fn step_templates_validate_compose_merge_and_combine_with_matrix_and_each() {
        // 1. Validation faults: bad name, unknown parent, duplicate/overlapping params,
        //    undeclared/unused params (including dead `with` chains), unknown template,
        //    `with` without `use`, missing required param, unknown `with` key,
        //    `with`+`matrix` collision, and omitted `files` when template has no `files`.
        let err = Steps::from_description(Description {
            templates: BTreeMap::from([
                (
                    "Bad_Tmpl".to_owned(),
                    Template {
                        params: vec!["x".to_owned(), "x".to_owned(), "Bad".to_owned()],
                        with: BTreeMap::from([("x".to_owned(), "1".to_owned())]),
                        run: vec!["echo {{x}}".to_owned()],
                        exec: vec!["echo".to_owned()],
                        ..Template::default()
                    },
                ),
                (
                    "broken-params".to_owned(),
                    Template {
                        params: vec!["used".to_owned(), "unused".to_owned()],
                        with: BTreeMap::from([
                            ("dead-a".to_owned(), "{{dead-b}}".to_owned()),
                            ("dead-b".to_owned(), "val".to_owned()),
                        ]),
                        run: vec!["echo {{used}} {{undeclared}}".to_owned()],
                        ..Template::default()
                    },
                ),
                (
                    "no-files".to_owned(),
                    Template {
                        params: vec!["pkg".to_owned()],
                        run: vec!["echo {{pkg}}".to_owned()],
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([
                (
                    "with-no-use".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        with: BTreeMap::from([("a".to_owned(), "1".to_owned())]),
                        ..Step::default()
                    },
                ),
                (
                    "missing-tmpl".to_owned(),
                    Step {
                        use_templates: vec!["ghost".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "bad-use".to_owned(),
                    Step {
                        use_templates: vec!["no-files".to_owned()],
                        with: BTreeMap::from([("typo".to_owned(), "1".to_owned())]),
                        ..Step::default()
                    },
                ),
                (
                    "implicit-mat".to_owned(),
                    Step {
                        use_templates: vec!["no-files".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "pkg".to_owned(),
                                MatrixAxis::Values(vec!["a".to_owned(), "b".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Step::default()
                    },
                ),
            ]),
            ..Description::default()
        })
        .expect_err("must refuse invalid templates and usages");

        for expected in [
            "`Bad_Tmpl` is not a name for a template",
            "lists parameter `x` more than once",
            "declares `x` in both `params` and `with`",
            "gives both `run` and `exec`",
            "references `{{undeclared}}`, which is not declared",
            "declares parameter `unused`, which is never referenced",
            "declares parameter `dead-a`, which is never referenced",
            "declares parameter `dead-b`, which is never referenced",
            "`with-no-use` sets `with.a`, but does not `use` any template",
            "`missing-tmpl` uses template `ghost`",
            "`bad-use` passes `with.typo`",
            "`bad-use` is missing required template parameter `pkg`",
            "`implicit-mat` is missing required template parameter `pkg`",
        ] {
            assert!(
                err.iter().any(|m| m.contains(expected)),
                "missing `{expected}` in {err:?}"
            );
        }

        // 2. Template inheritance cycles are refused cleanly.
        let cyclic = Steps::from_description(Description {
            templates: BTreeMap::from([
                (
                    "a".to_owned(),
                    Template {
                        use_templates: vec!["b".to_owned()],
                        ..Template::default()
                    },
                ),
                (
                    "b".to_owned(),
                    Template {
                        use_templates: vec!["a".to_owned()],
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([("ok".to_owned(), step(&["true"], &["**"], &[], &[]))]),
            ..Description::default()
        })
        .expect_err("must refuse template cycle");
        assert!(
            cyclic
                .iter()
                .any(|m| m.contains("`a` uses `b` uses `a`: a template uses itself")),
            "{cyclic:?}"
        );

        // 3. Full composition: defaults < diamond templates (left-to-right) < step,
        //    scalar overrides (`allow_failure = false`, `retries = 0`, `exec` replacing `run`),
        //    map merges (`env`, `meta`), list appends (`files`, `needs`, `after`),
        //    transitive `with` specialization, `matrix` filling template params, `each`,
        //    literal `{{{{` preservation, and `[finally.*]` template use.
        let steps = Steps::from_description(Description {
            defaults: Defaults {
                dir: Some("default-dir".to_owned()),
                env: BTreeMap::from([
                    ("FROM_DEF".to_owned(), "d".to_owned()),
                    ("SHARED".to_owned(), "from-def".to_owned()),
                ]),
                timeout: Some("1m".to_owned()),
                retries: Some(3),
                meta: BTreeMap::from([
                    ("tier".to_owned(), "ci".to_owned()),
                    ("pool".to_owned(), "default".to_owned()),
                ]),
            },
            templates: BTreeMap::from([
                (
                    "root".to_owned(),
                    Template {
                        files: Some(vec!["common/**".to_owned()]),
                        env: BTreeMap::from([
                            ("SHARED".to_owned(), "from-root".to_owned()),
                            ("KEEP".to_owned(), "root".to_owned()),
                        ]),
                        timeout: Some("5m".to_owned()),
                        allow_failure: Some(true),
                        meta: BTreeMap::from([("pool".to_owned(), "cpu".to_owned())]),
                        ..Template::default()
                    },
                ),
                (
                    "pkg-check".to_owned(),
                    Template {
                        use_templates: vec!["root".to_owned()],
                        params: vec!["pkg".to_owned()],
                        with: BTreeMap::from([("flags".to_owned(), "--fast".to_owned())]),
                        run: vec!["check {{pkg}} {{flags}} '{{{{keep}}'".to_owned()],
                        files: Some(vec!["packages/{{pkg}}/**".to_owned()]),
                        needs: vec!["prep".to_owned()],
                        env: BTreeMap::from([("SHARED".to_owned(), "from-pkg".to_owned())]),
                        ..Template::default()
                    },
                ),
                (
                    "gpu-mixin".to_owned(),
                    Template {
                        use_templates: vec!["root".to_owned()],
                        meta: BTreeMap::from([("pool".to_owned(), "gpu".to_owned())]),
                        timeout: Some("30m".to_owned()),
                        after: vec!["lint".to_owned()],
                        ..Template::default()
                    },
                ),
                (
                    "svc-check".to_owned(),
                    Template {
                        use_templates: vec!["pkg-check".to_owned()],
                        params: vec!["svc".to_owned()],
                        with: BTreeMap::from([("pkg".to_owned(), "svc-{{svc}}".to_owned())]),
                        ..Template::default()
                    },
                ),
                (
                    "sharded".to_owned(),
                    Template {
                        params: vec!["suite".to_owned()],
                        run: vec!["run {{suite}} {{shard}} '{{{{lit}}'".to_owned()],
                        files: Some(vec!["suites/{{suite}}/**".to_owned()]),
                        foreach: Some(Foreach {
                            run: vec!["echo '[\"{{suite}}-1\"]'".to_owned()],
                            exec: Vec::new(),
                            format: ForeachFormat::JsonList,
                            item: Some("shard".to_owned()),
                            fields: BTreeMap::new(),
                            timeout: None,
                        }),
                        ..Template::default()
                    },
                ),
                (
                    "cleanup-base".to_owned(),
                    Template {
                        params: vec!["target".to_owned()],
                        run: vec!["rm -rf {{target}}".to_owned()],
                        files: Some(vec![]),
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([
                ("prep".to_owned(), step(&["true"], &["**"], &[], &[])),
                ("lint".to_owned(), step(&["true"], &["**"], &[], &[])),
                (
                    // Diamond: `pkg-check` and `gpu-mixin` both inherit `root`.
                    // `root` must appear once before both, so `pkg-check`'s `SHARED`
                    // is NOT clobbered by `root`, and `common/**` is not duplicated.
                    "vision-test".to_owned(),
                    Step {
                        use_templates: vec!["pkg-check".to_owned(), "gpu-mixin".to_owned()],
                        with: BTreeMap::from([("pkg".to_owned(), "vision".to_owned())]),
                        files: Some(vec!["cuda/**".to_owned()]),
                        needs: vec!["lint".to_owned()],
                        retries: Some(0),
                        allow_failure: Some(false),
                        ..Step::default()
                    },
                ),
                (
                    // Step overrides `run` with `exec` and uses transitive `svc-check`.
                    "api-exec".to_owned(),
                    Step {
                        use_templates: vec!["svc-check".to_owned()],
                        with: BTreeMap::from([("svc".to_owned(), "api".to_owned())]),
                        exec: vec!["run-bin".to_owned(), "{{pkg}}".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    // Matrix explicitly passes `pkg` and `flags` via `with`.
                    "pkg-matrix".to_owned(),
                    Step {
                        use_templates: vec!["pkg-check".to_owned()],
                        with: BTreeMap::from([
                            ("pkg".to_owned(), "{{pkg}}".to_owned()),
                            ("flags".to_owned(), "{{flags}}".to_owned()),
                        ]),
                        matrix: Matrix {
                            axes: BTreeMap::from([
                                (
                                    "pkg".to_owned(),
                                    MatrixAxis::Values(vec!["auth".to_owned(), "web".to_owned()]),
                                ),
                                (
                                    "flags".to_owned(),
                                    MatrixAxis::Values(vec!["quick".to_owned(), "full".to_owned()]),
                                ),
                            ]),
                            ..Matrix::default()
                        },
                        ..Step::default()
                    },
                ),
                (
                    // Template with `each` preserves `{{shard}}` and `{{{{lit}}}}`.
                    "sharded-unit".to_owned(),
                    Step {
                        use_templates: vec!["sharded".to_owned()],
                        with: BTreeMap::from([("suite".to_owned(), "unit".to_owned())]),
                        ..Step::default()
                    },
                ),
            ]),
            finally: BTreeMap::from([(
                "cleanup".to_owned(),
                FinallyStep {
                    on: FinallyOn::Always,
                    use_templates: vec!["cleanup-base".to_owned()],
                    with: BTreeMap::from([("target".to_owned(), "tmp/out".to_owned())]),
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("valid template composition");

        let v = &steps.all()["vision-test"];
        assert_eq!(v.run, ["check vision --fast '{{keep}}'"]);
        assert_eq!(
            v.file_patterns(),
            ["common/**", "packages/vision/**", "cuda/**"]
        );
        assert_eq!(v.needs, ["prep", "lint"]);
        assert_eq!(v.after, ["lint"]);
        assert_eq!(v.dir.as_deref(), Some("default-dir"));
        assert_eq!(v.env["FROM_DEF"], "d");
        assert_eq!(v.env["KEEP"], "root");
        assert_eq!(v.env["SHARED"], "from-pkg");
        assert_eq!(v.timeout.as_deref(), Some("30m"));
        assert_eq!(v.retries, Some(0));
        assert!(!v.allows_failure());
        assert_eq!(v.meta["tier"], "ci");
        assert_eq!(v.meta["pool"], "gpu");

        let api = &steps.all()["api-exec"];
        assert!(api.run.is_empty());
        assert_eq!(api.exec, ["run-bin", "svc-api"]);
        assert_eq!(api.file_patterns(), ["common/**", "packages/svc-api/**"]);
        assert!(api.allows_failure());

        let m = &steps.all()["pkg-matrix-full-auth"];
        assert_eq!(m.run, ["check auth full '{{keep}}'"]);
        assert_eq!(m.file_patterns(), ["common/**", "packages/auth/**"]);
        assert_eq!(m.needs, ["prep"]);

        let s = &steps.all()["sharded-unit"];
        assert_eq!(s.run, ["run unit {{shard}} '{{{{lit}}'"]);
        assert_eq!(s.foreach.as_ref().unwrap().run, ["echo '[\"unit-1\"]'"]);
        assert_eq!(s.file_patterns(), ["suites/unit/**"]);

        let c = &steps.all()["cleanup"];
        assert_eq!(c.run, ["rm -rf tmp/out"]);
        assert!(c.file_patterns().is_empty());
        assert_eq!(steps.finally_on("cleanup"), Some(FinallyOn::Always));
    }

    #[test]
    fn template_matrix_inheritance_override_passthrough_and_refusals() {
        // 1. Valid composition:
        // - `base` has required `pkg`, optional `runner = "linux"`, transitive `tag = "{{pkg}}-{{runner}}"`.
        // - `dual` inherits `base`, adds `matrix.axes.runner`, forwards `with = { runner = "x-{{runner}}" }`.
        // - `rows-tmpl` inherits `base`, overrides with `matrix.rows` whose values reference template `{{pkg}}`.
        // - `standalone` defines its own `matrix` directly and uses `{{os}}` + `{{{{lit}}` without `with`.
        // - `cleanup-tmpl` has `matrix.axes.zone = ["a", "b"]` inherited by a `finally` step.
        let steps = Steps::from_description(Description {
            templates: BTreeMap::from([
                (
                    "base".to_owned(),
                    Template {
                        params: vec!["pkg".to_owned()],
                        with: BTreeMap::from([
                            ("runner".to_owned(), "linux".to_owned()),
                            ("tag".to_owned(), "{{pkg}}-{{runner}}".to_owned()),
                        ]),
                        run: vec!["test {{tag}} '{{{{lit}}'".to_owned()],
                        files: Some(vec!["pkgs/{{pkg}}/**".to_owned()]),
                        meta: BTreeMap::from([("runner".to_owned(), "{{runner}}".to_owned())]),
                        ..Template::default()
                    },
                ),
                (
                    "dual".to_owned(),
                    Template {
                        use_templates: vec!["base".to_owned()],
                        with: BTreeMap::from([("runner".to_owned(), "x-{{runner}}".to_owned())]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "runner".to_owned(),
                                MatrixAxis::Labeled(BTreeMap::from([
                                    ("linux".to_owned(), "u24".to_owned()),
                                    ("mac".to_owned(), "m15".to_owned()),
                                ])),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "rows-tmpl".to_owned(),
                    Template {
                        use_templates: vec!["dual".to_owned()],
                        with: BTreeMap::from([("runner".to_owned(), "{{runner}}".to_owned())]),
                        matrix: Matrix {
                            rows: BTreeMap::from([
                                (
                                    "fast".to_owned(),
                                    BTreeMap::from([(
                                        "runner".to_owned(),
                                        "{{pkg}}-fast".to_owned(),
                                    )]),
                                ),
                                (
                                    "slow".to_owned(),
                                    BTreeMap::from([(
                                        "runner".to_owned(),
                                        "{{pkg}}-slow".to_owned(),
                                    )]),
                                ),
                            ]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "standalone".to_owned(),
                    Template {
                        params: vec!["label".to_owned()],
                        run: vec!["run {{label}} {{os}} '{{{{raw}}'".to_owned()],
                        files: Some(vec!["s/**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "os".to_owned(),
                                MatrixAxis::Values(vec!["lin".to_owned(), "mac".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "cleanup-tmpl".to_owned(),
                    Template {
                        run: vec!["rm -rf /tmp/{{zone}}".to_owned()],
                        files: Some(vec![]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "zone".to_owned(),
                                MatrixAxis::Values(vec!["a".to_owned(), "b".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([
                // Single-line bodyless inheritance of `dual`'s matrix.
                (
                    "core".to_owned(),
                    Step {
                        use_templates: vec!["dual".to_owned()],
                        with: BTreeMap::from([("pkg".to_owned(), "core".to_owned())]),
                        ..Step::default()
                    },
                ),
                // Child template `rows-tmpl` overrides `dual`'s axes with rows using `{{pkg}}`.
                (
                    "sim".to_owned(),
                    Step {
                        use_templates: vec!["rows-tmpl".to_owned()],
                        with: BTreeMap::from([("pkg".to_owned(), "sim".to_owned())]),
                        follows: vec!["core".to_owned()],
                        ..Step::default()
                    },
                ),
                // Step replaces inherited `dual` matrix whole and overrides `with.runner`.
                (
                    "custom".to_owned(),
                    Step {
                        use_templates: vec!["dual".to_owned()],
                        with: BTreeMap::from([
                            ("pkg".to_owned(), "custom".to_owned()),
                            ("runner".to_owned(), "{{arch}}".to_owned()),
                        ]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "arch".to_owned(),
                                MatrixAxis::Values(vec!["arm".to_owned(), "x64".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Step::default()
                    },
                ),
                // Step references inherited template matrix parameter `{{os}}` inside `step.with`.
                (
                    "derived".to_owned(),
                    Step {
                        use_templates: vec!["standalone".to_owned()],
                        with: BTreeMap::from([("label".to_owned(), "app-{{os}}".to_owned())]),
                        ..Step::default()
                    },
                ),
            ]),
            finally: BTreeMap::from([(
                "clean".to_owned(),
                FinallyStep {
                    on: FinallyOn::Always,
                    use_templates: vec!["cleanup-tmpl".to_owned()],
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("valid template matrix composition");

        assert_eq!(steps.all()["core-linux"].run, ["test core-x-u24 '{{lit}}'"]);
        assert_eq!(steps.all()["core-linux"].meta["runner"], "x-u24");
        assert_eq!(steps.all()["core-mac"].run, ["test core-x-m15 '{{lit}}'"]);
        assert_eq!(steps.all()["core-mac"].meta["runner"], "x-m15");

        assert_eq!(steps.all()["sim-fast"].run, ["test sim-sim-fast '{{lit}}'"]);
        assert_eq!(steps.all()["sim-slow"].run, ["test sim-sim-slow '{{lit}}'"]);
        assert_eq!(steps.all()["sim-fast"].follows, ["core-linux", "core-mac"]);

        assert_eq!(steps.all()["custom-arm"].run, ["test custom-arm '{{lit}}'"]);
        assert_eq!(steps.all()["custom-x64"].run, ["test custom-x64 '{{lit}}'"]);

        assert_eq!(
            steps.all()["derived-lin"].run,
            ["run app-lin lin '{{raw}}'"]
        );
        assert_eq!(
            steps.all()["derived-mac"].run,
            ["run app-mac mac '{{raw}}'"]
        );

        assert_eq!(steps.all()["clean-a"].run, ["rm -rf /tmp/a"]);
        assert_eq!(steps.all()["clean-b"].run, ["rm -rf /tmp/b"]);
        assert_eq!(steps.finally_on("clean-a"), Some(FinallyOn::Always));
        assert_eq!(steps.finally_on("clean-b"), Some(FinallyOn::Always));

        // 2. Refusals:
        //    - `params` + `matrix` collision on same template
        //    - inherited `with` default + `matrix` collision without explicit passthrough
        //    - `matrix` + `foreach` collision on template
        //    - undeclared template param inside template `matrix` value
        //    - eager refusal of invalid template `matrix` (all excluded / empty axis)
        let bad = Steps::from_description(Description {
            templates: BTreeMap::from([
                (
                    "parent".to_owned(),
                    Template {
                        with: BTreeMap::from([("runner".to_owned(), "linux".to_owned())]),
                        run: vec!["echo {{runner}}".to_owned()],
                        files: Some(vec!["a/**".to_owned()]),
                        ..Template::default()
                    },
                ),
                (
                    "shadow".to_owned(),
                    Template {
                        use_templates: vec!["parent".to_owned()],
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "runner".to_owned(),
                                MatrixAxis::Values(vec!["a".to_owned(), "b".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "param-clash".to_owned(),
                    Template {
                        params: vec!["os".to_owned()],
                        run: vec!["echo {{os}}".to_owned()],
                        files: Some(vec!["b/**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "os".to_owned(),
                                MatrixAxis::Values(vec!["lin".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "foreach-clash".to_owned(),
                    Template {
                        run: vec!["echo {{item}}".to_owned()],
                        files: Some(vec!["c/**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "item".to_owned(),
                                MatrixAxis::Values(vec!["x".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        foreach: Some(Foreach {
                            run: vec!["echo '[\"a\"]'".to_owned()],
                            exec: Vec::new(),
                            format: ForeachFormat::JsonList,
                            item: None,
                            fields: BTreeMap::new(),
                            timeout: None,
                        }),
                        ..Template::default()
                    },
                ),
                (
                    "bad-mat-ref".to_owned(),
                    Template {
                        run: vec!["echo {{val}}".to_owned()],
                        files: Some(vec!["d/**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "val".to_owned(),
                                MatrixAxis::Labeled(BTreeMap::from([(
                                    "one".to_owned(),
                                    "{{ghost}}".to_owned(),
                                )])),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
                (
                    "all-excluded".to_owned(),
                    Template {
                        run: vec!["echo {{os}}".to_owned()],
                        files: Some(vec!["e/**".to_owned()]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "os".to_owned(),
                                MatrixAxis::Values(vec!["lin".to_owned()]),
                            )]),
                            exclude: BTreeMap::from([(
                                "drop".to_owned(),
                                BTreeMap::from([("os".to_owned(), "lin".to_owned())]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([(
                "ok".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..Step::default()
                },
            )]),
            ..Description::default()
        })
        .expect_err("invalid template matrices must be refused");
        assert!(
            bad.iter()
                .any(|e| e.contains("shadow") && e.contains("collides"))
        );
        assert!(
            bad.iter()
                .any(|e| e.contains("param-clash") && e.contains("both `params` and `matrix`"))
        );
        assert!(
            bad.iter()
                .any(|e| e.contains("foreach-clash") && e.contains("both `matrix` and `foreach`"))
        );
        assert!(
            bad.iter()
                .any(|e| e.contains("bad-mat-ref") && e.contains("{{ghost}}"))
        );
        assert!(
            bad.iter()
                .any(|e| e.contains("all-excluded") && e.contains("excludes every combination"))
        );

        // 3. Step overriding an inherited matrix without rebinding the old matrix axis
        //    must report a missing matrix parameter, not a bogus self-cycle.
        let override_err = Steps::from_description(Description {
            templates: BTreeMap::from([
                (
                    "base".to_owned(),
                    Template {
                        with: BTreeMap::from([("runner".to_owned(), "linux".to_owned())]),
                        run: vec!["echo {{runner}}".to_owned()],
                        files: Some(vec!["a/**".to_owned()]),
                        ..Template::default()
                    },
                ),
                (
                    "dual".to_owned(),
                    Template {
                        use_templates: vec!["base".to_owned()],
                        with: BTreeMap::from([("runner".to_owned(), "{{runner}}".to_owned())]),
                        matrix: Matrix {
                            axes: BTreeMap::from([(
                                "runner".to_owned(),
                                MatrixAxis::Values(vec!["lin".to_owned(), "mac".to_owned()]),
                            )]),
                            ..Matrix::default()
                        },
                        ..Template::default()
                    },
                ),
            ]),
            steps: BTreeMap::from([(
                "broken".to_owned(),
                Step {
                    use_templates: vec!["dual".to_owned()],
                    matrix: Matrix {
                        axes: BTreeMap::from([(
                            "arch".to_owned(),
                            MatrixAxis::Values(vec!["x64".to_owned()]),
                        )]),
                        ..Matrix::default()
                    },
                    ..Step::default()
                },
            )]),
            ..Description::default()
        })
        .expect_err("overridden matrix missing `runner` must fail cleanly");
        assert!(
            override_err.iter().any(|e| e.contains("`broken`")
                && e.contains("{{runner}}")
                && e.contains("matrix")),
            "expected missing matrix param diagnostic, got: {override_err:?}"
        );
        assert!(
            !override_err
                .iter()
                .any(|e| e.contains("reference themselves")),
            "must not report a false default self-cycle: {override_err:?}"
        );
    }
}
