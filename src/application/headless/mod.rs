use std::collections::HashMap;

use anyhow::{Result, bail};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::application::cleaner::{CleanMode, start_background_clean};
use crate::application::headless::output::{
    print_cleaning_finished, print_scan_finished, print_scan_progress, print_start_cleaning,
    print_target_cleaned, print_target_done,
};
use crate::domain::{AppEvent, CleanTarget, aggregate_scan};
use crate::i18n::Language;
use crate::infrastructure::history;

pub mod output;

pub async fn run_headless(
    tx: UnboundedSender<AppEvent>,
    rx: UnboundedReceiver<AppEvent>,
    targets: Vec<CleanTarget>,
    clean_after_scan: bool,
    clean_mode: CleanMode,
    lang: Language,
    json: bool,
) -> Result<()> {
    run_headless_with_discovery_errors(tx, rx, targets, clean_after_scan, clean_mode, lang, json, 0)
        .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_headless_with_discovery_errors(
    tx: UnboundedSender<AppEvent>,
    mut rx: UnboundedReceiver<AppEvent>,
    targets: Vec<CleanTarget>,
    clean_after_scan: bool,
    clean_mode: CleanMode,
    lang: Language,
    json: bool,
    discovery_errors: u64,
) -> Result<()> {
    let mut completed: HashMap<String, (CleanTarget, u64, u64)> = HashMap::new();
    let mut scan_errors_by_target = HashMap::new();
    let mut waiting_clean_finish = false;
    let mut cleanup_results = Vec::new();
    let target_lookup: HashMap<String, CleanTarget> = targets
        .iter()
        .cloned()
        .map(|target| (target.name.to_string(), target))
        .collect();

    while let Some(event) = rx.recv().await {
        match event {
            AppEvent::ScanProgress {
                target_name,
                target_path: _,
                bytes_found,
                files_scanned,
            } => {
                if !json {
                    print_scan_progress(&target_name, bytes_found, files_scanned, lang);
                }
            }
            AppEvent::TargetCompleted {
                target_name,
                target_path: _,
                total_bytes: bytes,
                files_scanned,
                scan_errors,
            } => {
                scan_errors_by_target.insert(target_name.clone(), scan_errors);
                if !json {
                    print_target_done(&target_name, bytes, files_scanned, lang);
                }

                if let Some(target) = target_lookup.get(&target_name) {
                    completed.insert(target_name, (target.clone(), bytes, files_scanned));
                }
            }
            AppEvent::ScanFinished => {
                // Recount the grand total so nested targets (e.g. User Caches
                // and its children) and exact duplicates are counted once.
                let counted_total = count_non_overlapping_total(&completed);
                if json {
                    output::print_scan_finished_json(
                        &completed,
                        counted_total,
                        &scan_errors_by_target,
                        discovery_errors,
                    );
                } else {
                    print_scan_finished(counted_total, lang);
                    println!("{}", crate::i18n::msg::estimate_caveat(lang));
                    let errors: u64 = scan_errors_by_target
                        .values()
                        .sum::<u64>()
                        .saturating_add(discovery_errors);
                    if errors > 0 {
                        eprintln!(
                            "{}",
                            crate::i18n::msg::incomplete_scan(lang)
                                .replace("{errors}", &errors.to_string())
                        );
                    }
                }

                if clean_after_scan {
                    let selected: Vec<(CleanTarget, u64, u64)> =
                        completed.values().cloned().collect();
                    if selected.is_empty() {
                        break;
                    }

                    if !json {
                        print_start_cleaning(selected.len(), clean_mode, lang);
                    }
                    let _clean_handle = start_background_clean(tx.clone(), selected, clean_mode);
                    waiting_clean_finish = true;
                } else {
                    break;
                }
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
                if let Some(detail) = error_detail {
                    eprintln!("{target_name}: {detail}");
                }
                if waiting_clean_finish && !json {
                    if !failed_paths.is_empty() {
                        println!(
                            "{target_name}: {failed_bytes} bytes in {failed_paths_total} affected paths (unreadable sizes unknown)"
                        );
                        if failed_paths_total > failed_paths.len() as u64 {
                            println!("  Showing the first {} paths:", failed_paths.len());
                        }
                        for path in &failed_paths {
                            println!("  {}", path.display());
                        }
                    }
                    if let Some((target, estimate, _)) = completed.get(&target_name) {
                        println!(
                            "{target_name}: {} {}",
                            crate::i18n::msg::estimate_caveat(lang),
                            crate::domain::format_bytes(*estimate)
                        );
                        if clean_mode == CleanMode::Execute && !target.has_measured_cleanup() {
                            println!(
                                "{target_name}: {}",
                                match lang {
                                    Language::English => "completed bytes not measured",
                                    Language::Portuguese => "tamanho removido não medido",
                                }
                            );
                            continue;
                        }
                    }
                    print_target_cleaned(
                        &target_name,
                        reclaimed_bytes,
                        removed_entries,
                        errors,
                        clean_mode,
                        lang,
                    );
                }
                if let Some((target, estimated, _)) = completed.get(&target_name) {
                    if clean_mode == CleanMode::Execute && !target.is_command() {
                        history::record_path_cleanup(target.resolved_path(), reclaimed_bytes, None);
                    }
                    let removed_logical = if clean_mode == CleanMode::DryRun {
                        None
                    } else {
                        target.has_measured_cleanup().then_some(reclaimed_bytes)
                    };
                    // `freed` is a deprecated alias of removed_logical_bytes (0 in a dry run).
                    cleanup_results.push(serde_json::json!({"target":target_name,"estimated_bytes":estimated,
                        "removed_logical_bytes": removed_logical,
                        "freed": if clean_mode==CleanMode::DryRun {Some(0)} else { removed_logical },
                        "removed_entries":removed_entries,"errors":errors,"failed_bytes":failed_bytes,"failed_paths":failed_paths,
                        "failed_paths_total": failed_paths_total,
                        "failed_paths_truncated": failed_paths_total > failed_paths.len() as u64}));
                }
            }
            AppEvent::CleaningProgress {
                target_name,
                completed_targets,
                total_targets,
                elapsed_seconds,
            } => {
                if waiting_clean_finish && !json {
                    println!(
                        "{} {completed_targets}/{total_targets}: {target_name} ({elapsed_seconds}s)",
                        crate::i18n::msg::cleaning_progress_detail(lang)
                    );
                }
            }
            AppEvent::CleaningFinished {
                cleaned_targets,
                reclaimed_bytes,
                errors,
                cancelled,
                volume_free_changes,
            } => {
                if waiting_clean_finish {
                    if json {
                        output::print_cleaning_finished_json(
                            &cleanup_results,
                            cleaned_targets,
                            reclaimed_bytes,
                            errors,
                            clean_mode,
                            cancelled,
                            &volume_free_changes,
                        );
                    } else {
                        print_cleaning_finished(
                            cleaned_targets,
                            reclaimed_bytes,
                            errors,
                            clean_mode,
                            lang,
                            cancelled,
                            &volume_free_changes,
                        );
                    }
                    if clean_mode == CleanMode::Execute {
                        history::append_entry(&history::clean_completed_line(
                            "",
                            cleaned_targets,
                            reclaimed_bytes,
                            &volume_free_changes,
                            errors,
                        ));
                    }
                    if cancelled {
                        bail!("cleaning was cancelled after {cleaned_targets} target(s)");
                    }
                    if errors > 0 {
                        bail!(
                            "cleaning finished with {errors} error(s) after removing {reclaimed_bytes} bytes (logical size)"
                        );
                    }
                }
                break;
            }
            AppEvent::Tick => {}
        }
    }

    Ok(())
}

/// Grand total that counts every scanned path exactly once: command targets
/// always count, duplicates and nested targets do not add on top of the
/// top-most ancestor that covers them.
pub fn count_non_overlapping_total(completed: &HashMap<String, (CleanTarget, u64, u64)>) -> u64 {
    let entries: Vec<(String, Option<std::path::PathBuf>, u64)> = completed
        .values()
        .map(|(target, bytes, _)| {
            let path = if target.is_command() {
                None
            } else {
                Some(target.resolved_path())
            };
            (target.name.to_string(), path, *bytes)
        })
        .collect();
    aggregate_scan(entries).total_bytes
}
