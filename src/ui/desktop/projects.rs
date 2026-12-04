use eframe::egui::{self, Color32};

use crate::config::target_config;

use super::{DesktopApp, Page};

impl DesktopApp {
    pub(super) fn draw_project_roots(&mut self, ui: &mut egui::Ui) {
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

    pub(super) fn save_project_root(&mut self, root: &str, add: bool) {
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
}
