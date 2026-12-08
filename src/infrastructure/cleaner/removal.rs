use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use crate::application::cleaner::CleanMode;
use crate::domain::{CleanResult, CleanTarget};

use super::commands::run_cancellable_command;
use super::failures::{FailureDetails, command_error};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct RemovalOutcome {
    reclaimed_bytes: u64,
    removed_entries: u64,
    complete: bool,
    failures: FailureDetails,
}

impl RemovalOutcome {
    fn complete(reclaimed_bytes: u64, removed_entries: u64) -> Self {
        Self {
            reclaimed_bytes,
            removed_entries,
            complete: true,
            ..Default::default()
        }
    }

    fn failed(self) -> Self {
        Self {
            complete: false,
            ..self
        }
    }

    fn record_failure(&mut self, path: &Path, bytes: u64) {
        self.complete = false;
        self.failures.record(path, bytes);
    }

    fn errors(&self) -> u64 {
        self.failures
            .failed_paths_total()
            .max(u64::from(!self.complete))
    }
}

/// Only relax a directory *inside* the selected target. Never chmod
/// through a symlink, or change the parent of the target itself.
fn remove_with_retry(
    path: &Path,
    root: &Path,
    remove: impl Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let result = remove(path);
    #[cfg(unix)]
    if result
        .as_ref()
        .is_err_and(|e| e.raw_os_error() == Some(libc::EACCES))
        && let Some(parent) = path.parent().filter(|p| p.starts_with(root))
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let dir = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent)?;
        let mode = dir.metadata()?.permissions().mode();
        if mode & 0o200 == 0 {
            dir.set_permissions(fs::Permissions::from_mode(mode | 0o200))?;
        }
        return remove(path);
    }
    #[cfg(not(unix))]
    let _ = root;
    result
}

fn remove_entry_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    let Some(metadata) = fs::symlink_metadata(path).ok() else {
        return RemovalOutcome::default();
    };
    let is_sym = metadata.file_type().is_symlink();

    if is_sym || metadata.is_file() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return RemovalOutcome::default();
        }
        let size = if is_sym { 0 } else { metadata.len() };
        match fs::remove_file(path) {
            Ok(()) => RemovalOutcome::complete(size, 1),
            Err(_) => RemovalOutcome::default(),
        }
    } else if metadata.is_dir() {
        remove_directory_contents(path, true, progress, cancel)
    } else {
        RemovalOutcome::default()
    }
}

fn remove_entry_contents_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    let Some(metadata) = fs::symlink_metadata(path).ok() else {
        return RemovalOutcome::default();
    };
    if metadata.file_type().is_symlink() || metadata.is_file() {
        return remove_entry_with_progress(path, progress, cancel);
    }
    if metadata.is_dir() {
        return remove_directory_contents(path, false, progress, cancel);
    }
    RemovalOutcome::default()
}

/// True unless another hard link to the same file was already counted.
fn first_link(metadata: &fs::Metadata, seen: &std::collections::HashSet<(u64, u64)>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        !seen.contains(&(metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, seen);
        true
    }
}

/// Remember a file with several links only after its removal succeeded: a
/// link that could not be removed must let the next link count the size.
fn remember_link(metadata: &fs::Metadata, seen: &mut std::collections::HashSet<(u64, u64)>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() > 1 {
            seen.insert((metadata.dev(), metadata.ino()));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, seen);
    }
}

fn device_of(metadata: &fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(metadata.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// Read the entries of `dir`, handing each path to `visit`. Stops as soon as
/// the cleanup is cancelled and reports it, so a wide directory is not fully
/// queued for a sweep that cannot finish.
#[cfg(any(target_os = "macos", test))]
fn read_children_into(
    dir: &Path,
    cancel: &Arc<AtomicBool>,
    mut visit: impl FnMut(PathBuf),
) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        if let Ok(entry) = entry {
            visit(entry.path());
        }
    }
    true
}

/// Clear immutable flags below `path` without leaving the target's filesystem.
///
/// `chflags -R` would follow removal into a mount point that cleanup
/// deliberately skipped, so flags are cleared entry by entry instead and a
/// mount point below the target is left untouched, content included. A
/// cancelled cleanup drops out between entries so it stops sweeping the target.
#[cfg(any(target_os = "macos", test))]
fn clear_flags_within(
    path: &Path,
    device: impl Fn(&Path, &fs::Metadata) -> Option<u64>,
    cancel: &Arc<AtomicBool>,
    clear: &mut dyn FnMut(&Path),
) {
    let root_device = fs::symlink_metadata(path)
        .ok()
        .and_then(|m| device(path, &m));
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            continue;
        };
        // A symlink is removed as a link; following it here would clear flags
        // on a file outside the target.
        if metadata.file_type().is_symlink() {
            continue;
        }
        let is_directory = metadata.is_dir();
        if !is_directory && !metadata.is_file() {
            continue;
        }
        if current != path && root_device.is_some() && device(&current, &metadata) != root_device {
            continue;
        }
        clear(&current);
        if is_directory && !read_children_into(&current, cancel, |child| stack.push(child)) {
            // Cancelled while listing a wide directory: stop instead of
            // queueing every remaining entry for a sweep that cannot finish.
            return;
        }
    }
}

fn remove_directory_contents(
    path: &Path,
    remove_root: bool,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    remove_directory_contents_with(path, remove_root, progress, cancel, |_, metadata| {
        device_of(metadata)
    })
}

fn remove_directory_contents_with(
    path: &Path,
    remove_root: bool,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    device: impl Fn(&Path, &fs::Metadata) -> Option<u64>,
) -> RemovalOutcome {
    let root_device = fs::symlink_metadata(path)
        .ok()
        .and_then(|m| device(path, &m));
    let mut stack = vec![(path.to_path_buf(), false)];
    let mut outcome = RemovalOutcome::complete(0, 0);
    // A file with several hard links inside the target is one file: count
    // its length once, not once per link.
    let mut linked_files = std::collections::HashSet::new();
    while let Some((current, is_post_order)) = stack.pop() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return outcome.failed();
        }
        if is_post_order {
            if (remove_root || current != path)
                && remove_with_retry(&current, path, |p| fs::remove_dir(p)).is_err()
            {
                outcome.record_failure(&current, 0);
            }
            continue;
        }

        stack.push((current.clone(), true));
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(_) => {
                outcome.record_failure(&current, 0);
                continue;
            }
        };
        for entry in entries {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return outcome.failed();
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    outcome.record_failure(&current, 0);
                    continue;
                }
            };
            let child = entry.path();
            let child_metadata = match fs::symlink_metadata(&child) {
                Ok(metadata) => metadata,
                Err(_) => {
                    outcome.record_failure(&child, 0);
                    continue;
                }
            };
            if child_metadata.file_type().is_symlink() || child_metadata.is_file() {
                let size = if child_metadata.is_file() && first_link(&child_metadata, &linked_files)
                {
                    child_metadata.len()
                } else {
                    0
                };
                if remove_with_retry(&child, path, |p| fs::remove_file(p)).is_err() {
                    outcome.record_failure(&child, size);
                    continue;
                }
                if child_metadata.is_file() {
                    remember_link(&child_metadata, &mut linked_files);
                }
                outcome.reclaimed_bytes = outcome.reclaimed_bytes.saturating_add(size);
                outcome.removed_entries = outcome.removed_entries.saturating_add(1);
                progress(0);
            } else if child_metadata.is_dir() {
                // The scanner never counts files on another filesystem, so
                // cleaning must not cross a mount point either. Skipping it
                // leaves content behind, so the target is not fully cleaned.
                if root_device.is_some() && device(&child, &child_metadata) != root_device {
                    outcome.record_failure(&child, 0);
                    continue;
                }
                stack.push((child, false));
            } else {
                outcome.record_failure(&child, 0);
            }
        }
    }
    outcome
}

#[cfg(target_os = "macos")]
fn force_remove_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    let first = remove_entry_with_progress(path, progress, cancel);
    if first.complete || cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return first;
    }
    {
        let _ = std::process::Command::new("chflags")
            .arg("nouchg")
            .arg(path)
            .output();
        let mut retry = remove_entry_with_progress(path, progress, cancel);
        retry.reclaimed_bytes = retry.reclaimed_bytes.saturating_add(first.reclaimed_bytes);
        retry.removed_entries = retry.removed_entries.saturating_add(first.removed_entries);
        retry
    }
}

#[cfg(target_os = "macos")]
fn force_remove_contents_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    let first = remove_entry_contents_with_progress(path, progress, cancel);
    if first.complete || cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return first;
    }
    {
        clear_flags_within(
            path,
            |_: &Path, metadata: &fs::Metadata| device_of(metadata),
            cancel,
            &mut |entry| {
                let _ = std::process::Command::new("chflags")
                    .arg("nouchg")
                    .arg(entry)
                    .output();
            },
        );
        let mut retry = remove_entry_contents_with_progress(path, progress, cancel);
        retry.reclaimed_bytes = retry.reclaimed_bytes.saturating_add(first.reclaimed_bytes);
        retry.removed_entries = retry.removed_entries.saturating_add(first.removed_entries);
        retry
    }
}

#[cfg(not(target_os = "macos"))]
fn force_remove_contents_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    remove_entry_contents_with_progress(path, progress, cancel)
}

#[cfg(not(target_os = "macos"))]
fn force_remove_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
    remove_entry_with_progress(path, progress, cancel)
}

fn remaining_cache(path: &Path) -> std::io::Result<(u64, u64)> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
        other => {
            other?;
        }
    }
    let mut bytes = 0u64;
    let mut files = 0u64;
    for entry in jwalk::WalkDir::new(path)
        .skip_hidden(false)
        .follow_links(false)
        .parallelism(jwalk::Parallelism::Serial)
    {
        let entry = entry.map_err(std::io::Error::other)?;
        if let Some(error) = entry.read_children.as_ref().and_then(|c| c.error()) {
            return Err(std::io::Error::other(error.to_string()));
        }
        if entry.file_type().is_file() {
            bytes = bytes.saturating_add(entry.metadata().map_err(std::io::Error::other)?.len());
            files += 1;
        }
    }
    Ok((bytes, files))
}

pub(super) fn clean_file_target(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    failures: &mut FailureDetails,
) -> CleanResult {
    let raw_path = target.resolved_path();

    // Missing targets are not an error: report zero work done.
    if let Err(error) = fs::symlink_metadata(&raw_path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            failures.record(&raw_path, 0);
            return command_error(target, error.to_string());
        }
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 0,
            error_detail: None,
        };
    }

    let (path, target_is_symlink, target_identity) = match canonicalize_cleanup_target(&raw_path) {
        Some(resolved) => resolved,
        None => {
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some("target path could not be safely resolved".into()),
            };
        }
    };

    if mode == CleanMode::DryRun {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: estimated_bytes,
            removed_entries: estimated_entries,
            errors: 0,
            error_detail: None,
        };
    }

    // The confirmation and preview happen before execution. Refuse to clean if
    // the selected entry was replaced between resolution and this check.
    if !cleanup_target_identity_matches(&path, target_is_symlink, target_identity) {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some("target changed before cleanup; scan and confirm it again".into()),
        };
    }

    #[cfg(unix)]
    if !target_is_symlink && let Err(error) = crate::application::maintenance::idle(&path) {
        failures.record(&path, estimated_bytes);
        return command_error(target, error.to_string());
    }
    let go_cache = !target_is_symlink
        && path.is_dir()
        && target.origin == crate::domain::TargetOrigin::Builtin
        && target.name == "Go Module Cache"
        && target.path == "~/go/pkg/mod";
    if go_cache
        && let Some(go) = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(format!("go{}", std::env::consts::EXE_SUFFIX)))
                .find(|p| p.is_file())
        })
    {
        let mut cmd = std::process::Command::new(go);
        // Pin the cache to the confirmed target, even when the user's Go
        // environment points to a different GOMODCACHE.
        cmd.env("GOMODCACHE", &path).args(["clean", "-modcache"]);
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return command_error(target, "cleanup cancelled".into());
        }
        let before = match remaining_cache(&path) {
            Ok(size) => size,
            Err(e) => return command_error(target, format!("cannot measure module cache: {e}")),
        };
        let error_detail = match run_cancellable_command(cmd, cancel, progress) {
            Ok(output) if output.status.success() => None,
            Ok(output) => Some(format!(
                "go clean: {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )),
            Err(error) => Some(error),
        };
        let after = match remaining_cache(&path) {
            Ok(size) => size,
            Err(e) => {
                return command_error(target, format!("module cache result unavailable: {e}"));
            }
        };
        if error_detail.is_some() {
            failures.record(&path, after.0);
        }
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: before.0.saturating_sub(after.0),
            removed_entries: before.1.saturating_sub(after.1),
            errors: u64::from(error_detail.is_some()),
            error_detail,
        };
    }
    #[cfg(unix)]
    if go_cache {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        // Equivalent to u+w for private cache entries, without following
        // symlinks or changing the permissions of files hardlinked elsewhere.
        for entry in jwalk::WalkDir::new(&path)
            .skip_hidden(false)
            .follow_links(false)
            .parallelism(jwalk::Parallelism::Serial)
            .into_iter()
            .flatten()
        {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if !(entry.file_type().is_file() || entry.file_type().is_dir()) {
                continue;
            }
            if let Ok(file) = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(entry.path())
                && let Ok(metadata) = file.metadata()
                && (metadata.is_dir() || (metadata.is_file() && metadata.nlink() == 1))
                && metadata.mode() & 0o200 == 0
            {
                let _ = file.set_permissions(fs::Permissions::from_mode(metadata.mode() | 0o200));
            }
        }
    }
    if target.delete_entire && target_is_symlink {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some("refusing to remove an entire symlink target".into()),
        };
    }

    let outcome = if target.delete_entire {
        force_remove_with_progress(&path, progress, cancel)
    } else if target_is_symlink || path.is_file() {
        let mut outcome = force_remove_with_progress(&path, progress, cancel);
        if !outcome.complete && outcome.failures.failed_paths_total() == 0 {
            let bytes =
                fs::symlink_metadata(&path).map_or(0, |m| if m.is_file() { m.len() } else { 0 });
            outcome.record_failure(&path, bytes);
        }
        outcome
    } else if path.is_dir() {
        force_remove_contents_with_progress(&path, progress, cancel)
    } else {
        RemovalOutcome::complete(0, 0)
    };

    let errors = if target.delete_entire {
        // Whole-target removal reports one error for an unsuccessful target.
        u64::from(outcome.errors() > 0)
    } else {
        outcome.errors()
    };
    *failures = outcome.failures;
    CleanResult {
        target: target.clone(),
        reclaimed_bytes: outcome.reclaimed_bytes,
        removed_entries: outcome.removed_entries,
        errors,
        error_detail: (errors > 0)
            .then(|| "one or more filesystem entries could not be removed".into()),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CleanupTargetIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    is_dir: bool,
    is_file: bool,
    is_symlink: bool,
}

fn cleanup_target_identity(path: &Path) -> Option<CleanupTargetIdentity> {
    let metadata = fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(CleanupTargetIdentity {
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        is_dir: metadata.is_dir(),
        is_file: metadata.is_file(),
        is_symlink: metadata.file_type().is_symlink(),
    })
}

fn cleanup_target_identity_matches(
    path: &Path,
    target_is_symlink: bool,
    expected: CleanupTargetIdentity,
) -> bool {
    cleanup_target_identity(path)
        .is_some_and(|actual| actual == expected && actual.is_symlink == target_is_symlink)
}

fn cleanup_target_identities_agree(
    observed_before: CleanupTargetIdentity,
    resolved: CleanupTargetIdentity,
    observed_after: CleanupTargetIdentity,
) -> bool {
    observed_before == resolved && resolved == observed_after
}

fn canonicalize_cleanup_target(raw_path: &Path) -> Option<(PathBuf, bool, CleanupTargetIdentity)> {
    let metadata = fs::symlink_metadata(raw_path).ok()?;
    let identity = cleanup_target_identity(raw_path)?;
    if metadata.file_type().is_symlink() {
        // A symlink target itself is a valid cleanup entry: remove the link,
        // never follow it to its destination.
        let current_identity = cleanup_target_identity(raw_path)?;
        if !cleanup_target_identities_agree(identity, identity, current_identity) {
            return None;
        }
        return Some((raw_path.to_path_buf(), true, identity));
    }
    let canonical = fs::canonicalize(raw_path).ok()?;
    let canonical_identity = cleanup_target_identity(&canonical)?;
    let current_identity = cleanup_target_identity(raw_path)?;
    if !cleanup_target_identities_agree(identity, canonical_identity, current_identity) {
        return None;
    }
    Some((canonical, false, canonical_identity))
}
