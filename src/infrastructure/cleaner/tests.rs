use std::borrow::Cow;
use std::fs;

use crate::domain::{CleanTarget, TargetOrigin};

use super::clean_target;
#[cfg(unix)]
use super::clean_target_with_progress;
#[cfg(unix)]
use super::commands::clean_docker_builder_prune;
use crate::application::cleaner::CleanMode;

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

    let target = crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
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
    let target = crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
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
    let target = crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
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
        Some("docker volume prune completed, but its reclaimed-space summary could not be read")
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
