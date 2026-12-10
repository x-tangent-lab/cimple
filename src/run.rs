//! A run of the machine of the needed steps: what it tells as it goes, and
//! how each step ended.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use machine::syntax::Head;
use machine::{RunOptions as MachineRunOptions, Running, ShellOptions, Val};
use serde::{Deserialize, Serialize};

use crate::made::{Made, WorkRole};
use crate::plan::{Plan, Selection};
use crate::schema::{SCHEMA_VERSION, default_schema_version};
use crate::steps::{FieldType, Foreach, ForeachFormat, Steps};

/// A cloneable, thread-safe handle that cancels a run and terminates any
/// active child process groups.
///
/// Pass a reference inside [`RunOptions::cancel`] and call [`Cancel::cancel`]
/// from another thread (for example, a signal handler thread) to stop all
/// running steps cleanly.
#[derive(Clone, Default)]
pub struct Cancel(machine::Cancel);

impl Cancel {
    /// Creates a new, uncancelled handle.
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Triggers cancellation and terminates active child process groups.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Returns `true` if [`Cancel::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// Which output stream of a step produced a [`Told::Line`] event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stream {
    /// Standard output (`stdout`).
    Stdout,
    /// Standard error (`stderr`).
    Stderr,
}

/// Execution options for [`Made::run_with`], [`Made::run_report`], and
/// [`Steps::run_plan`].
///
/// Construct with [`RunOptions::new`] (or [`RunOptions::default`]) and
/// configure via the builder methods ([`dir`](Self::dir), [`jobs`](Self::jobs),
/// [`logs`](Self::logs), [`stream`](Self::stream), [`cancel`](Self::cancel),
/// [`base`](Self::base), [`merge_base`](Self::merge_base)).
#[derive(Default)]
#[non_exhaustive]
pub struct RunOptions<'a> {
    /// Base working directory (repository root). Defaults to the current folder.
    /// Individual steps with `dir` run relative to this directory.
    pub dir: Option<&'a Path>,
    /// Maximum number of steps running at once (`None` or `Some(0)` = unlimited).
    pub jobs: Option<usize>,
    /// Folder where each step's stdout and stderr are written as log files.
    pub logs: Option<&'a Path>,
    /// Whether to emit [`Told::Line`] events live as steps write lines.
    pub stream: bool,
    /// Optional handle that cancels the run and terminates child process trees.
    pub cancel: Option<&'a Cancel>,
    /// Git base ref exposed as `CIMPLE_BASE` to conditional `guard [files]`
    /// commands.
    pub base: Option<&'a str>,
    /// Resolved git merge-base SHA exposed as `CIMPLE_MERGE_BASE` to
    /// conditional `guard [files]` commands.
    pub merge_base: Option<&'a str>,
}

impl<'a> RunOptions<'a> {
    /// Creates default execution options (current folder, unlimited concurrency,
    /// buffered output, no log files, and no cancellation handle).
    pub fn new() -> RunOptions<'a> {
        RunOptions::default()
    }

    /// Sets the base working directory (repository root).
    pub fn dir(mut self, dir: &'a Path) -> Self {
        self.dir = Some(dir);
        self
    }

    /// Caps how many steps run concurrently (`0` means unlimited).
    pub fn jobs(mut self, jobs: usize) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Sets the folder where per-step stdout and stderr logs are written.
    pub fn logs(mut self, logs: &'a Path) -> Self {
        self.logs = Some(logs);
        self
    }

    /// Enables or disables live [`Told::Line`] streaming.
    pub fn stream(mut self, stream: bool) -> Self {
        self.stream = stream;
        self
    }

    /// Attaches a [`Cancel`] handle to abort the run and terminate active child
    /// process groups.
    pub fn cancel(mut self, cancel: &'a Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Sets the git base ref exposed as `CIMPLE_BASE` to conditional guards.
    pub fn base(mut self, base: &'a str) -> Self {
        self.base = Some(base);
        self
    }

    /// Sets the resolved git merge-base commit SHA exposed as
    /// `CIMPLE_MERGE_BASE` to conditional guards.
    pub fn merge_base(mut self, merge_base: &'a str) -> Self {
        self.merge_base = Some(merge_base);
        self
    }
}

/// How a scheduled step ended during [`Made::run`] or [`Made::run_with`].
///
/// For a report that covers every step in the description (including
/// [`StepStatus::NotNeeded`]), see [`Made::run_report`] and [`StepStatus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum End {
    /// Its command ended with status 0.
    Passed,
    /// Its command ended with another status, timed out, was ended by a
    /// signal, or could not start (after exhausting any retries).
    Failed,
    /// Its command failed or timed out, but `allow_failure = true` was set,
    /// so it did not fail the run or block downstream steps.
    AllowedFailure,
    /// Its runtime `guard` matched `skip_on`, or a prerequisite it `needs` was
    /// skipped.
    Skipped,
    /// A step that it waits for failed, or `fail_fast` stopped the run
    /// before it finished.
    Blocked,
}

/// Final outcome of a step in a [`Report`].
///
/// Serializes in kebab-case: `"passed"`, `"failed"`, `"allowed-failure"`,
/// `"skipped"`, `"blocked"`, or `"not-needed"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum StepStatus {
    /// Its command ended with status 0.
    Passed,
    /// Its command ended with another status, timed out, was ended by a
    /// signal, or could not start (after exhausting any retries).
    Failed,
    /// Its command failed or timed out, but `allow_failure = true` was set,
    /// so it did not fail the run or block downstream steps.
    AllowedFailure,
    /// Its runtime `guard` matched `skip_on`, or a prerequisite it `needs` was
    /// skipped.
    Skipped,
    /// A step that it waits for failed, or `fail_fast` stopped the run
    /// before it finished.
    Blocked,
    /// The step was not part of the run.
    NotNeeded,
}

/// Structured outcome of one step in a [`Report`].
///
/// `timed_out` (when `false`), `exit_status` (when `None`), and empty `meta`
/// are omitted from JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct StepResult {
    /// Final outcome of the step.
    pub status: StepStatus,
    /// Whether the step's final attempt timed out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub timed_out: bool,
    /// Exit status of the final attempt when it failed with a status code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<i64>,
    /// Number of attempts started (`0` when never started).
    pub attempts: u32,
    /// Cumulative elapsed duration across completed attempts, in milliseconds.
    pub duration_ms: u64,
    /// Opaque user-defined metadata attached to this step (resolved from
    /// `[defaults.meta]` and `[step.<name>.meta]`, with matrix parameters substituted).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
}

/// Structured summary of a completed run, serializable as JSON.
///
/// Produced by [`Made::run_report`] (or [`Report::not_needed`] when no step
/// was scheduled) and written by `cimple run --results <file>`.
///
/// # JSON format
///
/// ```json
/// {
///   "schema_version": 1,
///   "passed": false,
///   "duration_ms": 142,
///   "steps": {
///     "after-bad": { "status": "blocked", "attempts": 0, "duration_ms": 0 },
///     "bad": { "status": "failed", "exit_status": 9, "attempts": 2, "duration_ms": 8 },
///     "left-out": { "status": "not-needed", "attempts": 0, "duration_ms": 0 },
///     "ok": { "status": "passed", "attempts": 1, "duration_ms": 3 },
///     "slow": { "status": "failed", "timed_out": true, "attempts": 1, "duration_ms": 105 }
///   }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Report {
    /// Wire-format schema version ([`SCHEMA_VERSION`]).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// `true` when no step failed (`blocked` and `not-needed` do not fail a run
    /// on their own, though `blocked` only occurs alongside a failure).
    pub passed: bool,
    /// Total elapsed wall-clock duration of the run, in milliseconds.
    pub duration_ms: u64,
    /// Outcome of every step in the description, keyed by step name.
    pub steps: BTreeMap<String, StepResult>,
}

impl Report {
    /// Builds a passing report where every step in `steps` is marked
    /// [`StepStatus::NotNeeded`].
    pub fn not_needed(steps: &Steps, duration: Duration) -> Report {
        let steps = steps
            .all()
            .iter()
            .map(|(name, step)| {
                (
                    name.clone(),
                    StepResult {
                        status: StepStatus::NotNeeded,
                        timed_out: false,
                        exit_status: None,
                        attempts: 0,
                        duration_ms: 0,
                        meta: step.meta.clone(),
                    },
                )
            })
            .collect();
        Report {
            schema_version: SCHEMA_VERSION,
            passed: true,
            duration_ms: millis(duration),
            steps,
        }
    }

    /// Formats the report as pretty-printed JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Extracts `(ok, timed_out, exit_status, stdout, stderr)` from a command outcome.
fn unpack_outcome(outcome: &Val) -> (bool, bool, Option<i64>, &str, &str) {
    let (ok, timed_out, values) = match outcome {
        Val::Outcome { head, values } => (*head == Head::Ok, *head == Head::Timeout, &values[..]),
        _ => (false, false, &[][..]),
    };
    let status = values.iter().find_map(|value| match value {
        Val::Number(status) => Some(*status),
        _ => None,
    });
    let mut texts = values.iter().filter_map(|value| match value {
        Val::Text(text) => Some(text.as_str()),
        _ => None,
    });
    let output = texts.next().unwrap_or_default();
    let errors = texts.next().unwrap_or_default();
    (ok, timed_out, status, output, errors)
}

/// Validates a dynamic `foreach` discovery command's stdout against its
/// declared [`ForeachFormat`] and [`Foreach::fields`], returning the item
/// count on success or a clear format-mismatch diagnostic on failure.
fn validate_foreach_output(foreach: &Foreach, stdout: &str) -> Result<usize, String> {
    let expected = describe_foreach_format(foreach);
    let value: serde_json::Value = serde_json::from_str(stdout).map_err(|err| {
        format!("invalid JSON from `foreach` discovery command ({err}); expected {expected}")
    })?;
    let Some(items) = value.as_array() else {
        return Err(format!(
            "unexpected JSON from `foreach` discovery command: expected {expected}, got {}",
            json_kind(&value)
        ));
    };
    match foreach.format {
        ForeachFormat::JsonList => {
            for (idx, item) in items.iter().enumerate() {
                if !item.is_string() {
                    return Err(format!(
                        "invalid `foreach` item at index {idx}: expected {expected}, got {}",
                        json_kind(item)
                    ));
                }
            }
        }
        ForeachFormat::JsonRecords => {
            for (idx, item) in items.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    return Err(format!(
                        "invalid `foreach` item at index {idx}: expected {expected}, got {}",
                        json_kind(item)
                    ));
                };
                for (field, &ty) in &foreach.fields {
                    let Some(val) = obj.get(field) else {
                        return Err(format!(
                            "invalid `foreach` item at index {idx}: missing required field \
                             `{field}` ({})",
                            field_type_label(ty)
                        ));
                    };
                    let ok = match ty {
                        FieldType::Text => val.is_string(),
                        FieldType::Number => val.as_i64().is_some(),
                    };
                    if !ok {
                        return Err(format!(
                            "invalid `foreach` item at index {idx}: field `{field}` expected {}, \
                             got {}",
                            field_type_label(ty),
                            json_kind(val)
                        ));
                    }
                }
            }
        }
    }
    Ok(items.len())
}

fn describe_foreach_format(foreach: &Foreach) -> String {
    match foreach.format {
        ForeachFormat::JsonList => "a JSON array of strings (format = \"json-list\")".to_owned(),
        ForeachFormat::JsonRecords => {
            let schema = foreach
                .fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", field_type_label(*v)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("a JSON array of objects (format = \"json-records\", fields: {schema})")
        }
    }
}

fn field_type_label(ty: FieldType) -> &'static str {
    match ty {
        FieldType::Text => "text",
        FieldType::Number => "integer",
    }
}

fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(n) if n.is_i64() => "integer",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Progress event delivered to the callback of [`Made::run`],
/// [`Made::run_with`], and [`Made::run_report`].
///
/// Events are serialized behind a mutex so two concurrent steps never invoke
/// the callback at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Told<'a> {
    /// A step started running an attempt.
    Started {
        /// Name of the step.
        step: &'a str,
        /// 1-based attempt number (`1` on first try, `2` on first retry, ...).
        attempt: u32,
    },
    /// One line written by a running step (emitted only when
    /// [`RunOptions::stream`] is `true`).
    Line {
        /// Name of the step.
        step: &'a str,
        /// Whether the line came from stdout or stderr.
        stream: Stream,
        /// Line text without its trailing newline.
        line: &'a str,
    },
    /// An attempt failed or timed out and will be retried.
    Retrying {
        /// Name of the step.
        step: &'a str,
        /// 1-based attempt number that just failed.
        attempt: u32,
        /// Total attempts allowed (`retries + 1`).
        max_attempts: u32,
        /// Whether this attempt hit the step's `timeout`.
        timed_out: bool,
        /// Exit status code if the process exited normally with a non-zero code.
        status: Option<i64>,
        /// Elapsed wall-clock duration of this failed attempt.
        duration: Duration,
    },
    /// A step reached its final outcome (either passed or exhausted retries).
    Ended {
        /// Name of the step.
        step: &'a str,
        /// Final step outcome ([`End::Passed`], [`End::Failed`],
        /// [`End::AllowedFailure`], or [`End::Skipped`]).
        end: End,
        /// Whether the final attempt hit the step's `timeout`.
        timed_out: bool,
        /// Exit status code when the final attempt failed with a status code.
        status: Option<i64>,
        /// Captured stdout of the final attempt, without its last trailing newline.
        output: &'a str,
        /// Captured stderr of the final attempt, without its last trailing newline.
        errors: &'a str,
        /// Elapsed wall-clock duration of the final attempt.
        duration: Duration,
    },
}

impl Made {
    /// Runs the machine in the current working directory with default
    /// [`RunOptions`].
    ///
    /// Independent steps run concurrently; a step that fails blocks only the
    /// steps that wait for it. `tell` receives [`Told`] events one at a time.
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying `machine` runtime fails to start or
    /// aborts unexpectedly.
    pub fn run(&self, tell: impl FnMut(Told) + Send) -> Result<BTreeMap<String, End>, String> {
        self.run_with(&RunOptions::default(), tell)
    }

    /// Runs the machine with explicit [`RunOptions`] (working directory,
    /// concurrency limit, log folder, live streaming, and cancellation).
    ///
    /// Returns the final [`End`] of every step in [`Made::steps`]. Steps that
    /// never completed because an ancestor failed or `fail_fast` cancelled
    /// them are reported as [`End::Blocked`].
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying `machine` runtime fails to start or
    /// aborts unexpectedly.
    pub fn run_with(
        &self,
        options: &RunOptions<'_>,
        tell: impl FnMut(Told) + Send,
    ) -> Result<BTreeMap<String, End>, String> {
        let mut machine_options = MachineRunOptions::new();
        if let Some(jobs) = options.jobs {
            machine_options = machine_options.concurrency(jobs);
        }
        if let Some(cancel) = options.cancel {
            machine_options = machine_options.cancel(cancel.0.clone());
        }
        #[derive(Debug)]
        struct ForeachTracker {
            expected: usize,
            completed: usize,
            started_at: Instant,
            any_failed: bool,
            any_allowed_failure: bool,
            any_timed_out: bool,
            last_exit_status: Option<i64>,
            outputs: Vec<String>,
            errors: Vec<String>,
        }

        // Held while one thing is told, so that two steps never tell at once.
        let state = Mutex::new((
            BTreeMap::<String, End>::new(),
            BTreeMap::<String, ForeachTracker>::new(),
            tell,
        ));
        let held = || state.lock().unwrap_or_else(PoisonError::into_inner);
        let start = self.flat.start().map_err(|refused| refused.to_string())?;
        let ran = self.flat.run_with(
            start,
            &machine_options,
            |task, ctx| {
                let (step, role) = if let Some(work) = self.state_work.get(&task.state) {
                    (work.step.as_str(), work.role)
                } else if let Some((_, owner)) = self
                    .foreach_prefixes
                    .iter()
                    .find(|(prefix, _)| task.state.starts_with(prefix))
                {
                    (owner.as_str(), WorkRole::ForeachItem)
                } else {
                    (
                        task.state.rsplit('/').next().unwrap_or_default(),
                        WorkRole::Step,
                    )
                };
                let meta = &self.step_meta[step];
                let step_dir = match (options.dir, &meta.dir) {
                    (Some(base), Some(rel)) => Some(base.join(rel)),
                    (Some(base), None) => Some(base.to_path_buf()),
                    (None, Some(rel)) => Some(PathBuf::from(rel)),
                    (None, None) => None,
                };
                let mut step_env = meta.env.clone();
                if role == WorkRole::Guard && self.is_guard_phase {
                    if let Some(base) = options.base {
                        step_env.insert("CIMPLE_BASE".to_owned(), base.to_owned());
                    }
                    if let Some(merge_base) = options.merge_base {
                        step_env.insert("CIMPLE_MERGE_BASE".to_owned(), merge_base.to_owned());
                    }
                    step_env.insert(
                        "CIMPLE_MATCHED_FILES".to_owned(),
                        meta.guard_matched_files.join("\n"),
                    );
                }
                let running = Running {
                    show: false,
                    logs: options.logs.map(Path::to_path_buf),
                    dir: step_dir,
                    env: step_env,
                    ..Running::default()
                };
                let on_output = |_state: &str, stream: machine::Stream, line: &str| {
                    let stream = match stream {
                        machine::Stream::Stdout => Stream::Stdout,
                        machine::Stream::Stderr | _ => Stream::Stderr,
                    };
                    let mut locked = held();
                    (locked.2)(Told::Line { step, stream, line });
                };
                let mut shell = ShellOptions::new().cancel(&ctx.cancel).tag(false);
                if options.stream {
                    shell = shell.on_output(&on_output);
                }

                if role == WorkRole::Guard {
                    let started_at = Instant::now();
                    let outcome = running.shell_with(task, &shell);
                    let duration = started_at.elapsed();
                    if ctx.cancel.is_cancelled() {
                        return outcome;
                    }
                    let (ok, timed_out, status, output, errors) = unpack_outcome(&outcome);
                    let skip = meta.guard_skip.as_ref().expect("guard skip_on");
                    let should_skip = if timed_out {
                        false
                    } else if ok {
                        skip.outputs.iter().any(|expected| expected == output)
                    } else {
                        skip.exit_any_nonzero
                            || status.is_some_and(|code| skip.exit_codes.contains(&code))
                    };
                    if should_skip {
                        let mut locked = held();
                        (locked.2)(Told::Ended {
                            step,
                            end: End::Skipped,
                            timed_out: false,
                            status: None,
                            output,
                            errors,
                            duration,
                        });
                        locked.0.insert(step.to_owned(), End::Skipped);
                        drop(locked);
                    } else if !ok {
                        let end = if meta.allow_failure {
                            End::AllowedFailure
                        } else {
                            End::Failed
                        };
                        let mut locked = held();
                        (locked.2)(Told::Ended {
                            step,
                            end,
                            timed_out,
                            status,
                            output,
                            errors,
                            duration,
                        });
                        locked.0.insert(step.to_owned(), end);
                        drop(locked);
                    }
                    return outcome;
                }

                if role == WorkRole::Discover {
                    let started_at = Instant::now();
                    let outcome = running.shell_with(task, &shell);
                    let duration = started_at.elapsed();
                    if ctx.cancel.is_cancelled() {
                        return outcome;
                    }
                    let (ok, timed_out, status, output, errors) = unpack_outcome(&outcome);
                    if !ok {
                        let end = if meta.allow_failure {
                            End::AllowedFailure
                        } else {
                            End::Failed
                        };
                        let mut locked = held();
                        (locked.2)(Told::Ended {
                            step,
                            end,
                            timed_out,
                            status,
                            output,
                            errors,
                            duration,
                        });
                        locked.0.insert(step.to_owned(), end);
                        drop(locked);
                        return outcome;
                    }
                    let foreach = meta.foreach.as_ref().expect("dynamic foreach spec");
                    match validate_foreach_output(foreach, output) {
                        Ok(0) => {
                            let mut locked = held();
                            (locked.2)(Told::Ended {
                                step,
                                end: End::Passed,
                                timed_out: false,
                                status: None,
                                output: "",
                                errors: "",
                                duration,
                            });
                            locked.0.insert(step.to_owned(), End::Passed);
                            drop(locked);
                        }
                        Ok(count) => {
                            let mut locked = held();
                            (locked.2)(Told::Started { step, attempt: 1 });
                            locked.1.insert(
                                step.to_owned(),
                                ForeachTracker {
                                    expected: count,
                                    completed: 0,
                                    started_at,
                                    any_failed: false,
                                    any_allowed_failure: false,
                                    any_timed_out: false,
                                    last_exit_status: None,
                                    outputs: Vec::new(),
                                    errors: Vec::new(),
                                },
                            );
                            drop(locked);
                        }
                        Err(why) => {
                            let end = if meta.allow_failure {
                                End::AllowedFailure
                            } else {
                                End::Failed
                            };
                            let mut locked = held();
                            (locked.2)(Told::Ended {
                                step,
                                end,
                                timed_out: false,
                                status: None,
                                output,
                                errors: &why,
                                duration,
                            });
                            locked.0.insert(step.to_owned(), end);
                            drop(locked);
                        }
                    }
                    return outcome;
                }

                let max_attempts = meta.retries.saturating_add(1);
                let attempt = task.entry;
                if role == WorkRole::ForeachItem {
                    if attempt > 1 {
                        let mut locked = held();
                        (locked.2)(Told::Started { step, attempt });
                    }
                    let started_at = Instant::now();
                    let outcome = running.shell_with(task, &shell);
                    let duration = started_at.elapsed();
                    if ctx.cancel.is_cancelled() {
                        return outcome;
                    }
                    let (passed, timed_out, status, output, errors) = unpack_outcome(&outcome);
                    if !passed && attempt < max_attempts {
                        let mut locked = held();
                        (locked.2)(Told::Retrying {
                            step,
                            attempt,
                            max_attempts,
                            timed_out,
                            status,
                            duration,
                        });
                        return outcome;
                    }
                    let mut locked = held();
                    if let Some(tracker) = locked.1.get_mut(step) {
                        tracker.completed += 1;
                        if !passed {
                            if meta.allow_failure {
                                tracker.any_allowed_failure = true;
                            } else {
                                tracker.any_failed = true;
                            }
                            tracker.any_timed_out |= timed_out;
                            if status.is_some() {
                                tracker.last_exit_status = status;
                            }
                        }
                        if !output.is_empty() {
                            tracker.outputs.push(output.to_owned());
                        }
                        if !errors.is_empty() {
                            tracker.errors.push(errors.to_owned());
                        }
                        if tracker.completed == tracker.expected
                            && let Some(done) = locked.1.remove(step)
                        {
                            let end = if done.any_failed {
                                End::Failed
                            } else if done.any_allowed_failure {
                                End::AllowedFailure
                            } else {
                                End::Passed
                            };
                            let joined_out = done.outputs.join("\n");
                            let joined_err = done.errors.join("\n");
                            (locked.2)(Told::Ended {
                                step,
                                end,
                                timed_out: done.any_timed_out,
                                status: done.last_exit_status,
                                output: &joined_out,
                                errors: &joined_err,
                                duration: done.started_at.elapsed(),
                            });
                            locked.0.insert(step.to_owned(), end);
                        }
                    }
                    drop(locked);
                    return outcome;
                }

                {
                    let mut locked = held();
                    (locked.2)(Told::Started { step, attempt });
                }
                let started_at = Instant::now();
                let outcome = running.shell_with(task, &shell);
                let duration = started_at.elapsed();
                if ctx.cancel.is_cancelled() {
                    return outcome;
                }
                let (passed, timed_out, status, output, errors) = unpack_outcome(&outcome);
                if !passed && attempt < max_attempts {
                    let mut locked = held();
                    (locked.2)(Told::Retrying {
                        step,
                        attempt,
                        max_attempts,
                        timed_out,
                        status,
                        duration,
                    });
                    return outcome;
                }
                let end = if passed {
                    End::Passed
                } else if meta.allow_failure {
                    End::AllowedFailure
                } else {
                    End::Failed
                };
                let mut locked = held();
                (locked.2)(Told::Ended {
                    step,
                    end,
                    timed_out,
                    status,
                    output,
                    errors,
                    duration,
                });
                locked.0.insert(step.to_owned(), end);
                drop(locked);
                outcome
            },
            |_, _| None,
        );
        ran.map_err(|stopped| stopped.to_string())?;
        let (mut ends, each_trackers, mut tell) =
            state.into_inner().unwrap_or_else(PoisonError::into_inner);
        // Finalize any dynamic `each` step cut short by `--fail-fast` inside
        // its own fan-out once at least one item failed.
        for (step, tracker) in each_trackers {
            if ends.contains_key(&step) {
                continue;
            }
            if tracker.any_failed || tracker.any_allowed_failure {
                let end = if tracker.any_failed {
                    End::Failed
                } else {
                    End::AllowedFailure
                };
                let joined_out = tracker.outputs.join("\n");
                let joined_err = tracker.errors.join("\n");
                tell(Told::Ended {
                    step: &step,
                    end,
                    timed_out: tracker.any_timed_out,
                    status: tracker.last_exit_status,
                    output: &joined_out,
                    errors: &joined_err,
                    duration: tracker.started_at.elapsed(),
                });
                ends.insert(step, end);
            }
        }
        let main_failed = self
            .main_steps
            .iter()
            .any(|step| ends.get(step) == Some(&End::Failed));
        for step in self.main_order.iter().chain(&self.finally_order) {
            if !main_failed && self.failure_only.contains(step) {
                continue;
            }
            if ends.contains_key(step) {
                continue;
            }
            let preds = self.deps.get(step).map(Vec::as_slice).unwrap_or(&[]);
            let hard_preds = self.hard_deps.get(step).map(Vec::as_slice).unwrap_or(&[]);
            let blocked_by_failure = preds
                .iter()
                .any(|dep| matches!(ends.get(dep), Some(End::Failed | End::Blocked)));
            let skipped_by_pred = !blocked_by_failure
                && hard_preds
                    .iter()
                    .any(|dep| matches!(ends.get(dep), Some(End::Skipped)));
            ends.insert(
                step.clone(),
                if skipped_by_pred {
                    End::Skipped
                } else {
                    End::Blocked
                },
            );
        }
        Ok(ends)
    }

    /// Runs the machine with explicit [`RunOptions`] and returns a structured
    /// [`Report`] covering every step in `all_steps` (marking steps absent
    /// from this machine as [`StepStatus::NotNeeded`]), including attempt
    /// counts, exit statuses, timeouts, and cumulative durations.
    ///
    /// # Errors
    ///
    /// Returns an error if the underlying `machine` runtime fails to start or
    /// aborts unexpectedly.
    pub fn run_report(
        &self,
        all_steps: &Steps,
        options: &RunOptions<'_>,
        mut tell: impl FnMut(Told) + Send,
    ) -> Result<Report, String> {
        #[derive(Default)]
        struct Recorded {
            attempts: u32,
            duration: Duration,
            timed_out: bool,
            exit_status: Option<i64>,
        }

        let started_at = Instant::now();
        let mut recorded: BTreeMap<String, Recorded> = BTreeMap::new();
        let ends = self.run_with(options, |event| {
            match event {
                Told::Started { step, attempt } => {
                    let entry = recorded.entry(step.to_owned()).or_default();
                    entry.attempts = entry.attempts.max(attempt);
                }
                Told::Retrying { step, duration, .. } => {
                    let entry = recorded.entry(step.to_owned()).or_default();
                    entry.duration += duration;
                }
                Told::Ended {
                    step,
                    timed_out,
                    status,
                    duration,
                    ..
                } => {
                    let entry = recorded.entry(step.to_owned()).or_default();
                    entry.duration += duration;
                    entry.timed_out = timed_out;
                    entry.exit_status = status;
                }
                Told::Line { .. } => {}
            }
            tell(event);
        })?;
        let duration = started_at.elapsed();

        let mut steps = BTreeMap::new();
        for (name, step) in all_steps.all() {
            let rec = recorded.remove(name).unwrap_or_default();
            let status = match ends.get(name) {
                Some(End::Passed) => StepStatus::Passed,
                Some(End::Failed) => StepStatus::Failed,
                Some(End::AllowedFailure) => StepStatus::AllowedFailure,
                Some(End::Skipped) => StepStatus::Skipped,
                Some(End::Blocked) => StepStatus::Blocked,
                None => StepStatus::NotNeeded,
            };
            steps.insert(
                name.clone(),
                StepResult {
                    status,
                    timed_out: rec.timed_out,
                    exit_status: rec.exit_status,
                    attempts: rec.attempts,
                    duration_ms: millis(rec.duration),
                    meta: step.meta.clone(),
                },
            );
        }
        for (name, end) in &ends {
            steps.entry(name.clone()).or_insert_with(|| {
                let rec = recorded.remove(name).unwrap_or_default();
                let status = match end {
                    End::Passed => StepStatus::Passed,
                    End::Failed => StepStatus::Failed,
                    End::AllowedFailure => StepStatus::AllowedFailure,
                    End::Skipped => StepStatus::Skipped,
                    End::Blocked => StepStatus::Blocked,
                };
                StepResult {
                    status,
                    timed_out: rec.timed_out,
                    exit_status: rec.exit_status,
                    attempts: rec.attempts,
                    duration_ms: millis(rec.duration),
                    meta: BTreeMap::new(),
                }
            });
        }
        let passed = !steps.values().any(|step| step.status == StepStatus::Failed);
        Ok(Report {
            schema_version: SCHEMA_VERSION,
            passed,
            duration_ms: millis(duration),
            steps,
        })
    }

    /// Executes a compiled Phase 0 guard-evaluation machine, injecting
    /// `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES` for each
    /// conditional guard and returning the exact per-guard outcome without
    /// emitting premature `Skipped` events (so [`Steps::run_plan`] can check
    /// whether another step pulled a guard-skipped step into the main phase).
    fn run_guard_phase(
        &self,
        options: &RunOptions<'_>,
        tell: &mut (impl FnMut(Told) + Send),
    ) -> Result<BTreeMap<String, GuardOutcome>, String> {
        let mut machine_options = MachineRunOptions::new();
        if let Some(jobs) = options.jobs {
            machine_options = machine_options.concurrency(jobs);
        }
        if let Some(cancel) = options.cancel {
            machine_options = machine_options.cancel(cancel.0.clone());
        }

        let state = Mutex::new((BTreeMap::<String, GuardOutcome>::new(), tell));
        let held = || state.lock().unwrap_or_else(PoisonError::into_inner);
        let start = self.flat.start().map_err(|refused| refused.to_string())?;
        let ran = self.flat.run_with(
            start,
            &machine_options,
            |task, ctx| {
                let step = self
                    .state_work
                    .get(&task.state)
                    .map(|work| work.step.as_str())
                    .unwrap_or_else(|| task.state.rsplit('/').next().unwrap_or_default());
                let meta = &self.step_meta[step];
                let step_dir = match (options.dir, &meta.dir) {
                    (Some(base), Some(rel)) => Some(base.join(rel)),
                    (Some(base), None) => Some(base.to_path_buf()),
                    (None, Some(rel)) => Some(PathBuf::from(rel)),
                    (None, None) => None,
                };
                let mut step_env = meta.env.clone();
                if let Some(base) = options.base {
                    step_env.insert("CIMPLE_BASE".to_owned(), base.to_owned());
                }
                if let Some(merge_base) = options.merge_base {
                    step_env.insert("CIMPLE_MERGE_BASE".to_owned(), merge_base.to_owned());
                }
                step_env.insert(
                    "CIMPLE_MATCHED_FILES".to_owned(),
                    meta.guard_matched_files.join("\n"),
                );
                let running = Running {
                    show: false,
                    logs: options.logs.map(Path::to_path_buf),
                    dir: step_dir,
                    env: step_env,
                    ..Running::default()
                };
                let on_output = |_state: &str, stream: machine::Stream, line: &str| {
                    let stream = match stream {
                        machine::Stream::Stdout => Stream::Stdout,
                        machine::Stream::Stderr | _ => Stream::Stderr,
                    };
                    let mut locked = held();
                    (locked.1)(Told::Line { step, stream, line });
                };
                let mut shell = ShellOptions::new().cancel(&ctx.cancel).tag(false);
                if options.stream {
                    shell = shell.on_output(&on_output);
                }

                let started_at = Instant::now();
                let outcome = running.shell_with(task, &shell);
                let duration = started_at.elapsed();
                if ctx.cancel.is_cancelled() {
                    return outcome;
                }
                let (ok, timed_out, status, output, errors) = unpack_outcome(&outcome);
                let skip = meta.guard_skip.as_ref().expect("guard skip_on");
                let should_skip = if timed_out {
                    false
                } else if ok {
                    skip.outputs.iter().any(|expected| expected == output)
                } else {
                    skip.exit_any_nonzero
                        || status.is_some_and(|code| skip.exit_codes.contains(&code))
                };
                let record = if should_skip {
                    GuardOutcome::Skipped {
                        duration,
                        output: output.to_owned(),
                        errors: errors.to_owned(),
                    }
                } else if ok {
                    GuardOutcome::Run
                } else if meta.allow_failure {
                    let mut locked = held();
                    (locked.1)(Told::Ended {
                        step,
                        end: End::AllowedFailure,
                        timed_out,
                        status,
                        output,
                        errors,
                        duration,
                    });
                    drop(locked);
                    GuardOutcome::AllowedFailure {
                        timed_out,
                        status,
                        duration,
                    }
                } else {
                    let mut locked = held();
                    (locked.1)(Told::Ended {
                        step,
                        end: End::Failed,
                        timed_out,
                        status,
                        output,
                        errors,
                        duration,
                    });
                    drop(locked);
                    GuardOutcome::Failed {
                        timed_out,
                        status,
                        duration,
                    }
                };
                let mut locked = held();
                locked.0.insert(step.to_owned(), record);
                drop(locked);
                outcome
            },
            |_, _| None,
        );
        ran.map_err(|stopped| stopped.to_string())?;
        let (outcomes, _) = state.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok(outcomes)
    }
}

/// Outcome of one Phase 0 conditional `guard [files]` evaluation.
enum GuardOutcome {
    Run,
    Skipped {
        duration: Duration,
        output: String,
        errors: String,
    },
    Failed {
        timed_out: bool,
        status: Option<i64>,
        duration: Duration,
    },
    AllowedFailure {
        timed_out: bool,
        status: Option<i64>,
        duration: Duration,
    },
}

/// Results collected from Phase 0 conditional guard evaluation.
struct GuardPhase {
    resolved_guards: BTreeMap<String, bool>,
    failed_guards: BTreeMap<String, (bool, Option<i64>, Duration)>,
    allowed_failed_guards: BTreeMap<String, (bool, Option<i64>, Duration)>,
    skipped_guards: BTreeMap<String, (Duration, String, String)>,
}

/// Builds effective [`RunOptions`] for `plan`, inheriting `plan.selection`'s
/// `base` ref whenever `options.base` was not explicitly set.
fn effective_run_options<'a>(plan: &'a Plan, options: &'a RunOptions<'a>) -> RunOptions<'a> {
    let selection_base = match &plan.selection {
        Selection::Changed { base, .. } => Some(base.as_str()),
        Selection::Everything { .. } => None,
    };
    RunOptions {
        dir: options.dir,
        jobs: options.jobs,
        logs: options.logs,
        stream: options.stream,
        cancel: options.cancel,
        base: options.base.or(selection_base),
        merge_base: options.merge_base,
    }
}

impl Steps {
    /// Runs Phase 0 conditional guards for `plan` and partitions their outcomes.
    fn run_guard_phase_for_plan(
        &self,
        plan: &Plan,
        fail_fast: bool,
        options: &RunOptions<'_>,
        tell: &mut (impl FnMut(Told) + Send),
    ) -> Result<GuardPhase, String> {
        let guard_made = self
            .compile_guard_machine(&plan.pending_guards, plan, fail_fast)
            .map_err(|wrong| wrong.join("\n"))?
            .expect("pending_guards is non-empty");
        let guard_outcomes = guard_made.run_guard_phase(options, tell)?;

        let mut phase = GuardPhase {
            resolved_guards: BTreeMap::new(),
            failed_guards: BTreeMap::new(),
            allowed_failed_guards: BTreeMap::new(),
            skipped_guards: BTreeMap::new(),
        };
        for (step, outcome) in guard_outcomes {
            match outcome {
                GuardOutcome::Run => {
                    phase.resolved_guards.insert(step, true);
                }
                GuardOutcome::Skipped {
                    duration,
                    output,
                    errors,
                } => {
                    phase.resolved_guards.insert(step.clone(), false);
                    phase
                        .skipped_guards
                        .insert(step, (duration, output, errors));
                }
                GuardOutcome::Failed {
                    timed_out,
                    status,
                    duration,
                } => {
                    phase.resolved_guards.insert(step.clone(), false);
                    phase
                        .failed_guards
                        .insert(step, (timed_out, status, duration));
                }
                GuardOutcome::AllowedFailure {
                    timed_out,
                    status,
                    duration,
                } => {
                    phase.resolved_guards.insert(step.clone(), false);
                    phase
                        .allowed_failed_guards
                        .insert(step, (timed_out, status, duration));
                }
            }
        }
        Ok(phase)
    }

    /// Evaluates any undecided Phase 0 conditional `guard [files]` checks in
    /// `plan` and returns the exact resolved [`Plan`] (with
    /// [`Plan::pending_guards`] empty), without running any main or `finally`
    /// steps.
    ///
    /// Useful for distributed multi-runner planners that need to resolve
    /// conditional guards once on a cheap planner machine before dispatching
    /// work to specialized runners via `--only`.
    ///
    /// When [`Plan::pending_guards`] is already empty, returns a clone of
    /// `plan` immediately without executing any command.
    ///
    /// # Errors
    ///
    /// Returns an error if `plan` names an unknown step, if `machine` rejects
    /// the guard graph, if execution is cancelled, or if any non-`allow_failure`
    /// conditional guard fails or times out.
    pub fn resolve_plan(
        &self,
        plan: &Plan,
        fail_fast: bool,
        options: &RunOptions<'_>,
        mut tell: impl FnMut(Told) + Send,
    ) -> Result<Plan, String> {
        if plan.pending_guards.is_empty() {
            return Ok(plan.clone());
        }
        let eff_options = effective_run_options(plan, options);
        let phase = self.run_guard_phase_for_plan(plan, fail_fast, &eff_options, &mut tell)?;
        if eff_options.cancel.is_some_and(Cancel::is_cancelled) {
            return Err("cancelled while resolving conditional guards".to_owned());
        }
        if !phase.failed_guards.is_empty() {
            let messages: Vec<String> = phase
                .failed_guards
                .iter()
                .map(
                    |(step, (timed_out, status, _))| match (*timed_out, *status) {
                        (true, _) => format!("conditional guard for `{step}` timed out"),
                        (false, Some(code)) => {
                            format!("conditional guard for `{step}` failed with status {code}")
                        }
                        (false, None) => format!("conditional guard for `{step}` failed"),
                    },
                )
                .collect();
            return Err(messages.join("\n"));
        }
        let filter_set: Option<BTreeSet<&str>> = if plan.only.is_empty() {
            None
        } else {
            Some(plan.only.iter().map(String::as_str).collect())
        };
        let excluded: BTreeSet<String> = phase.allowed_failed_guards.keys().cloned().collect();
        Ok(self.plan_with_guards(
            plan.selection.clone(),
            filter_set.as_ref(),
            Some(&phase.resolved_guards),
            &excluded,
            false,
        ))
    }

    /// Executes a [`Plan`] end-to-end and returns a structured [`Report`]
    /// covering every step in the description.
    ///
    /// When [`Plan::pending_guards`] is empty, this compiles and executes a
    /// single `machine` graph. When conditional `guard [files]` are undecided
    /// (`U` is non-empty), it first runs those guards in parallel (exposing
    /// `CIMPLE_BASE`, `CIMPLE_MERGE_BASE`, and `CIMPLE_MATCHED_FILES`),
    /// re-evaluates the exact two-pass boolean selection equations with the
    /// resolved outcomes, and then runs the minimal main and `finally` DAG.
    ///
    /// # Errors
    ///
    /// Returns an error if `plan` names an unknown step, if `machine` rejects
    /// a generated graph, or if the underlying `machine` runtime aborts
    /// unexpectedly.
    pub fn run_plan(
        &self,
        plan: &Plan,
        fail_fast: bool,
        options: &RunOptions<'_>,
        mut tell: impl FnMut(Told) + Send,
    ) -> Result<Report, String> {
        let started_at = Instant::now();
        let eff_options = effective_run_options(plan, options);

        if plan.pending_guards.is_empty() {
            let Some(made) = self
                .machine_for_plan(plan, fail_fast)
                .map_err(|wrong| wrong.join("\n"))?
            else {
                return Ok(Report::not_needed(self, started_at.elapsed()));
            };
            return made.run_report(self, &eff_options, tell);
        }

        // Phase 0: run all undecided conditional guards in parallel via `machine`.
        let GuardPhase {
            resolved_guards,
            failed_guards,
            allowed_failed_guards,
            skipped_guards,
        } = self.run_guard_phase_for_plan(plan, fail_fast, &eff_options, &mut tell)?;
        if eff_options.cancel.is_some_and(Cancel::is_cancelled) {
            return Ok(Report::not_needed(self, started_at.elapsed()));
        }

        let prior_main_failed = failed_guards
            .keys()
            .any(|step| self.finally_on(step).is_none());
        let filter_set: Option<BTreeSet<&str>> = if plan.only.is_empty() {
            None
        } else {
            Some(plan.only.iter().map(String::as_str).collect())
        };

        // Determine steps excluded from Phase 1 because their guard already
        // finished (failed / allowed-failure) or because they wait on a failed guard.
        let mut excluded: BTreeSet<String> = failed_guards
            .keys()
            .chain(allowed_failed_guards.keys())
            .cloned()
            .collect();
        let mut blocked_steps: BTreeSet<String> = BTreeSet::new();

        // Re-evaluate Equations 1-3 with resolved conditional guards first
        // (without excluding blocked steps yet) to see every step that would run.
        let resolved_plan = self.plan_with_guards(
            plan.selection.clone(),
            filter_set.as_ref(),
            Some(&resolved_guards),
            &excluded,
            prior_main_failed,
        );

        // Any step in the optimistic plan or resolved plan that transitively
        // waits on a failed guard is blocked (and excluded from Phase 1).
        for candidate in plan.order.iter().chain(&resolved_plan.order) {
            if excluded.contains(candidate) {
                continue;
            }
            let waits_on_failed = self
                .waits()
                .get(candidate)
                .is_some_and(|ancs| ancs.iter().any(|anc| failed_guards.contains_key(anc)));
            if waits_on_failed {
                blocked_steps.insert(candidate.clone());
                excluded.insert(candidate.clone());
            }
        }

        // Under `--fail-fast`, a main-phase guard failure cancels all remaining
        // main steps before Phase 1 starts (while still allowing `finally` to run).
        if fail_fast && prior_main_failed {
            for candidate in &resolved_plan.order {
                if self.finally_on(candidate).is_none() && !excluded.contains(candidate) {
                    blocked_steps.insert(candidate.clone());
                    excluded.insert(candidate.clone());
                }
            }
        }

        let final_plan = self.plan_with_guards(
            plan.selection.clone(),
            filter_set.as_ref(),
            Some(&resolved_guards),
            &excluded,
            prior_main_failed,
        );
        let final_scheduled: BTreeSet<&str> = final_plan.order.iter().map(String::as_str).collect();

        // Emit `Told::Ended(Skipped)` for conditional guards that returned `skip`
        // and were NOT pulled into the main phase by another step (see Trace F).
        let mut final_skipped: BTreeMap<String, Duration> = BTreeMap::new();
        for (step, (duration, output, errors)) in &skipped_guards {
            if !final_scheduled.contains(step.as_str()) && !blocked_steps.contains(step) {
                tell(Told::Ended {
                    step,
                    end: End::Skipped,
                    timed_out: false,
                    status: None,
                    output,
                    errors,
                    duration: *duration,
                });
                final_skipped.insert(step.clone(), *duration);
            }
        }

        // Phase 1: compile and run the exact resolved main + `finally` machine.
        let mut report = match self
            .compile_main_for_run(&final_plan, fail_fast, prior_main_failed)
            .map_err(|wrong| wrong.join("\n"))?
        {
            Some(main_made) => main_made.run_report(self, &eff_options, tell)?,
            None => Report::not_needed(self, started_at.elapsed()),
        };

        // Overlay Phase 0 guard outcomes onto the unified Report.
        for (step, (timed_out, status, duration)) in failed_guards {
            if let Some(entry) = report.steps.get_mut(&step) {
                entry.status = StepStatus::Failed;
                entry.timed_out = timed_out;
                entry.exit_status = status;
                entry.duration_ms = millis(duration);
            }
        }
        for (step, (timed_out, status, duration)) in allowed_failed_guards {
            if let Some(entry) = report.steps.get_mut(&step) {
                entry.status = StepStatus::AllowedFailure;
                entry.timed_out = timed_out;
                entry.exit_status = status;
                entry.duration_ms = millis(duration);
            }
        }
        for (step, duration) in final_skipped {
            if let Some(entry) = report.steps.get_mut(&step) {
                entry.status = StepStatus::Skipped;
                entry.duration_ms = millis(duration);
            }
        }
        for step in blocked_steps {
            if let Some(entry) = report.steps.get_mut(&step) {
                entry.status = StepStatus::Blocked;
            }
        }
        report.passed = !report
            .steps
            .values()
            .any(|step| step.status == StepStatus::Failed);
        report.duration_ms = millis(started_at.elapsed());
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::process::Command;

    use crate::steps::{Step, Steps};
    use crate::{End, Report, RunOptions, StepStatus, Stream, Told};

    /// How the one step of a description ends when it runs, with its status
    /// when it fails, and what it writes as output.
    fn ran(run: &[&str]) -> (End, Option<i64>, String) {
        let step = Step {
            run: run.iter().map(|&command| command.to_owned()).collect(),
            files: Some(vec!["**".to_owned()]),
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
            files: Some(vec!["**".to_owned()]),
            ..Step::default()
        };
        let step_env_dir = Step {
            run: vec!["printf '%s:%s\n' \"$GREET\" \"$(basename \"$PWD\")\"".to_owned()],
            files: Some(vec!["**".to_owned()]),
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
                &RunOptions::new().dir(&dir).jobs(1).logs(&logs).stream(true),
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
            files: Some(vec!["**".to_owned()]),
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
            files: Some(vec!["**".to_owned()]),
            retries: Some(2),
            ..Step::default()
        };
        let always_bad = Step {
            run: vec!["exit 7".to_owned()],
            files: Some(vec!["**".to_owned()]),
            retries: Some(1),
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
                    files: Some(vec!["**".to_owned()]),
                    ..Step::default()
                },
            ),
            (
                "slow-ok".to_owned(),
                Step {
                    run: vec!["sleep 10".to_owned()],
                    files: Some(vec!["**".to_owned()]),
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

    /// `run_report` records passed, retried, failed (with exit status), timed
    /// out, blocked, and not-needed steps accurately and round-trips JSON.
    #[test]
    fn run_report_records_all_outcomes_and_round_trips_json() {
        let dir = std::env::temp_dir().join(format!("cimple-report-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir made");

        let flaky_script = format!(
            "n=$(cat {0}/n 2>/dev/null || echo 0); n=$((n+1)); echo $n > {0}/n; test $n -ge 2",
            dir.display()
        );
        let steps = Steps::new(BTreeMap::from([
            (
                "ok".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..Step::default()
                },
            ),
            (
                "flaky".to_owned(),
                Step {
                    run: vec![flaky_script],
                    files: Some(vec!["**".to_owned()]),
                    retries: Some(2),
                    ..Step::default()
                },
            ),
            (
                "bad".to_owned(),
                Step {
                    run: vec!["exit 7".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    retries: Some(1),
                    ..Step::default()
                },
            ),
            (
                "blocked".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    needs: vec!["bad".to_owned()],
                    ..Step::default()
                },
            ),
            (
                "slow".to_owned(),
                Step {
                    run: vec!["sleep 5".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    timeout: Some("100ms".to_owned()),
                    ..Step::default()
                },
            ),
            (
                "skipped".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");

        let made = steps
            .machine(["ok", "flaky", "bad", "blocked", "slow"])
            .expect("written")
            .expect("non-empty");
        let report = made
            .run_report(&steps, &RunOptions::default(), |_| ())
            .expect("runs");

        assert!(!report.passed);
        assert_eq!(report.steps["ok"].status, StepStatus::Passed);
        assert_eq!(report.steps["ok"].attempts, 1);
        assert_eq!(report.steps["ok"].exit_status, None);
        assert!(!report.steps["ok"].timed_out);

        assert_eq!(report.steps["flaky"].status, StepStatus::Passed);
        assert_eq!(report.steps["flaky"].attempts, 2);
        assert_eq!(report.steps["flaky"].exit_status, None);

        assert_eq!(report.steps["bad"].status, StepStatus::Failed);
        assert_eq!(report.steps["bad"].attempts, 2);
        assert_eq!(report.steps["bad"].exit_status, Some(7));
        assert!(!report.steps["bad"].timed_out);

        assert_eq!(report.steps["blocked"].status, StepStatus::Blocked);
        assert_eq!(report.steps["blocked"].attempts, 0);

        assert_eq!(report.steps["slow"].status, StepStatus::Failed);
        assert_eq!(report.steps["slow"].attempts, 1);
        assert!(report.steps["slow"].timed_out);
        assert_eq!(report.steps["slow"].exit_status, None);

        assert_eq!(report.steps["skipped"].status, StepStatus::NotNeeded);
        assert_eq!(report.steps["skipped"].attempts, 0);

        let json = serde_json::to_string(&report).expect("serializes");
        let back: Report = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, report);

        let empty = Report::not_needed(&steps, std::time::Duration::from_millis(5));
        assert!(empty.passed);
        assert_eq!(empty.duration_ms, 5);
        assert!(
            empty
                .steps
                .values()
                .all(|s| s.status == StepStatus::NotNeeded && s.attempts == 0)
        );
        assert!(!json.contains("\"meta\""));

        // Metadata propagates into both `run_report` and `Report::not_needed`.
        let tagged = Steps::new(BTreeMap::from([
            (
                "run-me".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    meta: BTreeMap::from([("pool".to_owned(), "primary".to_owned())]),
                    ..Step::default()
                },
            ),
            (
                "skip-me".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    meta: BTreeMap::from([("pool".to_owned(), "secondary".to_owned())]),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let tagged_made = tagged
            .machine(["run-me"])
            .expect("written")
            .expect("non-empty");
        let tagged_report = tagged_made
            .run_report(&tagged, &RunOptions::default(), |_| ())
            .expect("runs");
        assert_eq!(
            tagged_report.steps["run-me"]
                .meta
                .get("pool")
                .map(String::as_str),
            Some("primary")
        );
        assert_eq!(
            tagged_report.steps["skip-me"]
                .meta
                .get("pool")
                .map(String::as_str),
            Some("secondary")
        );
        let tagged_empty = Report::not_needed(&tagged, std::time::Duration::from_millis(1));
        assert_eq!(
            tagged_empty.steps["run-me"]
                .meta
                .get("pool")
                .map(String::as_str),
            Some("primary")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixed_hard_and_soft_edges_with_unconditional_guard_and_multihop_match() {
        // `probe` has an unconditional `guard:`.
        // `direct-soft` waits softly via `after = ["probe"]`.
        // `hard-mid` pulls `probe` via `needs = ["probe"]`.
        // `hard-leaf` pulls `hard-mid` via `needs = ["hard-mid"]`.
        // `multihop-soft` waits softly on `hard-mid` via `after = ["hard-mid"]`.
        // `skip-hard-bypass` has BOTH soft `after = ["direct-soft"]` and hard `pulls = ["probe"]`
        // (proving `order::dag` preserves the direct hard edge so `probe` skipping skips it too).
        let build_steps = |guard_cmd: &str| {
            Steps::new(BTreeMap::from([
                (
                    "probe".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        guard: Some(crate::Guard {
                            run: vec![guard_cmd.to_owned()],
                            ..crate::Guard::default()
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "direct-soft".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        after: vec!["probe".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "hard-mid".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        needs: vec!["probe".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "hard-leaf".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        needs: vec!["hard-mid".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "multihop-soft".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        after: vec!["hard-mid".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "skip-hard-bypass".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        pulls: vec!["probe".to_owned()],
                        after: vec!["direct-soft".to_owned()],
                        ..Step::default()
                    },
                ),
            ]))
            .expect("sound")
        };

        let all_sel = crate::Selection::Everything {
            reason: "test".to_owned(),
        };

        // Case 1: `probe`'s guard skips (exit 1) -> hard dependents skip, soft dependents STILL RUN!
        let steps_skip = build_steps("exit 1");
        let plan_skip = steps_skip
            .plan(all_sel.clone(), std::iter::empty())
            .expect("planned");
        let report_skip = steps_skip
            .run_plan(&plan_skip, false, &RunOptions::default(), |_| ())
            .expect("runs");
        assert!(report_skip.passed);
        assert_eq!(report_skip.steps["probe"].status, StepStatus::Skipped);
        assert_eq!(report_skip.steps["hard-mid"].status, StepStatus::Skipped);
        assert_eq!(report_skip.steps["hard-leaf"].status, StepStatus::Skipped);
        assert_eq!(
            report_skip.steps["skip-hard-bypass"].status,
            StepStatus::Skipped
        );
        assert_eq!(report_skip.steps["direct-soft"].status, StepStatus::Passed);
        assert_eq!(
            report_skip.steps["multihop-soft"].status,
            StepStatus::Passed
        );

        // Case 2: `probe`'s guard fails unexpectedly (exit 2) -> ALL dependents are Blocked!
        let steps_fail = build_steps("exit 2");
        let plan_fail = steps_fail
            .plan(all_sel.clone(), std::iter::empty())
            .expect("planned");
        let report_fail = steps_fail
            .run_plan(&plan_fail, false, &RunOptions::default(), |_| ())
            .expect("runs");
        assert!(!report_fail.passed);
        assert_eq!(report_fail.steps["probe"].status, StepStatus::Failed);
        for dep in [
            "direct-soft",
            "hard-mid",
            "hard-leaf",
            "multihop-soft",
            "skip-hard-bypass",
        ] {
            assert_eq!(
                report_fail.steps[dep].status,
                StepStatus::Blocked,
                "{dep} must be blocked when probe fails"
            );
        }

        // Case 3: `probe`'s guard passes (exit 0) -> ALL steps pass!
        let steps_ok = build_steps("exit 0");
        let plan_ok = steps_ok.plan(all_sel, std::iter::empty()).expect("planned");
        let report_ok = steps_ok
            .run_plan(&plan_ok, false, &RunOptions::default(), |_| ())
            .expect("runs");
        assert!(report_ok.passed);
        for (name, res) in &report_ok.steps {
            assert_eq!(res.status, StepStatus::Passed, "{name} should pass");
        }
    }

    #[test]
    fn two_phase_conditional_guards_cover_traces_d_e_f_env_context_and_finally() {
        let dir = std::env::temp_dir().join(format!("cimple-two-phase-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        // Trace D: chained conditional guards (`build` and `test` needing `build` both watch `deps.lock`).
        for (build_ok, test_ok, expect_ran) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            let steps = Steps::from_description(crate::Description {
                steps: BTreeMap::from([
                    (
                        "build".to_owned(),
                        Step {
                            run: vec!["true".to_owned()],
                            files: Some(vec!["src/**".to_owned()]),
                            guard: Some(crate::Guard {
                                run: vec![if build_ok { "exit 0" } else { "exit 1" }.to_owned()],
                                files: vec!["deps.lock".to_owned()],
                                ..crate::Guard::default()
                            }),
                            ..Step::default()
                        },
                    ),
                    (
                        "test".to_owned(),
                        Step {
                            run: vec!["true".to_owned()],
                            files: Some(vec!["tests/**".to_owned()]),
                            needs: vec!["build".to_owned()],
                            guard: Some(crate::Guard {
                                run: vec![if test_ok { "exit 0" } else { "exit 1" }.to_owned()],
                                files: vec!["deps.lock".to_owned()],
                                ..crate::Guard::default()
                            }),
                            ..Step::default()
                        },
                    ),
                ]),
                finally: BTreeMap::from([(
                    "cleanup".to_owned(),
                    crate::FinallyStep {
                        run: vec!["true".to_owned()],
                        ..crate::FinallyStep::default()
                    },
                )]),
                ..crate::Description::default()
            })
            .expect("sound");
            let plan = steps
                .plan(
                    crate::Selection::Changed {
                        base: "main".to_owned(),
                        files: vec!["deps.lock".to_owned()],
                    },
                    std::iter::empty(),
                )
                .expect("planned");
            assert_eq!(plan.pending_guards, ["build", "test"]);
            let report = steps
                .run_plan(&plan, false, &RunOptions::new().dir(&dir), |_| ())
                .expect("runs");
            assert!(report.passed);
            if expect_ran {
                assert_eq!(report.steps["build"].status, StepStatus::Passed);
                assert_eq!(report.steps["test"].status, StepStatus::Passed);
                assert_eq!(report.steps["cleanup"].status, StepStatus::Passed);
            } else {
                assert_eq!(report.steps["build"].status, StepStatus::Skipped);
                assert_eq!(report.steps["test"].status, StepStatus::Skipped);
                // Implicit `finally` stays `not-needed` when all main conditional guards skip!
                assert_eq!(report.steps["cleanup"].status, StepStatus::NotNeeded);
            }
        }

        // Trace E: expensive unguarded `build` MUST NOT execute when `test`'s conditional guard skips.
        let marker = dir.join("build-ran");
        let trace_e = Steps::new(BTreeMap::from([
            (
                "build".to_owned(),
                Step {
                    run: vec![format!("touch '{}'", marker.display())],
                    files: Some(vec!["src/**".to_owned()]),
                    ..Step::default()
                },
            ),
            (
                "test".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["tests/**".to_owned()]),
                    needs: vec!["build".to_owned()],
                    guard: Some(crate::Guard {
                        run: vec![
                            "test \"$CIMPLE_BASE\" = main && test \"$CIMPLE_MERGE_BASE\" = abc123 \
                             && test \"$CIMPLE_MATCHED_FILES\" = test.lock && exit 1"
                                .to_owned(),
                        ],
                        files: vec!["test.lock".to_owned()],
                        ..crate::Guard::default()
                    }),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let plan_e = trace_e
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["test.lock".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(plan_e.pending_guards, ["test"]);
        let report_e = trace_e
            .run_plan(
                &plan_e,
                false,
                &RunOptions::new().dir(&dir).merge_base("abc123"),
                |_| (),
            )
            .expect("runs");
        assert!(report_e.passed);
        assert_eq!(report_e.steps["test"].status, StepStatus::Skipped);
        assert_eq!(report_e.steps["build"].status, StepStatus::NotNeeded);
        assert!(!marker.exists(), "unguarded upstream build must not run");

        // Trace F: `web-build` pulled by `end-to-end` (via `api-build`) AND has conditional guard +
        // unrequired `web-tests` dependent.
        for web_guard_runs in [false, true] {
            let trace_f = Steps::new(BTreeMap::from([
                (
                    "api-build".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["api/**".to_owned()]),
                        ..Step::default()
                    },
                ),
                (
                    "web-build".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["web/**".to_owned()]),
                        guard: Some(crate::Guard {
                            run: vec![if web_guard_runs { "exit 0" } else { "exit 1" }.to_owned()],
                            files: vec!["deps.lock".to_owned()],
                            ..crate::Guard::default()
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "web-tests".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        needs: vec!["web-build".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "end-to-end".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["e2e/**".to_owned()]),
                        needs: vec!["api-build".to_owned(), "web-build".to_owned()],
                        ..Step::default()
                    },
                ),
            ]))
            .expect("sound");
            let plan_f = trace_f
                .plan(
                    crate::Selection::Changed {
                        base: "main".to_owned(),
                        files: vec!["api/code.txt".to_owned(), "deps.lock".to_owned()],
                    },
                    std::iter::empty(),
                )
                .expect("planned");
            assert_eq!(plan_f.pending_guards, ["web-build"]);
            assert!(!plan_f.steps["web-build"].conditional);
            assert!(plan_f.steps["web-tests"].conditional);
            let report_f = trace_f
                .run_plan(&plan_f, false, &RunOptions::new().dir(&dir), |_| ())
                .expect("runs");
            assert!(report_f.passed);
            assert_eq!(report_f.steps["api-build"].status, StepStatus::Passed);
            assert_eq!(report_f.steps["web-build"].status, StepStatus::Passed);
            assert_eq!(report_f.steps["end-to-end"].status, StepStatus::Passed);
            assert_eq!(
                report_f.steps["web-tests"].status,
                if web_guard_runs {
                    StepStatus::Passed
                } else {
                    StepStatus::NotNeeded
                }
            );
        }

        // Guard failure in Phase 0 runs `finally on = "failure"` and blocks dependents (`--fail-fast`).
        let guard_fail = Steps::from_description(crate::Description {
            steps: BTreeMap::from([
                (
                    "bad-guard".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        guard: Some(crate::Guard {
                            run: vec!["exit 2".to_owned()],
                            files: vec!["deps.lock".to_owned()],
                            ..crate::Guard::default()
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "downstream".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        needs: vec!["bad-guard".to_owned()],
                        ..Step::default()
                    },
                ),
                (
                    "other".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["other/**".to_owned()]),
                        ..Step::default()
                    },
                ),
            ]),
            finally: BTreeMap::from([(
                "on-fail".to_owned(),
                crate::FinallyStep {
                    on: crate::FinallyOn::Failure,
                    run: vec!["true".to_owned()],
                    ..crate::FinallyStep::default()
                },
            )]),
            ..crate::Description::default()
        })
        .expect("sound");
        let plan_gf = guard_fail
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["deps.lock".to_owned(), "other/x.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        let report_ff = guard_fail
            .run_plan(&plan_gf, true, &RunOptions::new().dir(&dir), |_| ())
            .expect("runs");
        assert!(!report_ff.passed);
        assert_eq!(report_ff.steps["bad-guard"].status, StepStatus::Failed);
        assert_eq!(report_ff.steps["downstream"].status, StepStatus::Blocked);
        assert_eq!(report_ff.steps["other"].status, StepStatus::Blocked);
        assert_eq!(report_ff.steps["on-fail"].status, StepStatus::Passed);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_plan_evaluates_phase0_guards_and_handles_failures() {
        let dir = std::env::temp_dir().join(format!("cimple-resolve-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        // Trace F + selective skip + env vars + allow_failure guard:
        // - `a`: conditional guard skips (exit 1), but `b` needs `a` and `b`'s guard runs
        //   -> `b` pulls `a` into the resolved plan!
        // - `c`: conditional guard skips (exit 1) and nothing pulls it -> omitted from resolved plan.
        // - `advisory`: allow_failure = true, conditional guard fails (exit 2) -> excluded cleanly.
        let steps = Steps::from_description(crate::Description {
            steps: BTreeMap::from([
                (
                    "a".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["a/**".to_owned()]),
                        guard: Some(crate::Guard {
                            run: vec![
                                "test \"$CIMPLE_BASE\" = main && test \"$CIMPLE_MERGE_BASE\" = deadbeef && test \"$CIMPLE_MATCHED_FILES\" = deps.lock && exit 1"
                                    .to_owned(),
                            ],
                            exec: Vec::new(),
                            files: vec!["deps.lock".to_owned()],
                            timeout: None,
                            skip_on: Vec::new(),
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "b".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["b/**".to_owned()]),
                        needs: vec!["a".to_owned()],
                        guard: Some(crate::Guard {
                            run: vec!["exit 0".to_owned()],
                            exec: Vec::new(),
                            files: vec!["deps.lock".to_owned()],
                            timeout: None,
                            skip_on: Vec::new(),
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "c".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["c/**".to_owned()]),
                        guard: Some(crate::Guard {
                            run: vec!["exit 1".to_owned()],
                            exec: Vec::new(),
                            files: vec!["deps.lock".to_owned()],
                            timeout: None,
                            skip_on: Vec::new(),
                        }),
                        ..Step::default()
                    },
                ),
                (
                    "advisory".to_owned(),
                    Step {
                        run: vec!["true".to_owned()],
                        files: Some(vec!["adv/**".to_owned()]),
                        allow_failure: Some(true),
                        guard: Some(crate::Guard {
                            run: vec!["exit 2".to_owned()],
                            exec: Vec::new(),
                            files: vec!["deps.lock".to_owned()],
                            timeout: None,
                            skip_on: Vec::new(),
                        }),
                        ..Step::default()
                    },
                ),
            ]),
            ..crate::Description::default()
        })
        .expect("sound");

        // 1. Offline plan with no pending guards returns unchanged without executing anything.
        let direct_plan = steps
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["c/x.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("plan");
        assert!(direct_plan.pending_guards.is_empty());
        let same = steps
            .resolve_plan(&direct_plan, false, &RunOptions::new().dir(&dir), |_| ())
            .expect("no-op resolve");
        assert_eq!(same, direct_plan);

        // 2. Pending guards on `deps.lock`: resolves cleanly to `["a", "b"]` only.
        let lock_plan = steps
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["deps.lock".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("plan");
        assert_eq!(lock_plan.pending_guards, vec!["a", "advisory", "b", "c"]);
        let resolved = steps
            .resolve_plan(
                &lock_plan,
                false,
                &RunOptions::new().dir(&dir).merge_base("deadbeef"),
                |_| (),
            )
            .expect("resolve guards");
        assert!(resolved.pending_guards.is_empty());
        assert_eq!(resolved.order, vec!["a", "b"]);
        assert!(resolved.steps["a"].needed);
        assert_eq!(resolved.steps["a"].pulled_by, vec!["b"]);
        assert!(!resolved.steps["a"].guard_pending);
        assert!(resolved.steps["b"].needed);
        assert!(!resolved.steps["c"].needed);
        assert!(!resolved.steps["advisory"].needed);

        // 3. Respects `--only` subset during guard resolution.
        let only_plan = steps
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["deps.lock".to_owned()],
                },
                ["b", "c"],
            )
            .expect("plan with only");
        let resolved_only = steps
            .resolve_plan(
                &only_plan,
                false,
                &RunOptions::new().dir(&dir).merge_base("deadbeef"),
                |_| (),
            )
            .expect("resolve only");
        assert!(resolved_only.pending_guards.is_empty());
        assert_eq!(resolved_only.only, vec!["b", "c"]);
        assert_eq!(resolved_only.order, vec!["b"]);

        // 4. Non-`allow_failure` guard failure (or timeout) returns Err.
        let failing = Steps::from_description(crate::Description {
            steps: BTreeMap::from([(
                "boom".to_owned(),
                Step {
                    run: vec!["true".to_owned()],
                    guard: Some(crate::Guard {
                        run: vec!["exit 2".to_owned()],
                        exec: Vec::new(),
                        files: vec!["deps.lock".to_owned()],
                        timeout: None,
                        skip_on: Vec::new(),
                    }),
                    ..Step::default()
                },
            )]),
            ..crate::Description::default()
        })
        .expect("sound");
        let boom_plan = failing
            .plan(
                crate::Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["deps.lock".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("plan");
        let err = failing
            .resolve_plan(&boom_plan, false, &RunOptions::new().dir(&dir), |_| ())
            .expect_err("failed guard must fail resolve_plan");
        assert!(err.contains("boom") && err.contains("status 2"), "{err}");

        let _ = fs::remove_dir_all(&dir);
    }
}
