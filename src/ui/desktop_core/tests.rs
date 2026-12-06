use super::charts::ChartRect;
use super::charts::{node_bytes, squarified_layout, visible_children};
use super::cleanup::{
    cleanup_target_selectable, cleanup_targets_overlap, desktop_cleanup_supported,
    requires_individual_confirmation, scan_target_is_incomplete, target_matches_scan_result,
};
use super::cleanup_screen::cleanup_metrics_label;
#[cfg(unix)]
use super::cleanup_screen::cleanup_scope_label;
use super::disk::{apply_breadcrumb_navigation, indices_for_path};
use crate::domain::{CleanTarget, TargetOrigin};
use crate::i18n::Language::Portuguese;
use crate::infrastructure::disk_scan::DiskNode;
use std::collections::HashSet;
use std::path::PathBuf;

#[test]
fn node_size_switches_between_apparent_and_allocated() {
    let node = DiskNode {
        name: "x".into(),
        path: PathBuf::from("x"),
        bytes: 3,
        allocated_bytes: 512,
        is_dir: false,
        children: Vec::new(),
    };
    assert_eq!(node_bytes(&node, false), 3);
    assert_eq!(node_bytes(&node, true), 512);
}

#[test]
fn disk_chart_order_toggle_switches_between_size_and_name() {
    let node = DiskNode {
        name: "root".into(),
        path: PathBuf::from("root"),
        bytes: 30,
        allocated_bytes: 30,
        is_dir: true,
        children: vec![
            DiskNode {
                name: "zeta".into(),
                path: PathBuf::from("root/zeta"),
                bytes: 30,
                allocated_bytes: 10,
                is_dir: false,
                children: vec![],
            },
            DiskNode {
                name: "alpha".into(),
                path: PathBuf::from("root/alpha"),
                bytes: 10,
                allocated_bytes: 30,
                is_dir: false,
                children: vec![],
            },
        ],
    };

    let largest = visible_children(&node, "", true, false);
    let alphabetical = visible_children(&node, "", false, false);
    let allocated_largest = visible_children(&node, "", true, true);
    assert_eq!(largest[0].name, "zeta");
    assert_eq!(alphabetical[0].name, "alpha");
    assert_eq!(allocated_largest[0].name, "alpha");
}

#[test]
fn breadcrumb_navigation_truncates_deep_path_safely() {
    let mut current = vec![0, 1, 2];

    apply_breadcrumb_navigation(&mut current, 1);

    assert_eq!(current, vec![0]);
}

#[test]
fn path_navigation_rebuilds_indices_from_tree_root() {
    let leaf = DiskNode {
        name: "leaf".into(),
        path: PathBuf::from("/root/branch/leaf"),
        bytes: 1,
        allocated_bytes: 1,
        is_dir: true,
        children: vec![],
    };
    let branch = DiskNode {
        name: "branch".into(),
        path: PathBuf::from("/root/branch"),
        bytes: 1,
        allocated_bytes: 1,
        is_dir: true,
        children: vec![leaf],
    };
    let root = DiskNode {
        name: "root".into(),
        path: PathBuf::from("/root"),
        bytes: 1,
        allocated_bytes: 1,
        is_dir: true,
        children: vec![branch],
    };

    assert_eq!(
        indices_for_path(&root, PathBuf::from("/root/branch/leaf").as_path()),
        Some(vec![0, 0])
    );
}

#[test]
fn cleanup_metric_labels_distinguish_command_estimates_from_file_counts() {
    let command = CleanTarget {
        name: "Command target".into(),
        command: &["example", "clean"],
        ..CleanTarget::default()
    };
    assert!(cleanup_metrics_label(&command, 1024, 2, false, Portuguese).contains("estimativa"));
    assert!(cleanup_metrics_label(&command, 1024, 2, false, Portuguese).contains("2 itens"));
    assert!(
        cleanup_metrics_label(&command, 0, 0, false, Portuguese)
            .contains("estimativa válida: 0 bytes")
    );
    assert!(cleanup_metrics_label(&command, 0, 0, true, Portuguese).contains("indisponível"));

    let snapshots = CleanTarget {
        name: "Time Machine Local Snapshots".into(),
        command: &["tmutil", "thinlocalsnapshots"],
        ..CleanTarget::default()
    };
    let snapshot_estimate = cleanup_metrics_label(&snapshots, 10_000_000_000, 2, false, Portuguese);
    assert!(snapshot_estimate.contains("indicativa"));
    assert!(snapshot_estimate.contains("máx. solicitado"));
    assert!(snapshot_estimate.contains("2 snapshots"));

    let apt = CleanTarget {
        name: "Apt Autoremove".into(),
        command: &["sudo", "apt", "autoremove", "-y"],
        ..CleanTarget::default()
    };
    let apt_estimate = cleanup_metrics_label(&apt, 20_000_000, 2, false, Portuguese);
    assert!(apt_estimate.contains("estimativa aproximada"));
    assert!(apt_estimate.contains("2 pacotes"));

    let journal = CleanTarget {
        name: "Journalctl Vacuum".into(),
        command: &["sudo", "journalctl", "--vacuum-size=100M"],
        ..CleanTarget::default()
    };
    let journal_estimate = cleanup_metrics_label(&journal, 500_000_000, 1, false, Portuguese);
    assert!(journal_estimate.contains("máxima indicativa"));
    assert!(journal_estimate.contains("arquivados apenas"));

    let simulators = CleanTarget {
        name: "iOS Simulators Reset".into(),
        command: &["xcrun", "simctl", "erase", "all"],
        ..CleanTarget::default()
    };
    let simulator_estimate = cleanup_metrics_label(&simulators, 200_000_000, 20, false, Portuguese);
    assert!(simulator_estimate.contains("dados encontrados"));
    assert!(simulator_estimate.contains("liberação real pode variar"));
    assert!(simulator_estimate.contains("20 arquivos"));

    let temp = tempfile::tempdir().unwrap();
    let files = CleanTarget {
        path: temp.path().join("cache").display().to_string().into(),
        ..CleanTarget::default()
    };
    assert!(cleanup_metrics_label(&files, 1024, 2, false, Portuguese).contains("2 arquivos"));
    assert!(
        cleanup_metrics_label(&files, 1024, 2, true, Portuguese).contains("estimativa parcial")
    );
}

#[test]
fn custom_and_command_targets_require_single_target_confirmation() {
    let ordinary = CleanTarget::file("Cache", "/tmp/cache", "cache", false);
    assert!(!requires_individual_confirmation(&ordinary));

    let custom = CleanTarget {
        origin: TargetOrigin::Custom,
        ..CleanTarget::file("My target", "/home/user/data", "custom", false)
    };
    assert!(requires_individual_confirmation(&custom));

    let command = CleanTarget {
        command: &["tool", "clean"],
        ..CleanTarget::default()
    };
    assert!(requires_individual_confirmation(&command));
}

#[test]
fn scan_results_match_target_name_and_resolved_path() {
    let first = CleanTarget {
        name: "same name".into(),
        path: "/tmp/first".into(),
        ..CleanTarget::default()
    };
    let second = CleanTarget {
        name: "same name".into(),
        path: "/tmp/second".into(),
        ..CleanTarget::default()
    };

    assert!(target_matches_scan_result(
        &first,
        "same name",
        "/tmp/first"
    ));
    assert!(!target_matches_scan_result(
        &first,
        "same name",
        "/tmp/second"
    ));
    assert!(!target_matches_scan_result(
        &second,
        "other name",
        "/tmp/second"
    ));
}

#[test]
fn incomplete_scan_targets_are_identified_by_resolved_path() {
    let target = CleanTarget {
        name: "cache".into(),
        path: "/tmp/acari-incomplete-cache".into(),
        ..CleanTarget::default()
    };
    let incomplete = HashSet::from(["/tmp/acari-incomplete-cache".to_string()]);
    assert!(scan_target_is_incomplete(&target, &incomplete));
    assert!(!scan_target_is_incomplete(&target, &HashSet::new()));
}

#[test]
fn expired_or_incomplete_previews_cannot_be_selected() {
    let target = CleanTarget {
        path: "/tmp/acari-cache".into(),
        ..CleanTarget::default()
    };
    assert!(!cleanup_target_selectable(&target, false, false, false));
    assert!(!cleanup_target_selectable(&target, true, true, false));
    assert!(!cleanup_target_selectable(&target, true, false, true));
    assert!(cleanup_target_selectable(&target, true, false, false));
}

#[test]
fn cleanup_targets_detect_equal_and_nested_paths_but_not_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("acari-cache");
    let nested = root.join("nested");
    let target = |path: std::path::PathBuf| CleanTarget {
        path: path.to_string_lossy().into_owned().into(),
        ..CleanTarget::default()
    };

    assert!(cleanup_targets_overlap(
        &target(root.clone()),
        &target(root.clone())
    ));
    assert!(cleanup_targets_overlap(
        &target(root.clone()),
        &target(nested.clone())
    ));
    assert!(!cleanup_targets_overlap(
        &target(root.clone()),
        &target(root.with_file_name("acari-cache-other"))
    ));
    let dotdot_path = root.join("stale").join("..").join("nested");
    assert!(cleanup_targets_overlap(
        &target(dotdot_path),
        &target(nested)
    ));
    assert!(!cleanup_targets_overlap(
        &CleanTarget {
            command: &["docker", "system", "prune"],
            ..CleanTarget::default()
        },
        &target(root)
    ));
}

#[test]
fn overlapping_file_targets_are_rejected_before_cleanup_worker_starts() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("cache");
    let child = parent.join("nested");
    std::fs::create_dir_all(&child).unwrap();
    let parent_target = CleanTarget {
        name: "Parent cache".into(),
        path: std::borrow::Cow::Owned(parent.to_string_lossy().into_owned()),
        description: "test parent".into(),
        ..CleanTarget::default()
    };
    let child_target = CleanTarget {
        name: "Nested cache".into(),
        path: std::borrow::Cow::Owned(child.to_string_lossy().into_owned()),
        description: "test child".into(),
        ..CleanTarget::default()
    };
    let mut app = super::DesktopCore {
        targets: vec![(parent_target, 10, 1, true), (child_target, 5, 1, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..fixture()
    };
    app.confirmation_snapshot = Some(app.selected_target_snapshot());

    app.begin_clean();

    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("sobrepostos"));
    assert!(parent.is_dir());
    assert!(child.is_dir());
}

#[cfg(unix)]
#[test]
fn cleanup_scope_label_explains_root_deletion_and_symlink_handling() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("cache");
    let destination = temp.path().join("destination");
    let link = temp.path().join("cache-link");
    std::fs::create_dir(&directory).unwrap();
    std::fs::create_dir(&destination).unwrap();
    symlink(&destination, &link).unwrap();

    let whole_directory = CleanTarget {
        path: directory.to_string_lossy().into_owned().into(),
        delete_entire: true,
        ..CleanTarget::default()
    };
    let link_target = CleanTarget {
        path: link.to_string_lossy().into_owned().into(),
        delete_entire: false,
        ..CleanTarget::default()
    };

    assert!(cleanup_scope_label(&whole_directory, Portuguese).contains("pasta raiz"));
    assert!(cleanup_scope_label(&link_target, Portuguese).contains("destino será preservado"));
    let metrics = cleanup_metrics_label(&link_target, 0, 0, false, Portuguese);
    assert!(metrics.contains("1 link simbólico"));
    assert!(metrics.contains("destino preservado"));
}

#[cfg(unix)]
#[test]
fn cleanup_target_overlap_resolves_symlinked_parents_for_missing_paths() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let actual = temp.path().join("actual");
    let alias = temp.path().join("alias");
    std::fs::create_dir_all(actual.join("cache")).unwrap();
    symlink(&actual, &alias).unwrap();
    let target = |path: String| CleanTarget {
        path: path.into(),
        ..CleanTarget::default()
    };

    let through_alias = target(
        alias
            .join("cache/not-created-yet")
            .to_string_lossy()
            .into_owned(),
    );
    let through_real_path = target(actual.join("cache").to_string_lossy().into_owned());
    assert!(cleanup_targets_overlap(&through_alias, &through_real_path));
}

#[test]
fn disconnected_target_scan_does_not_mark_scan_complete() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(tx);
    let mut app = super::DesktopCore {
        target_rx: Some(rx),
        target_scan_busy: true,
        target_scan_done: false,
        ..fixture()
    };

    app.poll_target_events();

    assert!(!app.target_scan_busy);
    assert!(!app.target_scan_done);
    assert!(app.target_rx.is_none());
    assert!(app.cleanup_status.contains("interrompida"));
}

#[test]
fn cancelled_target_scan_does_not_mark_partial_preview_complete() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(crate::domain::AppEvent::ScanFinished).unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut app = super::DesktopCore {
        target_rx: Some(rx),
        target_scan_cancel: Some(cancel),
        target_scan_busy: true,
        target_scan_done: false,
        ..fixture()
    };

    app.poll_target_events();

    assert!(!app.target_scan_busy);
    assert!(!app.target_scan_done);
    assert!(app.target_rx.is_none());
    assert!(app.cleanup_status.contains("cancelada"));
}

#[test]
fn disconnected_target_scan_recovers_without_marking_preview_complete() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(tx);
    let mut app = super::DesktopCore {
        target_rx: Some(rx),
        target_scan_busy: true,
        target_scan_done: false,
        ..fixture()
    };

    app.poll_target_events();

    assert!(!app.target_scan_busy);
    assert!(!app.target_scan_done);
    assert!(app.cleanup_status.contains("interrompida"));
}

#[test]
fn target_scan_progress_updates_only_matching_target_identity() {
    let target = CleanTarget {
        name: "Same Name".into(),
        path: "/tmp/acari-progress-a".into(),
        ..CleanTarget::default()
    };
    let other = CleanTarget {
        name: "Same Name".into(),
        path: "/tmp/acari-progress-b".into(),
        ..CleanTarget::default()
    };
    let duplicate = other.clone();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(crate::domain::AppEvent::ScanProgress {
        target_name: "Same Name".into(),
        target_path: "/tmp/acari-progress-b".into(),
        bytes_found: 4096,
        files_scanned: 500,
    })
    .unwrap();
    let mut app = super::DesktopCore {
        targets: vec![
            (target, 0, 0, false),
            (other, 0, 0, false),
            (duplicate, 0, 0, false),
        ],
        target_rx: Some(rx),
        target_scan_busy: true,
        ..fixture()
    };

    app.poll_target_events();

    assert_eq!(app.targets[0].1, 0);
    assert_eq!(app.targets[0].2, 0);
    assert_eq!(app.targets[1].1, 4096);
    assert_eq!(app.targets[1].2, 500);
    assert_eq!(app.targets[2].1, 4096);
    assert_eq!(app.targets[2].2, 500);
}

#[test]
fn cleanup_requires_fresh_complete_scan_even_if_confirmation_is_open() {
    let target = CleanTarget {
        name: "Cache".into(),
        path: "/tmp/acari-cache".into(),
        ..CleanTarget::default()
    };
    let mut app = super::DesktopCore {
        targets: vec![(target.clone(), 10, 1, true)],
        confirm_clean: true,
        ..fixture()
    };
    app.confirmation_snapshot = Some(app.selected_target_snapshot());

    app.begin_clean();
    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("Verifique"));

    app.target_scan_done = true;
    app.incomplete_scan_targets
        .insert(target.resolved_path().to_string_lossy().into_owned());
    app.confirm_clean = true;
    app.confirmation_snapshot = Some(app.selected_target_snapshot());
    app.begin_clean();
    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("incompleta"));
}

#[test]
fn changing_selection_or_dry_run_invalidates_confirmation() {
    let first = CleanTarget {
        name: "First cache".into(),
        path: "/tmp/acari-first-cache".into(),
        ..CleanTarget::default()
    };
    let second = CleanTarget {
        name: "Second cache".into(),
        path: "/tmp/acari-second-cache".into(),
        ..CleanTarget::default()
    };
    let mut app = super::DesktopCore {
        targets: vec![(first, 10, 1, true), (second, 20, 2, false)],
        target_scan_done: true,
        confirm_clean: true,
        ..fixture()
    };
    app.confirmation_snapshot = Some(app.selected_target_snapshot());

    app.targets[0].3 = false;
    app.targets[1].3 = true;
    app.begin_clean();
    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("mudou"));

    app.targets[0].3 = true;
    app.targets[1].3 = false;
    app.confirm_clean = true;
    app.confirmation_snapshot = Some(app.selected_target_snapshot());
    app.dry_run = true;
    app.begin_clean();
    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("mudou"));
}

#[test]
fn special_target_cannot_start_as_part_of_batch_cleanup() {
    let ordinary = CleanTarget {
        name: "Ordinary cache".into(),
        path: "/tmp/acari-ordinary-cache".into(),
        ..CleanTarget::default()
    };
    let custom = CleanTarget {
        name: "Custom target".into(),
        path: "/tmp/acari-custom-target".into(),
        origin: TargetOrigin::Custom,
        ..CleanTarget::default()
    };
    let mut app = super::DesktopCore {
        targets: vec![(ordinary, 0, 0, true), (custom, 0, 0, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..fixture()
    };
    app.confirmation_snapshot = Some(app.selected_target_snapshot());

    app.begin_clean();

    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("individualmente"));
}

#[test]
fn modified_privileged_target_is_disabled_and_rejected_before_worker_start() {
    let target = CleanTarget {
        name: "Apt Autoremove".into(),
        command: &["sudo", "apt", "autoremove", "-y", "--purge"],
        requires_sudo: true,
        dangerous: true,
        ..CleanTarget::default()
    };
    assert!(!desktop_cleanup_supported(&target));
    assert!(!cleanup_target_selectable(&target, true, false, false));

    let mut app = super::DesktopCore {
        targets: vec![(target, 100, 1, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..fixture()
    };
    app.confirmation_snapshot = Some(app.selected_target_snapshot());

    app.begin_clean();

    assert!(app.clean_rx.is_none());
    assert!(!app.confirm_clean);
    assert!(app.cleanup_status.contains("incompatíveis"));
}

#[test]
fn cleanup_completion_keeps_error_detail_and_partial_cancel_state() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(crate::domain::AppEvent::TargetCleaned {
        failed_paths: vec![],
        failed_bytes: 0,
        failed_paths_total: 0,
        target_name: "Cache".into(),
        reclaimed_bytes: 12,
        removed_entries: 1,
        errors: 1,
        error_detail: Some("permission denied".into()),
    })
    .unwrap();
    tx.send(crate::domain::AppEvent::CleaningFinished {
        cleaned_targets: 1,
        reclaimed_bytes: 12,
        errors: 1,
        cancelled: true,
        volume_free_changes: vec![crate::domain::VolumeFreeChange {
            volume: "/tmp".into(),
            change_bytes: Some(-2048),
            settled: Some(false),
        }],
    })
    .unwrap();
    let mut app = super::DesktopCore {
        clean_rx: Some(rx),
        cleanup_status: "Limpando…".into(),
        target_scan_done: true,
        targets: vec![(
            CleanTarget {
                name: "Cache".into(),
                path: "/tmp/acari-cache".into(),
                ..CleanTarget::default()
            },
            12,
            1,
            true,
        )],
        ..fixture()
    };

    app.poll_target_events();

    assert!(app.cleanup_status.contains("cancelada"));
    assert!(app.cleanup_status.contains("1 erros"));
    assert!(app.cleanup_status.contains("removidos (tamanho lógico)"));
    assert!(
        app.cleanup_status
            .contains("Espaço livre no volume (/tmp): -2.00 KB (pode subir após o disco gravar)"),
        "{}",
        app.cleanup_status
    );
    assert_eq!(app.cleanup_errors, vec!["Cache: permission denied"]);
    assert!(!app.cleanup_status.contains("permission denied"));
    assert!(app.cleanup_status.contains("Verifique os alvos novamente"));
    assert!(!app.target_scan_done);
    assert!(!app.targets[0].3);
}

#[test]
fn dry_run_completion_preserves_preview_and_selection() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(crate::domain::AppEvent::CleaningFinished {
        cleaned_targets: 1,
        reclaimed_bytes: 12,
        errors: 0,
        cancelled: false,
        volume_free_changes: vec![],
    })
    .unwrap();
    let target = CleanTarget {
        name: "Cache".into(),
        path: "/tmp/acari-dry-run-cache".into(),
        ..CleanTarget::default()
    };
    let mut app = super::DesktopCore {
        clean_rx: Some(rx),
        dry_run: true,
        target_scan_done: true,
        targets: vec![(target, 12, 1, true)],
        ..fixture()
    };

    app.poll_target_events();

    assert!(app.target_scan_done);
    assert!(app.targets[0].3);
    assert!(app.cleanup_status.contains("Simulação"));
    assert!(!app.cleanup_status.contains("Verifique os alvos novamente"));
}

#[test]
fn disconnected_cleanup_worker_releases_ui_and_reports_incomplete_result() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(tx);
    let mut app = super::DesktopCore {
        clean_rx: Some(rx),
        clean_cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        ))),
        ..fixture()
    };

    app.poll_target_events();

    assert!(app.clean_rx.is_none());
    assert!(app.clean_cancel.is_none());
    assert!(app.cleanup_status.contains("interrompida"));
    assert!(!app.target_scan_done);
}

#[test]
fn desktop_allows_only_exact_non_privileged_builtin_commands() {
    let docker = CleanTarget {
        name: "Docker System Prune".into(),
        command: &["docker", "system", "prune", "-a", "--force"],
        dangerous: true,
        ..CleanTarget::default()
    };
    assert!(!desktop_cleanup_supported(&docker));

    let shell = CleanTarget {
        name: "Docker Builder Prune".into(),
        command: &["sh", "-c", "echo unsafe"],
        dangerous: true,
        ..CleanTarget::default()
    };
    assert!(!desktop_cleanup_supported(&shell));

    let privileged = CleanTarget {
        requires_sudo: true,
        ..docker.clone()
    };
    assert!(!desktop_cleanup_supported(&privileged));

    let custom = CleanTarget {
        origin: TargetOrigin::Custom,
        ..docker
    };
    assert!(!desktop_cleanup_supported(&custom));
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn desktop_allows_builtin_builder_prune_but_not_custom_shell_commands() {
    let target = crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
        .pop()
        .expect("built-in builder target is available");
    assert!(desktop_cleanup_supported(&target));

    let untrusted = CleanTarget {
        name: "Docker Builder Prune".into(),
        command: &["sh", "-c", "docker buildx prune -a -f; echo arbitrary"],
        dangerous: true,
        origin: TargetOrigin::Custom,
        ..CleanTarget::default()
    };
    assert!(!desktop_cleanup_supported(&untrusted));
}

#[test]
fn squarified_layout_preserves_area_proportions_and_skips_zeroes() {
    let bounds = ChartRect::new(0.0, 0.0, 400.0, 200.0);
    let boxes = squarified_layout(bounds, &[60, 30, 10, 0]);
    assert_eq!(boxes.len(), 3);
    let areas: Vec<_> = boxes.iter().map(|(_, rect)| rect.area()).collect();
    let total: f32 = areas.iter().sum();
    assert!((total - bounds.area()).abs() < 1.0);
    assert!((areas[0] / total - 0.6).abs() < 0.01);
    assert!((areas[1] / total - 0.3).abs() < 0.01);
    assert!((areas[2] / total - 0.1).abs() < 0.01);
}

#[test]
fn squarified_layout_handles_empty_weights() {
    let bounds = ChartRect::new(0.0, 0.0, 100.0, 80.0);
    assert!(squarified_layout(bounds, &[0, 0]).is_empty());
}

fn fixture() -> super::DesktopCore {
    super::DesktopCore::new(Default::default(), String::new(), Vec::new())
}

fn wait_for_worker(core: &mut super::DesktopCore) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while core.busy() {
        core.poll();
        assert!(
            std::time::Instant::now() < deadline,
            "worker did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn disk_worker_reads_fixture_reports_progress_and_supports_navigation() {
    let temp = tempfile::tempdir().unwrap();
    // The scan reports canonical paths; on macOS the temp dir is under a
    // symlink (/var -> /private/var).
    let root = temp.path().canonicalize().unwrap();
    let nested = root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let file = nested.join("item.txt");
    std::fs::write(&file, b"fixture").unwrap();
    let mut core = fixture();
    core.path = root.display().to_string();
    core.start_scan();
    wait_for_worker(&mut core);

    assert!(core.error.is_none(), "{:?}", core.error);
    assert_eq!(core.tree.as_ref().unwrap().bytes, 7);
    assert!(core.progress.entries >= 1);
    core.select_node(nested.clone());
    assert_eq!(core.current_node().unwrap().path, nested);
    core.select_node(file.clone());
    assert_eq!(core.selected.as_ref(), Some(&file));
    assert_eq!(core.breadcrumbs(), ["nested"]);
    core.up();
    assert!(core.breadcrumbs().is_empty());
    assert_eq!(std::fs::read(file).unwrap(), b"fixture");
}

#[test]
fn failed_disconnected_and_cancelled_scans_do_not_show_success() {
    for result in [Some("falha"), Some("scan cancelled"), None] {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(error) = result {
            tx.send(super::Message::Finished(Err(error.into())))
                .unwrap();
        }
        drop(tx);
        let mut core = fixture();
        core.rx = Some(rx);
        core.poll_scan();
        assert!(core.error.is_some());
        assert!(core.tree.is_none());
        assert!(!core.scanning_disk());
    }
    let mut core = fixture();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    core.cancel = Some(cancel.clone());
    core.cancel_scan();
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    core.cancel_workers();
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cleanup_worker_dry_run_then_real_cleanup_only_touches_the_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let file = cache.join("sample.bin");
    std::fs::write(&file, b"fixture").unwrap();
    let target = CleanTarget {
        name: "Fixture cache".into(),
        path: cache.display().to_string().into(),
        ..CleanTarget::default()
    };
    let mut core = fixture();
    core.preview_targets(
        vec![target],
        crate::config::target_config::IoPriority::Normal,
    );
    wait_for_worker(&mut core);
    assert!(core.target_scan_done, "{}", core.cleanup_status);
    assert_eq!(core.targets[0].1, 7);
    core.toggle_target(0);
    core.dry_run = true;
    core.review_cleanup();
    core.begin_clean();
    assert!(core.cleaning());
    wait_for_worker(&mut core);
    assert_eq!(std::fs::read(&file).unwrap(), b"fixture");
    assert!(core.target_scan_done && core.targets[0].3);

    core.dry_run = false;
    core.review_cleanup();
    core.begin_clean();
    assert!(core.cleaning());
    wait_for_worker(&mut core);
    assert!(cache.is_dir());
    assert!(!file.exists());
    assert!(!core.target_scan_done && !core.targets[0].3);
}

#[test]
fn command_cleanup_does_not_report_an_unmeasured_size_as_zero() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(crate::domain::AppEvent::CleaningFinished {
        cleaned_targets: 1,
        reclaimed_bytes: 0,
        errors: 0,
        cancelled: false,
        volume_free_changes: vec![],
    })
    .unwrap();
    let command = CleanTarget {
        command: &["example", "clean"],
        ..CleanTarget::default()
    };
    let mut core = fixture();
    core.language = crate::i18n::Language::English;
    core.targets = vec![(command, 0, 0, true)];
    core.target_scan_done = true;
    core.clean_rx = Some(rx);
    core.poll();
    assert!(core.cleanup_status.contains("removed size not measured"));
    assert!(!core.cleanup_status.contains("0 bytes"));
    assert!(!core.can_review());
}
