use gpui_kit::component::{button::ButtonVariants, checkbox::Checkbox, input::Input};

use super::super::desktop_core::{
    cleanup::{
        desktop_cleanup_supported, requires_individual_confirmation, scan_target_is_incomplete,
    },
    cleanup_screen::{cleanup_metrics_label, cleanup_scope_label},
};
use super::*;
use crate::domain::{CleanTarget, format_bytes};
use crate::i18n::localized_format;

impl Desktop {
    pub(super) fn cleanup(&self, cx: &Context<Self>) -> Div {
        let core = &self.core;
        let lang = core.language;
        let scanning = core.target_scan_busy;
        let cleaning = core.cleaning();
        let (count, bytes) = core.selection_summary();
        let estimate = format_bytes(bytes);
        let mut actions = row().child(
            self.action(
                "preview",
                self.t("Verificar alvos", "Scan targets"),
                !scanning && !cleaning,
                cx,
                |view, _, _| {
                    view.show_failures = false;
                    view.core.start_target_scan();
                },
            )
            .primary(),
        );
        if scanning {
            actions = actions.child(self.action(
                "cancel-preview",
                self.t("Cancelar verificação", "Cancel scan"),
                true,
                cx,
                |view, _, _| view.core.cancel_target_scan(),
            ));
        }
        if cleaning {
            actions = actions.child(self.action(
                "cancel-cleanup",
                self.t("Cancelar limpeza", "Cancel cleanup"),
                true,
                cx,
                |view, _, _| view.core.cancel_cleanup(),
            ));
        }
        let filter_label = self.t("Filtrar por nome ou caminho", "Filter by name or path");
        let controls = row()
            .child(
                Input::new(&self.cleanup_filter)
                    .id("cleanup-filter")
                    .aria_label(filter_label)
                    .w(px(235.)),
            )
            .child(self.action(
                "cleanup-order",
                self.order_label(core.cleanup_sort_by_size),
                true,
                cx,
                |view, _, _| view.core.cleanup_sort_by_size = !view.core.cleanup_sort_by_size,
            ))
            .child(self.action(
                "select-visible",
                self.t("Selecionar visíveis", "Select visible"),
                core.target_scan_done && !scanning && !cleaning,
                cx,
                |view, _, _| view.core.select_visible_targets(true),
            ))
            .child(self.action(
                "clear-selection",
                self.t("Limpar seleção", "Clear selection"),
                !cleaning,
                cx,
                |view, _, _| view.core.select_visible_targets(false),
            ));
        let summary = row()
            .p(px(12.))
            .bg(rgb(PANEL))
            .child(localized_format!(
                lang,
                "{count} alvos selecionados",
                "{count} targets selected"
            ))
            .child(localized_format!(
                lang,
                "Estimativa: {estimate}",
                "Estimate: {estimate}"
            ))
            .child(
                Checkbox::new("dry-run")
                    .label(self.t(
                        "Simular sem remover arquivos",
                        "Simulate without removing files",
                    ))
                    .checked(core.dry_run)
                    .disabled(cleaning)
                    .on_change(cx.listener(|view, checked, _, cx| {
                        if !view.core.cleaning() {
                            view.core.dry_run = *checked;
                            cx.notify();
                        }
                    })),
            )
            .child(
                self.action(
                    "review",
                    self.t("Revisar limpeza…", "Review cleanup…"),
                    core.can_review(),
                    cx,
                    |view, window, cx| {
                        view.core.review_cleanup();
                        if view.core.confirm_clean {
                            window.focus(&view.confirmation_focus, cx);
                        }
                    },
                )
                .primary(),
            );
        let mut targets = scroll("cleanup-targets").p(px(18.))
            .child(heading(self.t("Limpeza de alvos conhecidos", "Clean known targets")))
            .child(self.t(
                "Revise estimativas e escopos antes de remover dados. A análise de disco permanece somente leitura.",
                "Review estimates and scope before removing data. Disk analysis remains read-only.",
            ))
            .child(actions);
        if !core.cleanup_status.is_empty() {
            targets = targets.child(self.cleanup_result(cx));
        }
        if !core.targets.is_empty() && !core.target_scan_done && !scanning {
            targets = targets.child(div().text_color(rgb(WARNING)).child(self.t(
                "Prévia expirada ou indisponível — verifique os alvos para habilitar a seleção.",
                "Preview expired or unavailable — scan targets to enable selection.",
            )));
        }
        targets = targets.child(controls);
        for index in core.visible_targets() {
            targets = targets.child(self.cleanup_row(index, cx));
        }
        column().flex_1().min_h_0().child(targets).child(summary)
    }

    fn cleanup_result(&self, cx: &Context<Self>) -> Div {
        let core = &self.core;
        let mut result = panel()
            .child(
                div()
                    .font_semibold()
                    .child(if core.cleaning() || core.target_scan_busy {
                        self.t("Em andamento", "In progress")
                    } else {
                        self.t("Última operação", "Last operation")
                    }),
            )
            .child(
                div()
                    .id("cleanup-status")
                    .test_support()
                    .aria_label(core.cleanup_status.clone())
                    .child(core.cleanup_status.clone()),
            );
        if !core.cleanup_errors.is_empty() {
            let count = core.cleanup_errors.len();
            result = result.child(row().child(self.action(
                "cleanup-errors",
                localized_format!(
                    core.language,
                    "Detalhes de {count} falha(s)",
                    "Details of {count} failure(s)"
                ),
                true,
                cx,
                |view, _, _| view.show_failures = !view.show_failures,
            )));
            if self.show_failures {
                result =
                    result.child(
                        column()
                            .id("error-list")
                            .max_h(px(110.))
                            .overflow_y_scroll()
                            .children(core.cleanup_errors.iter().enumerate().map(
                                |(index, detail)| {
                                    div()
                                        .id(("cleanup-error", index))
                                        .test_support()
                                        .aria_label(detail.clone())
                                        .child(detail.clone())
                                },
                            )),
                    );
            }
        }
        result
    }

    fn cleanup_row(&self, index: usize, cx: &Context<Self>) -> Div {
        let core = &self.core;
        let (target, bytes, files, selected) = &core.targets[index];
        let incomplete = scan_target_is_incomplete(target, &core.incomplete_scan_targets);
        let path = target.resolved_path().display().to_string();
        let (label, color) = self.target_risk(target);
        let mut stats = column()
            .w(px(208.))
            .flex_shrink_0()
            .child(cleanup_metrics_label(
                target,
                *bytes,
                *files,
                incomplete,
                core.language,
            ))
            .child(div().text_color(rgb(color)).child(label));
        if incomplete {
            stats = stats.child(div().text_color(rgb(ERROR)).child(self.t(
                "Verificação incompleta · bloqueado",
                "Incomplete scan · blocked",
            )));
        }
        if target.requires_sudo {
            stats = stats.child(self.t(
                "Somente relatório (administrador)",
                "Report only (administrator)",
            ));
        }
        if let Some(&(bytes, files)) = core
            .target_scan_progress
            .get(&(target.name.to_string(), path.clone()))
        {
            let progress = if bytes == 0 && files == 0 {
                self.t("Verificando alvo…", "Scanning target…").to_string()
            } else {
                let size = format_bytes(bytes);
                localized_format!(
                    core.language,
                    "Lidos: {files} arquivos · {size}",
                    "Scanned: {files} files · {size}"
                )
            };
            stats = stats.child(progress);
        }
        let scope = cleanup_scope_label(target, core.language);
        panel()
            .flex_row()
            .justify_between()
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .child(
                        Checkbox::new(("target", index))
                            .label(target.name.to_string())
                            .checked(*selected)
                            .disabled(!core.cleanup_row_selectable(index))
                            .on_change(cx.listener(move |view, _, _, cx| {
                                view.core.toggle_target(index);
                                cx.notify();
                            })),
                    )
                    .child(target.description.to_string())
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child(path)
                            .child(div().child(scope)),
                    ),
            )
            .child(stats)
    }

    fn target_risk(&self, target: &CleanTarget) -> (&'static str, u32) {
        if !desktop_cleanup_supported(target) {
            (self.t("Indisponível", "Unavailable"), MUTED)
        } else if target.is_command() {
            (
                self.t("Comando · individual", "Command · individual"),
                WARNING,
            )
        } else if target.is_dangerous() {
            (self.t("Risco · individual", "Risk · individual"), ERROR)
        } else if target.is_custom() {
            (
                self.t("Personalizado · individual", "Custom · individual"),
                WARNING,
            )
        } else {
            (self.t("Padrão", "Standard"), TEXT)
        }
    }

    pub(super) fn confirmation(&self, cx: &Context<Self>) -> impl IntoElement {
        let core = &self.core;
        let dry = core.dry_run;
        let lang = core.language;
        let (title, warning, confirm_label) = if dry {
            (
                self.t("Revisar simulação", "Review simulation"),
                self.t(
                    "A simulação não remove arquivos. Revise os alvos e seus escopos.",
                    "Simulation does not remove files. Review the targets and their scope.",
                ),
                self.t("Executar simulação", "Run simulation"),
            )
        } else {
            (
                self.t("Confirmar limpeza", "Confirm cleanup"),
                self.t("A limpeza é irreversível. Revise os alvos e seus escopos antes de confirmar.",
                    "Cleanup is irreversible. Review the targets and their scope before confirming."),
                self.t("Confirmar limpeza", "Confirm cleanup"),
            )
        };
        let (count, _) = core.selection_summary();
        let description = if dry {
            localized_format!(
                lang,
                "Simular {count} alvo(s) selecionado(s).",
                "Simulate {count} selected target(s)."
            )
        } else {
            localized_format!(
                lang,
                "Limpar {count} alvo(s) selecionado(s).",
                "Clean {count} selected target(s)."
            )
        };
        let mut items = scroll("confirmation-targets").child(description);
        for (target, bytes, files, _) in core.targets.iter().filter(|row| row.3) {
            let mut item = column()
                .child(div().font_semibold().child(target.name.to_string()))
                .child(target.resolved_path().display().to_string())
                .child(cleanup_scope_label(target, lang))
                .child(cleanup_metrics_label(
                    target,
                    *bytes,
                    *files,
                    scan_target_is_incomplete(target, &core.incomplete_scan_targets),
                    lang,
                ));
            if requires_individual_confirmation(target) {
                item = item.child(div().text_color(rgb(WARNING)).child(self.t("Operação especial", "Special operation")))
                    .child(target.description.to_string())
                    .child(if target.is_custom() {
                        self.t("Este caminho personalizado vem da sua configuração e pode conter dados únicos.",
                            "This custom path comes from your configuration and may contain unique data.")
                    } else {
                        self.t("Esta operação pode remover dados não regeneráveis.",
                            "This operation may remove data that cannot be regenerated.")
                    });
            }
            items = items.child(item);
        }
        panel()
            .id("confirmation")
            .role(gpui_kit::Role::Dialog)
            .test_support()
            .aria_label(title)
            .track_focus(&self.confirmation_focus)
            .max_w(px(560.))
            .max_h(px(440.))
            .w_full()
            .mx_auto()
            .flex_1()
            .min_h_0()
            .on_key_down(
                cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.core.dismiss_confirmation();
                        window.focus(&view.focus, cx);
                        cx.notify();
                    }
                }),
            )
            .child(heading(title))
            .child(items)
            .child(div().text_color(rgb(WARNING)).child(warning))
            .child(
                row()
                    .child(self.action(
                        "cancel-confirmation",
                        self.t("Cancelar", "Cancel"),
                        true,
                        cx,
                        |view, window, cx| {
                            view.core.dismiss_confirmation();
                            window.focus(&view.focus, cx);
                        },
                    ))
                    .child(
                        self.action(
                            "confirm-cleanup",
                            confirm_label,
                            core.can_review(),
                            cx,
                            |view, window, cx| {
                                view.show_failures = false;
                                view.core.begin_clean();
                                window.focus(&view.focus, cx);
                            },
                        )
                        .primary(),
                    ),
            )
    }
}
