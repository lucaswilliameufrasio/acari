use std::collections::{HashMap, VecDeque};

use crate::domain::{AppEvent, CleanTarget, aggregate_scan, format_bytes};
use crate::i18n::{Language, msg};
use crate::infrastructure::history;

use super::{Phase, TargetState};

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_event(
    rows: &mut [(CleanTarget, TargetState)],
    by_name: &mut HashMap<String, usize>,
    finished_targets: &mut u64,
    total_scanned_bytes: &mut u64,
    phase: &mut Phase,
    status_line: &mut String,
    event: AppEvent,
    is_dry_run: bool,
    lang: Language,
    error_popups: &mut VecDeque<String>,
) {
    match event {
        AppEvent::ScanProgress {
            target_name,
            target_path: _,
            bytes_found,
            files_scanned,
        } => {
            if let Some(idx) = by_name.get(&target_name).copied() {
                let (_, state) = &mut rows[idx];
                state.bytes = bytes_found;
                state.files = files_scanned;
            }
        }
        AppEvent::TargetCompleted {
            target_name,
            target_path: _,
            total_bytes,
            files_scanned,
            scan_errors,
        } => {
            if let Some(idx) = by_name.get(&target_name).copied() {
                let (_, state) = &mut rows[idx];
                if !state.scan_done {
                    state.bytes = total_bytes;
                    state.files = files_scanned;
                    state.scan_done = true;
                    state.scan_errors = scan_errors;
                    *finished_targets = finished_targets.saturating_add(1);
                    *total_scanned_bytes = total_scanned_bytes.saturating_add(total_bytes);
                }
            }
        }
        AppEvent::ScanFinished => {
            *phase = Phase::ReadyToClean;
            apply_aggregation(rows, total_scanned_bytes);
            rows.sort_by_key(|(_, s)| std::cmp::Reverse(s.bytes));
            for (i, (t, _)) in rows.iter().enumerate() {
                by_name.insert(t.name.to_string(), i);
            }
            *status_line = format!(
                "{} | {}",
                msg::tui_ready_status(lang),
                msg::sorted_by_size(lang)
            );
        }
        AppEvent::TargetCleaned {
            failed_paths,
            failed_bytes,
            failed_paths_total,
            target_name,
            reclaimed_bytes,
            removed_entries,
            errors,
            error_detail,
        } => {
            if let Some(idx) = by_name.get(&target_name).copied() {
                let (target, state) = &mut rows[idx];
                state.unmeasured = !is_dry_run && !target.has_measured_cleanup();
                state.cleaned = true;
                state.reclaimed_bytes = reclaimed_bytes;
                state.removed_entries = removed_entries;
                state.clean_errors = errors;
            }
            if let Some(detail) = error_detail {
                error_popups.push_back(detail);
            }
            if !failed_paths.is_empty() {
                let sample = if failed_paths_total > failed_paths.len() as u64 {
                    format!(" ({} / {failed_paths_total})", failed_paths.len())
                } else {
                    String::new()
                };
                error_popups.push_back(format!(
                    "{failed_bytes} bytes{sample} · {}",
                    failed_paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
        }
        AppEvent::CleaningProgress {
            target_name,
            completed_targets,
            total_targets,
            elapsed_seconds,
        } => {
            *phase = Phase::Cleaning {
                completed_targets,
                total_targets,
                elapsed_seconds,
            };
            *status_line = format!(
                "{} {completed_targets}/{total_targets}: {target_name} ({elapsed_seconds}s)",
                msg::cleaning_progress_detail(lang)
            );
        }
        AppEvent::CleaningFinished {
            cleaned_targets: done,
            reclaimed_bytes,
            errors,
            cancelled,
            volume_free_changes,
        } => {
            *phase = Phase::Finished;
            let tmpl = if is_dry_run {
                msg::tui_finished_status_dry_run(lang)
            } else {
                msg::tui_finished_status(lang)
            };
            let measured = if rows.iter().any(|(_, s)| s.cleaned && s.unmeasured) {
                match lang {
                    Language::Portuguese => "não medido".into(),
                    Language::English => "not measured".into(),
                }
            } else {
                format_bytes(reclaimed_bytes)
            };
            *status_line = tmpl
                .replace("{done}", &done.to_string())
                .replace("{reclaimed}", &measured)
                .replace("{errors}", &errors.to_string());
            let volumes = msg::volume_free_changes(lang, &volume_free_changes);
            if !volumes.is_empty() {
                *status_line = format!("{status_line} {volumes}.");
            }
            if cancelled {
                *status_line = format!("{} ({})", status_line, msg::cleaning_cancelled(lang));
            }
            if !is_dry_run {
                history::append_entry(&history::clean_completed_line(
                    "",
                    done,
                    reclaimed_bytes,
                    &volume_free_changes,
                    errors,
                ));
            }
        }
        AppEvent::Tick => {}
    }
}

/// Rewrite per-target bytes once the whole scan finished so overlapping
/// targets are only counted once towards the grand total: exact duplicates
/// and nested targets do not add to the total, and broad parents keep only
/// the remainder their nested targets do not cover.
fn apply_aggregation(rows: &mut [(CleanTarget, TargetState)], total_scanned_bytes: &mut u64) {
    let entries: Vec<(String, Option<std::path::PathBuf>, u64)> = rows
        .iter()
        .map(|(target, state)| {
            let path = if target.is_command() {
                None
            } else {
                Some(target.resolved_path())
            };
            (target.name.to_string(), path, state.bytes)
        })
        .collect();
    let agg = aggregate_scan(entries);
    for (target, state) in rows.iter_mut() {
        if let Some(entry) = agg.entries.iter().find(|e| e.name == target.name.as_ref()) {
            state.bytes = entry.shown_bytes;
            state.remainder = entry.remainder;
        }
    }
    *total_scanned_bytes = agg.total_bytes;
}
