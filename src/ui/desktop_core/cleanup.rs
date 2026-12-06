use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, atomic::AtomicBool};

use crate::application::cleaner::{self, CleanMode};
use crate::application::commands::prepare_targets;
use crate::config::target_config;
use crate::domain::{AppEvent, CleanTarget};
use crate::i18n::localized_format;

use super::DesktopCore;

impl DesktopCore {
    pub(in crate::ui) fn cleanup_row_selectable(&self, index: usize) -> bool {
        !self.cleaning()
            && self.targets.get(index).is_some_and(|(target, ..)| {
                cleanup_target_selectable(
                    target,
                    self.target_scan_done,
                    self.target_scan_busy,
                    scan_target_is_incomplete(target, &self.incomplete_scan_targets),
                )
            })
    }

    pub(in crate::ui) fn visible_targets(&self) -> Vec<usize> {
        let mut visible: Vec<_> = (0..self.targets.len())
            .filter(|&index| {
                super::cleanup_screen::cleanup_matches(&self.targets[index], &self.cleanup_search)
            })
            .collect();
        if self.cleanup_sort_by_size {
            visible.sort_by_key(|&index| std::cmp::Reverse(self.targets[index].1));
        } else {
            visible.sort_by_key(|&index| self.targets[index].0.name.to_lowercase());
        }
        visible
    }

    pub(in crate::ui) fn toggle_target(&mut self, index: usize) {
        if self.cleanup_row_selectable(index) {
            self.targets[index].3 = !self.targets[index].3;
        }
    }

    pub(in crate::ui) fn select_visible_targets(&mut self, select: bool) {
        if self.cleaning() {
            return;
        }
        for index in self.visible_targets() {
            if !select
                || (self.cleanup_row_selectable(index)
                    && !requires_individual_confirmation(&self.targets[index].0))
            {
                self.targets[index].3 = select;
            }
        }
    }

    pub(in crate::ui) fn selection_summary(&self) -> (usize, u64) {
        self.targets
            .iter()
            .filter(|row| row.3)
            .fold((0, 0), |(count, bytes), row| {
                (count + 1, bytes.saturating_add(row.1))
            })
    }

    pub(in crate::ui) fn can_review(&self) -> bool {
        self.target_scan_done
            && !self.target_scan_busy
            && !self.cleaning()
            && self.targets.iter().any(|row| row.3)
    }

    pub(in crate::ui) fn review_cleanup(&mut self) {
        if self.can_review() {
            self.confirmation_snapshot = Some(self.selected_target_snapshot());
            self.confirm_clean = true;
        }
    }

    pub(in crate::ui) fn dismiss_confirmation(&mut self) {
        self.confirmation_snapshot = None;
        self.confirm_clean = false;
    }

    pub(in crate::ui) fn cancel_target_scan(&mut self) {
        if let Some(cancel) = &self.target_scan_cancel {
            cancel.store(true, Ordering::Relaxed);
            self.cleanup_status = self.text(
                "Cancelando verificação; uma consulta de sistema em andamento pode concluir antes da interrupção…",
                "Cancelling scan; an in-progress system query may finish first…",
            ).into();
        }
    }

    pub(in crate::ui) fn cancel_cleanup(&mut self) {
        if let Some(cancel) = &self.clean_cancel {
            cancel.store(true, Ordering::Relaxed);
            self.cleanup_status = self
                .text(
                    "Cancelando limpeza… itens já removidos não podem ser restaurados.",
                    "Cancelling cleanup… items already removed cannot be restored.",
                )
                .into();
        }
    }

    pub(in crate::ui) fn start_target_scan(&mut self) {
        if self.target_scan_busy || self.cleaning() {
            return;
        }
        self.cleanup_errors.clear();
        let config = target_config::load_config_at(&self.config_path);
        let targets = prepare_targets(&[], &[], &config.custom_targets);
        self.preview_targets(targets, config.scan.io_priority);
    }

    pub(super) fn preview_targets(
        &mut self,
        targets: Vec<CleanTarget>,
        priority: target_config::IoPriority,
    ) {
        let lang = self.language;
        if targets.is_empty() {
            self.invalidate_target_scan();
            self.cleanup_status =
                crate::i18n::msg::s("Nenhum alvo configurado.", "No targets configured.", lang)
                    .into();
            return;
        }
        // Cleanup execution removes everything under each selected target;
        // don't apply scan-only excludes to its preview or the confirmation
        // would understate the affected scope.
        let cancel = Arc::new(AtomicBool::new(false));
        let (_, rx, _) = crate::application::commands::start_scan_cancellable(
            targets.clone(),
            Vec::new(),
            priority,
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
        self.cleanup_status =
            crate::i18n::msg::s("Verificando alvos…", "Scanning targets…", lang).into();
    }

    pub(in crate::ui) fn poll_target_events(&mut self) {
        let lang = self.language;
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
                            crate::i18n::msg::s("Verificação cancelada; execute um novo scan para habilitar a limpeza.", "Scan cancelled; scan again to enable cleanup.", lang)
                                .into()
                        } else if self.incomplete_scan_targets.is_empty() {
                            crate::i18n::msg::s("Verificação concluída.", "Scan complete.", lang)
                                .into()
                        } else {
                            localized_format!(
                                lang,
                                "Verificação incompleta para {} alvo(s); eles não poderão ser limpos até uma nova verificação bem-sucedida.",
                                "Incomplete scan for {} target(s); they cannot be cleaned until a successful scan.",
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
        if self
            .target_rx
            .as_ref()
            .is_some_and(|rx| rx.is_closed() && rx.is_empty())
            && self.target_scan_busy
        {
            self.target_rx = None;
            self.target_scan_cancel = None;
            self.target_scan_progress.clear();
            self.target_scan_busy = false;
            self.target_scan_done = false;
            self.cleanup_status = crate::i18n::msg::s(
                "A verificação foi interrompida antes de concluir; execute-a novamente.",
                "The scan was interrupted before completion; scan again.",
                lang,
            )
            .into();
        }
        if let Some(rx) = &mut self.clean_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    AppEvent::CleaningProgress {
                        target_name,
                        completed_targets,
                        total_targets,
                        ..
                    } if !self
                        .clean_cancel
                        .as_ref()
                        .is_some_and(|cancel| cancel.load(Ordering::Relaxed)) =>
                    {
                        self.cleanup_status = if self.dry_run {
                            localized_format!(
                                lang,
                                "Simulando… {completed_targets}/{total_targets} · {target_name}",
                                "Simulating… {completed_targets}/{total_targets} · {target_name}"
                            )
                        } else {
                            localized_format!(
                                lang,
                                "Limpando… {completed_targets}/{total_targets} · {target_name}",
                                "Cleaning… {completed_targets}/{total_targets} · {target_name}"
                            )
                        };
                    }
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
                            localized_format!(
                                lang,
                                "Operação concluída; tamanho removido não medido. Erros: {errors}{}.",
                                "Operation finished; removed size not measured. Errors: {errors}{}.",
                                if cancelled {
                                    crate::i18n::msg::s(" (cancelada)", " (cancelled)", lang)
                                } else {
                                    ""
                                }
                            )
                        } else {
                            localized_format!(
                                lang,
                                "{}{}; {} erros{}.",
                                "{}{}; {} errors{}.",
                                if self.dry_run {
                                    crate::i18n::msg::s(
                                        "Simulação — estimativa (não é promessa de espaço livre): ",
                                        "Simulation — estimate (not guaranteed free space): ",
                                        lang,
                                    )
                                } else {
                                    crate::i18n::msg::s(
                                        "Limpeza — removidos (tamanho lógico): ",
                                        "Cleanup — removed (logical size): ",
                                        lang,
                                    )
                                },
                                crate::domain::format_bytes(reclaimed_bytes),
                                errors,
                                if cancelled {
                                    crate::i18n::msg::s(" (cancelada)", " (cancelled)", lang)
                                } else {
                                    ""
                                }
                            )
                        };
                        let volumes =
                            crate::i18n::msg::volume_free_changes(lang, &volume_free_changes);
                        if !volumes.is_empty() {
                            self.cleanup_status.push_str(&format!(" {volumes}."));
                        }
                        if !self.dry_run {
                            let (_, estimate) = self.selection_summary();
                            if estimate > 0 {
                                self.cleanup_status.push_str(&localized_format!(
                                    lang,
                                    " Estimativa inicial: {}.",
                                    " Initial estimate: {}.",
                                    crate::domain::format_bytes(estimate)
                                ));
                            }
                            self.invalidate_target_scan();
                            self.cleanup_status.push_str(crate::i18n::msg::s(
                                " Verifique os alvos novamente antes de outra limpeza.",
                                " Scan targets again before another cleanup.",
                                lang,
                            ));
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
                crate::i18n::msg::s("A limpeza foi interrompida antes de concluir; verifique o estado dos alvos e execute uma nova verificação.", "Cleanup was interrupted before completion; check the targets and run a new scan.", lang)
                    .into();
        }
    }

    fn invalidate_target_scan(&mut self) {
        self.target_scan_done = false;
        for (_, _, _, selected) in &mut self.targets {
            *selected = false;
        }
    }

    pub(in crate::ui) fn selected_target_snapshot(&self) -> (Vec<(CleanTarget, PathBuf)>, bool) {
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

    pub(in crate::ui) fn begin_clean(&mut self) {
        let lang = self.language;
        if self.cleaning() {
            return;
        }
        if self.confirmation_snapshot.as_ref() != Some(&self.selected_target_snapshot()) {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status = crate::i18n::msg::s(
                "A seleção ou o modo de execução mudou; revise e confirme novamente.",
                "The selection or execution mode changed; review and confirm again.",
                lang,
            )
            .into();
            return;
        }
        if !self.target_scan_done || self.target_scan_busy {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status = crate::i18n::msg::s(
                "Verifique os alvos novamente antes de confirmar a limpeza.",
                "Scan targets again before confirming cleanup.",
                lang,
            )
            .into();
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
            self.cleanup_status = crate::i18n::msg::s("A seleção contém alvos incompatíveis ou com verificação incompleta; revise-a antes de continuar.", "The selection includes unsupported or incompletely scanned targets; review it before continuing.", lang).into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let selected: Vec<_> = selected_rows
            .into_iter()
            .map(|(target, bytes, files, _)| (target.clone(), *bytes, *files))
            .collect();
        if selected.is_empty() {
            self.cleanup_status = crate::i18n::msg::s(
                "Selecione um alvo compatível com a limpeza desktop.",
                "Select a target supported by desktop cleanup.",
                lang,
            )
            .into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        if selected.iter().enumerate().any(|(index, (target, _, _))| {
            selected[index + 1..]
                .iter()
                .any(|(other, _, _)| cleanup_targets_overlap(target, other))
        }) {
            self.cleanup_status = crate::i18n::msg::s("Há caminhos sobrepostos na seleção; execute esses alvos individualmente para evitar prévias e resultados duplicados.", "Selected paths overlap; run these targets individually to avoid duplicate estimates and results.", lang).into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let special_count = selected
            .iter()
            .filter(|(target, _, _)| requires_individual_confirmation(target))
            .count();
        if special_count > 0 && (special_count != 1 || selected.len() != 1) {
            self.cleanup_status = crate::i18n::msg::s(
                "Alvos perigosos/comando devem ser executados individualmente.",
                "Special targets must be run individually.",
                lang,
            )
            .into();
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
            crate::i18n::msg::s("Executando simulação…", "Running simulation…", lang)
        } else {
            crate::i18n::msg::s("Limpando…", "Cleaning…", lang)
        }
        .into();
    }
}

pub(in crate::ui) fn target_matches_scan_result(
    target: &CleanTarget,
    name: &str,
    path: &str,
) -> bool {
    target.name == name && target.resolved_path().to_string_lossy() == path
}

pub(in crate::ui) fn scan_target_is_incomplete(
    target: &CleanTarget,
    incomplete: &HashSet<String>,
) -> bool {
    incomplete.contains(&target.resolved_path().to_string_lossy().into_owned())
}

pub(in crate::ui) fn cleanup_target_selectable(
    target: &CleanTarget,
    scan_done: bool,
    scan_busy: bool,
    scan_incomplete: bool,
) -> bool {
    scan_done && !scan_busy && desktop_cleanup_supported(target) && !scan_incomplete
}

pub(in crate::ui) fn cleanup_targets_overlap(left: &CleanTarget, right: &CleanTarget) -> bool {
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

pub(in crate::ui) fn requires_individual_confirmation(target: &CleanTarget) -> bool {
    target.is_dangerous() || target.is_command() || target.is_custom()
}

/// Keep desktop command execution narrower than the CLI's configured targets.
/// Only exact, non-privileged built-in Docker operations are supported. The
/// builder operation is dispatched natively by the cleaner, never via its
/// legacy shell-wrapper definition.
pub(in crate::ui) fn desktop_cleanup_supported(target: &CleanTarget) -> bool {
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
