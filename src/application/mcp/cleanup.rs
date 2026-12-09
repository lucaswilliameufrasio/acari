use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::application::cleaner::CleanMode;
use crate::application::commands::{prepare_targets, start_scan};
use crate::config::target_config::{self, TargetConfig};
use crate::domain::{AppEvent, CleanTarget};
use crate::infrastructure::{cleaner as infra_cleaner, history};

use super::Server;
use super::maintenance::maintenance_names;

pub(super) fn list_targets() -> Value {
    let cfg = target_config::load_config();
    let targets = prepare_targets(&[], &[], &cfg.custom_targets);
    json!({
        "maintenance_targets": maintenance_names(),
        "targets": targets.iter().map(|t| json!({
            "name": t.name,
            "path": if t.is_command() { Value::Null } else { json!(t.path) },
            "description": t.description,
            "command": t.is_command(),
            "dangerous": t.is_dangerous(),
            "requires_sudo": t.requires_sudo,
            "custom": t.is_custom(),
        })).collect::<Vec<_>>(),
    })
}

impl Server {
    fn block_on<F: std::future::Future>(&self, fut: F) -> Result<F::Output, String> {
        match &self.runtime {
            Some(handle) => Ok(handle.block_on(fut)),
            None => tokio::runtime::Runtime::new()
                .map(|rt| rt.block_on(fut))
                .map_err(|e| e.to_string()),
        }
    }

    fn scan(&self, targets: Vec<CleanTarget>, cfg: &TargetConfig) -> Result<Vec<Scanned>, String> {
        let excludes = cfg.scan.exclude_patterns.clone();
        let priority = cfg.scan.io_priority;
        let mut seen = std::collections::HashSet::new();
        for target in &targets {
            if !seen.insert(target.name.to_string()) {
                return Err(format!(
                    "duplicate target name {:?}: rename one of them before scanning",
                    target.name
                ));
            }
        }
        let lookup: HashMap<String, CleanTarget> = targets
            .iter()
            .map(|t| (t.name.to_string(), t.clone()))
            .collect();
        self.block_on(async move {
            let (tx, mut rx, handle) = start_scan(targets, excludes, priority, false);
            // Keep only the worker's sender: if the scan task panics before
            // ScanFinished, the channel must close instead of blocking recv.
            drop(tx);
            let mut out = Vec::new();
            while let Some(event) = rx.recv().await {
                match event {
                    AppEvent::TargetCompleted {
                        target_name,
                        total_bytes,
                        files_scanned,
                        scan_errors,
                        ..
                    } => {
                        if let Some(target) = lookup.get(&target_name) {
                            out.push(Scanned {
                                target: target.clone(),
                                bytes: total_bytes,
                                files: files_scanned,
                                errors: scan_errors,
                            });
                        }
                    }
                    AppEvent::ScanFinished => break,
                    _ => {}
                }
            }
            handle
                .await
                .map_err(|e| format!("scan worker failed: {e}"))?;
            Ok(out)
        })?
    }

    pub(super) fn scan_targets(&self, args: &Value) -> Result<Value, String> {
        let cfg = target_config::load_config();
        let names = string_list(args.get("targets"));
        let targets = prepare_targets(&names, &[], &cfg.custom_targets);
        if targets.is_empty() {
            return Err("no targets matched; call list_targets for valid names".into());
        }
        let mut scanned = self.scan(targets, &cfg)?;
        scanned.sort_by_key(|s| std::cmp::Reverse(s.bytes));
        Ok(json!({
            "targets": scanned.iter().map(Scanned::to_json).collect::<Vec<_>>(),
            "note": "Estimates; nested targets may overlap. Clean with clean_targets (dry_run first).",
        }))
    }

    pub(super) fn clean_targets(&self, args: &Value) -> Result<Value, String> {
        let names = string_list(args.get("targets"));
        if names.is_empty() {
            return Err("pass `targets`: names from list_targets or scan_targets".into());
        }
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
        let allow_dangerous = args
            .get("allow_dangerous")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cfg = target_config::load_config();
        // The scan applies these filters, but removal deletes the whole
        // target. Refuse execution so an excluded file is never deleted
        // without appearing in the preview (the same rule `acari ensure`
        // applies to filtered scans).
        if !dry_run && !cfg.scan.exclude_patterns.is_empty() {
            return Err(
                "clean_targets cannot remove a target while scan.exclude_patterns is set: excluded files would be deleted without being measured. Clear the exclusions or clean a target without excluded entries."
                    .into(),
            );
        }
        let targets = prepare_targets(&names, &[], &cfg.custom_targets);
        let mut refused = Vec::new();
        let mut allowed = Vec::new();
        for target in targets {
            if target.requires_sudo {
                refused.push(json!({
                    "target": target.name,
                    "reason": "requires_admin",
                    "command": target.command.join(" "),
                }));
            } else if target.is_dangerous() && !allow_dangerous {
                refused.push(json!({
                    "target": target.name,
                    "reason": "marked dangerous (may delete data that does not regenerate); confirm with the user and pass allow_dangerous=true",
                }));
            } else {
                allowed.push(target);
            }
        }
        let unknown: Vec<&String> = names
            .iter()
            .filter(|n| {
                !allowed.iter().any(|t| t.name.eq_ignore_ascii_case(n))
                    && !refused.iter().any(|r| {
                        r["target"]
                            .as_str()
                            .is_some_and(|t| t.eq_ignore_ascii_case(n))
                    })
            })
            .collect();
        let scanned = if allowed.is_empty() {
            Vec::new()
        } else {
            self.scan(allowed, &cfg)?
        };
        let mode = if dry_run {
            CleanMode::DryRun
        } else {
            CleanMode::Execute
        };
        let mut results = Vec::new();
        let mut reclaimed_total = 0_u64;
        let mut errors_total = 0_u64;
        for s in &scanned {
            let mut failures = infra_cleaner::FailureDetails::default();
            let volume_path = s.target.resolved_path().parent().map(Path::to_owned);
            let free_space = || {
                if dry_run || s.target.is_command() {
                    return None;
                }
                crate::infrastructure::df::volume_usage(volume_path.as_deref()?)
                    .map(|(_, _, free)| free)
            };
            let free_before = free_space();
            let r = infra_cleaner::clean_target_detailed(
                &s.target,
                s.bytes,
                s.files,
                mode,
                &mut |_| {},
                &Default::default(),
                &mut failures,
            );
            // Let filesystems that release space at their next commit (Btrfs)
            // show it before the second reading.
            let volume_settled = free_before.and_then(|_| {
                crate::infrastructure::df::settle_volume(
                    volume_path.as_deref()?,
                    crate::infrastructure::df::SETTLE_TIMEOUT,
                )
            });
            let volume_free_change_bytes = free_before
                .zip(free_space())
                .map(|(old, new)| i128::from(new) - i128::from(old));
            reclaimed_total = reclaimed_total.saturating_add(r.reclaimed_bytes);
            if !dry_run && !s.target.is_command() {
                history::record_path_cleanup(
                    s.target.resolved_path(),
                    r.reclaimed_bytes,
                    volume_free_change_bytes,
                );
            }
            errors_total = errors_total.saturating_add(r.errors);
            let removed_logical_bytes =
                (!dry_run && s.target.has_measured_cleanup()).then_some(r.reclaimed_bytes);
            results.push(json!({
                "target": s.target.name,
                "estimated_logical_bytes": s.bytes,
                "removed_logical_bytes": removed_logical_bytes,
                "estimated_bytes": s.bytes,
                "removed_entries": r.removed_entries,
                "volume_free_change_bytes": volume_free_change_bytes,
                "volume_settled": volume_settled,
                "scan_errors": s.errors,
                "likely_not_removable": dry_run.then(|| infra_cleaner::removal_warnings(&s.target)),
                "note": "Open files on Unix can remain allocated after unlink. Unreadable directories have unknown size.",
                "bytes": if dry_run { Some(s.bytes) } else { s.target.has_measured_cleanup().then_some(r.reclaimed_bytes) },
                "errors": r.errors,
                "freed": if dry_run { Some(0) } else { s.target.has_measured_cleanup().then_some(r.reclaimed_bytes) },
                "failed_paths": failures.failed_paths(),
                "failed_bytes": failures.failed_bytes,
                "failed_paths_total": failures.failed_paths_total(),
                "failed_paths_truncated": failures.failed_paths_truncated(),
                "error_detail": r.error_detail,
            }));
        }
        if !dry_run && !scanned.is_empty() {
            let measured = if scanned.iter().all(|s| s.target.has_measured_cleanup()) {
                reclaimed_total.to_string()
            } else {
                "unmeasured".into()
            };
            // Logical sizes, not freed space: targets can sit on different
            // volumes, so each path-cleanup entry keeps its own volume change.
            history::append_entry(&format!(
                "{} | Clean completed (mcp) | targets={} removed_logical_bytes={measured} errors={errors_total}",
                history::format_local_time(),
                scanned.len()
            ));
        }
        Ok(json!({
            "dry_run": dry_run,
            "results": results,
            "total_estimated_logical_bytes": dry_run.then(|| scanned.iter().map(|s| s.bytes).sum::<u64>()),
            "total_removed_logical_bytes": if dry_run { None } else { scanned.iter().all(|s| s.target.has_measured_cleanup()).then_some(reclaimed_total) },
            "total_bytes": if dry_run { Some(scanned.iter().map(|s| s.bytes).sum::<u64>()) } else { scanned.iter().all(|s|s.target.has_measured_cleanup()).then_some(reclaimed_total) },
            "refused": refused,
            "unknown": unknown,
        }))
    }
}

struct Scanned {
    target: CleanTarget,
    bytes: u64,
    files: u64,
    errors: u64,
}

impl Scanned {
    fn to_json(&self) -> Value {
        json!({
            "target": self.target.name,
            "bytes": self.bytes,
            "files": self.files,
            "scan_errors": self.errors,
            "dangerous": self.target.is_dangerous(),
            "requires_sudo": self.target.requires_sudo,
        })
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}
