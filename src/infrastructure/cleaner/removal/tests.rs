#[cfg(unix)]
use std::fs;
use std::path::PathBuf;

use super::RemovalOutcome;
#[cfg(unix)]
use super::{
    CleanupTargetIdentity, canonicalize_cleanup_target, cleanup_target_identities_agree,
    cleanup_target_identity_matches,
};
use crate::infrastructure::cleaner::failures::FAILED_PATHS_LIMIT;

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
#[test]
fn a_failed_link_removal_lets_the_next_link_count_the_size() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    fs::write(&a, b"12345").unwrap();
    fs::hard_link(&a, &b).unwrap();
    let meta = fs::symlink_metadata(&a).unwrap();
    let mut seen = std::collections::HashSet::new();

    assert!(super::first_link(&meta, &seen));
    // The first removal failed, so nothing was remembered.
    assert!(super::first_link(&meta, &seen));
    super::remember_link(&meta, &mut seen);
    assert!(!super::first_link(&meta, &seen));
    assert_eq!(meta.len(), 5);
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
fn mount_point_below_a_preserved_root_marks_cleanup_incomplete() {
    use std::sync::{Arc, atomic::AtomicBool};
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let mount = target.join("mnt");
    fs::create_dir_all(&mount).unwrap();
    fs::write(target.join("remove.txt"), b"orphan").unwrap();
    fs::write(mount.join("keep.txt"), b"preserved").unwrap();

    let outcome = super::remove_directory_contents_with(
        &target,
        false,
        &mut |_| {},
        &Arc::new(AtomicBool::new(false)),
        |path, _| Some(u64::from(path.ends_with("mnt"))),
    );

    assert!(!outcome.complete, "a skipped mount leaves content behind");
    assert_eq!(
        outcome.failures.failed_paths(),
        std::slice::from_ref(&mount)
    );
    assert_eq!(outcome.errors(), 1);
    assert!(!target.join("remove.txt").exists());
    assert_eq!(fs::read(mount.join("keep.txt")).unwrap(), b"preserved");
}

#[cfg(unix)]
#[test]
fn clearing_flags_leaves_a_skipped_mount_point_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let mount = target.join("mnt");
    fs::create_dir_all(mount.join("nested")).unwrap();
    fs::create_dir_all(target.join("sub/deep")).unwrap();
    fs::write(target.join("sub/deep/file"), b"clearable").unwrap();
    fs::write(mount.join("nested/keep.txt"), b"preserved").unwrap();

    let mut cleared = Vec::new();
    super::clear_flags_within(
        &target,
        |path, _| Some(u64::from(path.starts_with(&mount))),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        &mut |path| cleared.push(path.to_path_buf()),
    );

    assert!(
        !cleared.iter().any(|path| path.starts_with(&mount)),
        "the mount point and its content must keep their flags: {cleared:?}"
    );
    for expected in [
        target.clone(),
        target.join("sub"),
        target.join("sub/deep"),
        target.join("sub/deep").join("file"),
    ] {
        assert!(
            cleared.contains(&expected),
            "{expected:?} is on the target filesystem and should have its flags cleared"
        );
    }
}

#[cfg(unix)]
#[test]
fn clearing_flags_never_follows_a_symlink_out_of_the_target() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"outside").unwrap();
    symlink(&outside, target.join("link")).unwrap();

    let mut cleared = Vec::new();
    super::clear_flags_within(
        &target,
        |_, _| Some(0),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        &mut |path| cleared.push(path.to_path_buf()),
    );

    assert_eq!(cleared, vec![target.clone()]);
}

#[cfg(unix)]
#[test]
fn clearing_flags_stops_between_entries_when_cancelled() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(target.join("a")).unwrap();
    fs::create_dir_all(target.join("b")).unwrap();
    fs::write(target.join("a/file"), b"x").unwrap();
    fs::write(target.join("b/file"), b"y").unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let mut cleared = Vec::new();
    super::clear_flags_within(&target, |_, _| None, &cancel, &mut |path| {
        cleared.push(path.to_path_buf());
        // A cancelled cleanup must stop sweeping the target instead of
        // clearing flags over the remaining entries.
        flag.store(true, Ordering::Relaxed);
    });

    assert_eq!(cleared, vec![target.clone()]);
}

#[cfg(unix)]
#[test]
fn clearing_flags_stops_listing_a_directory_when_cancelled() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let temp = tempfile::tempdir().unwrap();
    let wide = temp.path().join("wide");
    fs::create_dir_all(&wide).unwrap();
    for index in 0..8 {
        fs::write(wide.join(format!("{index}")), b"x").unwrap();
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let mut queued = Vec::new();
    let finished = super::read_children_into(&wide, &cancel, |child| {
        queued.push(child);
        // Cancellation arrives while the directory is still being read.
        flag.store(true, Ordering::Relaxed);
    });

    assert!(!finished, "a cancelled read must be reported to the caller");
    assert_eq!(
        queued.len(),
        1,
        "the remaining entries must not be queued: {queued:?}"
    );
}

#[cfg(unix)]
#[test]
fn clearing_flags_without_a_known_device_visits_every_entry() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(target.join("sub")).unwrap();
    fs::write(target.join("sub/file"), b"x").unwrap();

    let mut cleared = Vec::new();
    super::clear_flags_within(
        &target,
        |_, _| None,
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        &mut |path| {
            cleared.push(path.to_path_buf());
        },
    );

    assert_eq!(cleared.len(), 3, "{cleared:?}");
    assert!(cleared.contains(&target.join("sub/file")));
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
