use gpui_kit::component::input::Input;

use super::*;
use crate::config::target_config;
use crate::i18n::localized_format;

impl Desktop {
    pub(super) fn projects(&self, cx: &Context<Self>) -> Stateful<Div> {
        let roots = &self.core.project_config.project_scan.roots;
        let mut page = scroll("projects").p(px(18.))
            .child(heading(self.t("Raízes de projetos", "Project roots")))
            .child(self.t(
                "Escolha onde ficam seus projetos. Sem raízes, os artefatos não entram no relatório. Nada é adicionado automaticamente.",
                "Choose where your projects live. Without roots, project artifacts are excluded from the report. Nothing is added automatically.",
            ));
        if roots.is_empty() {
            page = page.child(
                div()
                    .text_color(rgb(WARNING))
                    .child(crate::i18n::msg::project_not_scanned(self.core.language)),
            );
        }
        for (index, root) in roots.iter().cloned().enumerate() {
            let inspect = root.clone();
            let remove = root.clone();
            page = page.child(
                panel().child(root).child(
                    row()
                        .child(self.action(
                            ("inspect-root", index),
                            self.t("Analisar pasta", "Analyze folder"),
                            !self.core.scanning_disk(),
                            cx,
                            move |view, window, cx| {
                                view.path.update(cx, |input, cx| {
                                    input.set_value(inspect.clone(), window, cx)
                                });
                                view.core.inspect_project_root(&inspect);
                                view.disk_page = 0;
                            },
                        ))
                        .child(self.action(
                            ("remove-root", index),
                            self.t("Remover da configuração", "Remove from configuration"),
                            true,
                            cx,
                            move |view, _, _| view.core.save_project_root(&remove, false),
                        )),
                ),
            );
        }
        let label = self.t("Pasta de projetos", "Project folder");
        page = page.child(
            row()
                .child(
                    Input::new(&self.project_path)
                        .id("project-path")
                        .aria_label(label)
                        .w(px(290.)),
                )
                .child(self.action(
                    "browse-root",
                    self.t("Escolher pasta…", "Choose folder…"),
                    !self.picker_open,
                    cx,
                    |view, window, cx| view.choose_folder(FolderInput::Projects, window, cx),
                ))
                .child(
                    self.action(
                        "add-root",
                        self.t("Adicionar raiz", "Add root"),
                        true,
                        cx,
                        |view, _, cx| {
                            let path = view.project_path.read(cx).value().to_string();
                            view.core.save_project_root(&path, true);
                        },
                    )
                    .primary(),
                ),
        );
        if let Some(home) = &self.home {
            let lang = self.core.language;
            for (index, path) in target_config::suggested_project_roots(home)
                .into_iter()
                .enumerate()
            {
                let root = path.display().to_string();
                if !roots.contains(&root) {
                    page = page.child(row().child(self.action(
                        ("suggest-root", index),
                        localized_format!(
                            lang,
                            "Adicionar sugestão: {root}",
                            "Add suggestion: {root}"
                        ),
                        true,
                        cx,
                        move |view, _, _| view.core.save_project_root(&root, true),
                    )));
                }
            }
        }
        page.child(div().text_color(rgb(MUTED)).child(self.t(
            "Adicionar ou remover raízes só altera a configuração. A análise é somente leitura. Use acari project scan para revisar artefatos.",
            "Adding or removing roots only changes configuration. Analysis is read-only. Use acari project scan to review artifacts.",
        ))).child(self.core.project_root_status.clone())
    }
}
