use super::DesktopCore;
use crate::config::target_config;

impl DesktopCore {
    pub(in crate::ui) fn inspect_project_root(&mut self, root: &str) {
        if !self.scanning_disk() {
            self.path = root.into();
            self.page = super::Page::Disk;
            self.start_scan();
        }
    }

    pub(in crate::ui) fn save_project_root(&mut self, root: &str, add: bool) {
        let result = (|| -> anyhow::Result<()> {
            let mut cfg = target_config::load_config_at(&self.config_path);
            if add {
                cfg.add_project_root(root)?;
            } else {
                cfg.remove_project_root(root);
            }
            target_config::save_config_at(&cfg, &self.config_path)?;
            self.project_config = cfg;
            Ok(())
        })();
        self.project_root_status = match result {
            Ok(()) => self
                .text(
                    "Configuração salva. Nenhum arquivo removido.",
                    "Configuration saved. No files removed.",
                )
                .into(),
            Err(error) => crate::i18n::localized_format!(
                self.language,
                "Não foi possível salvar: {error}",
                "Could not save: {error}"
            ),
        };
    }
}
