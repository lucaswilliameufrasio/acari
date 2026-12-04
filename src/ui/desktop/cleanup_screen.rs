use std::sync::atomic::Ordering;

use eframe::egui::{self, Color32, Vec2};

use crate::domain::CleanTarget;

use super::DesktopApp;
use super::cleanup::{
    cleanup_target_selectable, desktop_cleanup_supported, requires_individual_confirmation,
    scan_target_is_incomplete,
};

impl DesktopApp {
    pub(super) fn draw_cleanup_summary(&mut self, ui: &mut egui::Ui) {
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

    pub(super) fn draw_cleanup(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
            egui::Frame::group(ui.style())
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.strong(if self.clean_rx.is_some() || self.target_scan_busy {
                        "Em andamento"
                    } else {
                        "Última operação"
                    });
                    ui.label(&self.cleanup_status);
                    if !self.cleanup_errors.is_empty() {
                        ui.collapsing(
                            format!("Detalhes de {} falha(s)", self.cleanup_errors.len()),
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("cleanup-failures")
                                    .max_height(100.0)
                                    .show(ui, |ui| {
                                        for error in &self.cleanup_errors {
                                            ui.label(error);
                                        }
                                    });
                            },
                        );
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
            ui.add(
                egui::TextEdit::singleline(&mut self.cleanup_search)
                    .desired_width(260.0)
                    .hint_text("Filtrar por nome ou caminho"),
            );
            if ui
                .button(if self.cleanup_sort_by_size {
                    "Maior primeiro"
                } else {
                    "Nome A–Z"
                })
                .clicked()
            {
                self.cleanup_sort_by_size = !self.cleanup_sort_by_size;
            }
            if ui
                .add_enabled(
                    self.target_scan_done && !self.target_scan_busy,
                    egui::Button::new("Selecionar visíveis"),
                )
                .clicked()
            {
                for target in self
                    .targets
                    .iter_mut()
                    .filter(|row| cleanup_matches(row, &self.cleanup_search))
                {
                    if desktop_cleanup_supported(&target.0)
                        && !requires_individual_confirmation(&target.0)
                        && !scan_target_is_incomplete(&target.0, &self.incomplete_scan_targets)
                    {
                        target.3 = true;
                    }
                }
            }
            if ui.button("Limpar seleção").clicked() {
                for target in self
                    .targets
                    .iter_mut()
                    .filter(|row| cleanup_matches(row, &self.cleanup_search))
                {
                    target.3 = false;
                }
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
            egui::Grid::new("cleanup-target-table")
                .num_columns(3)
                .striped(true)
                .min_col_width(160.0)
                .max_col_width((ui.available_width() - 36.0) / 3.0)
                .spacing(Vec2::new(18.0, 18.0))
                .show(ui, |ui| {
                    ui.strong("Alvo e escopo");
                    ui.strong("Estimativa");
                    ui.strong("Estado / risco");
                    ui.end_row();
                    for index in visible {
                        let (target, bytes, files, selected) = &mut self.targets[index];
                        let scan_incomplete =
                            scan_target_is_incomplete(target, &self.incomplete_scan_targets);
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                let selection = ui
                                    .add_enabled_ui(
                                        cleanup_target_selectable(
                                            target,
                                            self.target_scan_done,
                                            self.target_scan_busy,
                                            scan_incomplete,
                                        ),
                                        |ui| ui.checkbox(selected, ""),
                                    )
                                    .inner;
                                selection.labelled_by(ui.strong(target.name.as_ref()).id);
                            });
                            ui.label(target.description.as_ref());
                            ui.small(target.path.as_ref())
                                .on_hover_text(target.resolved_path().display().to_string());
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
                            if !desktop_cleanup_supported(target) {
                                ui.colored_label(Color32::GRAY, "Indisponível")
                                    .on_hover_text("Não compatível com execução segura na UI");
                            } else if target.is_command() {
                                ui.colored_label(Color32::YELLOW, "Comando · individual");
                            } else if target.is_dangerous() {
                                ui.colored_label(Color32::LIGHT_RED, "Risco · individual");
                            } else if target.is_custom() {
                                ui.colored_label(Color32::YELLOW, "Personalizado · individual");
                            } else {
                                ui.label("Padrão");
                            }
                            if scan_incomplete {
                                ui.colored_label(
                                    Color32::LIGHT_RED,
                                    "Verificação incompleta · bloqueado",
                                );
                            }
                            if target.requires_sudo {
                                ui.small("Somente relatório (administrador)");
                            }
                        });
                        ui.end_row();
                    }
                });
        });
        if self.confirm_clean {
            self.draw_cleanup_confirmation(ui, ctx);
        }
    }
}

fn cleanup_matches(row: &(CleanTarget, u64, u64, bool), query: &str) -> bool {
    let query = query.trim();
    query.is_empty()
        || row.0.name.to_lowercase().contains(&query.to_lowercase())
        || row.0.path.to_lowercase().contains(&query.to_lowercase())
}

pub(super) fn cleanup_metrics_label(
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

pub(super) fn cleanup_scope_label(target: &CleanTarget) -> &'static str {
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
