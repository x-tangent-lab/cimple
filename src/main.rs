//! The `cimple` command: reads steps from its chain of files and
//! operations, asks git what changed since a commit, and runs the steps
//! that the change needs, or prints the machine that it would run. It says
//! what it will do before it runs anything, each step as it starts and as
//! it ends, and how each step ended once all is done.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use cimple::{End, Step, Steps, Told};
use serde::Deserialize;

/// What the command reads.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Described {
    /// The steps, by name.
    #[serde(default)]
    steps: BTreeMap<String, Step>,
    /// The commit to compare with.
    base: Option<String>,
    /// Whether every step is needed, whatever changed.
    #[serde(default)]
    everything: bool,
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
    let chain = clic::chain("cimple", &["run", "machine"], env::args_os().skip(1));
    let status = chain
        .map_err(|usage| vec![usage])
        .and_then(|(verb, chain)| act(verb, &chain));
    ExitCode::from(status.unwrap_or_else(|wrong| {
        for one in wrong {
            eprintln!("cimple: {one}");
        }
        clic::FAILED
    }))
}

/// Does what a verb asks with the description of a chain, in the repository
/// that holds the folder of the command, and gives the status to end with:
/// 1 when a step failed, and 0 otherwise.
fn act(verb: &str, chain: &[OsString]) -> Result<u8, Vec<String>> {
    let one = |wrong: String| vec![wrong];
    let described: Described = clic::described(chain).map_err(one)?;
    let steps = Steps::new(described.steps)?;
    let root = cimple::root(Path::new(".")).map_err(one)?;
    // The files of the description, as git names them, found before the
    // command moves to the root, where every command of a step starts.
    let files = clic::files(chain).into_iter().filter_map(|file| {
        let file = fs::canonicalize(file).ok()?;
        Some(file.strip_prefix(&root).ok()?.to_str()?.to_owned())
    });
    let files: Vec<String> = files.collect();
    env::set_current_dir(&root).map_err(|error| one(format!("{}: {error}", root.display())))?;

    let change = if described.everything {
        Change::Every("`everything` is set".to_owned())
    } else {
        let base = described.base.ok_or_else(|| {
            one("`base` gives no commit to compare with, and `everything` is not set".to_owned())
        })?;
        match cimple::changed(&root, &base).map_err(one)? {
            None => Change::Every(format!("git cannot say what changed since `{base}`")),
            Some(changed) => match changed.iter().find(|file| files.contains(file)) {
                Some(file) => Change::Every(format!("`{file}` of the description changed")),
                None => Change::Files(base, changed),
            },
        }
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
    if verb == "machine" {
        match &made {
            Some(made) => {
                let _ = write!(io::stdout(), "{}", made.text);
            }
            None => eprintln!("cimple: no step is needed, so there is no machine"),
        }
        return Ok(0);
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
                match needed.get(name.as_str()).map(Vec::as_slice) {
                    Some([file]) => say!("==> {name} is needed by {file}"),
                    Some([file, more @ ..]) => {
                        say!("==> {name} is needed by {file} and {} more", more.len());
                    }
                    _ => say!("==> {name} is not needed"),
                }
            }
        }
    }
    let ends = match &made {
        Some(made) => made.run(told).map_err(one)?,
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
    Ok(u8::from(ends.values().any(|end| *end == End::Failed)))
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
