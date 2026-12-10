//! What changed in a repository since a commit, as git says it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Result of diffing a repository against a base commit via [`diff`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diff {
    /// Resolved merge-base commit SHA (`git merge-base <base> HEAD`).
    pub merge_base: String,
    /// Sorted, deduplicated repository-relative paths (`/`-separated) that
    /// changed since `merge_base`, including staged, unstaged, and untracked
    /// non-ignored files.
    pub files: Vec<String>,
}

/// Finds the root folder of the git repository that holds `folder`
/// (`git rev-parse --show-toplevel`).
///
/// # Errors
///
/// Returns an error if `git` cannot be started or if `folder` is not inside a
/// git repository.
pub fn root(folder: &Path) -> Result<PathBuf, String> {
    let out = git(folder, &["rev-parse", "--show-toplevel"])?;
    if !out.success {
        return Err(format!("{} is in no git repository", folder.display()));
    }
    Ok(PathBuf::from(out.stdout.trim_end_matches('\n')))
}

/// Resolves `git merge-base <base> HEAD` and lists every file that differs from
/// that commit, returning both the resolved [`Diff::merge_base`] SHA and
/// sorted, deduplicated [`Diff::files`] paths relative to `root` separated by
/// `/`.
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
/// # Errors
///
/// Returns an error if `base` starts with `-`, if `git` cannot be started, if
/// `git merge-base <base> HEAD` cannot find a common ancestor (unknown ref,
/// shallow clone, or unrelated histories), or if `git diff` / `git ls-files`
/// fails.
pub fn diff(root: &Path, base: &str) -> Result<Diff, String> {
    // Git would read such a name as one of its options.
    if base.starts_with('-') {
        return Err(format!(
            "`base` `{base}` cannot start with `-`: give a valid commit or ref, or pass \
             `--everything`"
        ));
    }
    let mb = git(root, &["merge-base", base, "HEAD"])?;
    if !mb.success {
        let stderr = mb.stderr.trim();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            format!(" ({stderr})")
        };
        return Err(format!(
            "git cannot find a merge-base between `{base}` and `HEAD`{detail}; check `--base` and \
             git history, or pass `--everything`"
        ));
    }
    let merge_base = mb.stdout.trim().to_owned();
    let differ = [
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        merge_base.as_str(),
        "--",
    ];
    let new = ["ls-files", "--others", "--exclude-standard", "-z"];
    let mut files = Vec::new();
    for asked in [&differ[..], &new[..]] {
        let out = git(root, asked)?;
        if !out.success {
            return Err(format!("`git {}` failed", asked.join(" ")));
        }
        files.extend(out.stdout.split_terminator('\0').map(str::to_owned));
    }
    files.sort();
    files.dedup();
    Ok(Diff { merge_base, files })
}

/// Lists the files that differ from the commit where the work of a repository
/// left `base` (`git merge-base <base> HEAD`), as sorted, deduplicated paths
/// relative to `root` separated by `/`.
///
/// Shorthand for [`diff`] returning only [`Diff::files`].
///
/// # Errors
///
/// Returns the same errors as [`diff`].
pub fn changed(root: &Path, base: &str) -> Result<Vec<String>, String> {
    diff(root, base).map(|found| found.files)
}

struct GitOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Runs `git` in `folder`. An error when `git` cannot start.
fn git(folder: &Path, asked: &[&str]) -> Result<GitOutput, String> {
    let output = Command::new("git")
        .current_dir(folder)
        .args(asked)
        .output()
        .map_err(|error| format!("git cannot start: {error}"))?;
    Ok(GitOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}
