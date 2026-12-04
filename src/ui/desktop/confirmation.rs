use eframe::egui::{self, Color32};

use super::DesktopApp;
use super::cleanup::{requires_individual_confirmation, scan_target_is_incomplete};
use super::cleanup_screen::{cleanup_metrics_label, cleanup_scope_label};

impl DesktopApp {
    pub(super) fn draw_cleanup_confirmation(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut confirm = false;
        let available_width = ui.available_width();
        let available_height = ui.available_height();
        let modal = egui::Modal::new(ui.make_persistent_id("cleanup-confirmation"))
            .show(ctx, |ui| {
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
        } else if confirm {
            self.begin_clean();
        }
    }
}
