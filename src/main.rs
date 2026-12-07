//! The `cimple` command: reads steps from configuration files and CLI
//! options, asks git what changed since a commit, and runs the steps that
//! the change needs, or prints the machine that it would run. It says what
//! it will do before it runs anything, each step as it starts and as it
//! ends, and how each step ended once all is done.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cimple::{Cancel, End, Step, Steps, Told};
use clic::{Clic, Outcome, ParseOptions, Serde};

/// Run the steps that a change needs.
#[derive(Clic)]
#[clic(name = "cimple", version, no_env, overrides = "both")]
struct Cli {
    /// Named reusable file pattern sets, referenced as `@name` in step `files`.
    #[clic(default)]
    files: BTreeMap<String, Vec<String>>,
    /// The steps, by name.
    #[clic(default)]
    steps: BTreeMap<String, Serde<Step>>,
    /// The commit to compare with.
    base: Option<String>,
    /// Every step is needed, whatever changed.
    everything: bool,
    #[clic(subcommand)]
    command: Command,
}

#[derive(Clic)]
enum Command {
    /// Say what changed and which steps are needed, run them, and say how each ended.
    Run,
    /// Print the machine that a run would run.
    Machine,
}

/// Prints a line. A reader that has left misses it, and the run goes on.
macro_rules! say {
    ($($line:tt)*) => {{
        let _ = writeln!(io::stdout(), $($line)*);
    }};
}

/// What a change is, for the steps.
enum Change {
    /// Every step is needed, and why.
    Every(String),
    /// The commit that was compared with, and the files that changed since
    /// the work left it.
    Files(String, Vec<String>),
}

fn main() -> ExitCode {
    let parsed = Cli::parse_with(
        env::args_os().skip(1),
        Vec::<(&str, &str)>::new(),
        ParseOptions::default(),
    );
    match parsed {
        Ok(Outcome::Exit { stdout, code }) => {
            let _ = io::stdout().write_all(stdout.as_bytes());
            ExitCode::from(code)
        }
        Ok(Outcome::Run(parsed)) => {
            let steps = parsed
                .value
                .steps
                .into_iter()
                .map(|(name, step)| (name, step.into_inner()))
                .collect();
            let status = act(
                parsed.value.command,
                steps,
                parsed.value.files,
                parsed.value.base,
                parsed.value.everything,
                &parsed.files,
            );
            ExitCode::from(status.unwrap_or_else(|wrong| {
                for one in wrong {
                    eprintln!("cimple: {one}");
                }
                clic::exit::FAILED
            }))
        }
        Err(error) => {
            for issue in error.issues() {
                eprintln!("cimple: {issue}");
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
    steps: BTreeMap<String, Step>,
    file_sets: BTreeMap<String, Vec<String>>,
    base: Option<String>,
    everything: bool,
    config_files: &[PathBuf],
) -> Result<u8, Vec<String>> {
    let one = |wrong: String| vec![wrong];
    let steps = Steps::with_files(steps, file_sets)?;
    let (work_dir, change) = if everything {
        let dir = cimple::root(Path::new(".")).unwrap_or_else(|_| PathBuf::from("."));
        (dir, Change::Every("`everything` is set".to_owned()))
    } else {
        let base = base.ok_or_else(|| {
            one("`base` gives no commit to compare with, and `everything` is not set".to_owned())
        })?;
        let root = cimple::root(Path::new(".")).map_err(one)?;
        let files = config_paths(&root, config_files);
        let change = match cimple::changed(&root, &base).map_err(one)? {
            None => Change::Every(format!("git cannot say what changed since `{base}`")),
            Some(changed) => match changed.iter().find(|file| files.contains(file.as_str())) {
                Some(file) => Change::Every(format!("`{file}` of the description changed")),
                None => Change::Files(base, changed),
            },
        };
        (root, change)
    };
    let changed = match &change {
        Change::Every(_) => &[][..],
        Change::Files(_, changed) => changed,
    };
    let needed = steps.needed(changed);
    let names: Vec<&str> = match &change {
        Change::Every(_) => steps.all().keys().map(String::as_str).collect(),
        Change::Files(..) => needed.keys().copied().collect(),
    };
    let made = steps.machine(names)?;
    if matches!(command, Command::Machine) {
        match &made {
            Some(made) => {
                let _ = write!(io::stdout(), "{}", made.text);
            }
            None => eprintln!("cimple: no step is needed, so there is no machine"),
        }
        return Ok(clic::exit::OK);
    }

    match &change {
        Change::Every(why) => say!("==> every step is needed: {why}"),
        Change::Files(base, changed) => {
            match changed.len() {
                0 => say!("==> no file changed since `{base}`"),
                1 => say!("==> 1 file changed since `{base}`:"),
                count => say!("==> {count} files changed since `{base}`:"),
            }
            for file in changed {
                say!("    {file}");
            }
            for name in steps.all().keys() {
                match needed.get(name.as_str()) {
                    Some(need) => match (need.files.as_slice(), need.steps.as_slice()) {
                        ([file], _) => say!("==> {name} is needed by {file}"),
                        ([file, more @ ..], _) => {
                            say!("==> {name} is needed by {file} and {} more", more.len());
                        }
                        ([], [step]) => say!("==> {name} is needed for {step}"),
                        ([], [step, more @ ..]) => {
                            say!("==> {name} is needed for {step} and {} more", more.len());
                        }
                        ([], []) => say!("==> {name} is not needed"),
                    },
                    None => say!("==> {name} is not needed"),
                }
            }
        }
    }
    let ends = match &made {
        Some(made) => {
            let cancel = Cancel::new();
            let guard = signals::Guard::install(cancel.clone());
            let ran = made.run_in(Some(&work_dir), Some(&cancel), told);
            if let Some(sig) = guard.as_ref().and_then(signals::Guard::caught) {
                return Ok(clic::exit::signaled(sig));
            }
            ran.map_err(one)?
        }
        None => {
            say!("==> no step is needed: nothing is to run");
            BTreeMap::new()
        }
    };
    say!("==> how each step ended:");
    let width = steps
        .all()
        .keys()
        .map(String::len)
        .max()
        .unwrap_or_default();
    for name in steps.all().keys() {
        let end = match ends.get(name) {
            Some(End::Passed) => "passed",
            Some(End::Failed) => "failed",
            Some(End::Blocked) => "blocked",
            None => "not needed",
        };
        say!("    {name:width$}  {end}");
    }
    Ok(if ends.values().any(|end| *end == End::Failed) {
        clic::exit::ERROR
    } else {
        clic::exit::OK
    })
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

/// Says what a run tells: a step that starts, and a step that ended, with
/// what it wrote, whole, its output first and then its errors.
fn told(told: Told) {
    match told {
        Told::Started { step } => say!("==> {step} started"),
        Told::Ended {
            step,
            end,
            status,
            output,
            errors,
        } => {
            match (end, status) {
                (End::Passed, _) => say!("==> {step} passed"),
                (_, Some(status)) => say!("==> {step} failed with status {status}"),
                (_, None) => say!("==> {step} failed"),
            }
            for wrote in [output, errors] {
                if !wrote.is_empty() {
                    say!("{wrote}");
                }
            }
        }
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
