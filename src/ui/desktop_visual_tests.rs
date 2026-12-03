use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::{DesktopApp, Message, configure_desktop_style, egui};
use crate::config::target_config::TargetConfig;
use crate::domain::{AppEvent, CleanTarget};
use crate::infrastructure::disk_scan::{DiskNode, ScanProgress};
use egui::accesskit::Role;

const ROOT: &str = "/acari-visual-fixture";
const CACHE: CleanTarget = CleanTarget::file(
    "Cache de compilação",
    "/acari-visual-fixture/build-cache",
    "Artefatos regeneráveis",
    false,
);
const DOWNLOADS: CleanTarget = CleanTarget::file(
    "Downloads temporários",
    "/acari-visual-fixture/download-cache",
    "Transferências descartáveis",
    false,
);
const MIB: u64 = 1024 * 1024;

type DesktopHarness = Harness<'static, DesktopApp>;

fn desktop() -> DesktopHarness {
    Harness::builder()
        .with_size([1120.0, 760.0])
        .with_pixels_per_point(1.0)
        .with_theme(egui::Theme::Dark)
        .with_render_cursor(false)
        .with_context_setup(configure_desktop_style)
        .build_ui_state(
            |ui, app: &mut DesktopApp| {
                app.poll_scan(ui.ctx());
                app.poll_target_events(ui.ctx());
                app.draw_ui(ui);
            },
            DesktopApp::new(TargetConfig::default(), ROOT.into(), vec![ROOT.into()]),
        )
}

#[track_caller]
fn click(harness: &mut DesktopHarness, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

#[track_caller]
fn expect_labels(harness: &DesktopHarness, labels: &[&str]) {
    for &label in labels {
        let node = harness.get_by_label(label);
        let bounds = node.accesskit_node().bounding_box().expect(label);
        assert!(
            bounds.x0 >= 0.0 && bounds.y0 >= 0.0 && bounds.x1 <= 1120.0 && bounds.y1 <= 760.0,
            "{label} extends beyond the viewport: {bounds:?}"
        );
    }
}

fn disk_analysis(mut capture: impl FnMut(&mut DesktopHarness, &str)) {
    let mut harness = desktop();
    expect_labels(
        &harness,
        &[
            "Análise de disco",
            "Analisar",
            "Entenda o que ocupa espaço",
            "A análise é somente leitura; nenhum arquivo será removido.",
        ],
    );
    capture(&mut harness, "initial");

    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Message::Progress(ScanProgress {
        entries: 3,
        bytes: 48 * MIB,
    }))
    .unwrap();
    tx.send(Message::Finished(Ok(DiskNode {
        name: "acari-visual-fixture".into(),
        path: ROOT.into(),
        bytes: 48 * MIB,
        allocated_bytes: 40 * MIB,
        is_dir: true,
        children: vec![
            DiskNode {
                name: "build-cache".into(),
                path: CACHE.path.as_ref().into(),
                bytes: 32 * MIB,
                allocated_bytes: 28 * MIB,
                is_dir: true,
                children: vec![],
            },
            DiskNode {
                name: "archive.bin".into(),
                path: "/acari-visual-fixture/archive.bin".into(),
                bytes: 16 * MIB,
                allocated_bytes: 12 * MIB,
                is_dir: false,
                children: vec![],
            },
        ],
    })))
    .unwrap();
    harness.state_mut().rx = Some(rx);
    harness.run();
    expect_labels(
        &harness,
        &[
            "3 itens · 48.00 MB",
            "Detalhes",
            "Selecione um bloco para ver os detalhes.",
            "Treemap",
            "Barras",
            "Sunburst",
        ],
    );
    capture(&mut harness, "disk-analysis");
}

fn cleanup_preview(mut capture: impl FnMut(&mut DesktopHarness, &str)) {
    let mut harness = desktop();
    click(&mut harness, "Limpeza");

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for (target, bytes, files, scan_errors) in
        [(CACHE, 32 * MIB, 12, 0), (DOWNLOADS, 16 * MIB, 6, 1)]
    {
        tx.send(AppEvent::TargetCompleted {
            target_name: target.name.to_string(),
            target_path: target.path.to_string(),
            total_bytes: bytes,
            files_scanned: files,
            scan_errors,
        })
        .unwrap();
        harness.state_mut().targets.push((target, 0, 0, false));
    }
    tx.send(AppEvent::ScanFinished).unwrap();
    let app = harness.state_mut();
    app.target_rx = Some(rx);
    app.target_scan_busy = true;
    harness.run();

    expect_labels(
        &harness,
        &[
            "32.00 MB · 12 arquivos",
            "estimativa parcial · 16.00 MB · 6 arquivos",
            "Verificação incompleta · bloqueado",
            "0 alvos selecionados",
        ],
    );
    assert!(
        !harness
            .get_by_role_and_label(Role::CheckBox, CACHE.name.as_ref())
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .get_by_role_and_label(Role::CheckBox, DOWNLOADS.name.as_ref())
            .accesskit_node()
            .is_disabled()
    );
    capture(&mut harness, "cleanup-targets");

    click(&mut harness, "Selecionar visíveis");
    expect_labels(&harness, &["1 alvos selecionados", "Estimativa: 32.00 MB"]);
    click(&mut harness, "Simular sem remover arquivos");
    click(&mut harness, "Revisar limpeza…");
    expect_labels(
        &harness,
        &[
            "Revisar simulação",
            "Simular 1 alvo(s) selecionado(s).",
            "A simulação não remove arquivos. Revise os alvos e seus escopos.",
            "Executar simulação",
            "Cancelar",
        ],
    );
    capture(&mut harness, "dry-run-confirmation");
    // Close the real modal without ever clicking the button that starts a worker.
    click(&mut harness, "Cancelar");
    assert!(harness.query_by_label("Revisar simulação").is_none());

    finish_cleanup(
        &mut harness,
        [AppEvent::CleaningFinished {
            cleaned_targets: 1,
            reclaimed_bytes: 32 * MIB,
            errors: 0,
            cancelled: false,
            volume_free_changes: vec![],
        }],
    );
    expect_labels(
        &harness,
        &[
            "Simulação — estimativa (não é promessa de espaço livre): 32.00 MB; 0 erros.",
            "1 alvos selecionados",
        ],
    );
    capture(&mut harness, "dry-run-result");

    click(&mut harness, "Simular sem remover arquivos");
    finish_cleanup(
        &mut harness,
        [
            AppEvent::TargetCleaned {
                target_name: CACHE.name.to_string(),
                reclaimed_bytes: 24 * MIB,
                removed_entries: 10,
                errors: 1,
                error_detail: Some("Permissão negada".into()),
                failed_paths: vec!["/acari-visual-fixture/build-cache/locked.bin".into()],
                failed_bytes: 8 * MIB,
                failed_paths_total: 1,
            },
            AppEvent::CleaningFinished {
                cleaned_targets: 1,
                reclaimed_bytes: 24 * MIB,
                errors: 1,
                cancelled: false,
                volume_free_changes: vec![crate::domain::VolumeFreeChange {
                    volume: "/acari-visual-fixture".into(),
                    change_bytes: Some(i128::from(20 * MIB)),
                    settled: Some(true),
                }],
            },
        ],
    );
    click(&mut harness, "Detalhes de 2 falha(s)");
    expect_labels(
        &harness,
        &[
            "Limpeza — removidos (tamanho lógico): 24.00 MB; 1 erros. Espaço livre no volume (/acari-visual-fixture): +20.00 MB. Estimativa inicial: 32.00 MB. Verifique os alvos novamente antes de outra limpeza.",
            "Cache de compilação: Permissão negada",
            "Cache de compilação: 8388608 bytes · /acari-visual-fixture/build-cache/locked.bin",
            "0 alvos selecionados",
        ],
    );
    assert!(
        harness
            .get_by_label("Revisar limpeza…")
            .accesskit_node()
            .is_disabled()
    );
    capture(&mut harness, "cleanup-partial-failure");
}

fn finish_cleanup(harness: &mut DesktopHarness, events: impl IntoIterator<Item = AppEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    for event in events {
        tx.send(event).unwrap();
    }
    harness.state_mut().clean_rx = Some(rx);
    harness.run();
}

#[test]
fn desktop_visual_disk_analysis_accessibility() {
    disk_analysis(|_, _| {});
}

#[test]
fn desktop_visual_cleanup_accessibility() {
    cleanup_preview(|_, _| {});
}

#[test]
#[ignore = "requires a compatible wgpu adapter; see tests/snapshots/README.md"]
fn desktop_visual_snapshots() {
    let mut results = egui_kittest::SnapshotResults::new();
    let options = egui_kittest::SnapshotOptions::new()
        .output_path(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/snapshots/desktop"
        ))
        .threshold(0.6)
        .max_failed_pixels(10);
    let export_dir = std::env::var_os("ACARI_SCREENSHOT_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &export_dir {
        std::fs::create_dir_all(dir).unwrap();
    }

    let mut capture = |harness: &mut DesktopHarness, name: &str| {
        let image = harness.render().expect("render desktop with wgpu");
        if let Some(dir) = &export_dir {
            image.save(dir.join(format!("{name}.png"))).unwrap();
        }
        results.add(egui_kittest::try_image_snapshot_options(
            &image, name, &options,
        ));
    };
    disk_analysis(&mut capture);
    cleanup_preview(&mut capture);
}
