use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

use eframe::egui::{self, Color32};

use crate::config::target_config;
use crate::infrastructure::disk_scan::{self, DiskNode};

use super::charts::{draw_bars, draw_sunburst, draw_treemap, node_bytes, visible_children};
use super::{ChartStyle, DesktopApp, Message};

impl DesktopApp {
    pub(super) fn start_scan(&mut self) {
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

    pub(super) fn poll_scan(&mut self, ctx: &egui::Context) {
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

    pub(super) fn draw_disk_toolbar(&mut self, ui: &mut egui::Ui) {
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

    pub(super) fn draw_disk(&mut self, ui: &mut egui::Ui) {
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
                ui.label("Escolha um volume montado ou uma pasta para explorar o uso de disco.");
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
                        ui.label(if self.allocated_size {
                            "Tamanho alocado"
                        } else {
                            "Tamanho aparente"
                        });
                        let share = if root_size > 0 {
                            node_size as f64 * 100.0 / root_size as f64
                        } else {
                            0.0
                        };
                        ui.label(format!("{share:.2}% da análise"));
                        if node.is_dir {
                            ui.label(format!("{} itens diretos", node.children.len()));
                        }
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
                self.progress.entries,
                crate::domain::format_bytes(node_bytes(root, self.allocated_size))
            ));
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .desired_width(220.0)
                    .hint_text("Filtrar itens deste diretório…"),
            );
            egui::ComboBox::from_id_salt("disk-order")
                .selected_text(if self.sort_largest_first {
                    "Maior primeiro"
                } else {
                    "Nome A–Z"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.sort_largest_first, true, "Maior primeiro");
                    ui.selectable_value(&mut self.sort_largest_first, false, "Nome A–Z");
                })
                .response
                .accessible_name("Ordenação dos itens");
            ui.checkbox(&mut self.allocated_size, "Tamanho alocado");
            if ui
                .add_enabled(
                    !self.current.is_empty(),
                    egui::Button::new("Voltar um nível"),
                )
                .clicked()
            {
                self.current.pop();
            }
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
        let children = visible_children(
            &current,
            &self.search,
            self.sort_largest_first,
            self.allocated_size,
        );
        if children.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(if self.search.trim().is_empty() {
                    "Este diretório não contém itens para exibir."
                } else {
                    "Nenhum item corresponde à busca."
                });
            });
            return;
        }
        match self.chart_style {
            ChartStyle::Treemap => draw_treemap(
                ui,
                &children,
                rect,
                &selected,
                &mut navigate,
                &mut self.selected,
                self.allocated_size,
            ),
            ChartStyle::Bars => draw_bars(
                ui,
                &children,
                rect,
                &selected,
                &mut navigate,
                &mut self.selected,
                self.allocated_size,
            ),
            ChartStyle::Sunburst => draw_sunburst(
                ui,
                &children,
                rect,
                &selected,
                &mut navigate,
                &mut self.selected,
                self.allocated_size,
            ),
        }
        if let Some(path) = navigate
            && let Some(indices) = indices_for_path(root, &path)
        {
            self.current = indices;
        }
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

pub(super) fn indices_for_path(root: &DiskNode, path: &std::path::Path) -> Option<Vec<usize>> {
    let mut indices = Vec::new();
    find_child_indices(root, path, &mut indices).then_some(indices)
}

pub(super) fn apply_breadcrumb_navigation(current: &mut Vec<usize>, depth: usize) {
    current.truncate(depth);
}

fn find_node<'a>(node: &'a DiskNode, path: &std::path::Path) -> Option<&'a DiskNode> {
    if node.path == path {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node(child, path))
}
