//! What changed in a repository since a commit, as git says it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The root of the repository that holds `folder`.
pub fn root(folder: &Path) -> Result<PathBuf, String> {
    let root = git(folder, &["rev-parse", "--show-toplevel"])?;
    let root = root.ok_or_else(|| format!("{} is in no git repository", folder.display()))?;
    Ok(PathBuf::from(root.trim_end_matches('\n')))
}

/// The files that differ from the commit where the work of a repository
/// left `base`, as paths from its root, in their order: what was committed
/// since, what is not committed yet, a new file that git does not ignore, a
/// removed file, and a moved file at both of its paths.
///
/// None when git cannot say: it does not know the commit, or the work never
/// left it.
pub fn changed(root: &Path, base: &str) -> Result<Option<Vec<String>>, String> {
    // Git would read such a name as one of its options.
    if base.starts_with('-') {
        return Ok(None);
    }
    let Some(left) = git(root, &["merge-base", base, "HEAD"])? else {
        return Ok(None);
    };
    let differ = [
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        left.trim(),
        "--",
    ];
    let new = ["ls-files", "--others", "--exclude-standard", "-z"];
    let mut files = Vec::new();
    for asked in [&differ[..], &new[..]] {
        let said = git(root, asked)?;
        let said = said.ok_or_else(|| format!("`git {}` failed", asked.join(" ")))?;
        files.extend(said.split_terminator('\0').map(str::to_owned));
    }
    files.sort();
    files.dedup();
    Ok(Some(files))
}

/// What git writes when it is asked something in a folder, or none when it
/// fails. An error when git cannot start.
fn git(folder: &Path, asked: &[&str]) -> Result<Option<String>, String> {
    let git = Command::new("git").current_dir(folder).args(asked).output();
    let git = git.map_err(|error| format!("git cannot start: {error}"))?;
    let said = String::from_utf8_lossy(&git.stdout).into_owned();
    Ok(git.status.success().then_some(said))
}
