use gpui_kit::component::{
    button::ButtonVariants, checkbox::Checkbox, input::Input, spinner::Spinner,
};

use super::super::desktop_core::{
    ChartStyle,
    charts::{node_bytes, visible_children},
    disk::find_node,
};
use super::*;
use crate::domain::format_bytes;
use crate::i18n::localized_format;

impl Desktop {
    pub(super) fn disk(&self, cx: &Context<Self>) -> Div {
        let lang = self.core.language;
        let scanning = self.core.scanning_disk();
        let path_label = self.t("Caminho da pasta ou volume", "Folder or volume path");
        let toolbar = row()
            .child(
                Input::new(&self.path)
                    .id("disk-path")
                    .aria_label(path_label)
                    .w(px(285.)),
            )
            .child(self.action(
                "browse-disk",
                self.t("Escolher pasta…", "Choose folder…"),
                !self.picker_open,
                cx,
                |view, window, cx| view.choose_folder(FolderInput::Disk, window, cx),
            ))
            .child(self.action(
                "mounts",
                self.t("Volumes montados", "Mounted volumes"),
                true,
                cx,
                |view, _, _| view.show_mounts = !view.show_mounts,
            ))
            .child(
                self.action(
                    "scan",
                    self.t("Analisar", "Analyze"),
                    !scanning,
                    cx,
                    |view, _, cx| {
                        view.core.path = view.path.read(cx).value().to_string();
                        view.core.start_scan();
                        view.disk_page = 0;
                        view.show_mounts = false;
                    },
                )
                .primary(),
            );
        let mut page = column().flex_1().min_h_0().p(px(18.)).child(toolbar);
        if self.show_mounts {
            let mut mounts = column()
                .id("mount-list")
                .max_h(px(140.))
                .overflow_y_scroll();
            if self.core.mounts.is_empty() {
                mounts = mounts.child(self.t("Nenhum volume listado.", "No volumes listed."));
            }
            for (index, mount) in self.core.mounts.iter().enumerate() {
                let path = mount.display().to_string();
                mounts = mounts.child(self.action(
                    ("mount", index),
                    path.clone(),
                    true,
                    cx,
                    move |view, window, cx| {
                        view.path
                            .update(cx, |input, cx| input.set_value(path.clone(), window, cx));
                        view.show_mounts = false;
                    },
                ));
            }
            page = page.child(mounts);
        }
        if let Some(error) = &self.core.error {
            page = page.child(div().text_color(rgb(ERROR)).child(error.clone()));
        }
        if scanning {
            let entries = self.core.progress.entries;
            let bytes = format_bytes(self.core.progress.bytes);
            page = page.child(
                row()
                    .child(Spinner::new())
                    .child(localized_format!(
                        lang,
                        "Analisando… {entries} itens · {bytes}",
                        "Analyzing… {entries} items · {bytes}"
                    ))
                    .child(self.action(
                        "cancel-disk",
                        self.t("Cancelar análise", "Cancel analysis"),
                        true,
                        cx,
                        |view, _, _| view.core.cancel_scan(),
                    )),
            );
        }
        let Some(root) = &self.core.tree else {
            return page.child(
                column()
                    .items_center()
                    .pt(px(80.))
                    .child(heading(self.t(
                        "Entenda o que ocupa espaço",
                        "See what is taking up space",
                    )))
                    .child(self.t(
                        "Escolha um volume montado ou uma pasta para explorar o uso de disco.",
                        "Choose a mounted volume or folder to explore its disk usage.",
                    ))
                    .child(div().text_color(rgb(MUTED)).child(self.t(
                        "A análise é somente leitura; nenhum arquivo será removido.",
                        "Analysis is read-only; no files will be removed.",
                    ))),
            );
        };

        let mut breadcrumb = row().child(self.action(
            ("breadcrumb", 0usize),
            self.t("Início", "Root"),
            true,
            cx,
            |view, _, _| {
                view.core.navigate_to_depth(0);
                view.disk_page = 0;
            },
        ));
        let names = self.core.breadcrumbs();
        for (index, name) in names.iter().enumerate() {
            let depth = index + 1;
            breadcrumb = breadcrumb.child("›").child(self.action(
                ("breadcrumb", depth),
                name.to_string(),
                true,
                cx,
                move |view, _, _| {
                    view.core.navigate_to_depth(depth);
                    view.disk_page = 0;
                },
            ));
        }
        let allocated = self.core.allocated_size;
        let root_size = node_bytes(root, allocated);
        let entries = self.core.progress.entries;
        let size = format_bytes(root_size);
        let size_label = self.t("Tamanho alocado", "Allocated size");
        let filter_label = self.t(
            "Filtrar itens deste diretório…",
            "Filter items in this directory…",
        );
        let controls = row()
            .child(
                Input::new(&self.disk_filter)
                    .id("disk-filter")
                    .aria_label(filter_label)
                    .w(px(220.)),
            )
            .child(self.action(
                "disk-order",
                self.order_label(self.core.sort_largest_first),
                true,
                cx,
                |view, _, _| {
                    view.core.sort_largest_first = !view.core.sort_largest_first;
                    view.disk_page = 0;
                },
            ))
            .child(
                Checkbox::new("allocated")
                    .label(size_label)
                    .checked(allocated)
                    .on_change(cx.listener(|view, checked, _, cx| {
                        view.core.allocated_size = *checked;
                        view.disk_page = 0;
                        cx.notify();
                    })),
            )
            .child(self.action(
                "up",
                self.t("Voltar um nível", "Up one level"),
                !names.is_empty(),
                cx,
                |view, _, _| {
                    view.core.up();
                    view.disk_page = 0;
                },
            ));
        let mut styles = row().child(self.t("Visualização", "View"));
        for (id, style, label) in [
            ("treemap", ChartStyle::Treemap, "Treemap"),
            ("bars", ChartStyle::Bars, self.t("Barras", "Bars")),
            ("sunburst", ChartStyle::Sunburst, "Sunburst"),
            ("list", ChartStyle::List, self.t("Lista", "List")),
        ] {
            let button = self.action(id, label, true, cx, move |view, _, _| {
                view.core.chart_style = style;
                view.disk_page = 0;
            });
            styles = styles.child(if style == self.core.chart_style {
                button.primary()
            } else {
                button
            });
        }
        let mut details = panel()
            .w(px(240.))
            .flex_shrink_0()
            .child(heading(self.t("Detalhes", "Details")));
        if let Some(node) = self
            .core
            .selected
            .as_ref()
            .and_then(|path| find_node(root, path))
        {
            let bytes = node_bytes(node, allocated);
            let share = if root_size == 0 {
                0.0
            } else {
                100.0 * bytes as f64 / root_size as f64
            };
            details = details
                .child(if node.is_dir {
                    self.t("Diretório", "Directory")
                } else {
                    self.t("Arquivo", "File")
                })
                .child(div().font_semibold().child(node.name.clone()))
                .child(
                    div()
                        .text_size(px(13.))
                        .child(node.path.display().to_string()),
                )
                .child(heading(format_bytes(bytes)))
                .child(if allocated {
                    size_label
                } else {
                    self.t("Tamanho aparente", "Apparent size")
                })
                .child(localized_format!(
                    lang,
                    "{share:.2}% da análise",
                    "{share:.2}% of the scan"
                ));
            if node.is_dir {
                let count = node.children.len();
                details = details.child(localized_format!(
                    lang,
                    "{count} itens diretos",
                    "{count} direct items"
                ));
            }
        } else {
            details = details.child(self.t(
                "Selecione um item para ver os detalhes.",
                "Select an item to see details.",
            ));
        }
        details = details.child(
            div()
                .text_size(px(13.))
                .text_color(rgb(MUTED))
                .child(self.t(
                    "Esc volta um nível. A análise não remove arquivos.",
                    "Esc goes up one level. Analysis does not remove files.",
                )),
        );
        let children = visible_children(
            self.core.current_node().unwrap_or(root),
            &self.core.search,
            self.core.sort_largest_first,
            allocated,
        );
        page.child(breadcrumb.child(localized_format!(
            lang,
            "{entries} itens · {size}",
            "{entries} items · {size}"
        )))
        .child(controls)
        .child(styles)
        .child(
            div()
                .flex()
                .gap(px(12.))
                .flex_1()
                .min_h_0()
                .child(self.disk_chart(&children, cx))
                .child(details.id("disk-details").overflow_y_scroll()),
        )
    }

    pub(super) fn order_label(&self, largest: bool) -> &'static str {
        if largest {
            self.t("Maior primeiro", "Largest first")
        } else {
            self.t("Nome A–Z", "Name A–Z")
        }
    }
}
