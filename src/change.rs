//! What changed in a repository since a commit, as git says it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Finds the root folder of the git repository that holds `folder`
/// (`git rev-parse --show-toplevel`).
///
/// # Errors
///
/// Returns an error if `git` cannot be started or if `folder` is not inside a
/// git repository.
pub fn root(folder: &Path) -> Result<PathBuf, String> {
    let root = git(folder, &["rev-parse", "--show-toplevel"])?;
    let root = root.ok_or_else(|| format!("{} is in no git repository", folder.display()))?;
    Ok(PathBuf::from(root.trim_end_matches('\n')))
}

/// Lists the files that differ from the commit where the work of a repository
/// left `base` (`git merge-base <base> HEAD`), as sorted, deduplicated paths
/// relative to `root` separated by `/`.
///
/// Counts five kinds of changes:
/// - edits committed since the merge-base,
/// - uncommitted working-tree or staged changes,
/// - untracked files not ignored by git,
/// - removed files,
/// - moved files at both their old and new paths (`--no-renames`).
///
/// Changes made only on `base` after the branch diverged and git-ignored files
/// are excluded.
///
/// Returns `Ok(None)` when git cannot determine a diff: `base` is unknown,
/// `HEAD` shares no common ancestor with `base`, or `base` starts with `-`
/// (which git would parse as an option). Callers typically fall back to
/// [`Selection::Everything`](crate::Selection::Everything) in that case.
///
/// # Errors
///
/// Returns an error if `git` cannot be started or if `git diff` /
/// `git ls-files` fails unexpectedly.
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
