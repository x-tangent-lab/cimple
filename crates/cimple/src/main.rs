//! The `cimple` command: reads steps from configuration files and CLI
//! options, validates descriptions (`check`), inspects resolved steps (`show`),
//! emits JSON Schemas (`schema`), asks git what changed since a commit, and
//! plans (`plan`), prints the machine (`machine`), or runs the needed steps
//! (`run`), optionally writing a JSON results report.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use cimple::{
    Cancel, CheckReport, CimpleFormat, Defaults, Description, End, FinallyStep, FormatOptions,
    MachinePhase, Report, RunOptions, SchemaTarget, Selection, Step, StepStatus, Steps, Template,
    Told, check_description, format_dsl, schema,
};
use clic::{Clic, Outcome, ParseOptions, Serde};

/// Run the steps that a change needs.
#[derive(Clic)]
#[clic(name = "cimple", version, no_env, overrides = "both")]
struct Cli {
    /// Named reusable file pattern sets, referenced as `@name` in step `files`.
    #[clic(default)]
    files: BTreeMap<String, Vec<String>>,
    /// Named reusable step groups, referenced as `@name` in `needs`, `after`, and `--only`.
    #[clic(default)]
    groups: BTreeMap<String, Vec<String>>,
    /// Shared default settings (`dir`, `env`, `timeout`, `retries`, `meta`) inherited by steps.
    #[clic(default)]
    defaults: Serde<Defaults>,
    /// Reusable composable step templates, referenced by steps via `use` and `with`.
    #[clic(default)]
    template: BTreeMap<String, Serde<Template>>,
    /// The steps, by name.
    #[clic(default)]
    step: BTreeMap<String, Serde<Step>>,
    /// End-of-run steps executed after the main steps finish, by name.
    #[clic(default)]
    finally: BTreeMap<String, Serde<FinallyStep>>,
    /// The commit to compare with.
    base: Option<String>,
    /// Every step is needed, whatever changed.
    everything: bool,
    /// Restrict execution to these step names (intersected with needed steps).
    #[clic(default)]
    only: Vec<String>,
    /// Maximum number of steps running at once.
    #[clic(min = 1)]
    jobs: Option<usize>,
    /// Cancel remaining steps as soon as one fails.
    fail_fast: bool,
    /// Stream step output lines live, prefixed with `[<step>]`.
    stream: bool,
    /// Folder where each step's stdout and stderr logs are written.
    logs: Option<clic::Path>,
    /// File path where the JSON run report is written.
    results: Option<clic::Path>,
    #[clic(subcommand)]
    command: Command,
}

#[derive(Default, Clic)]
enum CliSchemaTarget {
    /// Configuration file schema (`cimple.toml` / JSON config).
    #[default]
    Config,
    /// Execution plan output schema (`cimple plan`).
    Plan,
    /// Run report output schema (`cimple run --results <file>`).
    Report,
    /// Resolved concrete step view schema (`cimple show`).
    Show,
}

impl From<CliSchemaTarget> for SchemaTarget {
    fn from(target: CliSchemaTarget) -> Self {
        match target {
            CliSchemaTarget::Config => SchemaTarget::Config,
            CliSchemaTarget::Plan => SchemaTarget::Plan,
            CliSchemaTarget::Report => SchemaTarget::Report,
            CliSchemaTarget::Show => SchemaTarget::Show,
        }
    }
}

#[derive(Default, Clic)]
enum CliMachinePhase {
    /// Main and `finally` step DAG (default).
    #[default]
    Main,
    /// Pre-execution conditional `guard.files` evaluation machine.
    Guard,
}

impl From<CliMachinePhase> for MachinePhase {
    fn from(phase: CliMachinePhase) -> Self {
        match phase {
            CliMachinePhase::Main => MachinePhase::Main,
            CliMachinePhase::Guard => MachinePhase::Guard,
        }
    }
}

#[derive(Clic)]
enum Command {
    /// Say what changed and which steps are needed, run them, and say how each ended.
    Run,
    /// Print the machine that a run would run.
    Machine {
        /// Which phase to print (`main` or `guard`).
        #[clic(default)]
        phase: CliMachinePhase,
    },
    /// Print the execution plan for the change as JSON, without running main steps.
    Plan {
        /// Evaluate pending Phase 0 conditional `guard [files]` checks before emitting the plan.
        resolve_guards: bool,
    },
    /// Validate the description and compiled machines without inspecting git or running commands.
    Check {
        /// Emit validation results as structured JSON.
        json: bool,
    },
    /// Print every fully resolved concrete step as JSON, without inspecting git or running commands.
    Show,
    /// Print canonical JSON Schema (Draft 2020-12) for configuration or JSON outputs.
    Schema {
        /// Schema target to emit (`config`, `plan`, `report`, or `show`).
        #[clic(default)]
        target: CliSchemaTarget,
    },
    /// Format `.cimple` files canonically (or verify formatting with `--check`).
    Fmt {
        /// Check formatting without modifying files (exits 1 if any file would change).
        check: bool,
        /// Indentation width in spaces (default 2).
        #[clic(default = 2, min = 1)]
        indent: usize,
        /// `.cimple` files to format (`-` for stdin; defaults to `ci.cimple` if omitted).
        #[clic(positional, default)]
        paths: Vec<String>,
    },
}

/// Prints a line. A reader that has left misses it, and the run goes on.
macro_rules! say {
    ($($line:tt)*) => {{
        let _ = writeln!(io::stdout(), $($line)*);
    }};
}

/// CLI options controlling planning, execution, and reporting.
struct Controls {
    only: Vec<String>,
    jobs: Option<usize>,
    fail_fast: bool,
    stream: bool,
    logs: Option<PathBuf>,
    results: Option<PathBuf>,
}

fn main() -> ExitCode {
    let parsed = Cli::parse_with(
        env::args_os().skip(1),
        Vec::<(&str, &str)>::new(),
        ParseOptions::default().with_format(CimpleFormat),
    );
    match parsed {
        Ok(Outcome::Exit { stdout, code, .. }) => {
            let _ = io::stdout().write_all(stdout.as_bytes());
            ExitCode::from(code)
        }
        Ok(Outcome::Run(parsed)) => {
            let cli = parsed.value;
            let description = Description {
                files: cli.files,
                groups: cli.groups,
                defaults: cli.defaults.into_inner(),
                templates: cli
                    .template
                    .into_iter()
                    .map(|(name, template)| (name, template.into_inner()))
                    .collect(),
                steps: cli
                    .step
                    .into_iter()
                    .map(|(name, step)| (name, step.into_inner()))
                    .collect(),
                finally: cli
                    .finally
                    .into_iter()
                    .map(|(name, step)| (name, step.into_inner()))
                    .collect(),
            };
            let controls = Controls {
                only: cli.only,
                jobs: cli.jobs,
                fail_fast: cli.fail_fast,
                stream: cli.stream,
                logs: cli.logs.map(clic::Path::into_inner),
                results: cli.results.map(clic::Path::into_inner),
            };
            let status = act(
                cli.command,
                description,
                cli.base,
                cli.everything,
                &controls,
                &parsed.files,
            );
            ExitCode::from(status.unwrap_or_else(|wrong| {
                for one in wrong {
                    eprintln!("cimple: {one}");
                }
                clic::exit::FAILED
            }))
        }
        Ok(_) => ExitCode::from(clic::exit::FAILED),
        Err(error) => {
            let raw_args: Vec<String> = env::args().skip(1).collect();
            let wants_check_json = raw_args.iter().any(|a| a == "check")
                && raw_args.iter().any(|a| a == "--json" || a == "json=true");
            if wants_check_json {
                let diagnostics: Vec<String> =
                    error.issues().iter().map(ToString::to_string).collect();
                let report = CheckReport::invalid(diagnostics);
                if let Ok(json) = report.to_json() {
                    say!("{json}");
                }
            } else {
                for issue in error.issues() {
                    eprintln!("cimple: {issue}");
                }
            }
            ExitCode::from(clic::exit::FAILED)
        }
    }
}

/// Does what a command asks with the parsed description, in the repository
/// that holds the folder of the command, and gives the status to end with:
/// 0 when no step failed, 1 when one did, or 128 + signal when stopped.
fn act(
    command: Command,
    description: Description,
    base: Option<String>,
    everything: bool,
    controls: &Controls,
    config_files: &[PathBuf],
) -> Result<u8, Vec<String>> {
    let one = |wrong: String| vec![wrong];
    if let Command::Schema { target } = command {
        let doc = schema(target.into());
        let json = serde_json::to_string_pretty(&doc).map_err(|err| one(err.to_string()))?;
        say!("{json}");
        return Ok(clic::exit::OK);
    }
    if let Command::Fmt {
        check,
        indent,
        paths,
    } = command
    {
        return run_fmt(check, indent, paths);
    }
    if let Command::Check { json } = command {
        let report = check_description(description);
        if json {
            let rendered = report.to_json().map_err(one)?;
            say!("{rendered}");
            return Ok(if report.valid {
                clic::exit::OK
            } else {
                clic::exit::FAILED
            });
        }
        return if report.valid {
            Ok(clic::exit::OK)
        } else {
            Err(report.diagnostics)
        };
    }
    let steps = Steps::from_description(description)?;
    if matches!(command, Command::Show) {
        let resolved = steps.resolved(controls.only.iter().map(String::as_str))?;
        let json = resolved.to_json().map_err(one)?;
        say!("{json}");
        return Ok(clic::exit::OK);
    }
    let (work_dir, selection, merge_base) = if everything {
        let dir = cimple::root(Path::new(".")).unwrap_or_else(|_| PathBuf::from("."));
        (
            dir,
            Selection::Everything {
                reason: "`everything` is set".to_owned(),
            },
            None,
        )
    } else {
        let base = base.ok_or_else(|| {
            one("`base` gives no commit to compare with, and `everything` is not set".to_owned())
        })?;
        let root = cimple::root(Path::new(".")).map_err(one)?;
        let files = config_paths(&root, config_files);
        let found = cimple::diff(&root, &base).map_err(one)?;
        let selection = match found
            .files
            .iter()
            .find(|file| files.contains(file.as_str()))
        {
            Some(file) => Selection::Everything {
                reason: format!("`{file}` of the description changed"),
            },
            None => Selection::Changed {
                base,
                files: found.files,
            },
        };
        (root, selection, Some(found.merge_base))
    };
    let plan = steps.plan(selection, controls.only.iter().map(String::as_str))?;
    if let Command::Plan { resolve_guards } = command {
        let final_plan = if resolve_guards && !plan.pending_guards.is_empty() {
            let cancel = Cancel::new();
            let guard = signals::Guard::install(cancel.clone());
            let run_options =
                build_run_options(&work_dir, controls, merge_base.as_deref(), &cancel);
            let stream = controls.stream;
            let mut any_guard_failed = false;
            let resolved = steps.resolve_plan(&plan, controls.fail_fast, &run_options, |event| {
                if matches!(
                    event,
                    Told::Ended {
                        end: End::Failed,
                        ..
                    }
                ) {
                    any_guard_failed = true;
                }
                told_guard_stderr(event, stream);
            });
            if let Some(sig) = guard.as_ref().and_then(signals::Guard::caught) {
                return Ok(clic::exit::signaled(sig));
            }
            match resolved {
                Ok(p) => p,
                Err(msg) if any_guard_failed => {
                    for line in msg.lines() {
                        eprintln!("cimple: {line}");
                    }
                    return Ok(clic::exit::ERROR);
                }
                Err(msg) => return Err(one(msg)),
            }
        } else {
            plan
        };
        let json = final_plan.to_json().map_err(one)?;
        say!("{json}");
        return Ok(clic::exit::OK);
    }

    if let Command::Machine { phase } = command {
        let phase: MachinePhase = phase.into();
        if phase == MachinePhase::Main && !plan.pending_guards.is_empty() {
            eprintln!(
                "cimple: conditional guards pending ({}); printing main machine assuming they \
                 trigger (use `--phase guard` for the guard machine)",
                plan.pending_guards.join(", ")
            );
        }
        match steps.machine_for_phase(&plan, phase, controls.fail_fast)? {
            Some(made) => {
                let _ = write!(io::stdout(), "{}", made.text);
            }
            None => match phase {
                MachinePhase::Main => {
                    eprintln!("cimple: no step is needed, so there is no machine")
                }
                MachinePhase::Guard => {
                    eprintln!("cimple: no conditional guard is pending, so there is no machine")
                }
                _ => eprintln!("cimple: nothing to compile, so there is no machine"),
            },
        }
        return Ok(clic::exit::OK);
    }

    match &plan.selection {
        Selection::Everything { reason } => {
            say!("==> every step is needed: {reason}");
            if !plan.only.is_empty() {
                say!("==> restricted to: {}", plan.only.join(", "));
            }
        }
        Selection::Changed { base, files } => {
            match files.len() {
                0 => say!("==> no file changed since `{base}`"),
                1 => say!("==> 1 file changed since `{base}`:"),
                count => say!("==> {count} files changed since `{base}`:"),
            }
            for file in files {
                say!("    {file}");
            }
            if !plan.only.is_empty() {
                say!("==> restricted to: {}", plan.only.join(", "));
            }
            for (name, step) in &plan.steps {
                if !step.needed && !step.guard_pending {
                    say!("==> {name} is not needed");
                } else {
                    match (
                        step.files.as_slice(),
                        step.guard_pending,
                        step.invalidated_by.as_slice(),
                        step.pulled_by.as_slice(),
                        step.guard_files.as_slice(),
                    ) {
                        ([file], _, _, _, _) => say!("==> {name} is needed by {file}"),
                        ([file, more @ ..], _, _, _, _) => {
                            say!("==> {name} is needed by {file} and {} more", more.len());
                        }
                        ([], true, _, _, [file]) => say!("==> {name} is guarded by {file}"),
                        ([], true, _, _, [file, more @ ..]) => {
                            say!("==> {name} is guarded by {file} and {} more", more.len());
                        }
                        ([], _, [other], _, _) => say!("==> {name} is triggered by {other}"),
                        ([], _, [other, more @ ..], _, _) => {
                            say!("==> {name} is triggered by {other} and {} more", more.len());
                        }
                        ([], _, [], [other], _) => say!("==> {name} is needed for {other}"),
                        ([], _, [], [other, more @ ..], _) => {
                            say!("==> {name} is needed for {other} and {} more", more.len());
                        }
                        ([], _, [], [], [file]) => say!("==> {name} is guarded by {file}"),
                        ([], _, [], [], [file, more @ ..]) => {
                            say!("==> {name} is guarded by {file} and {} more", more.len());
                        }
                        ([], _, [], [], []) => say!("==> {name} is not needed"),
                    }
                }
            }
        }
        _ => {}
    }
    let report = if plan.order.is_empty() && plan.pending_guards.is_empty() {
        say!("==> no step is needed: nothing is to run");
        Report::not_needed(&steps, Duration::ZERO)
    } else {
        let cancel = Cancel::new();
        let guard = signals::Guard::install(cancel.clone());
        let run_options = build_run_options(&work_dir, controls, merge_base.as_deref(), &cancel);
        let stream = controls.stream;
        let ran = steps.run_plan(&plan, controls.fail_fast, &run_options, |event| {
            told(event, stream);
        });
        if let Some(sig) = guard.as_ref().and_then(signals::Guard::caught) {
            return Ok(clic::exit::signaled(sig));
        }
        ran.map_err(one)?
    };
    let elapsed = format_duration(Duration::from_millis(report.duration_ms));
    say!("==> how each step ended ({elapsed}):");
    let width = report
        .steps
        .keys()
        .map(String::len)
        .max()
        .unwrap_or_default();
    for (name, result) in &report.steps {
        let end = match result.status {
            StepStatus::Passed => "passed",
            StepStatus::Failed => "failed",
            StepStatus::AllowedFailure => "failed (allowed)",
            StepStatus::Skipped => "skipped",
            StepStatus::Blocked => "blocked",
            StepStatus::NotNeeded => "not needed",
            _ => "unknown",
        };
        say!("    {name:width$}  {end}");
    }
    if let Some(path) = &controls.results {
        write_results(path, &report).map_err(one)?;
    }
    Ok(if report.passed {
        clic::exit::OK
    } else {
        clic::exit::ERROR
    })
}

/// Formats `.cimple` files (or stdin via `-`), or checks whether they are
/// already canonical when `check` is `true`.
fn run_fmt(check: bool, indent: usize, mut paths: Vec<String>) -> Result<u8, Vec<String>> {
    if paths.is_empty() {
        let default = Path::new("ci.cimple");
        if default.exists() {
            paths.push("ci.cimple".to_owned());
        } else {
            return Err(vec![
                "no `.cimple` file given and `ci.cimple` does not exist".to_owned(),
            ]);
        }
    }
    let options = FormatOptions::new().indent(indent);
    let mut errors = Vec::new();
    let mut work: Vec<(String, String, String)> = Vec::new();

    for path in paths {
        let content = if path == "-" {
            let mut buf = String::new();
            match io::stdin().read_to_string(&mut buf) {
                Ok(_) => buf,
                Err(err) => {
                    errors.push(format!("could not read stdin: {err}"));
                    continue;
                }
            }
        } else {
            match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) => {
                    errors.push(format!("could not read `{path}`: {err}"));
                    continue;
                }
            }
        };
        match format_dsl(&content, &options) {
            Ok(formatted) => work.push((path, content, formatted)),
            Err(errs) => {
                let label = if path == "-" { "<stdin>" } else { &path };
                for err in errs {
                    errors.push(format!("{label}:{err}"));
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut any_changed = false;
    for (path, original, formatted) in work {
        let changed = original != formatted;
        if check {
            if changed {
                let label = if path == "-" { "<stdin>" } else { &path };
                eprintln!("cimple: `{label}` is not formatted");
                any_changed = true;
            }
        } else if path == "-" {
            let _ = io::stdout().write_all(formatted.as_bytes());
        } else if changed && let Err(err) = fs::write(&path, &formatted) {
            return Err(vec![format!("could not write `{path}`: {err}")]);
        }
    }

    Ok(if any_changed {
        clic::exit::ERROR
    } else {
        clic::exit::OK
    })
}

/// Writes a run report as pretty-printed JSON, creating parent folders if needed.
fn write_results(path: &Path, report: &Report) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "could not create folder `{}` for results: {err}",
                parent.display()
            )
        })?;
    }
    let mut json = report
        .to_json()
        .map_err(|err| format!("could not format results: {err}"))?;
    json.push('\n');
    fs::write(path, json)
        .map_err(|err| format!("could not write results `{}`: {err}", path.display()))
}

/// The paths of the loaded description files relative to `root`, as git
/// names them: both each file's own path (catching symlink retargeting) and
/// its canonical target (catching edits to the target file).
fn config_paths(root: &Path, config_files: &[PathBuf]) -> BTreeSet<String> {
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let relative = |path: &Path| -> Option<String> {
        Some(
            path.strip_prefix(&canonical_root)
                .ok()?
                .to_str()?
                .to_owned(),
        )
    };
    let mut paths = BTreeSet::new();
    for file in config_files {
        if let Ok(target) = fs::canonicalize(file)
            && let Some(rel) = relative(&target)
        {
            paths.insert(rel);
        }
        let parent = file
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if let (Ok(parent), Some(name)) = (fs::canonicalize(parent), file.file_name())
            && let Some(rel) = relative(&parent.join(name))
        {
            paths.insert(rel);
        }
    }
    paths
}

/// Formats an elapsed duration compactly for step and summary headers.
fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1_000 {
        return format!("{millis}ms");
    }
    let secs = duration.as_secs_f64();
    if secs < 60.0 {
        return format!("{secs:.1}s");
    }
    let total_secs = duration.as_secs();
    let mins = total_secs / 60;
    let rem_secs = total_secs % 60;
    format!("{mins}m{rem_secs:02}s")
}

/// Says what a run tells: step starts, streamed lines, retries, and step
/// ends with elapsed duration and (when not streamed) buffered output.
fn told(told: Told, streamed: bool) {
    match told {
        Told::Started { step, attempt: 1 } => say!("==> {step} started"),
        Told::Started { step, attempt } => say!("==> {step} started (attempt {attempt})"),
        Told::Line { step, line, .. } => say!("[{step}] {line}"),
        Told::Retrying {
            step,
            attempt,
            max_attempts,
            timed_out,
            status,
            duration,
        } => {
            let elapsed = format_duration(duration);
            let why = if timed_out {
                "timed out".to_owned()
            } else if let Some(code) = status {
                format!("failed with status {code}")
            } else {
                "failed".to_owned()
            };
            say!("==> {step} {why} ({elapsed}), retrying ({attempt}/{max_attempts})");
        }
        Told::Ended {
            step,
            end,
            timed_out,
            status,
            output,
            errors,
            duration,
        } => {
            let elapsed = format_duration(duration);
            match (end, timed_out, status) {
                (End::Passed, _, _) => say!("==> {step} passed ({elapsed})"),
                (End::Skipped, _, _) => say!("==> {step} skipped ({elapsed})"),
                (End::AllowedFailure, true, _) => {
                    say!("==> {step} timed out ({elapsed}) [allowed]")
                }
                (End::AllowedFailure, false, Some(status)) => {
                    say!("==> {step} failed with status {status} ({elapsed}) [allowed]")
                }
                (End::AllowedFailure, false, None) => {
                    say!("==> {step} failed ({elapsed}) [allowed]")
                }
                (_, true, _) => say!("==> {step} timed out ({elapsed})"),
                (_, false, Some(status)) => {
                    say!("==> {step} failed with status {status} ({elapsed})")
                }
                (_, false, None) => say!("==> {step} failed ({elapsed})"),
            }
            if !streamed {
                for wrote in [output, errors] {
                    if !wrote.is_empty() {
                        say!("{wrote}");
                    }
                }
            }
        }
        _ => {}
    }
}

/// Constructs [`RunOptions`] from CLI controls and repository context.
fn build_run_options<'a>(
    work_dir: &'a Path,
    controls: &'a Controls,
    merge_base: Option<&'a str>,
    cancel: &'a Cancel,
) -> RunOptions<'a> {
    let mut run_options = RunOptions::new()
        .dir(work_dir)
        .stream(controls.stream)
        .cancel(cancel);
    if let Some(jobs) = controls.jobs {
        run_options = run_options.jobs(jobs);
    }
    if let Some(logs) = controls.logs.as_deref() {
        run_options = run_options.logs(logs);
    }
    if let Some(mb) = merge_base {
        run_options = run_options.merge_base(mb);
    }
    run_options
}

/// Reports Phase 0 guard events strictly to stderr during `cimple plan --resolve-guards`
/// so stdout stays clean JSON.
fn told_guard_stderr(event: Told, streamed: bool) {
    match event {
        Told::Line { step, line, .. } => eprintln!("[{step}] {line}"),
        Told::Ended {
            step,
            end: end @ (End::Failed | End::AllowedFailure),
            timed_out,
            status,
            output,
            errors,
            duration,
        } => {
            let elapsed = format_duration(duration);
            let allowed = if end == End::AllowedFailure {
                " [allowed]"
            } else {
                ""
            };
            match (timed_out, status) {
                (true, _) => eprintln!("==> {step} guard timed out ({elapsed}){allowed}"),
                (false, Some(code)) => {
                    eprintln!("==> {step} guard failed with status {code} ({elapsed}){allowed}")
                }
                (false, None) => eprintln!("==> {step} guard failed ({elapsed}){allowed}"),
            }
            if !streamed {
                for wrote in [output, errors] {
                    if !wrote.is_empty() {
                        eprintln!("{wrote}");
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(unix)]
mod signals {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::thread::{self, JoinHandle};

    use cimple::Cancel;

    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIG_DFL: usize = 0;

    static WRITE_FD: AtomicI32 = AtomicI32::new(-1);
    static CAUGHT: AtomicI32 = AtomicI32::new(0);

    unsafe extern "C" {
        fn pipe(fds: *mut i32) -> i32;
        fn read(fd: i32, buf: *mut c_void, count: usize) -> isize;
        fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
        fn signal(sig: i32, handler: usize) -> usize;
    }

    extern "C" fn handle(sig: i32) {
        CAUGHT.store(sig, Ordering::SeqCst);
        let fd = WRITE_FD.load(Ordering::SeqCst);
        if fd >= 0 {
            let byte = sig as u8;
            // SAFETY: POSIX `write` on a pipe descriptor is async-signal-safe.
            unsafe {
                write(fd, (&byte as *const u8).cast::<c_void>(), 1);
            }
        }
    }

    pub struct Guard {
        write_fd: i32,
        watcher: Option<JoinHandle<()>>,
    }

    impl Guard {
        pub fn install(cancel: Cancel) -> Option<Guard> {
            let mut fds = [-1i32; 2];
            if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
                return None;
            }
            let (read_fd, write_fd) = (fds[0], fds[1]);
            CAUGHT.store(0, Ordering::SeqCst);
            WRITE_FD.store(write_fd, Ordering::SeqCst);
            unsafe {
                signal(SIGINT, handle as *const () as usize);
                signal(SIGTERM, handle as *const () as usize);
            }
            let watcher = thread::spawn(move || {
                let mut byte = 0u8;
                loop {
                    let n = unsafe { read(read_fd, (&mut byte as *mut u8).cast::<c_void>(), 1) };
                    if n >= 0 {
                        break;
                    }
                }
                unsafe {
                    close(read_fd);
                }
                if byte != 0 {
                    cancel.cancel();
                }
            });
            Some(Guard {
                write_fd,
                watcher: Some(watcher),
            })
        }

        pub fn caught(&self) -> Option<i32> {
            let sig = CAUGHT.load(Ordering::SeqCst);
            (sig > 0).then_some(sig)
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                signal(SIGINT, SIG_DFL);
                signal(SIGTERM, SIG_DFL);
            }
            WRITE_FD.store(-1, Ordering::SeqCst);
            let zero = 0u8;
            unsafe {
                write(self.write_fd, (&zero as *const u8).cast::<c_void>(), 1);
                close(self.write_fd);
            }
            if let Some(watcher) = self.watcher.take() {
                let _ = watcher.join();
            }
        }
    }
}

#[cfg(not(unix))]
mod signals {
    use cimple::Cancel;

    pub struct Guard;

    impl Guard {
        pub fn install(_cancel: Cancel) -> Option<Guard> {
            Some(Guard)
        }

        pub fn caught(&self) -> Option<i32> {
            None
        }
    }
}
