//! A run of the machine of the needed steps: what it tells as it goes, and
//! how each step ended.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use machine::syntax::Head;
use machine::{RunOptions as MachineRunOptions, Running, ShellOptions, Val};
use serde::{Deserialize, Serialize};

use crate::made::{Made, WorkRole};
use crate::schema::{SCHEMA_VERSION, default_schema_version};
use crate::steps::{Each, EachFormat, FieldType, Steps};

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

/// Execution options for [`Made::run_with`] and [`Made::run_report`].
///
/// Construct with [`RunOptions::new`] (or [`RunOptions::default`]) and
/// configure via the builder methods ([`dir`](Self::dir), [`jobs`](Self::jobs),
/// [`logs`](Self::logs), [`stream`](Self::stream), [`cancel`](Self::cancel)).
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

/// Validates a dynamic `each` discovery command's stdout against its declared
/// [`EachFormat`] and [`Each::fields`], returning the item count on success or
/// a clear format-mismatch diagnostic on failure.
fn validate_each_output(each: &Each, stdout: &str) -> Result<usize, String> {
    let expected = describe_each_format(each);
    let value: serde_json::Value = serde_json::from_str(stdout).map_err(|err| {
        format!("invalid JSON from `each` discovery command ({err}); expected {expected}")
    })?;
    let Some(items) = value.as_array() else {
        return Err(format!(
            "unexpected JSON from `each` discovery command: expected {expected}, got {}",
            json_kind(&value)
        ));
    };
    match each.format {
        EachFormat::JsonList => {
            for (idx, item) in items.iter().enumerate() {
                if !item.is_string() {
                    return Err(format!(
                        "invalid `each` item at index {idx}: expected {expected}, got {}",
                        json_kind(item)
                    ));
                }
            }
        }
        EachFormat::JsonRecords => {
            for (idx, item) in items.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    return Err(format!(
                        "invalid `each` item at index {idx}: expected {expected}, got {}",
                        json_kind(item)
                    ));
                };
                for (field, &ty) in &each.fields {
                    let Some(val) = obj.get(field) else {
                        return Err(format!(
                            "invalid `each` item at index {idx}: missing required field \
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
                            "invalid `each` item at index {idx}: field `{field}` expected {}, \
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

fn describe_each_format(each: &Each) -> String {
    match each.format {
        EachFormat::JsonList => "a JSON array of strings (format = \"json-list\")".to_owned(),
        EachFormat::JsonRecords => {
            let schema = each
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
        struct EachTracker {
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
            BTreeMap::<String, EachTracker>::new(),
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
                    (owner.as_str(), WorkRole::EachItem)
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
                    let each = meta.each.as_ref().expect("dynamic each spec");
                    match validate_each_output(each, output) {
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
                                EachTracker {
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
                if role == WorkRole::EachItem {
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
            let blocked_by_failure = preds
                .iter()
                .any(|dep| matches!(ends.get(dep), Some(End::Failed | End::Blocked)));
            let skipped_by_pred = !blocked_by_failure
                && preds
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
}
