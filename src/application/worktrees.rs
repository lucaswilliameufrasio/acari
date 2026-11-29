use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn git(repo: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?)
}

fn read(repo: &Path, args: &[&str]) -> Result<String> {
    let output = git(repo, args)?;
    if !output.status.success() {
        bail!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

#[derive(Serialize, PartialEq, Eq, Debug)]
pub enum Status {
    DEV,
    MERGED,
    STALE,
    ACTIVE,
}

#[derive(Serialize)]
pub struct Worktree {
    path: PathBuf,
    branch: String,
    status: Status,
    card: Option<String>,
    removed: bool,
}

pub const DEFAULT_TICKET_PATTERN: &str = r"[A-Z]+-\d+";

fn classify(path: &Path, branch: &str, stale_days: u64) -> Result<Status> {
    // Unknown remotes or a dirty/unpublished HEAD must never become eligible by age.
    if !read(path, &["status", "--porcelain", "--untracked-files=all"])?.is_empty()
        || !read(path, &["rev-list", "-1", "HEAD", "--not", "--remotes"])?.is_empty()
    {
        return Ok(Status::DEV);
    }
    for base in [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/remotes/origin/develop",
    ] {
        if git(path, &["merge-base", "--is-ancestor", "HEAD", base])?
            .status
            .success()
        {
            return Ok(Status::MERGED);
        }
    }
    if !branch.is_empty()
        && read(
            path,
            &["for-each-ref", "--format=%(upstream:track)", branch],
        )?
        .trim()
            == "[gone]"
    {
        return Ok(Status::MERGED);
    }
    let index = read(
        path,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    let newest = path
        .metadata()?
        .modified()?
        .max(Path::new(index.trim()).metadata()?.modified()?);
    if newest.elapsed().unwrap_or_default().as_secs() / 86400 >= stale_days {
        return Ok(Status::STALE);
    }
    Ok(Status::ACTIVE)
}

pub fn inspect(
    repo: &Path,
    stale_days: u64,
    remove: Option<&Path>,
    apply: bool,
) -> Result<Vec<Worktree>> {
    inspect_with_pattern(repo, stale_days, remove, apply, DEFAULT_TICKET_PATTERN)
}

pub fn inspect_with_pattern(
    repo: &Path,
    stale_days: u64,
    remove: Option<&Path>,
    apply: bool,
    pattern: &str,
) -> Result<Vec<Worktree>> {
    let ticket = regex::Regex::new(pattern)?;
    let selected = remove.map(Path::canonicalize).transpose()?;
    let listing = read(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let mut trees = Vec::new();
    // Git lists the primary worktree first; it is never a cleanup candidate.
    for record in listing.split("\0\0").skip(1).filter(|r| !r.is_empty()) {
        let fields: Vec<_> = record.split('\0').collect();
        let path = PathBuf::from(
            fields[0]
                .strip_prefix("worktree ")
                .context("invalid worktree list")?,
        );
        let branch = fields
            .iter()
            .find_map(|f| f.strip_prefix("branch "))
            .unwrap_or("");
        let protected = fields
            .iter()
            .any(|f| f.starts_with("locked") || f.starts_with("prunable"))
            || branch.is_empty();
        let status = if protected {
            Status::DEV
        } else {
            classify(&path, branch, stale_days)?
        };
        let mut removed = false;
        if selected.as_ref() == Some(&path) && apply {
            if !matches!(status, Status::MERGED | Status::STALE) {
                bail!("worktree is protected or active: {}", path.display());
            }
            #[cfg(unix)]
            super::maintenance::idle(&path)?;
            read(
                repo,
                &[
                    "worktree",
                    "remove",
                    path.to_str().context("non-UTF8 worktree path")?,
                ],
            )?;
            read(repo, &["worktree", "prune"])?;
            removed = true;
        }
        trees.push(Worktree {
            path,
            branch: branch.trim_start_matches("refs/heads/").into(),
            card: ticket
                .find(branch.trim_start_matches("refs/heads/"))
                .map(|m| m.as_str().to_owned()),
            status,
            removed,
        });
    }
    if selected.is_some_and(|p| !trees.iter().any(|t| t.path == p)) {
        bail!("selected path is not a linked worktree of this repository");
    }
    Ok(trees)
}
