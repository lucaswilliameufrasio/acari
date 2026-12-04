use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};

use eframe::egui;

use crate::application::cleaner::{self, CleanMode};
use crate::application::commands::prepare_targets;
use crate::config::target_config;
use crate::domain::{AppEvent, CleanTarget};

use super::DesktopApp;

impl DesktopApp {
    pub(super) fn start_target_scan(&mut self) {
        self.cleanup_errors.clear();
        let config = target_config::load_config();
        let targets = prepare_targets(&[], &[], &config.custom_targets);
        if targets.is_empty() {
            self.cleanup_status = "Nenhum alvo configurado.".into();
            return;
        }
        // Cleanup execution removes everything under each selected target;
        // don't apply scan-only excludes to its preview or the confirmation
        // would understate the affected scope.
        let cancel = Arc::new(AtomicBool::new(false));
        let (_, rx, _) = crate::application::commands::start_scan_cancellable(
            targets.clone(),
            Vec::new(),
            config.scan.io_priority,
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
        self.cleanup_status = "Verificando alvos…".into();
    }

    pub(super) fn poll_target_events(&mut self, ctx: &egui::Context) {
        if self.target_scan_busy || self.clean_rx.is_some() {
            // Tokio workers send through an unbounded channel; keep the UI
            // repainting while a worker is active so progress and disconnect
            // recovery are observed even if no further event arrives.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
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
                            "Verificação cancelada; execute um novo scan para habilitar a limpeza."
                                .into()
                        } else if self.incomplete_scan_targets.is_empty() {
                            "Verificação concluída.".into()
                        } else {
                            format!(
                                "Verificação incompleta para {} alvo(s); eles não poderão ser limpos até uma nova verificação bem-sucedida.",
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
        if self.target_rx.as_ref().is_some_and(|rx| rx.is_closed()) && self.target_scan_busy {
            self.target_rx = None;
            self.target_scan_cancel = None;
            self.target_scan_progress.clear();
            self.target_scan_busy = false;
            self.target_scan_done = false;
            self.cleanup_status =
                "A verificação foi interrompida antes de concluir; execute-a novamente.".into();
        }
        if let Some(rx) = &mut self.clean_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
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
                            format!(
                                "Operação concluída; tamanho removido não medido. Erros: {errors}{}.",
                                if cancelled { " (cancelada)" } else { "" }
                            )
                        } else {
                            format!(
                                "{}{}; {} erros{}.",
                                if self.dry_run {
                                    "Simulação — estimativa (não é promessa de espaço livre): "
                                } else {
                                    "Limpeza — removidos (tamanho lógico): "
                                },
                                crate::domain::format_bytes(reclaimed_bytes),
                                errors,
                                if cancelled { " (cancelada)" } else { "" }
                            )
                        };
                        let volumes = crate::i18n::msg::volume_free_changes(
                            crate::i18n::Language::Portuguese,
                            &volume_free_changes,
                        );
                        if !volumes.is_empty() {
                            self.cleanup_status.push_str(&format!(" {volumes}."));
                        }
                        if !self.dry_run {
                            let estimate: u64 = self
                                .targets
                                .iter()
                                .filter(|(_, _, _, selected)| *selected)
                                .map(|(_, bytes, _, _)| *bytes)
                                .sum();
                            if estimate > 0 {
                                self.cleanup_status.push_str(&format!(
                                    " Estimativa inicial: {}.",
                                    crate::domain::format_bytes(estimate)
                                ));
                            }
                            self.invalidate_target_scan();
                            self.cleanup_status
                                .push_str(" Verifique os alvos novamente antes de outra limpeza.");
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
                "A limpeza foi interrompida antes de concluir; verifique o estado dos alvos e execute uma nova verificação."
                    .into();
        }
        if self.target_scan_busy || self.clean_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn invalidate_target_scan(&mut self) {
        self.target_scan_done = false;
        for (_, _, _, selected) in &mut self.targets {
            *selected = false;
        }
    }

    pub(super) fn selected_target_snapshot(&self) -> (Vec<(CleanTarget, PathBuf)>, bool) {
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

    pub(super) fn begin_clean(&mut self) {
        if self.confirmation_snapshot.as_ref() != Some(&self.selected_target_snapshot()) {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status =
                "A seleção ou o modo de execução mudou; revise e confirme novamente.".into();
            return;
        }
        if !self.target_scan_done || self.target_scan_busy {
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            self.cleanup_status =
                "Verifique os alvos novamente antes de confirmar a limpeza.".into();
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
            self.cleanup_status = "A seleção contém alvos incompatíveis ou com verificação incompleta; revise-a antes de continuar.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let selected: Vec<_> = selected_rows
            .into_iter()
            .map(|(target, bytes, files, _)| (target.clone(), *bytes, *files))
            .collect();
        if selected.is_empty() {
            self.cleanup_status = "Selecione um alvo compatível com a limpeza desktop.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        if selected.iter().enumerate().any(|(index, (target, _, _))| {
            selected[index + 1..]
                .iter()
                .any(|(other, _, _)| cleanup_targets_overlap(target, other))
        }) {
            self.cleanup_status = "Há caminhos sobrepostos na seleção; execute esses alvos individualmente para evitar prévias e resultados duplicados.".into();
            self.confirm_clean = false;
            self.confirmation_snapshot = None;
            return;
        }
        let special_count = selected
            .iter()
            .filter(|(target, _, _)| requires_individual_confirmation(target))
            .count();
        if special_count > 0 && (special_count != 1 || selected.len() != 1) {
            self.cleanup_status =
                "Alvos perigosos/comando devem ser executados individualmente.".into();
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
            "Executando simulação…"
        } else {
            "Limpando…"
        }
        .into();
    }
}

pub(super) fn target_matches_scan_result(target: &CleanTarget, name: &str, path: &str) -> bool {
    target.name == name && target.resolved_path().to_string_lossy() == path
}

pub(super) fn scan_target_is_incomplete(
    target: &CleanTarget,
    incomplete: &HashSet<String>,
) -> bool {
    incomplete.contains(&target.resolved_path().to_string_lossy().into_owned())
}

pub(super) fn cleanup_target_selectable(
    target: &CleanTarget,
    scan_done: bool,
    scan_busy: bool,
    scan_incomplete: bool,
) -> bool {
    scan_done && !scan_busy && desktop_cleanup_supported(target) && !scan_incomplete
}

pub(super) fn cleanup_targets_overlap(left: &CleanTarget, right: &CleanTarget) -> bool {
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

pub(super) fn requires_individual_confirmation(target: &CleanTarget) -> bool {
    target.is_dangerous() || target.is_command() || target.is_custom()
}

/// Keep desktop command execution narrower than the CLI's configured targets.
/// Only exact, non-privileged built-in Docker operations are supported. The
/// builder operation is dispatched natively by the cleaner, never via its
/// legacy shell-wrapper definition.
pub(super) fn desktop_cleanup_supported(target: &CleanTarget) -> bool {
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
