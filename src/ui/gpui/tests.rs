use std::path::Path;

use gpui_kit::{
    AnyWindowHandle, Role, TestAppContext,
    test::{ElementSnapshot, TestQueryExt, TestWindowExt},
};

use super::super::desktop_core::Message;
use super::*;
use crate::config::target_config::{TargetConfig, load_config_at};
use crate::domain::{AppEvent, CleanTarget, VolumeFreeChange};
use crate::infrastructure::disk_scan::{DiskNode, ScanProgress};

const MIB: u64 = 1024 * 1024;

fn open_fixture(
    cx: &mut App,
    root: &Path,
    width: f32,
    height: f32,
) -> (AnyWindowHandle, Entity<Desktop>) {
    let mut core = DesktopCore::new(
        TargetConfig::default(),
        root.display().to_string(),
        vec![root.to_path_buf()],
    );
    core.config_path = root.join("config.toml");
    gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Default::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        },
        cx,
        |window, cx| cx.new(|cx| Desktop::new(core, window, cx)),
    )
    .unwrap()
}

fn disk_fixture(core: &mut DesktopCore, root: &Path, many: bool) {
    let mut children = vec![
        DiskNode {
            name: "build-cache".into(),
            path: root.join("build-cache"),
            bytes: 32 * MIB,
            allocated_bytes: 28 * MIB,
            is_dir: true,
            children: vec![],
        },
        DiskNode {
            name: "archive.bin".into(),
            path: root.join("archive.bin"),
            bytes: 16 * MIB,
            allocated_bytes: 12 * MIB,
            is_dir: false,
            children: vec![],
        },
    ];
    if many {
        for index in 0..52 {
            children.push(DiskNode {
                name: format!("long-file-name-{index:02}-{}", "for-rendering-".repeat(8)),
                path: root.join(format!("entry-{index:02}")),
                bytes: index,
                allocated_bytes: index * 2,
                is_dir: false,
                children: vec![],
            });
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Message::Progress(ScanProgress {
        entries: children.len() as u64 + 1,
        bytes: 48 * MIB,
    }))
    .unwrap();
    tx.send(Message::Finished(Ok(DiskNode {
        name: "fixture".into(),
        path: root.to_path_buf(),
        bytes: 48 * MIB,
        allocated_bytes: 40 * MIB,
        is_dir: true,
        children,
    })))
    .unwrap();
    core.rx = Some(rx);
    core.poll();
}

fn cleanup_fixture(core: &mut DesktopCore, root: &Path) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for (name, path, bytes, files, scan_errors) in [
        ("Build cache", "build-cache", 32 * MIB, 12, 0),
        ("Download cache", "download-cache", 16 * MIB, 6, 1),
    ] {
        let directory = root.join(path);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.display().to_string();
        tx.send(AppEvent::TargetCompleted {
            target_name: name.into(),
            target_path: path.clone(),
            total_bytes: bytes,
            files_scanned: files,
            scan_errors,
        })
        .unwrap();
        core.targets.push((
            CleanTarget {
                name: name.into(),
                path: path.into(),
                description: "Synthetic cache".into(),
                ..CleanTarget::default()
            },
            0,
            0,
            false,
        ));
    }
    tx.send(AppEvent::ScanFinished).unwrap();
    core.target_rx = Some(rx);
    core.target_scan_busy = true;
    core.poll();
}

fn finish_cleanup(core: &mut DesktopCore, root: &Path, dry_run: bool) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    if !dry_run {
        tx.send(AppEvent::TargetCleaned {
            target_name: "Build cache".into(),
            reclaimed_bytes: 24 * MIB,
            removed_entries: 10,
            errors: 1,
            error_detail: Some("Permission denied".into()),
            failed_paths: vec![root.join("build-cache/locked.bin")],
            failed_bytes: 8 * MIB,
            failed_paths_total: 1,
        })
        .unwrap();
    }
    tx.send(AppEvent::CleaningFinished {
        cleaned_targets: 1,
        reclaimed_bytes: if dry_run { 32 * MIB } else { 24 * MIB },
        errors: u64::from(!dry_run),
        cancelled: false,
        volume_free_changes: if dry_run {
            vec![]
        } else {
            vec![VolumeFreeChange {
                volume: "fixture-volume".into(),
                change_bytes: Some(i128::from(20 * MIB)),
                settled: Some(true),
            }]
        },
    })
    .unwrap();
    core.clean_rx = Some(rx);
    core.poll();
}

#[gpui_kit::test]
fn desktop_visual_disk_analysis_navigation_and_input(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let (handle, desktop) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, root, 1120., 760.)
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("scan").label(), Some("Analisar"));
        assert!(!desktop.read(cx).core.busy());
        window.click("mounts", cx);
        window.click(("mount", 0usize), cx);
        assert_eq!(window.find("disk-path").value(), root.to_str());
        window.click("scan", cx);
        assert!(desktop.read(cx).core.scanning_disk());
        window.click("cancel-disk", cx);
        desktop.update(cx, |view, cx| {
            disk_fixture(&mut view.core, root, false);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).core.progress.bytes, 48 * MIB);
        window.click(("treemap-tile", 0usize), cx);
        assert_eq!(desktop.read(cx).core.breadcrumbs(), ["build-cache"]);
        window.press("escape", cx);
        assert!(desktop.read(cx).core.breadcrumbs().is_empty());
        window.click("list", cx);
        window.click("allocated", cx);
        window.click("disk-order", cx);
        assert!(!desktop.read(cx).core.sort_largest_first);
        assert!(desktop.read(cx).core.allocated_size);
        window.click("disk-filter", cx);
        window.input("archive", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).core.search, "archive");
        assert!(window.try_find(("disk-entry", 1usize)).is_none());
        window.click(("disk-entry", 0usize), cx);
        assert_eq!(
            desktop.read(cx).core.selected.as_deref(),
            Some(root.join("archive.bin").as_path())
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn desktop_style_and_all_charts_render_at_small_and_large_sizes(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    cx.update(configure);
    for (width, height) in [(760., 520.), (1120., 760.)] {
        let (handle, desktop) = cx.update(|cx| open_fixture(cx, fixture.path(), width, height));
        desktop.update(cx, |view, cx| {
            disk_fixture(&mut view.core, fixture.path(), true);
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for (id, style) in [
                ("bars", super::super::desktop_core::ChartStyle::Bars),
                ("sunburst", super::super::desktop_core::ChartStyle::Sunburst),
                ("list", super::super::desktop_core::ChartStyle::List),
                ("treemap", super::super::desktop_core::ChartStyle::Treemap),
            ] {
                let button = window.find(id).bounds();
                assert!(button.size.height >= px(32.));
                assert!(button.right() <= px(width));
                window.click(id, cx);
                assert!(desktop.read(cx).core.chart_style == style);
                assert!(window.try_find(("disk-entry", 0usize)).is_some());
            }
            window.click("list", cx);
            window.click("next-entries", cx);
            assert_eq!(desktop.read(cx).disk_page, 1);
            assert!(window.try_find(("disk-entry", 4usize)).is_none());
            window.click("previous-entries", cx);
            assert_eq!(desktop.read(cx).disk_page, 0);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn project_roots_page_validates_deduplicates_inspects_and_only_removes_configuration(
    cx: &mut TestAppContext,
) {
    #[cfg(target_os = "macos")]
    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    #[cfg(not(target_os = "macos"))]
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("projects");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("keep.txt");
    std::fs::write(&file, b"fixture").unwrap();
    let (handle, desktop) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, fixture.path(), 1120., 760.)
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("projects-tab", cx);
        assert!(window.try_find(("inspect-root", 0usize)).is_none());
        assert!(!desktop.read(cx).core.busy());
        window.click("add-root", cx);
        assert!(
            desktop
                .read(cx)
                .core
                .project_root_status
                .contains("Não foi possível salvar")
        );
        assert!(!desktop.read(cx).core.config_path.exists());
        window.click("project-path", cx);
        window.input(project.to_str().unwrap(), cx);
        window.click("add-root", cx);
        window.click("add-root", cx);
        let config = &desktop.read(cx).core.config_path;
        assert_eq!(load_config_at(config).project_scan.roots.len(), 1);
        assert!(!desktop.read(cx).core.busy());
        window.click(("inspect-root", 0usize), cx);
        assert!(desktop.read(cx).core.page == Page::Disk);
        assert!(desktop.read(cx).core.scanning_disk());
        window.click("projects-tab", cx);
        window.click(("remove-root", 0usize), cx);
        let config = &desktop.read(cx).core.config_path;
        assert!(load_config_at(config).project_scan.roots.is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), b"fixture");
    })
    .unwrap();
}

#[gpui_kit::test]
fn desktop_visual_cleanup_preview_confirmation_and_partial_result(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let (handle, desktop) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, root, 1120., 760.)
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("cleanup-tab", cx);
        assert!(!desktop.read(cx).core.busy());
        desktop.update(cx, |view, cx| {
            cleanup_fixture(&mut view.core, root);
            cx.notify();
        });
        window.render_frame(cx);
        window.click(("target", 1usize), cx);
        assert_eq!(desktop.read(cx).core.selection_summary().0, 0);
        window.click(("target", 0usize), cx);
        assert_eq!(desktop.read(cx).core.selection_summary().0, 1);
        window.click("clear-selection", cx);
        window.click("select-visible", cx);
        assert_eq!(desktop.read(cx).core.selection_summary(), (1, 32 * MIB));
        window.click("dry-run", cx);
        window.click("review", cx);
        assert_eq!(
            window.find("confirmation").label(),
            Some("Revisar simulação")
        );
        assert!(window.try_find("cleanup-tab").is_none());
        window.click("cancel-confirmation", cx);
        assert!(window.try_find("confirmation").is_none());
        window.click("review", cx);
        window.press("escape", cx);
        assert!(window.try_find("confirmation").is_none());
        assert!(!desktop.read(cx).core.cleaning());
        desktop.update(cx, |view, cx| {
            finish_cleanup(&mut view.core, root, true);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window
                .find("cleanup-status")
                .label()
                .unwrap()
                .contains("32.00 MB; 0 erros")
        );
        assert_eq!(desktop.read(cx).core.selection_summary().0, 1);
        window.click("dry-run", cx);
        desktop.update(cx, |view, cx| {
            finish_cleanup(&mut view.core, root, false);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("cleanup-errors", cx);
        let status = window.find("cleanup-status");
        assert!(status.label().unwrap().contains("24.00 MB; 1 erros"));
        assert!(status.label().unwrap().contains("+20.00 MB"));
        assert!(
            status
                .label()
                .unwrap()
                .contains("Estimativa inicial: 32.00 MB")
        );
        assert_eq!(
            window.find(("cleanup-error", 0usize)).label(),
            Some("Build cache: Permission denied")
        );
        assert!(
            window
                .find(("cleanup-error", 1usize))
                .label()
                .unwrap()
                .contains("locked.bin")
        );
        window.click("review", cx);
        assert!(window.try_find("confirmation").is_none());
        assert_eq!(desktop.read(cx).core.selection_summary().0, 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn desktop_cleanup_dry_run_completes_through_worker_watch(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let (handle, desktop) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, &root, 1120., 760.)
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let file = root.join("build-cache/keep.bin");
    {
        let _runtime = runtime.enter();
        cx.update_window(handle, |_, window, cx| {
            window.click("cleanup-tab", cx);
            desktop.update(cx, |view, cx| {
                cleanup_fixture(&mut view.core, &root);
                cx.notify();
            });
            std::fs::write(&file, b"fixture").unwrap();
            window.click(("target", 0usize), cx);
            window.click("dry-run", cx);
            assert!(desktop.read(cx).core.dry_run);
            assert_eq!(desktop.read(cx).core.selection_summary().0, 1);
            window.click("review", cx);
            window.click("confirm-cleanup", cx);
            assert!(desktop.read(cx).core.cleaning());
        })
        .unwrap();
    }
    // Runtime shutdown waits for the blocking worker, leaving its events for
    // the view's timer to consume on the GPUI test executor.
    drop(runtime);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let core = &desktop.read(cx).core;
        assert!(!core.cleaning());
        assert!(core.target_scan_done);
        assert_eq!(core.selection_summary().0, 1);
        let status = window.find("cleanup-status");
        let label = status.label().unwrap();
        assert!(label.starts_with("Simulação — estimativa"), "{label}");
        assert!(label.contains("32.00 MB; 0 erros"), "{label}");
    })
    .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"fixture");
}

fn assert_visible_control(control: &ElementSnapshot, role: Role) {
    assert_eq!(control.role(), Some(role));
    assert!(control.visible());
    let bounds = control.bounds();
    assert!(bounds.origin.x >= px(0.) && bounds.origin.y >= px(0.));
    assert!(bounds.right() <= px(1120.) && bounds.bottom() <= px(760.));
}

#[gpui_kit::test]
fn desktop_visual_disk_analysis_accessibility(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let (handle, _) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, fixture.path(), 1120., 760.)
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_visible_control(&window.find_by_label("Analisar"), Role::Button);
        window.click("scan", cx);
        assert_visible_control(&window.find_by_label("Cancelar análise"), Role::Button);
        window.click("cancel-disk", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn desktop_visual_cleanup_accessibility(cx: &mut TestAppContext) {
    let fixture = tempfile::tempdir().unwrap();
    let (handle, desktop) = cx.update(|cx| {
        configure(cx);
        open_fixture(cx, fixture.path(), 1120., 760.)
    });
    cx.update_window(handle, |_, window, cx| {
        window.click("cleanup-tab", cx);
        desktop.update(cx, |view, cx| {
            cleanup_fixture(&mut view.core, fixture.path());
            cx.notify();
        });
        window.render_frame(cx);
        let checkboxes = window.find_all_by_role(Role::CheckBox);
        for label in ["Build cache", "Download cache"] {
            let target = window.find_by_label(label);
            assert!(
                checkboxes
                    .iter()
                    .any(|checkbox| checkbox.path() == target.path())
            );
            assert_visible_control(&target, Role::CheckBox);
        }
        window.click(("target", 0usize), cx);
        assert_visible_control(&window.find_by_label("Revisar limpeza…"), Role::Button);
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an offscreen Vulkan renderer; see tests/snapshots/README.md"]
fn desktop_visual_snapshots() {
    use gpui_kit::HeadlessAppContext;
    use std::sync::Arc;

    let fixture = tempfile::Builder::new()
        .prefix("acari-snapshot-")
        // Only small fixtures live here; the rendered images are kept in memory.
        // Keep the path length independent of TMPDIR so text wraps consistently.
        .tempdir_in("/tmp")
        .unwrap();
    let root = fixture.path();
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        configure(cx);
        cx.set_reduce_motion(true);
    });
    let (handle, desktop) = cx.update(|cx| open_fixture(cx, root, 1120., 760.));
    cx.simulate_window_scale_factor_change(handle, 1.0);
    for snapshot in [
        "initial",
        "disk-analysis",
        "cleanup-targets",
        "dry-run-confirmation",
        "dry-run-result",
        "cleanup-partial-failure",
    ] {
        cx.update_window(handle, |_, window, cx| {
            if snapshot == "cleanup-targets" {
                window.click("cleanup-tab", cx);
            }
            desktop.update(cx, |view, cx| {
                match snapshot {
                    "disk-analysis" => disk_fixture(&mut view.core, root, false),
                    "cleanup-targets" => cleanup_fixture(&mut view.core, root),
                    "dry-run-result" => finish_cleanup(&mut view.core, root, true),
                    "cleanup-partial-failure" => finish_cleanup(&mut view.core, root, false),
                    _ => {}
                }
                cx.notify();
            });
            window.render_frame(cx);
            match snapshot {
                "dry-run-confirmation" => {
                    window.click("select-visible", cx);
                    window.click("dry-run", cx);
                    window.click("review", cx);
                }
                "cleanup-partial-failure" => window.click("cleanup-errors", cx),
                _ => {}
            }
        })
        .unwrap();
        let image = cx.capture_screenshot(handle).expect("render offscreen");
        assert_eq!(image.dimensions(), (1120, 760));
        assert!(image.pixels().any(|pixel| pixel[0] > 200 && pixel[1] > 200));
        let name = format!("{snapshot}.png");
        let reference = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/snapshots/desktop"
        ))
        .join(&name);
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some_and(|value| value == "1") {
            image.save(&reference).unwrap();
        }
        let expected = image::open(&reference).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), expected.dimensions());
        let changed = image
            .pixels()
            .zip(expected.pixels())
            .filter(|(actual, reference)| {
                actual
                    .0
                    .iter()
                    .zip(reference.0)
                    .any(|(a, b)| a.abs_diff(b) > 40)
            })
            .count();
        // Allow differences in fixture path glyphs and minor rasterization between adapters.
        assert!(changed < 4_000, "{name}: {changed} pixels differ");
        if snapshot == "dry-run-confirmation" {
            cx.update_window(handle, |_, window, cx| {
                window.click("cancel-confirmation", cx)
            })
            .unwrap();
        }
        if snapshot == "dry-run-result" {
            cx.update_window(handle, |_, window, cx| window.click("dry-run", cx))
                .unwrap();
        }
    }
}
