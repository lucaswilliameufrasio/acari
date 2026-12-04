use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use serde::ser::SerializeStruct;

use crate::application::cleaner::CleanMode;
use crate::domain::{CleanResult, CleanTarget};
use crate::infrastructure::exec;

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const DOCKER_VOLUME_PRUNE_TARGET: &str = "Docker Volumes Prune";
const FAILED_PATHS_LIMIT: usize = 20;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FailureDetails {
    failed_paths: Vec<PathBuf>,
    pub failed_bytes: u64,
    failed_count: u64,
}

impl FailureDetails {
    fn record(&mut self, path: &Path, bytes: u64) {
        self.failed_count = self.failed_count.saturating_add(1);
        self.failed_bytes = self.failed_bytes.saturating_add(bytes);
        if self.failed_paths.len() < FAILED_PATHS_LIMIT {
            self.failed_paths.push(path.to_owned());
        }
    }

    pub fn failed_paths(&self) -> &[PathBuf] {
        &self.failed_paths
    }

    pub fn into_failed_paths(self) -> Vec<PathBuf> {
        self.failed_paths
    }

    pub fn failed_paths_total(&self) -> u64 {
        self.failed_count
    }

    pub fn failed_paths_truncated(&self) -> bool {
        self.failed_count > self.failed_paths.len() as u64
    }
}

impl serde::Serialize for FailureDetails {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct("FailureDetails", 4)?;
        fields.serialize_field("failed_paths", &self.failed_paths)?;
        fields.serialize_field("failed_bytes", &self.failed_bytes)?;
        fields.serialize_field("failed_paths_total", &self.failed_paths_total())?;
        fields.serialize_field("failed_paths_truncated", &self.failed_paths_truncated())?;
        fields.end()
    }
}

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

fn command_timeout() -> Duration {
    std::env::var("ACARI_COMMAND_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_COMMAND_TIMEOUT)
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
fn first_link(metadata: &fs::Metadata, seen: &mut std::collections::HashSet<(u64, u64)>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Removing a link lowers the count of the rest, so a file seen with
        // several links stays remembered even when its last link shows one.
        let key = (metadata.dev(), metadata.ino());
        if seen.contains(&key) {
            return false;
        }
        if metadata.nlink() > 1 {
            seen.insert(key);
        }
        true
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, seen);
        true
    }
}

fn remove_directory_contents(
    path: &Path,
    remove_root: bool,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> RemovalOutcome {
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
                let size =
                    if child_metadata.is_file() && first_link(&child_metadata, &mut linked_files) {
                        child_metadata.len()
                    } else {
                        0
                    };
                if remove_with_retry(&child, path, |p| fs::remove_file(p)).is_err() {
                    outcome.record_failure(&child, size);
                    continue;
                }
                outcome.reclaimed_bytes = outcome.reclaimed_bytes.saturating_add(size);
                outcome.removed_entries = outcome.removed_entries.saturating_add(1);
                progress(0);
            } else if child_metadata.is_dir() {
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
        let _ = std::process::Command::new("chflags")
            .arg("-R")
            .arg("nouchg")
            .arg(path)
            .output();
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

pub fn clean_target(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
) -> CleanResult {
    clean_target_with_progress(
        target,
        estimated_bytes,
        estimated_entries,
        mode,
        &mut |_| {},
        &Arc::new(AtomicBool::new(false)),
    )
}

pub fn clean_target_with_progress(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> CleanResult {
    clean_target_detailed(
        target,
        estimated_bytes,
        estimated_entries,
        mode,
        progress,
        cancel,
        &mut FailureDetails::default(),
    )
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

/// Preview only: open Unix files may unlink successfully but retain blocks
/// until their last descriptor closes. Do not present them as a failure.
pub fn removal_warnings(target: &CleanTarget) -> FailureDetails {
    let mut details = FailureDetails::default();
    if target.is_command() {
        return details;
    }
    let path = target.resolved_path();
    #[cfg(unix)]
    let open_files: std::collections::HashSet<PathBuf> = {
        use std::os::unix::ffi::OsStrExt;
        let mut command = std::process::Command::new("lsof");
        command.args(["-nP", "-Fn0"]);
        if path.is_dir() {
            command.arg("+D");
        }
        command.arg(&path);
        command
            .output()
            .ok()
            .into_iter()
            .flat_map(|out| {
                out.stdout
                    .split(|b| *b == 0)
                    .filter_map(|field| {
                        let name = field.strip_prefix(b"n")?;
                        Some(PathBuf::from(std::ffi::OsStr::from_bytes(name)))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    #[cfg(not(unix))]
    let open_files = std::collections::HashSet::<PathBuf>::new();
    for entry in jwalk::WalkDir::new(&path)
        .skip_hidden(false)
        .follow_links(false)
        .parallelism(jwalk::Parallelism::Serial)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                if let Some(p) = e.path() {
                    details.record(p, 0);
                }
                continue;
            }
        };
        if entry
            .read_children
            .as_ref()
            .and_then(|c| c.error())
            .is_some()
        {
            details.record(&entry.path(), 0);
        } else if entry.file_type().is_file()
            && let Some(parent) = entry.path().parent()
            && (open_files.contains(&entry.path())
                || parent.metadata().is_ok_and(|m| m.permissions().readonly()))
        {
            details.record(&entry.path(), entry.metadata().map_or(0, |m| m.len()));
        }
    }
    details
}

pub fn clean_target_detailed(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    failures: &mut FailureDetails,
) -> CleanResult {
    if target.requires_sudo && mode == CleanMode::Execute {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some(format!("requires_admin: {}", target.command.join(" "))),
        };
    }
    if target.is_command() {
        if is_builtin_docker_builder_prune(target) {
            return clean_docker_builder_prune(
                target,
                estimated_bytes,
                estimated_entries,
                mode,
                progress,
                cancel,
                std::ffi::OsStr::new("docker"),
            );
        }
        return clean_command_target(
            target,
            estimated_bytes,
            estimated_entries,
            mode,
            progress,
            cancel,
        );
    }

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

fn run_cancellable_command(
    mut command: std::process::Command,
    cancel: &Arc<AtomicBool>,
    progress: &mut dyn FnMut(u64),
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start command: {error}"))?;
    let stdout = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr = child.stderr.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let started = Instant::now();
    let status = loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("command was cancelled".into());
        }
        if started.elapsed() >= command_timeout() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("command timed out".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                progress(started.elapsed().as_secs());
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("error waiting for command: {error}"));
            }
        }
    };
    let stdout = stdout
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn is_builtin_docker_builder_prune(target: &CleanTarget) -> bool {
    target.origin == crate::domain::TargetOrigin::Builtin
        && target.name == "Docker Builder Prune"
        && target.command
            == [
                "sh",
                "-c",
                "docker buildx ls --format '{{.Name}}' | while IFS= read -r builder; do [ -z \"$builder\" ] || [ \"$builder\" = default ] || docker buildx prune -a -f --builder \"$builder\" || exit; done",
            ]
}

fn clean_docker_builder_prune(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    docker_executable: &std::ffi::OsStr,
) -> CleanResult {
    if mode == CleanMode::DryRun {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: estimated_bytes,
            removed_entries: estimated_entries,
            errors: 0,
            error_detail: None,
        };
    }
    let started = Instant::now();
    let builders = match std::process::Command::new(docker_executable)
        .args(["buildx", "ls", "--format", "{{.Name}}"])
        .output()
    {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        Ok(output) => {
            return command_failure(target, "docker buildx ls", output.status, &output.stderr);
        }
        Err(error) => {
            return command_error(target, format!("failed to run docker buildx ls: {error}"));
        }
    };

    let mut reclaimed_bytes = 0_u64;
    let mut cleaned_builders = 0_u64;
    for builder in builders
        .lines()
        .map(str::trim)
        .filter(|builder| !builder.is_empty() && *builder != "default")
    {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes,
                removed_entries: cleaned_builders,
                errors: 1,
                error_detail: Some("Docker builder cleanup was cancelled".into()),
            };
        }
        let mut child = match std::process::Command::new(docker_executable)
            .args(["buildx", "prune", "-a", "-f", "--builder"])
            .arg(builder)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                return command_error_with_partial(
                    target,
                    format!("failed to run docker buildx prune: {error}"),
                    reclaimed_bytes,
                    cleaned_builders,
                );
            }
        };
        let stdout_reader = child.stdout.take().map(|mut stream| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut output = String::new();
                let _ = stream.read_to_string(&mut output);
                output
            })
        });
        let stderr_reader = child.stderr.take().map(|mut stream| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut output = String::new();
                let _ = stream.read_to_string(&mut output);
                output
            })
        });
        let status = loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes,
                    removed_entries: cleaned_builders,
                    errors: 1,
                    error_detail: Some("Docker builder cleanup was cancelled".into()),
                };
            }
            if started.elapsed() >= command_timeout() {
                let _ = child.kill();
                let _ = child.wait();
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes,
                    removed_entries: cleaned_builders,
                    errors: 1,
                    error_detail: Some("Docker builder cleanup timed out".into()),
                };
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    progress(started.elapsed().as_secs());
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return command_error_with_partial(
                        target,
                        format!("error waiting for docker buildx prune: {error}"),
                        reclaimed_bytes,
                        cleaned_builders,
                    );
                }
            }
        };
        if !status.success() {
            let stderr = stderr_reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default();
            return command_failure_with_partial(
                target,
                "docker buildx prune",
                status,
                stderr.as_bytes(),
                reclaimed_bytes,
                cleaned_builders,
            );
        }
        let stdout = stdout_reader
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let _ = stderr_reader.and_then(|reader| reader.join().ok());
        let Some(builder_reclaimed_bytes) = exec::parse_total_reclaimed_space(&stdout) else {
            return command_error_with_partial(
                target,
                "docker buildx prune completed for a builder, but its reclaimed-space summary could not be read".into(),
                reclaimed_bytes,
                cleaned_builders.saturating_add(1),
            );
        };
        reclaimed_bytes = reclaimed_bytes.saturating_add(builder_reclaimed_bytes);
        cleaned_builders = cleaned_builders.saturating_add(1);
    }

    CleanResult {
        target: target.clone(),
        reclaimed_bytes,
        removed_entries: cleaned_builders,
        errors: 0,
        error_detail: None,
    }
}

fn command_error(target: &CleanTarget, error_detail: String) -> CleanResult {
    CleanResult {
        target: target.clone(),
        reclaimed_bytes: 0,
        removed_entries: 0,
        errors: 1,
        error_detail: Some(error_detail),
    }
}

fn command_error_with_partial(
    target: &CleanTarget,
    error_detail: String,
    reclaimed_bytes: u64,
    removed_entries: u64,
) -> CleanResult {
    CleanResult {
        target: target.clone(),
        reclaimed_bytes,
        removed_entries,
        errors: 1,
        error_detail: Some(error_detail),
    }
}

fn command_failure(
    target: &CleanTarget,
    command: &str,
    status: std::process::ExitStatus,
    stderr: &[u8],
) -> CleanResult {
    let details = String::from_utf8_lossy(stderr).trim().to_string();
    command_error(
        target,
        if details.is_empty() {
            format!("{command} failed ({status})")
        } else {
            format!("{command} failed: {details}")
        },
    )
}

fn command_failure_with_partial(
    target: &CleanTarget,
    command: &str,
    status: std::process::ExitStatus,
    stderr: &[u8],
    reclaimed_bytes: u64,
    removed_entries: u64,
) -> CleanResult {
    let mut result = command_failure(target, command, status, stderr);
    result.reclaimed_bytes = reclaimed_bytes;
    result.removed_entries = removed_entries;
    result
}

fn clean_command_target(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> CleanResult {
    if mode == CleanMode::DryRun {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: estimated_bytes,
            removed_entries: estimated_entries,
            errors: 0,
            error_detail: None,
        };
    }

    let cmd = target.command;
    if cmd.is_empty() {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some("command target has no command configured".into()),
        };
    }

    let captures_docker_volume_prune_output = target.name == DOCKER_VOLUME_PRUNE_TARGET;
    let mut child = match std::process::Command::new(cmd[0])
        .args(&cmd[1..])
        .stdin(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::null()
        })
        .stdout(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else if captures_docker_volume_prune_output {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stderr(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::piped()
        })
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some(format!("failed to run {}: {e}", cmd[0])),
            };
        }
    };
    let stdout = child.stdout.take().map(|stdout| {
        std::thread::spawn(move || {
            crate::infrastructure::exec::parse_docker_volume_prune_output(std::io::BufReader::new(
                stdout,
            ))
        })
    });
    let stderr = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut output = String::new();
            let _ = stderr.read_to_string(&mut output);
            output
        })
    });

    let started = Instant::now();
    let status = loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some("command was cancelled".into()),
            };
        }
        if started.elapsed() >= command_timeout() {
            let timeout_seconds = command_timeout().as_secs();
            let _ = child.kill();
            let _ = child.wait();
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some(format!(
                    "command timed out after {timeout_seconds}s: {}",
                    cmd[0]
                )),
            };
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                progress(started.elapsed().as_secs());
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            Err(e) => {
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes: 0,
                    removed_entries: 0,
                    errors: 1,
                    error_detail: Some(format!("error waiting for {}: {e}", cmd[0])),
                };
            }
        }
    };

    if status.success() {
        let docker_prune_result = captures_docker_volume_prune_output
            .then(|| stdout.and_then(|handle| handle.join().ok()).flatten());
        let (reclaimed_bytes, removed_entries, errors, error_detail) = match docker_prune_result {
            Some(Some((reclaimed_bytes, removed_entries))) => {
                (reclaimed_bytes, removed_entries, 0, None)
            }
            Some(None) => (
                0,
                0,
                1,
                Some(String::from(
                    "docker volume prune completed, but its reclaimed-space summary could not be read",
                )),
            ),
            None => (estimated_bytes, estimated_entries, 0, None),
        };
        CleanResult {
            target: target.clone(),
            reclaimed_bytes,
            removed_entries,
            errors,
            error_detail,
        }
    } else {
        let details = stderr
            .and_then(|handle| handle.join().ok())
            .map(|output| output.trim_end().to_string())
            .filter(|output| !output.trim().is_empty())
            .unwrap_or_default();
        let error_detail = if details.is_empty() {
            format!("command failed: {} ({status})", cmd[0])
        } else {
            format!("command failed: {details}")
        };
        CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some(error_detail),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::fs;
    use std::path::PathBuf;

    use crate::domain::{CleanTarget, TargetOrigin};

    #[cfg(windows)]
    use super::clean_target;
    #[cfg(unix)]
    use super::{
        CleanupTargetIdentity, canonicalize_cleanup_target, clean_docker_builder_prune,
        clean_target, clean_target_with_progress, cleanup_target_identities_agree,
        cleanup_target_identity_matches,
    };
    use super::{FAILED_PATHS_LIMIT, RemovalOutcome};
    use crate::application::cleaner::CleanMode;

    #[test]
    fn failure_sample_is_capped_without_losing_totals() {
        let count = FAILED_PATHS_LIMIT + 1;
        let paths: Vec<_> = (0..count)
            .map(|index| PathBuf::from(format!("failure-{index}")))
            .collect();
        let mut outcome = RemovalOutcome::complete(0, 0);
        for (index, path) in paths.iter().enumerate() {
            outcome.record_failure(path, (index + 1) as u64);
        }

        let failures = &outcome.failures;
        let expected_bytes: u64 = (1..=count as u64).sum();
        assert_eq!(failures.failed_paths().len(), FAILED_PATHS_LIMIT);
        assert_eq!(failures.failed_paths(), &paths[..FAILED_PATHS_LIMIT]);
        assert_eq!(failures.failed_bytes, expected_bytes);
        assert_eq!(outcome.errors(), count as u64);
        let json = serde_json::to_value(failures).unwrap();
        assert_eq!(json["failed_paths_total"], count);
        assert_eq!(json["failed_paths_truncated"], true);
        assert_eq!(json["failed_bytes"], expected_bytes);
    }

    #[test]
    fn failure_sample_includes_every_path_below_limit() {
        let paths = ["first", "second", "third"].map(PathBuf::from);
        let mut outcome = RemovalOutcome::complete(0, 0);
        for path in &paths {
            outcome.record_failure(path, 3);
        }

        assert_eq!(outcome.failures.failed_paths(), &paths);
        assert_eq!(outcome.errors(), 3);
        let json = serde_json::to_value(&outcome.failures).unwrap();
        assert_eq!(json["failed_paths_total"], 3);
        assert_eq!(json["failed_paths_truncated"], false);
        assert_eq!(json["failed_bytes"], 9);
    }

    #[cfg(unix)]
    fn command_with_stderr_failure() -> &'static [&'static str] {
        &["sh", "-c", "printf 'docker daemon failed' >&2; exit 7"]
    }

    #[cfg(windows)]
    fn command_with_stderr_failure() -> &'static [&'static str] {
        &["cmd", "/C", "echo docker daemon failed 1>&2 & exit /B 7"]
    }

    #[cfg(unix)]
    fn command_without_stderr_failure() -> &'static [&'static str] {
        &["sh", "-c", "exit 7"]
    }

    #[cfg(windows)]
    fn command_without_stderr_failure() -> &'static [&'static str] {
        &["cmd", "/C", "exit 7"]
    }

    #[cfg(unix)]
    fn successful_interactive_command() -> &'static [&'static str] {
        &["sh", "-c", "exit 0"]
    }

    #[cfg(windows)]
    fn successful_interactive_command() -> &'static [&'static str] {
        &["cmd", "/C", "exit 0"]
    }

    #[cfg(unix)]
    fn docker_volume_prune_command() -> &'static [&'static str] {
        &[
            "sh",
            "-c",
            "printf 'Deleted Volumes:\\nvolume-one\\nvolume-two\\nTotal reclaimed space: 12.5GB\\n'",
        ]
    }

    #[cfg(windows)]
    fn docker_volume_prune_command() -> &'static [&'static str] {
        &[
            "cmd",
            "/C",
            "echo Deleted Volumes: & echo volume-one & echo volume-two & echo Total reclaimed space: 12.5GB",
        ]
    }

    #[cfg(unix)]
    fn docker_volume_prune_noop_command() -> &'static [&'static str] {
        &["sh", "-c", "printf 'Total reclaimed space: 0B\\n'"]
    }

    #[cfg(windows)]
    fn docker_volume_prune_noop_command() -> &'static [&'static str] {
        &["cmd", "/C", "echo Total reclaimed space: 0B"]
    }

    #[cfg(unix)]
    fn docker_volume_prune_unparseable_command() -> &'static [&'static str] {
        &["sh", "-c", "printf 'prune finished without a summary\\n'"]
    }

    #[cfg(windows)]
    fn docker_volume_prune_unparseable_command() -> &'static [&'static str] {
        &["cmd", "/C", "echo prune finished without a summary"]
    }

    #[cfg(unix)]
    fn expected_silent_failure_detail() -> &'static str {
        "command failed: sh (exit status: 7)"
    }

    #[cfg(windows)]
    fn expected_silent_failure_detail() -> &'static str {
        "command failed: cmd (exit code: 7)"
    }

    #[test]
    fn nonexistent_target_returns_zero_errors() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let missing = temp.path().join("does-not-exist");

        let target = CleanTarget {
            name: Cow::Borrowed("Missing Cache"),
            path: Cow::Owned(missing.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 0, 0, CleanMode::Execute);
        assert_eq!(result.errors, 0, "missing path must not count as error");
        assert_eq!(result.reclaimed_bytes, 0);
        assert_eq!(result.removed_entries, 0);
    }

    #[test]
    fn cleans_directory_contents() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).expect("create nested");
        fs::write(root.join("a.txt"), b"abc").expect("write file 1");
        fs::write(nested.join("b.txt"), b"defgh").expect("write file 2");

        let target = CleanTarget {
            name: Cow::Borrowed("Temp Cache"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 8, 2, CleanMode::Execute);
        assert_eq!(result.errors, 0);
        assert!(result.removed_entries >= 1);
        assert_eq!(result.reclaimed_bytes, 8);

        let remaining = fs::read_dir(&root).expect("read root").count();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn dry_run_does_not_remove_contents() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir_all(&root).expect("create root");
        fs::write(root.join("a.txt"), b"abc").expect("write file");

        let target = CleanTarget {
            name: Cow::Borrowed("Temp Cache"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 3, 1, CleanMode::DryRun);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 3);
        assert_eq!(result.removed_entries, 1);

        let remaining = fs::read_dir(&root).expect("read root").count();
        assert_eq!(remaining, 1);
    }

    #[cfg(unix)]
    #[test]
    fn retries_owned_read_only_directory() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir_all(&root).expect("create root");
        fs::write(root.join("a.txt"), b"abc").expect("write file");

        let mut perms = fs::metadata(&root).expect("metadata").permissions();
        perms.set_mode(0o555);
        fs::set_permissions(&root, perms).expect("set readonly perms");

        let target = CleanTarget {
            name: Cow::Borrowed("Readonly Cache"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 3, 1, CleanMode::Execute);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 3);

        let mut perms = fs::metadata(&root).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&root, perms).expect("restore perms");
    }

    #[test]
    fn removes_broken_symlink() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir_all(&root).expect("create root");

        #[cfg(unix)]
        {
            let dangling = root.join("gone.lnk");
            std::os::unix::fs::symlink("/nonexistent-target", &dangling)
                .expect("create dangling symlink");

            let target = CleanTarget {
                name: Cow::Borrowed("Broken Link"),
                path: Cow::Owned(root.to_string_lossy().into_owned()),
                description: Cow::Borrowed("test"),
                command: &[],
                requires_sudo: false,
                dangerous: false,
                delete_entire: false,
                origin: TargetOrigin::Builtin,
            };

            let result = clean_target(&target, 1, 1, CleanMode::Execute);
            assert_eq!(
                result.errors, 0,
                "broken symlink should be removed without errors"
            );
            assert_eq!(result.removed_entries, 1);
            assert!(!dangling.exists(), "symlink should be removed");
        }
    }

    #[test]
    fn delete_entire_removes_directory() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("junk");
        fs::create_dir_all(root.join("deep").join("nested")).expect("create nested");
        fs::write(root.join("file.txt"), b"data").expect("write file");

        let target = CleanTarget {
            name: Cow::Borrowed("Junk"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: true,
            origin: TargetOrigin::Builtin,
        };

        // Deliberately stale scan counts must not be echoed as actual removals.
        let result = clean_target(&target, 4, 99, CleanMode::Execute);
        assert_eq!(result.errors, 0, "delete_entire should succeed");
        assert_eq!(result.reclaimed_bytes, 4, "should report estimated bytes");
        assert_eq!(result.removed_entries, 1);
        assert!(!root.exists(), "entire dir should be removed");
    }

    #[test]
    fn delete_entire_dry_run_reports_estimate() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("junk");
        fs::create_dir_all(&root).expect("create root");

        let target = CleanTarget {
            name: Cow::Borrowed("Junk"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: true,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 100, 5, CleanMode::DryRun);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 100);
        assert_eq!(result.removed_entries, 5);
        assert!(root.exists(), "should not delete in dry run");
    }

    // --- command target tests ---

    #[cfg(unix)]
    #[test]
    fn builder_prune_uses_argument_vector_and_skips_default_builder() {
        use std::sync::{Arc, atomic::AtomicBool};

        let directory = tempfile::tempdir().unwrap();
        let docker = directory.path().join("docker");
        let arguments_log = directory.path().join("arguments.log");
        let injection_marker = directory.path().join("injection-marker");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = buildx ] && [ \"$2\" = ls ]; then printf '%s\\n' default 'builder; touch {marker}'; exit 0; fi\nif [ \"$1\" = buildx ] && [ \"$2\" = prune ]; then printf '<%s>\\n' \"$@\" >> '{log}'; echo 'Total reclaimed space: 1GB'; exit 0; fi\nexit 9\n",
            marker = injection_marker.display(),
            log = arguments_log.display(),
        );
        fs::write(&docker, script).unwrap();
        let mut permissions = fs::metadata(&docker).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        fs::set_permissions(&docker, permissions).unwrap();

        let target =
            crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
                .pop()
                .expect("Docker builder target");
        let result = clean_docker_builder_prune(
            &target,
            0,
            0,
            CleanMode::Execute,
            &mut |_| {},
            &Arc::new(AtomicBool::new(false)),
            docker.as_os_str(),
        );

        assert_eq!(result.errors, 0, "{:?}", result.error_detail);
        assert_eq!(result.reclaimed_bytes, 1_000_000_000);
        assert_eq!(result.removed_entries, 1);
        assert!(
            !injection_marker.exists(),
            "builder name must never run as shell code"
        );
        let arguments = fs::read_to_string(arguments_log).unwrap();
        assert!(arguments.contains("<--builder>\n"));
        assert!(arguments.contains(&format!(
            "<builder; touch {}>\n",
            injection_marker.display()
        )));
        assert!(!arguments.contains("<default>"));
    }

    #[cfg(unix)]
    #[test]
    fn builder_prune_failure_preserves_completed_builder_totals() {
        use std::sync::{Arc, atomic::AtomicBool};

        let directory = tempfile::tempdir().unwrap();
        let docker = directory.path().join("docker");
        let script = "#!/bin/sh\nif [ \"$1\" = buildx ] && [ \"$2\" = ls ]; then printf '%s\\n' default first second; exit 0; fi\nif [ \"$1\" = buildx ] && [ \"$2\" = prune ]; then if [ \"$6\" = first ]; then echo 'Total reclaimed space: 1GB'; exit 0; fi; echo 'second builder failed' >&2; exit 7; fi\nexit 9\n";
        fs::write(&docker, script).unwrap();
        let mut permissions = fs::metadata(&docker).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        fs::set_permissions(&docker, permissions).unwrap();
        let target =
            crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
                .pop()
                .expect("Docker builder target");

        let result = clean_docker_builder_prune(
            &target,
            0,
            0,
            CleanMode::Execute,
            &mut |_| {},
            &Arc::new(AtomicBool::new(false)),
            docker.as_os_str(),
        );

        assert_eq!(result.errors, 1);
        assert_eq!(result.reclaimed_bytes, 1_000_000_000);
        assert_eq!(result.removed_entries, 1);
        assert!(
            result
                .error_detail
                .unwrap()
                .contains("second builder failed")
        );
    }

    #[cfg(unix)]
    #[test]
    fn builder_prune_unreadable_reclaim_summary_is_not_reported_as_zero_success() {
        use std::sync::{Arc, atomic::AtomicBool};

        let directory = tempfile::tempdir().unwrap();
        let docker = directory.path().join("docker");
        let script = "#!/bin/sh\nif [ \"$1\" = buildx ] && [ \"$2\" = ls ]; then printf '%s\\n' first second; exit 0; fi\nif [ \"$1\" = buildx ] && [ \"$2\" = prune ]; then if [ \"$6\" = first ]; then echo 'Total reclaimed space: 1GB'; else echo 'unexpected successful output'; fi; exit 0; fi\nexit 9\n";
        fs::write(&docker, script).unwrap();
        let mut permissions = fs::metadata(&docker).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        fs::set_permissions(&docker, permissions).unwrap();
        let target =
            crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
                .pop()
                .expect("Docker builder target");

        let result = clean_docker_builder_prune(
            &target,
            0,
            0,
            CleanMode::Execute,
            &mut |_| {},
            &Arc::new(AtomicBool::new(false)),
            docker.as_os_str(),
        );

        assert_eq!(result.errors, 1);
        assert_eq!(result.reclaimed_bytes, 1_000_000_000);
        assert_eq!(result.removed_entries, 2);
        assert!(
            result
                .error_detail
                .unwrap()
                .contains("summary could not be read")
        );
    }

    #[test]
    fn clean_command_target_dry_run_returns_estimates() {
        let target = CleanTarget {
            name: Cow::Borrowed("Time Machine Local Snapshots"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: &["tmutil", "deletelocalsnapshots", "/"],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 42_000_000_000, 5, CleanMode::DryRun);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 42_000_000_000);
        assert_eq!(result.removed_entries, 5);
    }

    #[test]
    fn clean_command_target_successful_command_returns_estimates() {
        // echo always succeeds on any platform
        let target = CleanTarget {
            name: Cow::Borrowed("Echo Test"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: &["echo", "ok"],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 1000, 1, CleanMode::Execute);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 1000);
        assert_eq!(result.removed_entries, 1);
    }

    #[test]
    fn failed_command_returns_stderr_for_the_ui() {
        let target = CleanTarget {
            name: Cow::Borrowed("Failing Command"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: command_with_stderr_failure(),
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 0, 0, CleanMode::Execute);

        assert_eq!(result.errors, 1);
        assert_eq!(
            result.error_detail.as_deref(),
            Some("command failed: docker daemon failed")
        );
    }

    #[test]
    fn failed_command_without_stderr_includes_exit_status() {
        let target = CleanTarget {
            name: Cow::Borrowed("Silent Failure"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: command_without_stderr_failure(),
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 0, 0, CleanMode::Execute);

        assert_eq!(
            result.error_detail.as_deref(),
            Some(expected_silent_failure_detail())
        );
    }

    #[test]
    fn privileged_command_is_report_only() {
        let target = CleanTarget {
            name: Cow::Borrowed("Interactive Command"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: successful_interactive_command(),
            requires_sudo: true,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 0, 0, CleanMode::Execute);

        assert_eq!(result.errors, 1);
        assert!(result.error_detail.unwrap().starts_with("requires_admin:"));
    }

    #[test]
    fn docker_volume_prune_reports_actual_reclaimed_bytes_and_volume_count() {
        let target = CleanTarget {
            name: Cow::Borrowed("Docker Volumes Prune"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: docker_volume_prune_command(),
            requires_sudo: false,
            dangerous: true,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 16_680_000_000, 1, CleanMode::Execute);

        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 12_500_000_000);
        assert_eq!(result.removed_entries, 2);
    }

    #[test]
    fn docker_volume_prune_success_with_zero_reclaimed_does_not_report_estimate() {
        let target = CleanTarget {
            name: Cow::Borrowed("Docker Volumes Prune"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: docker_volume_prune_noop_command(),
            requires_sudo: false,
            dangerous: true,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 16_680_000_000, 1, CleanMode::Execute);

        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 0);
        assert_eq!(result.removed_entries, 0);
    }

    #[test]
    fn docker_volume_prune_unparseable_output_is_reported_as_measurement_error() {
        let target = CleanTarget {
            name: Cow::Borrowed("Docker Volumes Prune"),
            path: Cow::Borrowed(""),
            description: Cow::Borrowed("test"),
            command: docker_volume_prune_unparseable_command(),
            requires_sudo: false,
            dangerous: true,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 16_680_000_000, 1, CleanMode::Execute);

        assert_eq!(result.reclaimed_bytes, 0);
        assert_eq!(result.removed_entries, 0);
        assert_eq!(result.errors, 1);
        assert_eq!(
            result.error_detail.as_deref(),
            Some(
                "docker volume prune completed, but its reclaimed-space summary could not be read"
            )
        );
    }

    #[test]
    fn clean_command_target_file_target_is_untouched() {
        // A file target (empty command) should not be treated as command target
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir_all(&root).expect("create root");
        fs::write(root.join("f.txt"), b"data").expect("write file");

        let target = CleanTarget {
            name: Cow::Borrowed("Normal File Target"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Builtin,
        };

        let result = clean_target(&target, 4, 1, CleanMode::Execute);
        assert_eq!(result.errors, 0);
        assert_eq!(result.reclaimed_bytes, 4);
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_directory_target_removes_contents_but_keeps_target_directory() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("nested/data.bin"), b"data").unwrap();
        let target = CleanTarget {
            name: Cow::Borrowed("Cache contents"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Custom,
        };

        let result = clean_target(&target, 4, 1, CleanMode::Execute);

        assert_eq!(result.errors, 0, "{:?}", result.error_detail);
        assert!(root.is_dir(), "the target root must be preserved");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(result.reclaimed_bytes, 4);
        assert_eq!(result.removed_entries, 1);
    }

    #[cfg(unix)]
    #[test]
    fn directory_cleanup_does_not_follow_nested_symlink() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        let outside = temp.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"safe").unwrap();
        symlink(&outside, root.join("external-link")).unwrap();
        let target = CleanTarget {
            name: Cow::Borrowed("Cache contents"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Custom,
        };

        let result = clean_target(&target, 0, 1, CleanMode::Execute);

        assert_eq!(result.errors, 0, "{:?}", result.error_detail);
        assert!(root.is_dir());
        assert!(!root.join("external-link").exists());
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"safe");
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_directory_cleanup_reports_partial_failure_and_preserves_root() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().expect("create tempdir");
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        for index in 0..8 {
            fs::write(root.join(format!("{index}.bin")), b"data").unwrap();
        }
        let target = CleanTarget {
            name: Cow::Borrowed("Cache contents"),
            path: Cow::Owned(root.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Custom,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_from_progress = Arc::clone(&cancel);

        let result = clean_target_with_progress(
            &target,
            32,
            8,
            CleanMode::Execute,
            &mut |_| cancel_from_progress.store(true, std::sync::atomic::Ordering::Relaxed),
            &cancel,
        );

        assert_eq!(result.errors, 1);
        assert_eq!(result.reclaimed_bytes, 4);
        assert_eq!(result.removed_entries, 1);
        assert!(root.is_dir());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 7);
    }

    #[cfg(unix)]
    #[test]
    fn pre_cancelled_single_file_cleanup_does_not_remove_file() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().expect("create tempdir");
        let file = temp.path().join("keep.bin");
        fs::write(&file, b"keep").unwrap();
        let target = CleanTarget {
            name: Cow::Borrowed("Single file"),
            path: Cow::Owned(file.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Custom,
        };
        let cancel = Arc::new(AtomicBool::new(true));

        let result =
            clean_target_with_progress(&target, 4, 1, CleanMode::Execute, &mut |_| {}, &cancel);

        assert_eq!(result.errors, 1);
        assert!(file.exists());
        assert_eq!(fs::read(file).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_target_cleanup_removes_link_without_touching_destination() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("create tempdir");
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("precious.txt"), b"keep me").unwrap();
        let link = temp.path().join("custom-target");
        symlink(&outside, &link).unwrap();
        let target = CleanTarget {
            name: Cow::Borrowed("Symlink target"),
            path: Cow::Owned(link.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: false,
            delete_entire: false,
            origin: TargetOrigin::Custom,
        };

        let result = clean_target(&target, 0, 1, CleanMode::Execute);

        assert_eq!(result.errors, 0, "{:?}", result.error_detail);
        assert!(!link.exists());
        assert_eq!(fs::read(outside.join("precious.txt")).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_refuses_target_replaced_after_resolution() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let selected = temp.path().join("selected");
        let replacement = temp.path().join("replacement");
        fs::create_dir(&selected).unwrap();
        fs::write(selected.join("keep.txt"), b"preserve selected directory").unwrap();
        fs::create_dir(&replacement).unwrap();
        fs::write(
            replacement.join("keep.txt"),
            b"preserve replacement directory",
        )
        .unwrap();
        let resolved = canonicalize_cleanup_target(&selected).unwrap();
        fs::remove_dir_all(&selected).unwrap();
        symlink(&replacement, &selected).unwrap();

        assert!(!cleanup_target_identity_matches(
            &resolved.0,
            resolved.1,
            resolved.2
        ));
        assert_eq!(
            fs::read(replacement.join("keep.txt")).unwrap(),
            b"preserve replacement directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_resolution_requires_identity_to_match_before_and_after_resolution() {
        let identity = CleanupTargetIdentity {
            device: 1,
            inode: 10,
            is_dir: true,
            is_file: false,
            is_symlink: false,
        };
        let replaced = CleanupTargetIdentity {
            inode: 11,
            ..identity
        };

        assert!(cleanup_target_identities_agree(
            identity, identity, identity
        ));
        assert!(!cleanup_target_identities_agree(
            identity, replaced, replaced
        ));
        assert!(!cleanup_target_identities_agree(
            identity, identity, replaced
        ));
    }

    #[cfg(unix)]
    #[test]
    fn delete_entire_symlink_target_is_refused() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("create tempdir");
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("precious.txt"), b"keep me").unwrap();
        let link = temp.path().join("custom-target");
        symlink(&outside, &link).unwrap();
        let target = CleanTarget {
            name: Cow::Borrowed("Symlink target"),
            path: Cow::Owned(link.to_string_lossy().into_owned()),
            description: Cow::Borrowed("test"),
            command: &[],
            requires_sudo: false,
            dangerous: true,
            delete_entire: true,
            origin: TargetOrigin::Custom,
        };

        let result = clean_target(&target, 0, 1, CleanMode::Execute);

        assert_eq!(result.errors, 1);
        assert!(fs::symlink_metadata(&link).is_ok());
        assert_eq!(fs::read(outside.join("precious.txt")).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_inside_a_target_count_their_length_once() {
        use std::sync::{Arc, atomic::AtomicBool};
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        fs::create_dir_all(target.join("a")).unwrap();
        fs::write(target.join("a/file"), vec![7u8; 4096]).unwrap();
        fs::hard_link(target.join("a/file"), target.join("link")).unwrap();
        fs::write(target.join("other"), vec![1u8; 100]).unwrap();
        let outcome = super::remove_directory_contents(
            &target,
            true,
            &mut |_| {},
            &Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.complete);
        assert!(!target.exists());
        assert_eq!(outcome.reclaimed_bytes, 4096 + 100);
        assert_eq!(
            outcome.removed_entries, 3,
            "every link is still a removed entry"
        );
    }
}
