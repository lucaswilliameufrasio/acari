use crate::config::target_config;
use eframe::egui;
#[test]
fn desktop_pages_and_cleanup_modal_render_without_starting_work() {
    let context = egui::Context::default();
    super::configure_desktop_style(&context);
    let mut app = super::DesktopApp {
        project_config: target_config::TargetConfig::default(),
        ..Default::default()
    };
    for (page, confirm_clean) in [
        (super::Page::Disk, false),
        (super::Page::Cleanup, false),
        (super::Page::Cleanup, true),
        (super::Page::Projects, false),
    ] {
        app.page = page;
        app.confirm_clean = confirm_clean;
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ui| app.draw_ui(ui),
        );
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
        assert!(app.rx.is_none());
        assert!(app.target_rx.is_none());
        assert!(app.clean_rx.is_none());
    }
}

#[test]
fn project_roots_page_renders_empty_and_configured_states_without_starting_work() {
    let context = egui::Context::default();
    #[cfg(target_os = "macos")]
    let root = tempfile::tempdir_in("/tmp").unwrap();
    #[cfg(not(target_os = "macos"))]
    let root = tempfile::tempdir().unwrap();
    let mut app = super::DesktopApp {
        project_config: target_config::TargetConfig::default(),
        page: super::Page::Projects,
        ..Default::default()
    };
    for configured in [false, true] {
        if configured {
            app.project_config
                .add_project_root(root.path().to_str().unwrap())
                .unwrap();
        }
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.draw_project_roots(ui));
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
        assert!(app.rx.is_none());
        assert!(app.target_rx.is_none());
        assert!(app.clean_rx.is_none());
    }
    app.save_project_root("/", true);
    assert!(app.project_root_status.contains("Não foi possível salvar"));
    // The valid root added above remains, but the rejected system root does not.
    assert_eq!(app.project_config.project_scan.roots.len(), 1);
}

#[test]
fn desktop_style_and_chart_rendering_work_at_small_and_large_sizes() {
    let context = eframe::egui::Context::default();
    super::configure_desktop_style(&context);
    assert!(context.global_style().spacing.interact_size.y >= 32.0);
    let child = DiskNode {
        name: "Um nome muito longo para caber no bloco do gráfico".repeat(3),
        path: PathBuf::from("root/item"),
        bytes: 1024,
        allocated_bytes: 2048,
        is_dir: false,
        children: vec![],
    };
    for size in [
        eframe::egui::Vec2::new(760.0, 520.0),
        eframe::egui::Vec2::new(1120.0, 760.0),
    ] {
        for chart in [
            super::ChartStyle::Treemap,
            super::ChartStyle::Bars,
            super::ChartStyle::Sunburst,
        ] {
            let mut output = context.run_ui(
                eframe::egui::RawInput {
                    screen_rect: Some(eframe::egui::Rect::from_min_size(
                        eframe::egui::Pos2::ZERO,
                        size,
                    )),
                    ..Default::default()
                },
                |ui| {
                    eframe::egui::CentralPanel::default().show(ui, |ui| {
                        let rect = ui.available_rect_before_wrap();
                        let mut navigate = None;
                        let mut selection = Some(child.path.clone());
                        let children = [&child];
                        match chart {
                            super::ChartStyle::Treemap => super::charts::draw_treemap(
                                ui,
                                &children,
                                rect,
                                &Some(child.path.clone()),
                                &mut navigate,
                                &mut selection,
                                false,
                            ),
                            super::ChartStyle::Bars => super::charts::draw_bars(
                                ui,
                                &children,
                                rect,
                                &None,
                                &mut navigate,
                                &mut selection,
                                false,
                            ),
                            super::ChartStyle::Sunburst => super::charts::draw_sunburst(
                                ui,
                                &children,
                                rect,
                                &None,
                                &mut navigate,
                                &mut selection,
                                false,
                            ),
                        }
                        assert!(navigate.is_none());
                    });
                },
            );
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
    }
}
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
use crate::infrastructure::disk_scan::DiskNode;
use eframe::egui::{Pos2, Rect};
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
    assert!(cleanup_metrics_label(&command, 1024, 2, false).contains("estimativa"));
    assert!(cleanup_metrics_label(&command, 1024, 2, false).contains("2 itens"));
    assert!(cleanup_metrics_label(&command, 0, 0, false).contains("estimativa válida: 0 bytes"));
    assert!(cleanup_metrics_label(&command, 0, 0, true).contains("indisponível"));

    let snapshots = CleanTarget {
        name: "Time Machine Local Snapshots".into(),
        command: &["tmutil", "thinlocalsnapshots"],
        ..CleanTarget::default()
    };
    let snapshot_estimate = cleanup_metrics_label(&snapshots, 10_000_000_000, 2, false);
    assert!(snapshot_estimate.contains("indicativa"));
    assert!(snapshot_estimate.contains("máx. solicitado"));
    assert!(snapshot_estimate.contains("2 snapshots"));

    let apt = CleanTarget {
        name: "Apt Autoremove".into(),
        command: &["sudo", "apt", "autoremove", "-y"],
        ..CleanTarget::default()
    };
    let apt_estimate = cleanup_metrics_label(&apt, 20_000_000, 2, false);
    assert!(apt_estimate.contains("estimativa aproximada"));
    assert!(apt_estimate.contains("2 pacotes"));

    let journal = CleanTarget {
        name: "Journalctl Vacuum".into(),
        command: &["sudo", "journalctl", "--vacuum-size=100M"],
        ..CleanTarget::default()
    };
    let journal_estimate = cleanup_metrics_label(&journal, 500_000_000, 1, false);
    assert!(journal_estimate.contains("máxima indicativa"));
    assert!(journal_estimate.contains("arquivados apenas"));

    let simulators = CleanTarget {
        name: "iOS Simulators Reset".into(),
        command: &["xcrun", "simctl", "erase", "all"],
        ..CleanTarget::default()
    };
    let simulator_estimate = cleanup_metrics_label(&simulators, 200_000_000, 20, false);
    assert!(simulator_estimate.contains("dados encontrados"));
    assert!(simulator_estimate.contains("liberação real pode variar"));
    assert!(simulator_estimate.contains("20 arquivos"));

    let files = CleanTarget {
        path: "/tmp/cache".into(),
        ..CleanTarget::default()
    };
    assert!(cleanup_metrics_label(&files, 1024, 2, false).contains("2 arquivos"));
    assert!(cleanup_metrics_label(&files, 1024, 2, true).contains("estimativa parcial"));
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
    let mut app = super::DesktopApp {
        targets: vec![(parent_target, 10, 1, true), (child_target, 5, 1, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..super::DesktopApp::default()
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

    assert!(cleanup_scope_label(&whole_directory).contains("pasta raiz"));
    assert!(cleanup_scope_label(&link_target).contains("destino será preservado"));
    let metrics = cleanup_metrics_label(&link_target, 0, 0, false);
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
    let mut app = super::DesktopApp {
        target_rx: Some(rx),
        target_scan_busy: true,
        target_scan_done: false,
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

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
    let mut app = super::DesktopApp {
        target_rx: Some(rx),
        target_scan_cancel: Some(cancel),
        target_scan_busy: true,
        target_scan_done: false,
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

    assert!(!app.target_scan_busy);
    assert!(!app.target_scan_done);
    assert!(app.target_rx.is_none());
    assert!(app.cleanup_status.contains("cancelada"));
}

#[test]
fn disconnected_target_scan_recovers_without_marking_preview_complete() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(tx);
    let mut app = super::DesktopApp {
        target_rx: Some(rx),
        target_scan_busy: true,
        target_scan_done: false,
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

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
    let mut app = super::DesktopApp {
        targets: vec![
            (target, 0, 0, false),
            (other, 0, 0, false),
            (duplicate, 0, 0, false),
        ],
        target_rx: Some(rx),
        target_scan_busy: true,
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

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
    let mut app = super::DesktopApp {
        targets: vec![(target.clone(), 10, 1, true)],
        confirm_clean: true,
        ..super::DesktopApp::default()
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
    let mut app = super::DesktopApp {
        targets: vec![(first, 10, 1, true), (second, 20, 2, false)],
        target_scan_done: true,
        confirm_clean: true,
        ..super::DesktopApp::default()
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
    let mut app = super::DesktopApp {
        targets: vec![(ordinary, 0, 0, true), (custom, 0, 0, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..super::DesktopApp::default()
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

    let mut app = super::DesktopApp {
        targets: vec![(target, 100, 1, true)],
        target_scan_done: true,
        confirm_clean: true,
        ..super::DesktopApp::default()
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
    let mut app = super::DesktopApp {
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
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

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
    let mut app = super::DesktopApp {
        clean_rx: Some(rx),
        dry_run: true,
        target_scan_done: true,
        targets: vec![(target, 12, 1, true)],
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

    assert!(app.target_scan_done);
    assert!(app.targets[0].3);
    assert!(app.cleanup_status.contains("Simulação"));
    assert!(!app.cleanup_status.contains("Verifique os alvos novamente"));
}

#[test]
fn disconnected_cleanup_worker_releases_ui_and_reports_incomplete_result() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(tx);
    let mut app = super::DesktopApp {
        clean_rx: Some(rx),
        clean_cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        ))),
        ..super::DesktopApp::default()
    };

    app.poll_target_events(&eframe::egui::Context::default());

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
    let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(400.0, 200.0));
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
    let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 80.0));
    assert!(squarified_layout(bounds, &[0, 0]).is_empty());
}
