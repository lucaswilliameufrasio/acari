use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

use crate::application::cleaner::CleanMode;
use crate::domain::CleanTarget;
use crate::domain::insights::BuildKind;
use crate::infrastructure::explore::{self, ExploreOptions};
use crate::infrastructure::{cleaner as infra_cleaner, history, snapshots};

use super::guide_tools::add_snapshot_hint;

/// Validate that `path` is a regenerable project build directory: a known
/// build folder name next to its project marker, inside the home folder.
pub(super) fn validate_build_dir(path: &Path) -> Result<(PathBuf, BuildKind), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_dir() {
        return Err("not a directory (symlinks are refused)".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let home = dirs::home_dir()
        .and_then(|h| h.canonicalize().ok())
        .ok_or("no home directory")?;
    if !path.starts_with(&home) || path == home {
        return Err("only build folders inside the home directory can be deleted".into());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = path.parent().ok_or("no parent directory")?;
    let kind = BuildKind::detect(&name, |marker| parent.join(marker).is_file()).ok_or_else(|| {
        format!(
            "{} is not a recognised build folder (e.g. target/ next to Cargo.toml, node_modules/ next to package.json)",
            path.display()
        )
    })?;
    Ok((path, kind))
}

pub(super) fn delete_build_dir(args: &Value, cancel: Arc<AtomicBool>) -> Result<Value, String> {
    if let Some(paths) = args.get("paths") {
        if args.get("path").is_some() {
            return Err("pass either `path` or `paths`, not both".into());
        }
        let paths = paths
            .as_array()
            .ok_or("`paths` must be an array of strings")?;
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
        return delete_build_dirs_with(
            paths,
            dry_run,
            &cancel,
            BatchEffects {
                volumes: crate::infrastructure::df::VolumeTracker::system(),
                record: history::record_path_cleanup,
                append: |line: String| history::append_entry(&line),
            },
        );
    }
    delete_build_dir_with(
        args,
        cancel,
        VolumeProbe {
            free: |volume: &Path| {
                crate::infrastructure::df::volume_usage(volume).map(|(_, _, free)| free)
            },
            settle: |volume: &Path| {
                crate::infrastructure::df::settle_volume(
                    volume,
                    crate::infrastructure::df::SETTLE_TIMEOUT,
                )
            },
        },
        history::record_path_cleanup,
    )
}

/// Reads the volume's free space. `settle` runs between the deletion and the
/// second reading so filesystems that release space at their next commit
/// (Btrfs) show it; it returns `None` where it does not apply.
pub(super) struct VolumeProbe<F, S> {
    pub(super) free: F,
    pub(super) settle: S,
}

const BUILD_DIR_PREVIEW_NOTE: &str = "allocated_bytes is the space the filesystem reports for the folder's files, \
hard links counted once. It is not a promise of how much free space the volume will gain: on compressed \
Btrfs it is the uncompressed size (measured: a 300 MB compressible file reported 300 MB and used about \
11 MB), and deduplication, reflinks, snapshots and files held open by running programs make the gain smaller too.";

#[cfg(target_os = "linux")]
fn cow_preview(
    path: &Path,
    allocated_bytes: u64,
    allocation_complete: bool,
    cancel: &AtomicBool,
) -> Option<(Value, Option<u64>)> {
    use crate::infrastructure::{df, extents};

    let dir = extents::open_directory(path).ok()?;
    let filesystem = df::cow_filesystem(&dir)?;
    let totals = if allocation_complete {
        extents::measure_directory(dir, cancel)
    } else {
        None
    };
    let note = if totals.is_some() {
        "FIEMAP reports logical extent lengths; encoded_bytes is not compressed size. \
         Measuring compressed size on Btrfs requires privileged extent accounting. \
         The estimated upper bound assumes shared references survive deletion; \
         it can be too low if all copies of a shared extent are inside the folder. \
         Compression can further reduce the gain."
    } else {
        "FIEMAP did not return a complete map (unsupported, inaccessible, pending writeback, \
         or scan budget exceeded). Measuring compressed size on Btrfs requires privileged extent accounting."
    };
    let bound = totals
        .as_ref()
        .map(|t| allocated_bytes.saturating_sub(t.shared_bytes));
    Some((
        json!({
            "filesystem": filesystem,
            "mapped_bytes": totals.as_ref().map(|t| t.mapped_bytes),
            "shared_bytes": totals.as_ref().map(|t| t.shared_bytes),
            "encoded_bytes": totals.as_ref().map(|t| t.encoded_bytes),
            "note": note,
        }),
        bound,
    ))
}

const BUILD_DIR_EXECUTION_NOTE: &str = "removed_logical_bytes is the sum of the removed files' sizes, \
not the space returned to the volume. volume_free_change_bytes is the change in free space of the volume \
holding the folder, measured before and after: it is net of any concurrent disk activity and null when \
it could not be measured. volume_settled tells whether pending writes were committed before the second \
reading (false: the commit timed out and the change can be understated on filesystems such as Btrfs that \
release space at their next commit; null: not applicable (dry run, another platform, or a filesystem that frees space immediately)). \
`bytes` and `freed` are deprecated aliases of allocated_bytes and removed_logical_bytes.";

/// `probe` measures the volume holding the folder and `record` writes the
/// history entry; tests inject controlled readings and keep the user's
/// history untouched.
pub(super) fn delete_build_dir_with(
    args: &Value,
    cancel: Arc<AtomicBool>,
    probe: VolumeProbe<impl FnMut(&Path) -> Option<u64>, impl FnOnce(&Path) -> Option<bool>>,
    record: impl FnOnce(PathBuf, u64, Option<i128>),
) -> Result<Value, String> {
    let VolumeProbe {
        free: mut volume_free,
        settle,
    } = probe;
    let raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or("pass `path` (a project_builds finding from disk_guide) or `paths`")?;
    let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    let prepared = prepare_build_dir(raw, dry_run, &cancel)?;
    // Measure the folder's own volume while it still exists; if it is a mount
    // point its contents are removed but the mount point itself remains, so
    // only a normal folder falls back to the parent (same volume).
    let volume = prepared.path.clone();
    let parent = prepared
        .path
        .parent()
        .ok_or("no parent directory")?
        .to_owned();
    let free_before = if dry_run { None } else { volume_free(&volume) };
    let (r, failures) = remove_build_dir(&prepared, dry_run);
    let probe = if volume.exists() {
        volume.as_path()
    } else {
        parent.as_path()
    };
    let volume_settled = if dry_run { None } else { settle(probe) };
    let free_after = if dry_run { None } else { volume_free(probe) };
    let volume_free_change_bytes = free_before
        .zip(free_after)
        .map(|(before, after)| i128::from(after) - i128::from(before));
    let removed_logical_bytes = (!dry_run).then_some(r.reclaimed_bytes);
    if !dry_run {
        record(
            prepared.path.clone(),
            r.reclaimed_bytes,
            volume_free_change_bytes,
        );
    }
    let mut value = json!({
        "dry_run": dry_run,
        "path": prepared.path,
        "kind": prepared.kind,
        "unmeasured_paths": prepared.unmeasured_paths,
        "allocated_bytes": prepared.allocated_bytes,
        "removed_logical_bytes": removed_logical_bytes,
        "volume_free_change_bytes": volume_free_change_bytes,
        "volume_settled": volume_settled,
        "bytes": prepared.allocated_bytes,
        "freed": removed_logical_bytes.unwrap_or(0),
        "note": if dry_run { BUILD_DIR_PREVIEW_NOTE } else { BUILD_DIR_EXECUTION_NOTE },
        "errors": r.errors,
        "error_detail": r.error_detail,
        "failed_paths": failures.failed_paths(),
        "failed_bytes": failures.failed_bytes,
        "failed_paths_total": failures.failed_paths_total(),
        "failed_paths_truncated": failures.failed_paths_truncated(),
    });
    if dry_run {
        add_preview_estimates(&mut value, &prepared, &cancel)?;
    }
    Ok(value)
}

/// Dry-run estimates beyond allocated_bytes: copy-on-write extents (Linux
/// Btrfs, ZFS, bcachefs) and snapshots that keep shared data allocated.
fn add_preview_estimates(
    value: &mut Value,
    prepared: &PreparedBuildDir,
    cancel: &AtomicBool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let (cow, bound) = cow_preview(
        &prepared.path,
        prepared.allocated_bytes,
        prepared.scan_complete,
        cancel,
    )
    .unwrap_or((Value::Null, None));
    #[cfg(not(target_os = "linux"))]
    let (cow, bound) = {
        // Extent maps (FIEMAP) are Linux-only.
        let _ = prepared.scan_complete;
        (Value::Null, None::<u64>)
    };
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    value["cow"] = cow;
    value["expected_gain_upper_bound_bytes"] = json!(bound);
    add_snapshot_hint(value, snapshots::status(&prepared.path));
    Ok(())
}

/// A validated build folder, measured and ready to remove.
struct PreparedBuildDir {
    path: PathBuf,
    kind: BuildKind,
    unmeasured_paths: Value,
    /// Allocated blocks, not file lengths.
    allocated_bytes: u64,
    /// Every entry was measured.
    scan_complete: bool,
    target: CleanTarget,
}

fn prepare_build_dir(
    raw: &str,
    dry_run: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<PreparedBuildDir, String> {
    let (path, kind) = validate_build_dir(&crate::domain::expand_tilde(raw))?;
    let data = explore::explore_cancellable(
        std::slice::from_ref(&path),
        ExploreOptions {
            big_file_min: u64::MAX,
            keep_dir_min: 0,
            io_priority: crate::config::target_config::IoPriority::Normal,
        },
        cancel.clone(),
        |_| {},
    );
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    // explore measures allocated blocks, not file lengths.
    let allocated_bytes = data.dirs.get(&path).map_or(0, |s| s.bytes);
    if !dry_run && data.errors != 0 {
        return Err("refusing deletion after an incomplete build directory scan".into());
    }
    let target = CleanTarget {
        name: "Project build".into(),
        path: path
            .to_str()
            .ok_or("invalid build directory path")?
            .to_owned()
            .into(),
        delete_entire: true,
        ..Default::default()
    };
    Ok(PreparedBuildDir {
        path,
        kind,
        unmeasured_paths: json!(data.unmeasured_paths),
        allocated_bytes,
        scan_complete: data.errors == 0,
        target,
    })
}

fn remove_build_dir(
    prepared: &PreparedBuildDir,
    dry_run: bool,
) -> (crate::domain::CleanResult, infra_cleaner::FailureDetails) {
    let mut failures = infra_cleaner::FailureDetails::default();
    let r = infra_cleaner::clean_target_detailed(
        &prepared.target,
        prepared.allocated_bytes,
        0,
        if dry_run {
            CleanMode::DryRun
        } else {
            CleanMode::Execute
        },
        &mut |_| {},
        &Default::default(),
        &mut failures,
    );
    (r, failures)
}

/// Most folders one `paths` call accepts, keeping the response bounded.
pub(super) const BUILD_DIR_BATCH_LIMIT: usize = 50;

const BUILD_DIR_BATCH_NOTE: &str = "Each result's allocated_bytes is the space that folder occupies now \
(not a promise of free space gained) and removed_logical_bytes the sum of its removed files' sizes. \
volume_free_changes measures each volume once before and once after the whole batch: that is the \
space recovered, net of concurrent disk activity (change_bytes null when not measured).";

/// Side effects of a batch, injected by tests.
pub(super) struct BatchEffects<F, S, R, A> {
    pub(super) volumes: crate::infrastructure::df::VolumeTracker<F, S>,
    pub(super) record: R,
    pub(super) append: A,
}

pub(super) fn delete_build_dirs_with<F, S, R, A>(
    raws: &[Value],
    dry_run: bool,
    cancel: &Arc<AtomicBool>,
    effects: BatchEffects<F, S, R, A>,
) -> Result<Value, String>
where
    F: FnMut(&Path) -> Option<u64>,
    S: FnMut(&Path) -> Option<bool>,
    R: FnMut(PathBuf, u64, Option<i128>),
    A: FnOnce(String),
{
    let BatchEffects {
        mut volumes,
        mut record,
        append,
    } = effects;
    if raws.is_empty() {
        return Err("`paths` is empty".into());
    }
    if raws.len() > BUILD_DIR_BATCH_LIMIT {
        return Err(format!(
            "pass at most {BUILD_DIR_BATCH_LIMIT} paths per call"
        ));
    }
    let mut prepared: Vec<PreparedBuildDir> = Vec::new();
    let mut refused = Vec::new();
    for raw in raws {
        let Some(raw) = raw.as_str() else {
            refused.push(json!({ "path": raw, "reason": "not a string" }));
            continue;
        };
        match prepare_build_dir(raw, dry_run, cancel) {
            Ok(dir) => {
                if let Some(other) = prepared
                    .iter()
                    .find(|p| dir.path.starts_with(&p.path) || p.path.starts_with(&dir.path))
                {
                    refused.push(json!({
                        "path": raw,
                        "reason": format!("overlaps {} in the same call", other.path.display()),
                    }));
                } else {
                    prepared.push(dir);
                }
            }
            Err(reason) => refused.push(json!({ "path": raw, "reason": reason })),
        }
    }
    if !dry_run {
        for dir in &prepared {
            volumes.track(&dir.path);
        }
    }
    let mut results = Vec::new();
    let (mut total_allocated, mut total_removed, mut errors) = (0_u64, 0_u64, 0_u64);
    for dir in &prepared {
        let (r, failures) = remove_build_dir(dir, dry_run);
        total_allocated = total_allocated.saturating_add(dir.allocated_bytes);
        errors = errors.saturating_add(r.errors);
        let removed = (!dry_run).then_some(r.reclaimed_bytes);
        if !dry_run {
            total_removed = total_removed.saturating_add(r.reclaimed_bytes);
            // Per-folder volume changes cannot be told apart within a batch.
            record(dir.path.clone(), r.reclaimed_bytes, None);
        }
        let mut result = json!({
            "path": dir.path,
            "kind": dir.kind,
            "unmeasured_paths": dir.unmeasured_paths,
            "allocated_bytes": dir.allocated_bytes,
            "removed_logical_bytes": removed,
            "errors": r.errors,
            "error_detail": r.error_detail,
            "failed_paths": failures.failed_paths(),
            "failed_bytes": failures.failed_bytes,
            "failed_paths_total": failures.failed_paths_total(),
            "failed_paths_truncated": failures.failed_paths_truncated(),
        });
        if dry_run {
            add_preview_estimates(&mut result, dir, cancel)?;
        }
        results.push(result);
    }
    let volume_free_changes = if dry_run {
        Vec::new()
    } else {
        volumes.finish()
    };
    if !dry_run && !prepared.is_empty() {
        append(history::clean_completed_line(
            "mcp",
            prepared.len() as u64,
            total_removed,
            &volume_free_changes,
            errors,
        ));
    }
    Ok(json!({
        "dry_run": dry_run,
        "results": results,
        "refused": refused,
        "total_allocated_bytes": total_allocated,
        "total_removed_logical_bytes": (!dry_run).then_some(total_removed),
        "volume_free_changes": volume_free_changes,
        "errors": errors,
        "note": BUILD_DIR_BATCH_NOTE,
    }))
}
