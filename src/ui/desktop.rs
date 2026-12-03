use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::application::cleaner::{self, CleanMode};
use crate::application::commands::prepare_targets;
use crate::config::target_config;
use crate::domain::{AppEvent, CleanTarget};
use crate::infrastructure::disk_scan::{self, DiskNode, ScanProgress};

#[derive(Default, PartialEq)]
enum Page {
    #[default]
    Disk,
    Cleanup,
    Projects,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum ChartStyle {
    #[default]
    Treemap,
    Bars,
    Sunburst,
}

enum Message {
    Progress(ScanProgress),
    Finished(Result<DiskNode, String>),
}

pub fn run_desktop() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Acarí — Disk Analyzer",
        options,
        Box::new(|creation| {
            configure_desktop_style(&creation.egui_ctx);
            Ok(Box::<DesktopApp>::default())
        }),
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))
}

fn configure_desktop_style(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(12.0, 10.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.interact_size = Vec2::new(32.0, 32.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(13.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(24.0));
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(24, 29, 33);
    style.visuals.window_fill = Color32::from_rgb(31, 38, 42);
    style.visuals.override_text_color = Some(Color32::from_rgb(228, 233, 231));
    style.visuals.selection.bg_fill = Color32::from_rgb(38, 91, 83);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(144, 219, 195));
    ctx.set_global_style(style);
}

struct DesktopApp {
    project_config: target_config::TargetConfig,
    project_root_input: String,
    project_root_status: String,
    path: String,
    tree: Option<DiskNode>,
    current: Vec<usize>,
    selected: Option<PathBuf>,
    rx: Option<Receiver<Message>>,
    progress: ScanProgress,
    error: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    mounts: Vec<PathBuf>,
    page: Page,
    targets: Vec<(CleanTarget, u64, u64, bool)>,
    incomplete_scan_targets: HashSet<String>,
    target_scan_progress: HashMap<(String, String), (u64, u64)>,
    target_rx: Option<tokio::sync::mpsc::UnboundedReceiver<AppEvent>>,
    target_scan_cancel: Option<Arc<AtomicBool>>,
    clean_rx: Option<tokio::sync::mpsc::UnboundedReceiver<AppEvent>>,
    clean_cancel: Option<cleaner::CancellationToken>,
    target_scan_done: bool,
    target_scan_busy: bool,
    dry_run: bool,
    confirm_clean: bool,
    confirmation_snapshot: Option<(Vec<(CleanTarget, PathBuf)>, bool)>,
    cleanup_status: String,
    cleanup_errors: Vec<String>,
    search: String,
    sort_largest_first: bool,
    cleanup_search: String,
    cleanup_sort_by_size: bool,
    allocated_size: bool,
    chart_style: ChartStyle,
}

impl Default for DesktopApp {
    fn default() -> Self {
        Self::new(
            target_config::load_config(),
            dirs::home_dir().unwrap_or_default().display().to_string(),
            disk_scan::mounted_roots(),
        )
    }
}

impl DesktopApp {
    fn new(
        project_config: target_config::TargetConfig,
        path: String,
        mounts: Vec<PathBuf>,
    ) -> Self {
        Self {
            project_config,
            project_root_input: String::new(),
            project_root_status: String::new(),
            path,
            tree: None,
            current: Vec::new(),
            selected: None,
            rx: None,
            progress: ScanProgress {
                entries: 0,
                bytes: 0,
            },
            error: None,
            cancel: None,
            mounts,
            page: Page::Disk,
            targets: Vec::new(),
            incomplete_scan_targets: HashSet::new(),
            target_scan_progress: HashMap::new(),
            target_rx: None,
            target_scan_cancel: None,
            clean_rx: None,
            clean_cancel: None,
            target_scan_done: false,
            target_scan_busy: false,
            dry_run: false,
            confirm_clean: false,
            confirmation_snapshot: None,
            cleanup_status: String::new(),
            cleanup_errors: Vec::new(),
            search: String::new(),
            sort_largest_first: true,
            cleanup_search: String::new(),
            cleanup_sort_by_size: true,
            allocated_size: false,
            chart_style: ChartStyle::default(),
        }
    }

    fn draw_project_roots(&mut self, ui: &mut egui::Ui) {
        ui.heading("Raízes de projetos");
        ui.label("Escolha onde ficam seus projetos. Sem raízes, os artefatos de projetos não entram no relatório. Nada é adicionado automaticamente.");
        let cfg = self.project_config.clone();
        for root in &cfg.project_scan.roots {
            ui.horizontal_wrapped(|ui| {
                ui.label(root);
                if ui
                    .add_enabled(self.rx.is_none(), egui::Button::new("Analisar pasta"))
                    .clicked()
                {
                    self.path = root.clone();
                    self.page = Page::Disk;
                    self.start_scan();
                }
                if ui.button("Remover da configuração").clicked() {
                    self.save_project_root(root, false);
                }
            });
        }
        if cfg.project_scan.roots.is_empty() {
            ui.colored_label(
                Color32::YELLOW,
                "Projetos: não varridos — nenhuma raiz configurada.",
            );
        }
        ui.separator();
        ui.label("Pasta de projetos");
        ui.text_edit_singleline(&mut self.project_root_input);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Escolher pasta…").clicked()
                && let Some(path) = rfd::FileDialog::new().pick_folder()
            {
                self.project_root_input = path.display().to_string();
            }
            if ui.button("Adicionar raiz").clicked() {
                self.save_project_root(&self.project_root_input.clone(), true);
            }
        });
        if let Some(home) = dirs::home_dir() {
            for path in target_config::suggested_project_roots(&home) {
                let root = path.display().to_string();
                if !cfg.project_scan.roots.contains(&root)
                    && ui.button(format!("Adicionar sugestão: {root}")).clicked()
                {
                    self.save_project_root(&root, true);
                }
            }
        }
        ui.label("Adicionar/remover raízes apenas altera a configuração. A análise da pasta é somente leitura; use acari project scan para revisar artefatos de projetos.");
        ui.label(&self.project_root_status);
    }

    fn save_project_root(&mut self, root: &str, add: bool) {
        let result = (|| -> anyhow::Result<()> {
            let mut cfg = target_config::load_config();
            if add {
                cfg.add_project_root(root)?;
            } else {
                cfg.remove_project_root(root);
            }
            target_config::save_config(&cfg)?;
            self.project_config = cfg;
            Ok(())
        })();
        self.project_root_status = match result {
            Ok(()) => "Configuração salva. Nenhum arquivo removido.".into(),
            Err(error) => format!("Não foi possível salvar: {error}"),
        };
    }

    fn start_scan(&mut self) {
        let root = PathBuf::from(self.path.trim());
        let io_priority = target_config::load_config().scan.io_priority;
        let (tx, rx) = mpsc::channel();
        let (progress_tx, progress_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        thread::spawn(move || {
            let result = disk_scan::scan_tree_cancellable_with_priority(
                &root,
                Some(progress_tx),
                Some(worker_cancel),
                io_priority,
            )
            .map_err(|e| e.to_string());
            let _ = tx.send(Message::Finished(result));
        });
        // Bridge progress and completion without blocking egui's frame loop.
        let (ui_tx, ui_rx) = mpsc::channel();
        let progress_ui_tx = ui_tx.clone();
        thread::spawn(move || {
            loop {
                match progress_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(progress) => {
                        let _ = progress_ui_tx.send(Message::Progress(progress));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        let finish_tx = ui_tx.clone();
        thread::spawn(move || {
            if let Ok(message) = rx.recv() {
                let _ = finish_tx.send(message);
            }
        });
        self.rx = Some(ui_rx);
        self.cancel = Some(cancel);
        self.tree = None;
        self.current.clear();
        self.error = None;
    }

    fn current_node(&self) -> Option<&DiskNode> {
        let mut node = self.tree.as_ref()?;
        for &index in &self.current {
            node = node.children.get(index)?;
        }
        Some(node)
    }

    fn start_target_scan(&mut self) {
        self.cleanup_errors.clear();
        let config = target_config::load_config();
        let targets = prepare_targets(&[], &[], &config.custom_targets);
        if targets.is_empty() {
            self.cleanup_status = "Nenhum alvo configurado.".into();
            return;
        }
        // Cleanup execution removes everything under each selected target;
        // don't apply scan-only excludes to its preview or the confirmation
        // would understate the affected scope.
        let cancel = Arc::new(AtomicBool::new(false));
        let (_, rx, _) = crate::application::commands::start_scan_cancellable(
            targets.clone(),
            Vec::new(),
            config.scan.io_priority,
            false,
            Arc::clone(&cancel),
        );
        self.targets = targets
            .into_iter()
            .map(|target| (target, 0, 0, false))
            .collect();
        self.incomplete_scan_targets.clear();
        self.target_scan_progress = self
            .targets
            .iter()
            .map(|(target, _, _, _)| {
                (
                    (
                        target.name.to_string(),
                        target.resolved_path().to_string_lossy().into_owned(),
                    ),
                    (0, 0),
                )
            })
            .collect();
        self.target_rx = Some(rx);
        self.target_scan_cancel = Some(cancel);
        self.target_scan_done = false;
        self.target_scan_busy = true;
        self.confirm_clean = false;
        self.confirmation_snapshot = None;
        self.cleanup_status = "Verificando alvos…".into();
    }

    fn poll_target_events(&mut self, ctx: &egui::Context) {
        if self.target_scan_busy || self.clean_rx.is_some() {
            // Tokio workers send through an unbounded channel; keep the UI
            // repainting while a worker is active so progress and disconnect
            // recovery are observed even if no further event arrives.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(rx) = &mut self.target_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    AppEvent::ScanProgress {
                        target_name,
                        target_path,
                        bytes_found,
                        files_scanned,
                    } => {
                        self.target_scan_progress.insert(
                            (target_name.clone(), target_path.clone()),
                            (bytes_found, files_scanned),
                        );
                        for row in self.targets.iter_mut().filter(|row| {
                            target_matches_scan_result(&row.0, &target_name, &target_path)
                        }) {
                            row.1 = bytes_found;
                            row.2 = files_scanned;
                        }
                    }
                    AppEvent::TargetCompleted {
                        target_name,
                        target_path,
                        total_bytes,
                        files_scanned,
                        scan_errors,
                    } => {
                        self.target_scan_progress
                            .remove(&(target_name.clone(), target_path.clone()));
                        if scan_errors > 0 {
                            self.incomplete_scan_targets.insert(target_path.clone());
                        }
                        for row in self.targets.iter_mut().filter(|row| {
                            target_matches_scan_result(&row.0, &target_name, &target_path)
                        }) {
                            row.1 = total_bytes;
                            row.2 = files_scanned;
                        }
                    }
                    AppEvent::ScanFinished => {
                        self.target_scan_busy = false;
                        let cancelled = self.target_scan_cancel.as_ref().is_some_and(|cancel| {
                            cancel.load(std::sync::atomic::Ordering::Relaxed)
                        });
                        self.target_scan_done = !cancelled;
                        self.cleanup_status = if cancelled {
                            "Verificação cancelada; execute um novo scan para habilitar a limpeza."
                                .into()
                        } else if self.incomplete_scan_targets.is_empty() {
                            "Verificação concluída.".into()
                        } else {
                            format!(
                                "Verificação incompleta para {} alvo(s); eles não poderão ser limpos até uma nova verificação bem-sucedida.",
                                self.incomplete_scan_targets.len()
                            )
                        };
                        self.target_rx = None;
                        self.target_scan_cancel = None;
                        self.target_scan_progress.clear();
                        break;
                    }
                    _ => {}
                }
            }
        }
        if self.target_rx.as_ref().is_some_and(|rx| rx.is_closed()) && self.target_scan_busy {
            self.target_rx = None;
            self.target_scan_cancel = None;
            self.target_scan_progress.clear();
            self.target_scan_busy = false;
            self.target_scan_done = false;
            self.cleanup_status =
                "A verificação foi interrompida antes de concluir; execute-a novamente.".into();
        }
        if let Some(rx) = &mut self.clean_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    AppEvent::CleaningFinished {
                        reclaimed_bytes,
                        errors,
                        cancelled,
                        volume_free_changes,
                        ..
                    } => {
                        self.cleanup_status = if !self.dry_run
                            && self.targets.iter().any(|(target, _, _, selected)| {
                                *selected && !target.has_measured_cleanup()
                            }) {
                            format!(
                                "Operação concluída; tamanho removido não medido. Erros: {errors}{}.",
                                if cancelled { " (cancelada)" } else { "" }
                            )
                        } else {
                            format!(
                                "{}{}; {} erros{}.",
                                if self.dry_run {
                                    "Simulação — estimativa (não é promessa de espaço livre): "
                                } else {
                                    "Limpeza — removidos (tamanho lógico): "
                                },
                                crate::domain::format_bytes(reclaimed_bytes),
                                errors,
                                if cancelled { " (cancelada)" } else { "" }
                            )
                        };
                        let volumes = crate::i18n::msg::volume_free_changes(
                            crate::i18n::Language::Portuguese,
                            &volume_free_changes,
                        );
                        if !volumes.is_empty() {
                            self.cleanup_status.push_str(&format!(" {volumes}."));
                        }
                        if !self.dry_run {
                            let estimate: u64 = self
                                .targets
                                .iter()
                                .filter(|(_, _, _, selected)| *selected)
                                .map(|(_, bytes, _, _)| *bytes)
                                .sum();
                            if estimate > 0 {
                                self.cleanup_status.push_str(&format!(
                                    " Estimativa inicial: {}.",
                                    crate::domain::format_bytes(estimate)
                                ));
                            }
                            self.invalidate_target_scan();
                            self.cleanup_status
                                .push_str(" Verifique os alvos novamente antes de outra limpeza.");
                        }
                        self.clean_rx = None;
                        self.clean_cancel = None;
                        break;
                    }
                    AppEvent::TargetCleaned {
                        target_name,
                        error_detail,
                        failed_paths,
                        failed_bytes,
                        failed_paths_total,
                        ..
                    } => {
                        if let Some(detail) = error_detail {
                            self.cleanup_errors.push(format!("{target_name}: {detail}"));
                        }
                        if !failed_paths.is_empty() {
                            let sample = if failed_paths_total > failed_paths.len() as u64 {
                                format!(" ({} / {failed_paths_total})", failed_paths.len())
                            } else {
                                String::new()
                            };
                            self.cleanup_errors.push(format!(
                                "{target_name}: {failed_bytes} bytes{sample} · {}",
                                failed_paths
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if self
            .clean_rx
            .as_ref()
            .is_some_and(|rx| rx.is_closed() && rx.is_empty())
        {
            self.clean_rx = None;
            self.clean_cancel = None;
            self.invalidate_target_scan();
            self.cleanup_status =
                "A limpeza foi interrompida antes de concluir; verifique o estado dos alvos e execute uma nova verificação."
                    .into();
        }
        if self.target_scan_busy || self.clean_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn invalidate_target_scan(&mut self) {
        self.target_scan_done = false;
        for (_, _, _, selected) in &mut self.targets {
            *selected = false;
        }
    }

    fn selected_target_snapshot(&self) -> (Vec<(CleanTarget, PathBuf)>, bool) {
        let mut targets = self
            .targets
            .iter()
            .filter(|(_, _, _, selected)| *selected)
            .map(|(target, _, _, _)| (target.clone(), target.resolved_path()))
            .collect::<Vec<_>>();
        targets.sort_by(|(left_target, left_path), (right_target, right_path)| {
            left_target
                .name
                .cmp(&right_target.name)
                .then_with(|| left_target.path.cmp(&right_target.path))
                .then_with(|| left_path.cmp(right_path))
        });
        (targets, self.dry_run)
    }

    fn begin_clean(&mut self) {
        if self.confirmation_snapshot.as_ref() != Some(&self.selected_target_snapshot()) {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status =
                "A seleção ou o modo de execução mudou; revise e confirme novamente.".into();
            return;
        }
        if !self.target_scan_done || self.target_scan_busy {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status =
                "Verifique os alvos novamente antes de confirmar a limpeza.".into();
            return;
        }
        let selected_rows: Vec<_> = self
            .targets
            .iter()
            .filter(|(_, _, _, selected)| *selected)
            .collect();
        if selected_rows.iter().any(|(target, _, _, _)| {
            !desktop_cleanup_supported(target)
                || scan_target_is_incomplete(target, &self.incomplete_scan_targets)
        }) {
            self.cleanup_status = "A seleção contém alvos incompatíveis ou com verificação incompleta; revise-a antes de continuar.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let selected: Vec<_> = selected_rows
            .into_iter()
            .map(|(target, bytes, files, _)| (target.clone(), *bytes, *files))
            .collect();
        if selected.is_empty() {
            self.cleanup_status = "Selecione um alvo compatível com a limpeza desktop.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        if selected.iter().enumerate().any(|(index, (target, _, _))| {
            selected[index + 1..]
                .iter()
                .any(|(other, _, _)| cleanup_targets_overlap(target, other))
        }) {
            self.cleanup_status = "Há caminhos sobrepostos na seleção; execute esses alvos individualmente para evitar prévias e resultados duplicados.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let special_count = selected
            .iter()
            .filter(|(target, _, _)| requires_individual_confirmation(target))
            .count();
        if special_count > 0 && (special_count != 1 || selected.len() != 1) {
            self.cleanup_status =
                "Alvos perigosos/comando devem ser executados individualmente.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = cleaner::new_cancellation_token();
        cleaner::start_background_clean_with_cancel(
            tx.clone(),
            selected,
            if self.dry_run {
                CleanMode::DryRun
            } else {
                CleanMode::Execute
            },
            cancel.clone(),
        );
        self.clean_cancel = Some(cancel);
        self.cleanup_errors.clear();
        self.clean_rx = Some(rx);
        self.confirm_clean = false;
        self.confirmation_snapshot = None;
        self.cleanup_status = if self.dry_run {
            "Executando simulação…"
        } else {
            "Limpando…"
        }
        .into();
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok(Message::Progress(progress)) => self.progress = progress,
                Ok(Message::Finished(Ok(tree))) => {
                    self.tree = Some(tree);
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
                Ok(Message::Finished(Err(error))) => {
                    if error != "scan cancelled" {
                        self.error = Some(error);
                    }
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
            }
        }
        if self.rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

impl eframe::App for DesktopApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scan(ctx);
        self.poll_target_events(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw_ui(ui);
    }
}

impl DesktopApp {
    fn draw_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.confirm_clean
            && self.page == Page::Disk
            && !ctx.egui_wants_keyboard_input()
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.current.pop();
            self.selected = None;
        }
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("Acarí");
                ui.separator();
                if ui
                    .selectable_label(self.page == Page::Disk, "Análise de disco")
                    .clicked()
                {
                    self.page = Page::Disk;
                }
                if ui
                    .selectable_label(self.page == Page::Cleanup, "Limpeza")
                    .clicked()
                {
                    self.page = Page::Cleanup;
                }
                if ui
                    .selectable_label(self.page == Page::Projects, "Projetos / raízes")
                    .clicked()
                {
                    self.page = Page::Projects;
                }
                if self.project_config.project_scan.roots.is_empty() {
                    ui.colored_label(Color32::YELLOW, "Projetos não varridos — configure raízes");
                }
            });
            ui.add_space(8.0);
            if self.page == Page::Disk {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.path)
                            .desired_width(340.0)
                            .hint_text("Caminho da pasta ou volume"),
                    );
                    if ui.button("Escolher pasta…").clicked()
                        && let Some(path) = rfd::FileDialog::new().pick_folder()
                    {
                        self.path = path.display().to_string();
                    }
                    egui::ComboBox::from_id_salt("mounts")
                        .selected_text("Volumes montados")
                        .show_ui(ui, |ui| {
                            for mount in &self.mounts {
                                if ui
                                    .selectable_label(false, mount.display().to_string())
                                    .clicked()
                                {
                                    self.path = mount.display().to_string();
                                }
                            }
                        })
                        .response
                        .accessible_name("Volumes montados");
                    if ui
                        .add_enabled(self.rx.is_none(), egui::Button::new("Analisar"))
                        .clicked()
                    {
                        self.start_scan();
                    }
                });
                ui.add_space(8.0);
            }
        });

        if self.page == Page::Cleanup {
            egui::Panel::bottom("cleanup-selection-summary").show(ui, |ui| {
                ui.add_space(8.0);
                let (count, bytes) = self
                    .targets
                    .iter()
                    .filter(|row| row.3)
                    .fold((0_usize, 0_u64), |(count, bytes), row| {
                        (count + 1, bytes.saturating_add(row.1))
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("{count} alvos selecionados"));
                    ui.label(format!(
                        "Estimativa: {}",
                        crate::domain::format_bytes(bytes)
                    ));
                    ui.checkbox(&mut self.dry_run, "Simular sem remover arquivos");
                    if ui
                        .add_enabled(
                            count > 0
                                && self.target_scan_done
                                && !self.target_scan_busy
                                && self.clean_rx.is_none(),
                            egui::Button::new("Revisar limpeza…"),
                        )
                        .clicked()
                    {
                        self.confirmation_snapshot = Some(self.selected_target_snapshot());
                        self.confirm_clean = true;
                    }
                });
                ui.add_space(8.0);
            });
        }

        egui::CentralPanel::default().frame(egui::Frame::central_panel(ui.style()).inner_margin(18)).show(ui, |ui| {
            if self.page == Page::Projects {
                egui::ScrollArea::vertical().show(ui, |ui| self.draw_project_roots(ui));
                return;
            }
            if self.page == Page::Cleanup {
                ui.heading("Limpeza de alvos conhecidos");
                ui.label("Revise estimativas e escopos antes de remover dados. A análise de disco permanece somente leitura.");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!self.target_scan_busy && self.clean_rx.is_none(), egui::Button::new("Verificar alvos")).clicked() { self.start_target_scan(); }
                    if ui.add_enabled(self.target_scan_busy, egui::Button::new("Cancelar verificação")).clicked()
                        && let Some(cancel) = &self.target_scan_cancel
                    {
                        cancel.store(true, Ordering::Relaxed);
                        self.cleanup_status = "Cancelando verificação; uma consulta de sistema em andamento pode concluir antes da interrupção…".into();
                    }
                    if self.clean_rx.is_some()
                        && ui.button("Cancelar limpeza").clicked()
                        && let Some(cancel) = &self.clean_cancel
                    {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        self.cleanup_status = "Cancelando limpeza… itens já removidos não podem ser restaurados.".into();
                    }
                });
                if !self.cleanup_status.is_empty() {
                    egui::Frame::group(ui.style()).inner_margin(12).show(ui, |ui| {
                        ui.strong(if self.clean_rx.is_some() || self.target_scan_busy { "Em andamento" } else { "Última operação" });
                        ui.label(&self.cleanup_status);
                        if !self.cleanup_errors.is_empty() {
                            ui.collapsing(format!("Detalhes de {} falha(s)", self.cleanup_errors.len()), |ui| {
                                egui::ScrollArea::vertical().id_salt("cleanup-failures").max_height(100.0).show(ui, |ui| {
                                    for error in &self.cleanup_errors { ui.label(error); }
                                });
                            });
                        }
                    });
                }
                if !self.targets.is_empty() && !self.target_scan_done && !self.target_scan_busy {
                    ui.colored_label(
                        Color32::YELLOW,
                        "Preview expirado ou indisponível — verifique os alvos para habilitar a seleção.",
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.cleanup_search).desired_width(260.0).hint_text("Filtrar por nome ou caminho"));
                    if ui.button(if self.cleanup_sort_by_size { "Maior primeiro" } else { "Nome A–Z" }).clicked() { self.cleanup_sort_by_size = !self.cleanup_sort_by_size; }
                    if ui.add_enabled(self.target_scan_done && !self.target_scan_busy, egui::Button::new("Selecionar visíveis")).clicked() {
                        for target in self.targets.iter_mut().filter(|row| cleanup_matches(row, &self.cleanup_search)) {
                            if desktop_cleanup_supported(&target.0)
                                && !requires_individual_confirmation(&target.0)
                                && !scan_target_is_incomplete(&target.0, &self.incomplete_scan_targets)
                            { target.3 = true; }
                        }
                    }
                    if ui.button("Limpar seleção").clicked() {
                        for target in self.targets.iter_mut().filter(|row| cleanup_matches(row, &self.cleanup_search)) { target.3 = false; }
                    }
                });
                let mut visible: Vec<usize> = (0..self.targets.len())
                    .filter(|&index| cleanup_matches(&self.targets[index], &self.cleanup_search))
                    .collect();
                if self.cleanup_sort_by_size {
                    visible.sort_by_key(|&index| std::cmp::Reverse(self.targets[index].1));
                } else {
                    visible.sort_by_key(|&index| self.targets[index].0.name.to_lowercase());
                }
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("cleanup-target-table").num_columns(3).striped(true)
                         .min_col_width(160.0).max_col_width((ui.available_width() - 36.0) / 3.0)
                        .spacing(Vec2::new(18.0, 18.0)).show(ui, |ui| {
                    ui.strong("Alvo e escopo");
                    ui.strong("Estimativa");
                    ui.strong("Estado / risco");
                    ui.end_row();
                    for index in visible {
                        let (target, bytes, files, selected) = &mut self.targets[index];
                        let scan_incomplete = scan_target_is_incomplete(target, &self.incomplete_scan_targets);
                        ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            let selection = ui.add_enabled_ui(
                                cleanup_target_selectable(
                                    target,
                                    self.target_scan_done,
                                    self.target_scan_busy,
                                    scan_incomplete,
                                ),
                                |ui| ui.checkbox(selected, ""),
                            ).inner;
                            selection.labelled_by(ui.strong(target.name.as_ref()).id);
                        });
                        ui.label(target.description.as_ref());
                        ui.small(target.path.as_ref()).on_hover_text(target.resolved_path().display().to_string());
                        ui.small(format!("Escopo: {}", cleanup_scope_label(target)));
                        });
                        ui.vertical(|ui| {
                            ui.label(cleanup_metrics_label(
                                target,
                                *bytes,
                                *files,
                                scan_incomplete,
                            ));
                        if self.target_scan_busy {
                            let progress_key = (
                                target.name.to_string(),
                                target.resolved_path().to_string_lossy().into_owned(),
                            );
                            if let Some((progress_bytes, progress_files)) =
                                self.target_scan_progress.get(&progress_key)
                            {
                                if *progress_bytes == 0 && *progress_files == 0 {
                                    ui.small("Verificando alvo…");
                                } else {
                                    ui.small(format!(
                                        "Lidos: {progress_files} arquivos · {}",
                                        crate::domain::format_bytes(*progress_bytes)
                                    ));
                                }
                            }
                        }
                        });
                        ui.vertical(|ui| {
                            if !desktop_cleanup_supported(target) { ui.colored_label(Color32::GRAY, "Indisponível").on_hover_text("Não compatível com execução segura na UI"); }
                            else if target.is_command() { ui.colored_label(Color32::YELLOW, "Comando · individual"); }
                            else if target.is_dangerous() { ui.colored_label(Color32::LIGHT_RED, "Risco · individual"); }
                            else if target.is_custom() { ui.colored_label(Color32::YELLOW, "Personalizado · individual"); }
                            else { ui.label("Padrão"); }
                            if scan_incomplete { ui.colored_label(Color32::LIGHT_RED, "Verificação incompleta · bloqueado"); }
                            if target.requires_sudo { ui.small("Somente relatório (administrador)"); }
                        });
                        ui.end_row();
                    }
                    });
                });
                if self.confirm_clean {
                    let mut confirm = false;
                    let available_width = ui.available_width();
                    let available_height = ui.available_height();
                    let modal = egui::Modal::new(ui.make_persistent_id("cleanup-confirmation"))
                        .show(&ctx, |ui| {
                            ui.set_width(460.0_f32.min(available_width - 64.0).max(240.0));
                            ui.heading(if self.dry_run { "Revisar simulação" } else { "Confirmar limpeza" });
                            ui.separator();
                            egui::ScrollArea::vertical().id_salt("confirmation-review")
                                .max_height((available_height - 200.0).max(120.0)).show(ui, |ui| {
                            let count = self.targets.iter().filter(|(_, _, _, selected)| *selected).count();
                            ui.label(format!("{} {} alvo(s) selecionado(s).", if self.dry_run { "Simular" } else { "Limpar" }, count));
                            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                                for (target, bytes, files, _) in self.targets.iter().filter(|(_, _, _, selected)| *selected) {
                                    ui.strong(target.name.as_ref());
                                    ui.label(format!(
                                        "{} · {} · {}",
                                        target.resolved_path().display(),
                                        cleanup_scope_label(target),
                                        cleanup_metrics_label(
                                            target,
                                            *bytes,
                                            *files,
                                            scan_target_is_incomplete(
                                                target,
                                                &self.incomplete_scan_targets,
                                            ),
                                        )
                                    ));
                                }
                            });
                            let special = self.targets.iter().filter(|(target, _, _, selected)| *selected && requires_individual_confirmation(target)).collect::<Vec<_>>();
                            if let Some((target, _, _, _)) = special.first() {
                                ui.colored_label(Color32::LIGHT_RED, format!("Operação especial: {}", target.name));
                                ui.label(target.description.as_ref());
                                ui.label(format!("Escopo: {}", target.resolved_path().display()));
                                if let Some((_, bytes, files, _)) = self.targets.iter().find(|(candidate, _, _, selected)| *selected && candidate.name == target.name) {
                                    ui.label(format!(
                                        "Prévia: {}",
                                        cleanup_metrics_label(
                                            target,
                                            *bytes,
                                            *files,
                                            scan_target_is_incomplete(
                                                target,
                                                &self.incomplete_scan_targets,
                                            ),
                                        )
                                    ));
                                }
                                ui.label(if target.requires_sudo { "Este alvo requer privilégio; somente relatório." } else if target.is_custom() { "Este caminho personalizado vem da sua configuração e pode conter dados únicos." } else { "Esta operação pode remover dados não regeneráveis." });
                            }
                             ui.label(if self.dry_run { "A simulação não remove arquivos. Revise os alvos e seus escopos." } else { "A limpeza é irreversível. Revise os alvos e seus escopos antes de confirmar." });
                            });
                            ui.separator();
                            ui.horizontal(|ui| {
                                if ui.button(if self.dry_run { "Executar simulação" } else { "Confirmar limpeza" }).clicked() { confirm = true; }
                                if ui.button("Cancelar").clicked() {
                                    self.confirm_clean = false;
                                    self.confirmation_snapshot = None;
                                }
                            });
                        });
                    if modal.should_close() {
                        self.confirm_clean = false;
                        self.confirmation_snapshot = None;
                    } else if confirm { self.begin_clean(); }
                }
                return;
            }
            if let Some(error) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
            if self.rx.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Analisando… {} itens, {} bytes",
                        self.progress.entries, self.progress.bytes
                    ));
                });
                if ui.button("Cancelar análise").clicked()
                    && let Some(cancel) = &self.cancel
                {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            if self.tree.is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(90.0);
                    ui.heading("Entenda o que ocupa espaço");
                    ui.label(
                        "Escolha um volume montado ou uma pasta para explorar o uso de disco.",
                    );
                    ui.label("A análise é somente leitura; nenhum arquivo será removido.");
                });
                return;
            }
            let root = self.tree.as_ref().unwrap();
            egui::Panel::right("selection-details")
                .default_size(285.0)
                .resizable(true)
                .show(ui, |ui| {
                    ui.heading("Detalhes");
                    if let Some(path) = &self.selected {
                        if let Some(node) = self.tree.as_ref().and_then(|tree| find_node(tree, path)) {
                            ui.label(if node.is_dir { "Diretório" } else { "Arquivo" });
                            ui.strong(&node.name);
                            ui.label(path.display().to_string());
                            ui.separator();
                            let node_size = node_bytes(node, self.allocated_size);
                            let root_size = node_bytes(root, self.allocated_size);
                            ui.heading(crate::domain::format_bytes(node_size));
                            ui.label(if self.allocated_size { "Tamanho alocado" } else { "Tamanho aparente" });
                            let share = if root_size > 0 { node_size as f64 * 100.0 / root_size as f64 } else { 0.0 };
                            ui.label(format!("{share:.2}% da análise"));
                            if node.is_dir { ui.label(format!("{} itens diretos", node.children.len())); }
                        }
                    } else {
                        ui.label("Selecione um bloco para ver os detalhes.");
                    }
                    ui.separator();
                    ui.label("Esc volta um nível na análise.");
                    ui.label("A análise não remove arquivos.");
                });
            ui.horizontal(|ui| {
                let mut breadcrumb_depth = None;
                if ui.button("Início").clicked() {
                    self.current.clear();
                }
                let mut node = root;
                for (depth, &index) in self.current.iter().enumerate() {
                    if let Some(child) = node.children.get(index) {
                        ui.label("›");
                        if ui.button(&child.name).clicked() {
                            breadcrumb_depth = Some(depth + 1);
                        }
                        node = child;
                    }
                }
                if let Some(depth) = breadcrumb_depth {
                    apply_breadcrumb_navigation(&mut self.current, depth);
                }
                ui.separator();
                ui.label(format!(
                    "{} itens · {}",
                    self.progress.entries, crate::domain::format_bytes(node_bytes(root, self.allocated_size))
                ));
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(220.0).hint_text("Filtrar itens deste diretório…"));
                egui::ComboBox::from_id_salt("disk-order")
                    .selected_text(if self.sort_largest_first { "Maior primeiro" } else { "Nome A–Z" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.sort_largest_first, true, "Maior primeiro");
                        ui.selectable_value(&mut self.sort_largest_first, false, "Nome A–Z");
                    })
                    .response
                    .accessible_name("Ordenação dos itens");
                ui.checkbox(&mut self.allocated_size, "Tamanho alocado");
                if ui.add_enabled(!self.current.is_empty(), egui::Button::new("Voltar um nível")).clicked() { self.current.pop(); }
            });
            ui.horizontal(|ui| {
                ui.label("Visualização");
                ui.selectable_value(&mut self.chart_style, ChartStyle::Treemap, "Treemap");
                ui.selectable_value(&mut self.chart_style, ChartStyle::Bars, "Barras");
                ui.selectable_value(&mut self.chart_style, ChartStyle::Sunburst, "Sunburst");
            });
            let selected = self.selected.clone();
            let current = self.current_node().unwrap_or(root).clone();
            let mut navigate = None;
            let rect = ui.available_rect_before_wrap();
            let children = visible_children(&current, &self.search, self.sort_largest_first, self.allocated_size);
            if children.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(if self.search.trim().is_empty() { "Este diretório não contém itens para exibir." } else { "Nenhum item corresponde à busca." });
                });
                return;
            }
            match self.chart_style {
                ChartStyle::Treemap => draw_treemap(ui, &children, rect, &selected, &mut navigate, &mut self.selected, self.allocated_size),
                ChartStyle::Bars => draw_bars(ui, &children, rect, &selected, &mut navigate, &mut self.selected, self.allocated_size),
                ChartStyle::Sunburst => draw_sunburst(ui, &children, rect, &selected, &mut navigate, &mut self.selected, self.allocated_size),
            }
            if let Some(path) = navigate
                && let Some(indices) = indices_for_path(root, &path)
            {
                self.current = indices;
            }
        });
    }
}

fn find_child_indices(node: &DiskNode, path: &std::path::Path, indices: &mut Vec<usize>) -> bool {
    if node.path == path {
        return true;
    }
    for (index, child) in node.children.iter().enumerate() {
        indices.push(index);
        if find_child_indices(child, path, indices) {
            return true;
        }
        indices.pop();
    }
    false
}

fn indices_for_path(root: &DiskNode, path: &std::path::Path) -> Option<Vec<usize>> {
    let mut indices = Vec::new();
    find_child_indices(root, path, &mut indices).then_some(indices)
}

fn apply_breadcrumb_navigation(current: &mut Vec<usize>, depth: usize) {
    current.truncate(depth);
}

fn cleanup_matches(row: &(CleanTarget, u64, u64, bool), query: &str) -> bool {
    let query = query.trim();
    query.is_empty()
        || row.0.name.to_lowercase().contains(&query.to_lowercase())
        || row.0.path.to_lowercase().contains(&query.to_lowercase())
}

fn cleanup_metrics_label(
    target: &CleanTarget,
    bytes: u64,
    entries: u64,
    scan_incomplete: bool,
) -> String {
    if target.is_command() {
        if scan_incomplete {
            return "estimativa indisponível · consulta incompleta".into();
        }
        if target.name == "Time Machine Local Snapshots" && (bytes > 0 || entries > 0) {
            return format!(
                "estimativa indicativa (máx. solicitado) {} · {entries} snapshots",
                crate::domain::format_bytes(bytes)
            );
        }
        if target.name == "Apt Autoremove" && (bytes > 0 || entries > 0) {
            return format!(
                "estimativa aproximada {} · {entries} pacotes",
                crate::domain::format_bytes(bytes)
            );
        }
        if target.name == "Journalctl Vacuum" && (bytes > 0 || entries > 0) {
            return format!(
                "estimativa máxima indicativa {} · arquivos arquivados apenas",
                crate::domain::format_bytes(bytes)
            );
        }
        if target.name == "iOS Simulators Reset" && (bytes > 0 || entries > 0) {
            return format!(
                "dados encontrados {} · liberação real pode variar · {entries} arquivos",
                crate::domain::format_bytes(bytes)
            );
        }
        if bytes == 0 && entries == 0 {
            "nenhum item ou espaço recuperável (estimativa válida: 0 bytes)".into()
        } else {
            format!(
                "estimativa {} · {entries} itens",
                crate::domain::format_bytes(bytes)
            )
        }
    } else if std::fs::symlink_metadata(target.resolved_path())
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        "1 link simbólico · destino preservado · bytes do destino não contabilizados".into()
    } else if scan_incomplete {
        format!(
            "estimativa parcial · {} · {entries} arquivos",
            crate::domain::format_bytes(bytes)
        )
    } else {
        format!(
            "{} · {entries} arquivos",
            crate::domain::format_bytes(bytes)
        )
    }
}

fn target_matches_scan_result(target: &CleanTarget, name: &str, path: &str) -> bool {
    target.name == name && target.resolved_path().to_string_lossy() == path
}

fn scan_target_is_incomplete(target: &CleanTarget, incomplete: &HashSet<String>) -> bool {
    incomplete.contains(&target.resolved_path().to_string_lossy().into_owned())
}

fn cleanup_target_selectable(
    target: &CleanTarget,
    scan_done: bool,
    scan_busy: bool,
    scan_incomplete: bool,
) -> bool {
    scan_done && !scan_busy && desktop_cleanup_supported(target) && !scan_incomplete
}

fn cleanup_scope_label(target: &CleanTarget) -> &'static str {
    if target.is_command() {
        return "operação do sistema/comando; sem remoção direta de caminhos exibidos";
    }
    match std::fs::symlink_metadata(target.resolved_path()) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            "o link simbólico será removido; o destino será preservado"
        }
        Ok(metadata) if metadata.is_dir() && target.delete_entire => {
            "todo o conteúdo e a pasta raiz serão removidos"
        }
        Ok(metadata) if metadata.is_dir() => {
            "o conteúdo será removido; a pasta raiz será preservada"
        }
        Ok(_) => "o arquivo-alvo será removido",
        Err(_) => "o caminho não existe; nada será removido",
    }
}

fn cleanup_targets_overlap(left: &CleanTarget, right: &CleanTarget) -> bool {
    if left.is_command() || right.is_command() {
        return false;
    }
    let left_path = canonicalize_for_overlap(&left.resolved_path());
    let right_path = canonicalize_for_overlap(&right.resolved_path());
    left_path == right_path
        || left_path.starts_with(&right_path)
        || right_path.starts_with(&left_path)
}

fn canonicalize_for_overlap(path: &std::path::Path) -> PathBuf {
    let normalized = normalize_overlap_path(path);
    let mut unresolved = normalized.as_path();
    let mut suffix = Vec::new();
    loop {
        if let Ok(mut canonical) = std::fs::canonicalize(unresolved) {
            for component in suffix.iter().rev() {
                canonical.push(component);
            }
            return normalize_overlap_path(&canonical);
        }
        let Some(file_name) = unresolved.file_name() else {
            return normalized;
        };
        suffix.push(file_name.to_os_string());
        let Some(parent) = unresolved.parent() else {
            return normalized;
        };
        unresolved = parent;
    }
}

fn normalize_overlap_path(path: &std::path::Path) -> PathBuf {
    use std::path::Component;

    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !absolute.is_absolute() {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn requires_individual_confirmation(target: &CleanTarget) -> bool {
    target.is_dangerous() || target.is_command() || target.is_custom()
}

fn find_node<'a>(node: &'a DiskNode, path: &std::path::Path) -> Option<&'a DiskNode> {
    if node.path == path {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node(child, path))
}

fn node_bytes(node: &DiskNode, allocated: bool) -> u64 {
    if allocated {
        node.allocated_bytes
    } else {
        node.bytes
    }
}

/// Keep desktop command execution narrower than the CLI's configured targets.
/// Only exact, non-privileged built-in Docker operations are supported. The
/// builder operation is dispatched natively by the cleaner, never via its
/// legacy shell-wrapper definition.
fn desktop_cleanup_supported(target: &CleanTarget) -> bool {
    if !target.is_command() {
        return !target.requires_sudo;
    }
    if target.origin != crate::domain::TargetOrigin::Builtin {
        return false;
    }
    if target.requires_sudo {
        return false;
    }
    matches!(
        (target.name.as_ref(), target.command),
        (
            "Docker Builder Prune",
            [
                "sh",
                "-c",
                "docker buildx ls --format '{{.Name}}' | while IFS= read -r builder; do [ -z \"$builder\" ] || [ \"$builder\" = default ] || docker buildx prune -a -f --builder \"$builder\" || exit; done"
            ]
        )
    )
}

#[allow(clippy::too_many_arguments)]
fn visible_children<'a>(
    node: &'a DiskNode,
    search: &str,
    sort_largest_first: bool,
    allocated_size: bool,
) -> Vec<&'a DiskNode> {
    let query = search.trim().to_lowercase();
    let mut children: Vec<_> = node
        .children
        .iter()
        .filter(|child| {
            query.is_empty()
                || child.name.to_lowercase().contains(&query)
                || child.path.to_string_lossy().to_lowercase().contains(&query)
        })
        .collect();
    if sort_largest_first {
        children.sort_by(|a, b| {
            node_bytes(b, allocated_size)
                .cmp(&node_bytes(a, allocated_size))
                .then_with(|| a.name.cmp(&b.name))
        });
    } else {
        children.sort_by_key(|child| child.name.to_lowercase());
    }
    children
}

fn draw_treemap(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated_size: bool,
) {
    if children.is_empty() {
        return;
    }
    let boxes = squarified_layout(
        rect,
        &children
            .iter()
            .map(|child| node_bytes(child, allocated_size))
            .collect::<Vec<_>>(),
    );
    for (index, child_rect) in boxes {
        let child = children[index];
        let response = ui.allocate_rect(child_rect, Sense::click());
        let is_selected = selected.as_ref() == Some(&child.path);
        let color =
            color_for(&child.name).gamma_multiply(if response.hovered() { 1.12 } else { 1.0 });
        ui.painter().rect_filled(child_rect.shrink(1.0), 3.0, color);
        ui.painter().rect_stroke(
            child_rect.shrink(1.0),
            3.0,
            if is_selected {
                Stroke::new(3.0_f32, Color32::from_rgb(198, 242, 223))
            } else {
                Stroke::new(1.0_f32, Color32::from_gray(30))
            },
            egui::StrokeKind::Inside,
        );
        if child_rect.width() > 44.0 && child_rect.height() > 24.0 {
            let background = egui::Rgba::from(color);
            let luminance =
                0.2126 * background.r() + 0.7152 * background.g() + 0.0722 * background.b();
            // At this luminance black and white offer the same contrast ratio.
            let text_color = if luminance > 0.179 {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            let painter = ui.painter().with_clip_rect(child_rect.shrink(5.0));
            let mut job = egui::text::LayoutJob::simple(
                child.name.clone(),
                egui::FontId::proportional(14.0),
                text_color,
                (child_rect.width() - 14.0).max(1.0),
            );
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let label = painter.layout_job(job);
            painter.galley(child_rect.left_top() + Vec2::splat(7.0), label, text_color);
            if child_rect.height() > 48.0 {
                painter.text(
                    child_rect.left_top() + Vec2::new(7.0, 28.0),
                    egui::Align2::LEFT_TOP,
                    crate::domain::format_bytes(node_bytes(child, allocated_size)),
                    egui::FontId::proportional(13.0),
                    text_color,
                );
            }
        }
        if response.clicked() {
            *selected_path = Some(child.path.clone());
            if child.is_dir {
                *navigate = Some(child.path.clone());
            }
        }
        if response.hovered() {
            response.on_hover_text(format!(
                "{}\n{}",
                child.path.display(),
                crate::domain::format_bytes(node_bytes(child, allocated_size))
            ));
        }
    }
}

fn draw_bars(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated: bool,
) {
    if children.is_empty() {
        return;
    }
    let max_bytes = children
        .iter()
        .map(|child| node_bytes(child, allocated))
        .max()
        .unwrap_or(0)
        .max(1);
    egui::ScrollArea::vertical().show(ui, |ui| {
        for child in children {
            let (row, response) =
                ui.allocate_exact_size(Vec2::new(rect.width(), 38.0), Sense::click());
            let amount = node_bytes(child, allocated);
            let fraction = amount as f32 / max_bytes as f32;
            let bar = Rect::from_min_size(
                row.left_top(),
                Vec2::new((row.width() * fraction).max(2.0), row.height() - 3.0),
            );
            let color = color_for(&child.name);
            ui.painter().rect_filled(
                bar,
                3.0,
                color.gamma_multiply(if response.hovered() { 1.25 } else { 1.0 }),
            );
            if selected.as_ref() == Some(&child.path) {
                ui.painter().rect_stroke(
                    bar,
                    3.0,
                    Stroke::new(2.0_f32, Color32::from_rgb(198, 242, 223)),
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter().text(
                row.left_center() + Vec2::new(8.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &child.name,
                egui::FontId::proportional(13.0),
                Color32::WHITE,
            );
            ui.painter().text(
                row.right_center() - Vec2::new(8.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                crate::domain::format_bytes(amount),
                egui::FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
            if response.clicked() {
                *selected_path = Some(child.path.clone());
                if child.is_dir {
                    *navigate = Some(child.path.clone());
                }
            }
            response.on_hover_text(child.path.display().to_string());
        }
    });
}

fn draw_sunburst(
    ui: &mut egui::Ui,
    children: &[&DiskNode],
    rect: Rect,
    selected: &Option<PathBuf>,
    navigate: &mut Option<PathBuf>,
    selected_path: &mut Option<PathBuf>,
    allocated: bool,
) {
    let weights: Vec<u64> = children
        .iter()
        .map(|child| node_bytes(child, allocated))
        .collect();
    let total: u64 = weights.iter().sum();
    if total == 0 {
        return;
    }
    let side = rect.width().min(rect.height()).min(520.0);
    let center = rect.center();
    let radius = side * 0.46;
    let inner = radius * 0.34;
    let circle = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let response = ui.allocate_rect(circle, Sense::click());
    let mut start = -std::f32::consts::FRAC_PI_2;
    let pointer_angle = response
        .hover_pos()
        .map(|pos| (pos.y - center.y).atan2(pos.x - center.x));
    let mut hovered = None;
    for (index, child) in children.iter().enumerate() {
        let sweep = std::f32::consts::TAU * weights[index] as f32 / total as f32;
        let end = start + sweep;
        let steps = ((sweep * 28.0).ceil() as usize).clamp(2, 48);
        let is_hovered = pointer_angle.is_some_and(|angle| {
            let normalized = (angle - start).rem_euclid(std::f32::consts::TAU);
            response
                .hover_pos()
                .is_some_and(|pos| pos.distance(center) >= inner && pos.distance(center) <= radius)
                && normalized <= sweep
        });
        if is_hovered {
            hovered = Some(index);
        }
        let color =
            color_for(&child.name).gamma_multiply(if selected.as_ref() == Some(&child.path) {
                1.15
            } else {
                1.0
            });
        let color = color.gamma_multiply(if is_hovered { 1.25 } else { 1.0 });
        let mut mesh = egui::Mesh::default();
        for step in 0..=steps {
            let angle = start + sweep * step as f32 / steps as f32;
            mesh.colored_vertex(center + Vec2::angled(angle) * radius, color);
            mesh.colored_vertex(center + Vec2::angled(angle) * inner, color);
        }
        for step in 0..steps {
            let outer = (step * 2) as u32;
            let inner_index = outer + 1;
            mesh.add_triangle(outer, outer + 2, inner_index);
            mesh.add_triangle(inner_index, outer + 2, inner_index + 2);
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        ui.painter().line_segment(
            [
                center + Vec2::angled(start) * inner,
                center + Vec2::angled(start) * radius,
            ],
            Stroke::new(1.0_f32, ui.visuals().panel_fill),
        );
        start = end;
    }
    ui.painter()
        .circle_filled(center, inner - 1.0, ui.visuals().panel_fill);
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        "Uso\nde disco",
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    if response.clicked()
        && let Some(child) = hovered.and_then(|index| children.get(index))
    {
        *selected_path = Some(child.path.clone());
        if child.is_dir {
            *navigate = Some(child.path.clone());
        }
    }
    if let Some(child) = hovered.and_then(|index| children.get(index)) {
        response.on_hover_text(format!(
            "{}\n{} · {:.1}%",
            child.name,
            crate::domain::format_bytes(node_bytes(child, allocated)),
            node_bytes(child, allocated) as f64 * 100.0 / total as f64
        ));
    }
}

/// Allocate rectangles proportional to byte size while keeping aspect ratios
/// reasonably square. Zero-byte entries intentionally receive no rectangle.
fn squarified_layout(rect: Rect, weights: &[u64]) -> Vec<(usize, Rect)> {
    let total: u64 = weights.iter().copied().sum();
    if total == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Vec::new();
    }
    let scale = rect.area() / total as f32;
    let mut remaining: Vec<(usize, f32)> = weights
        .iter()
        .enumerate()
        .filter(|(_, weight)| **weight > 0)
        .map(|(index, weight)| (index, *weight as f32 * scale))
        .collect();
    let mut output = Vec::with_capacity(remaining.len());
    let mut bounds = rect;
    let mut row = Vec::new();

    while !remaining.is_empty() {
        let short_side = bounds.width().min(bounds.height());
        if short_side <= f32::EPSILON {
            break;
        }
        let candidate = remaining[0];
        let mut proposed = row.clone();
        proposed.push(candidate);
        if row.is_empty() || worst_ratio(&proposed, short_side) <= worst_ratio(&row, short_side) {
            row.push(remaining.remove(0));
        } else {
            bounds = place_row(bounds, &row, &mut output);
            row.clear();
        }
    }
    if !row.is_empty() {
        place_row(bounds, &row, &mut output);
    }
    output
}

fn worst_ratio(row: &[(usize, f32)], short_side: f32) -> f32 {
    let sum: f32 = row.iter().map(|(_, area)| *area).sum();
    let min = row
        .iter()
        .map(|(_, area)| *area)
        .fold(f32::INFINITY, f32::min);
    let max = row.iter().map(|(_, area)| *area).fold(0.0_f32, f32::max);
    if min <= 0.0 || sum <= 0.0 {
        return f32::INFINITY;
    }
    let side_sq = short_side * short_side;
    (side_sq * max / (sum * sum)).max((sum * sum) / (side_sq * min))
}

fn place_row(mut bounds: Rect, row: &[(usize, f32)], output: &mut Vec<(usize, Rect)>) -> Rect {
    let total: f32 = row.iter().map(|(_, area)| *area).sum();
    if bounds.width() >= bounds.height() {
        let height = (total / bounds.width()).min(bounds.height());
        let mut x = bounds.min.x;
        for (index, area) in row {
            let width = if height > 0.0 {
                (*area / height).min(bounds.max.x - x)
            } else {
                0.0
            };
            output.push((
                *index,
                Rect::from_min_max(
                    Pos2::new(x, bounds.min.y),
                    Pos2::new(x + width, bounds.min.y + height),
                ),
            ));
            x += width;
        }
        bounds.min.y += height;
    } else {
        let width = (total / bounds.height()).min(bounds.width());
        let mut y = bounds.min.y;
        for (index, area) in row {
            let height = if width > 0.0 {
                (*area / width).min(bounds.max.y - y)
            } else {
                0.0
            };
            output.push((
                *index,
                Rect::from_min_max(
                    Pos2::new(bounds.min.x, y),
                    Pos2::new(bounds.min.x + width, y + height),
                ),
            ));
            y += height;
        }
        bounds.min.x += width;
    }
    bounds
}

fn color_for(name: &str) -> Color32 {
    let hash = name.bytes().fold(0_u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    Color32::from_rgb(
        70 + (hash as u8 % 80),
        90 + ((hash >> 8) as u8 % 80),
        125 + ((hash >> 16) as u8 % 70),
    )
}

#[cfg(test)]
#[path = "desktop_visual_tests.rs"]
mod visual_tests;

#[cfg(test)]
mod tests {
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
                                super::ChartStyle::Treemap => super::draw_treemap(
                                    ui,
                                    &children,
                                    rect,
                                    &Some(child.path.clone()),
                                    &mut navigate,
                                    &mut selection,
                                    false,
                                ),
                                super::ChartStyle::Bars => super::draw_bars(
                                    ui,
                                    &children,
                                    rect,
                                    &None,
                                    &mut navigate,
                                    &mut selection,
                                    false,
                                ),
                                super::ChartStyle::Sunburst => super::draw_sunburst(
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
    use super::{apply_breadcrumb_navigation, indices_for_path, visible_children};
    #[cfg(unix)]
    use super::{
        cleanup_metrics_label, cleanup_scope_label, cleanup_target_selectable,
        cleanup_targets_overlap, desktop_cleanup_supported, node_bytes,
        requires_individual_confirmation, scan_target_is_incomplete, squarified_layout,
        target_matches_scan_result,
    };
    #[cfg(windows)]
    use super::{
        cleanup_metrics_label, cleanup_target_selectable, cleanup_targets_overlap,
        desktop_cleanup_supported, node_bytes, requires_individual_confirmation,
        scan_target_is_incomplete, squarified_layout, target_matches_scan_result,
    };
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
        assert!(
            cleanup_metrics_label(&command, 0, 0, false).contains("estimativa válida: 0 bytes")
        );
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
            app.cleanup_status.contains(
                "Espaço livre no volume (/tmp): -2.00 KB (pode subir após o disco gravar)"
            ),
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
        let target =
            crate::domain::targets::build_targets(&["Docker Builder Prune".to_string()], &[])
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
}
