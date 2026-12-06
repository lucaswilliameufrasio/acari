use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, atomic::AtomicBool};

use eframe::egui::{self, Color32, Stroke, Vec2};

use crate::application::cleaner;
use crate::config::target_config;
use crate::domain::{AppEvent, CleanTarget};
use crate::infrastructure::disk_scan::{self, DiskNode, ScanProgress};

mod charts;
mod cleanup;
mod cleanup_screen;
mod confirmation;
mod disk;
mod projects;

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../desktop_visual_tests.rs"]
mod visual_tests;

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
            .with_title("Acarí")
            .with_app_id(crate::application::launcher::APP_ID)
            .with_icon(std::sync::Arc::new(window_icon()))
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

/// The bundled logo; a decoding failure falls back to the default icon
/// rather than preventing the window from opening.
fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(crate::application::launcher::ICON_PNG_256)
        .unwrap_or_default()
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
                self.draw_disk_toolbar(ui);
            }
        });

        if self.page == Page::Cleanup {
            self.draw_cleanup_summary(ui);
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(18))
            .show(ui, |ui| match self.page {
                Page::Projects => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.draw_project_roots(ui));
                }
                Page::Cleanup => self.draw_cleanup(ui, &ctx),
                Page::Disk => self.draw_disk(ui),
            });
    }
}
