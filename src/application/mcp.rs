//! `acari mcp`: a Model Context Protocol server over stdio (newline-delimited
//! JSON-RPC 2.0). Agents get the same guidance a human gets from
//! `acari guide`, plus guarded cleanup tools that default to dry runs.
//!
//! stdout carries protocol messages only; diagnostics go to stderr.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

use crate::application::check;
use crate::application::cleaner::CleanMode;
use crate::application::commands::{prepare_targets, start_scan};
use crate::application::guide::{self, GuideOptions, GuideReport};
use crate::config::target_config::{self, TargetConfig};
use crate::domain::insights::{BuildKind, Category};
use crate::domain::{AppEvent, CleanTarget};
use crate::i18n::Language;
use crate::infrastructure::exec::parse_human_size;
use crate::infrastructure::explore::{self, ExploreOptions};
use crate::infrastructure::{cleaner as infra_cleaner, history, snapshots};

/// Newest protocol revision this server implements.
const PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
/// Findings per category returned by disk_guide unless a category is given.
const GUIDE_ITEMS_PER_CATEGORY: usize = 8;

const INSTRUCTIONS: &str = "acari explains what fills the user's disk and cleans it safely. \
Start with disk_status (instant). For a breakdown use disk_guide: it returns the last saved \
report when recent; refresh=true rescans the configured roots and can take minutes. \
Cleanup tools (clean_targets, delete_build_dir) default to dry_run=true: show the user what \
would be removed and the available estimates (not a promise of free space gained), and only \
call again with dry_run=false after the user explicitly agrees. After a cleanup, report the volume's \
measured free-space change (volume_free_change_bytes) as the space recovered, never the removed \
files' logical size. \
Games, media, downloads and app data are never deleted by acari: relay the finding's hint.";

pub struct Server {
    lang: Language,
    runtime: Option<tokio::runtime::Handle>,
}

struct ActiveRequest {
    cancel: Arc<AtomicBool>,
    cancel_on_eof: bool,
}

impl Server {
    pub fn new(lang: Language) -> Self {
        Self {
            lang,
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }

    /// Serve until stdin closes.
    pub fn serve(&self, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
        let output = std::sync::Mutex::new(output);
        let respond = |response| -> std::io::Result<()> {
            let mut writer = output
                .lock()
                .map_err(|_| std::io::Error::other("MCP output unavailable"))?;
            writeln!(writer, "{response}")?;
            writer.flush()
        };
        let active = Mutex::new(HashMap::<String, ActiveRequest>::new());
        std::thread::scope(|scope| {
            let (tx, rx) =
                std::sync::mpsc::sync_channel::<(Value, HashMap<String, Arc<AtomicBool>>)>(1);
            let registry = &active;
            let worker = scope.spawn(move || -> std::io::Result<()> {
                for (request, flags) in rx {
                    let response = self.handle_request(request, &flags);
                    let mut active = registry.lock().unwrap();
                    for key in flags.keys() {
                        active.remove(key);
                    }
                    drop(active);
                    if let Some(response) = response {
                        respond(response)?;
                    }
                }
                Ok(())
            });
            let read_result = (|| -> std::io::Result<()> {
                for line in input.lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(request) = serde_json::from_str::<Value>(&line) else {
                        if let Some(response) = self.handle_line(&line) {
                            respond(response)?;
                        }
                        continue;
                    };
                    let messages = request
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| std::slice::from_ref(&request));
                    let mut pending = HashMap::new();
                    for msg in messages {
                        if msg["method"] == "notifications/cancelled"
                            && let Some(id) = msg.pointer("/params/requestId")
                            && let Some(request) = active.lock().unwrap().get(&id.to_string())
                        {
                            request.cancel.store(true, Ordering::Relaxed);
                        }
                        if msg["method"] != "tools/call" {
                            continue;
                        }
                        let cancel_on_eof =
                            match msg.pointer("/params/name").and_then(Value::as_str) {
                                Some("disk_guide" | "largest_paths") => Some(true),
                                Some("delete_build_dir")
                                    if msg
                                        .pointer("/params/arguments/dry_run")
                                        .and_then(Value::as_bool)
                                        != Some(false) =>
                                {
                                    // A one-shot client can close stdin and still read its preview.
                                    Some(false)
                                }
                                _ => None,
                            };
                        if let (Some(cancel_on_eof), Some(id)) = (cancel_on_eof, msg.get("id")) {
                            pending.insert(
                                id.to_string(),
                                ActiveRequest {
                                    cancel: Arc::default(),
                                    cancel_on_eof,
                                },
                            );
                        }
                    }
                    if pending.is_empty() {
                        if let Some(response) = self.handle_request(request, &HashMap::new()) {
                            respond(response)?;
                        }
                        continue;
                    }
                    let mut registered = active.lock().unwrap();
                    let flags = pending
                        .iter()
                        .map(|(id, request)| (id.clone(), request.cancel.clone()))
                        .collect();
                    if pending.keys().all(|k| !registered.contains_key(k))
                        && tx.try_send((request.clone(), flags)).is_ok()
                    {
                        registered.extend(pending);
                    } else {
                        drop(registered);
                        let mut errors: Vec<_> = messages
                            .iter()
                            .filter_map(|msg| msg.get("id"))
                            .map(|id| error_response(id.clone(), -32000, "scan worker busy"))
                            .collect();
                        if request.is_array() {
                            respond(Value::Array(errors))?;
                        } else {
                            respond(errors.remove(0))?;
                        }
                    }
                }
                Ok(())
            })();
            for request in active.lock().unwrap().values() {
                if request.cancel_on_eof || read_result.is_err() {
                    request.cancel.store(true, Ordering::Relaxed);
                }
            }
            drop(tx);
            read_result?;
            worker
                .join()
                .map_err(|_| std::io::Error::other("disk guide worker failed"))?
        })
    }

    /// Handle one JSON-RPC message; `None` for notifications.
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ));
            }
        };
        self.handle_request(message, &HashMap::new())
    }

    fn handle_request(
        &self,
        message: Value,
        flags: &HashMap<String, Arc<AtomicBool>>,
    ) -> Option<Value> {
        if let Value::Array(batch) = message {
            let responses: Vec<Value> = batch
                .into_iter()
                .filter_map(|m| self.handle_message(m, flags))
                .collect();
            return (!responses.is_empty()).then_some(Value::Array(responses));
        }
        self.handle_message(message, flags)
    }

    fn handle_message(
        &self,
        message: Value,
        flags: &HashMap<String, Arc<AtomicBool>>,
    ) -> Option<Value> {
        // Notifications (no id) never get a response, valid or not.
        let id = message.get("id").cloned()?;
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Some(error_response(
                id,
                -32600,
                "invalid request: missing method",
            ));
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(initialize_result(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "tools/call" => Ok(self.call_tool(
                &params,
                flags.get(&id.to_string()).cloned().unwrap_or_default(),
            )),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, msg)) => error_response(id, code, &msg),
        })
    }

    fn call_tool(&self, params: &Value, cancel: Arc<AtomicBool>) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let outcome = match name {
            "disk_status" => self.disk_status(),
            "disk_guide" => self.disk_guide(&args, cancel),
            "largest_paths" => largest_paths(&args, cancel),
            "list_targets" => Ok(list_targets()),
            "scan_targets" => self.scan_targets(&args),
            "clean_targets" => self.clean_targets(&args),
            "delete_build_dir" => delete_build_dir(&args, cancel),
            "cleanup_history" => Ok(cleanup_history(&args)),
            "maintenance" => maintenance(&args),
            _ => Err(format!("unknown tool: {name}")),
        };
        match outcome {
            Ok(value) => json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                "structuredContent": value,
            }),
            Err(message) => json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            }),
        }
    }

    fn disk_status(&self) -> Result<Value, String> {
        let cfg = target_config::load_config();
        let result = check::measure(&cfg).ok_or("could not read disk usage")?;
        let mut value = serde_json::to_value(&result).map_err(|e| e.to_string())?;
        value["summary"] = json!(check::headline(&result, self.lang));
        value["thresholds"] = serde_json::to_value(cfg.alerts).unwrap_or_default();
        add_snapshot_hint(&mut value, snapshots::status(&result.path));
        Ok(value)
    }

    fn disk_guide(&self, args: &Value, cancel: Arc<AtomicBool>) -> Result<Value, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("scan cancelled".into());
        }
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_age = args
            .get("max_age_days")
            .and_then(Value::as_u64)
            .unwrap_or(7);
        let category = match args.get("category").and_then(Value::as_str) {
            Some(raw) => Some(guide::parse_category(raw).ok_or_else(|| {
                format!(
                    "unknown category {raw:?}; valid: {}",
                    guide::category_slugs().join(", ")
                )
            })?),
            None => None,
        };
        let saved = if refresh {
            None
        } else {
            guide::load_saved_report()
        };
        let (report, source) = match saved {
            Some(report)
                if report.min_bytes.is_some()
                    && guide::report_age_days(&report) <= max_age
                    && !history_newer_than_report() =>
            {
                (report, "saved")
            }
            _ => {
                let cfg = target_config::load_config();
                let opts = GuideOptions {
                    show_progress: false,
                    ..GuideOptions::default()
                };
                let report =
                    guide::build_report_cancellable(&opts, &cfg, self.lang, cancel.clone())
                        .ok_or("scan cancelled")?;
                if cancel.load(Ordering::Relaxed) {
                    return Err("scan cancelled".into());
                }
                let _ = guide::save_report(&report);
                (report, "fresh")
            }
        };
        let age = guide::report_age_days(&report);
        let report = compact_report(report, category, self.lang);
        let snapshot_status = report
            .volume
            .as_ref()
            .map(|volume| snapshots::status(&volume.path))
            .unwrap_or_default();
        let mut value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        value["source"] = json!(source);
        value["age_days"] = json!(age);
        add_snapshot_hint(&mut value, snapshot_status);
        Ok(value)
    }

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
        let lookup: HashMap<String, CleanTarget> = targets
            .iter()
            .map(|t| (t.name.to_string(), t.clone()))
            .collect();
        self.block_on(async move {
            let (_tx, mut rx, handle) = start_scan(targets, excludes, priority, false);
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

    fn scan_targets(&self, args: &Value) -> Result<Value, String> {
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

    fn clean_targets(&self, args: &Value) -> Result<Value, String> {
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

fn history_newer_than_report() -> bool {
    let modified = |path: PathBuf| path.metadata().and_then(|m| m.modified()).ok();
    modified(history::log_path())
        .zip(modified(crate::infrastructure::state::path_of(
            guide::SAVED_REPORT,
        )))
        .is_some_and(|(history, report)| history > report)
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

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn initialize_result(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(PROTOCOL_VERSION);
    let version = if SUPPORTED_VERSIONS.contains(&requested) {
        requested
    } else {
        PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "acari", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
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

/// Trim each category to its biggest findings so the payload stays small.
fn compact_report(report: GuideReport, category: Option<Category>, lang: Language) -> GuideReport {
    if let Some(category) = category {
        return guide::only_category(report, category, lang);
    }
    let mut seen: HashMap<Category, usize> = HashMap::new();
    let mut report = report;
    report.findings.retain(|f| {
        let n = seen.entry(f.category).or_default();
        *n += 1;
        *n <= GUIDE_ITEMS_PER_CATEGORY
    });
    report
}

fn largest_paths(args: &Value, cancel: Arc<AtomicBool>) -> Result<Value, String> {
    let raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or("pass `path`")?;
    let path = crate::domain::expand_tilde(raw);
    let top = args.get("top").and_then(Value::as_u64).unwrap_or(20) as usize;
    let min = args
        .get("min_size")
        .and_then(Value::as_str)
        .unwrap_or("100MB");
    let min_bytes = parse_human_size(min).ok_or_else(|| format!("invalid min_size: {min}"))?;
    let data = explore::explore_cancellable(
        &[path],
        ExploreOptions {
            big_file_min: min_bytes.max(1),
            keep_dir_min: min_bytes,
            io_priority: target_config::load_config().scan.io_priority,
        },
        cancel.clone(),
        |_| {},
    );
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    if data.roots.is_empty() && data.unmeasured_paths.is_empty() {
        return Err(format!("not a readable directory: {raw}"));
    }
    let mut dirs: Vec<(&PathBuf, u64)> = data.dirs.iter().map(|(p, s)| (p, s.bytes)).collect();
    dirs.sort_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
    Ok(json!({
        "directories": dirs.iter().take(top).map(|(p, b)| json!({ "path": p, "bytes": b })).collect::<Vec<_>>(),
        "large_files": data.big_files.iter().take(top).map(|f| json!({ "path": f.path, "bytes": f.bytes })).collect::<Vec<_>>(),
        "scan_errors": data.errors,
        "unmeasured_paths": data.unmeasured_paths,
        "note": "Directories aggregate their children (ancestors listed first). Same filesystem only.",
    }))
}

fn list_targets() -> Value {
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

fn maintenance_names() -> Vec<String> {
    use clap::ValueEnum;
    crate::application::maintenance::Target::value_variants()
        .iter()
        .filter_map(|t| t.to_possible_value().map(|v| v.get_name().to_owned()))
        .collect()
}

fn maintenance(args: &Value) -> Result<Value, String> {
    let target = args["target"]
        .as_str()
        .ok_or("missing maintenance target")?;
    if !maintenance_names().iter().any(|name| name == target) {
        return Err("unknown maintenance target".into());
    }
    let dry_run = match args.get("dry_run") {
        None => true,
        Some(v) => v.as_bool().ok_or("dry_run must be boolean")?,
    };
    let mut cmd = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    cmd.args(["maintain", target]);
    if !dry_run {
        cmd.arg("--apply");
    }
    if let Some(days) = args.get("days") {
        cmd.arg("--days")
            .arg(days.as_u64().ok_or("days must be an integer")?.to_string());
    }
    if let Some(item) = args.get("item") {
        cmd.arg("--")
            .arg(item.as_str().ok_or("item must be a string")?);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(json!({"target":target,"dry_run":dry_run,"details":String::from_utf8_lossy(&out.stdout)}))
}

/// Validate that `path` is a regenerable project build directory: a known
/// build folder name next to its project marker, inside the home folder.
fn validate_build_dir(path: &Path) -> Result<(PathBuf, BuildKind), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_dir() {
        return Err("not a directory (symlinks are refused)".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let home = dirs::home_dir()
        .and_then(|h| h.canonicalize().ok())
        .ok_or("no home directory")?;
    if !path.starts_with(&home) || path == home {
        return Err("only build folders inside the home directory can be deleted".into());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = path.parent().ok_or("no parent directory")?;
    let kind = BuildKind::detect(&name, |marker| parent.join(marker).is_file()).ok_or_else(|| {
        format!(
            "{} is not a recognised build folder (e.g. target/ next to Cargo.toml, node_modules/ next to package.json)",
            path.display()
        )
    })?;
    Ok((path, kind))
}

fn add_snapshot_hint(value: &mut Value, status: snapshots::SnapshotStatus) {
    value["snapshots_detected"] = json!(status.snapshots_detected);
    value["snapshots_hint"] = json!(status.snapshots_hint);
}

fn delete_build_dir(args: &Value, cancel: Arc<AtomicBool>) -> Result<Value, String> {
    if let Some(paths) = args.get("paths") {
        if args.get("path").is_some() {
            return Err("pass either `path` or `paths`, not both".into());
        }
        let paths = paths
            .as_array()
            .ok_or("`paths` must be an array of strings")?;
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
        return delete_build_dirs_with(
            paths,
            dry_run,
            &cancel,
            BatchEffects {
                volumes: crate::infrastructure::df::VolumeTracker::system(),
                record: history::record_path_cleanup,
                append: |line: String| history::append_entry(&line),
            },
        );
    }
    delete_build_dir_with(
        args,
        cancel,
        VolumeProbe {
            free: |volume: &Path| {
                crate::infrastructure::df::volume_usage(volume).map(|(_, _, free)| free)
            },
            settle: |volume: &Path| {
                crate::infrastructure::df::settle_volume(
                    volume,
                    crate::infrastructure::df::SETTLE_TIMEOUT,
                )
            },
        },
        history::record_path_cleanup,
    )
}

/// Reads the volume's free space. `settle` runs between the deletion and the
/// second reading so filesystems that release space at their next commit
/// (Btrfs) show it; it returns `None` where it does not apply.
struct VolumeProbe<F, S> {
    free: F,
    settle: S,
}

const BUILD_DIR_PREVIEW_NOTE: &str = "allocated_bytes is the space the filesystem reports for the folder's files, \
hard links counted once. It is not a promise of how much free space the volume will gain: on compressed \
Btrfs it is the uncompressed size (measured: a 300 MB compressible file reported 300 MB and used about \
11 MB), and deduplication, reflinks, snapshots and files held open by running programs make the gain smaller too.";

#[cfg(target_os = "linux")]
fn cow_preview(
    path: &Path,
    allocated_bytes: u64,
    allocation_complete: bool,
    cancel: &AtomicBool,
) -> Option<(Value, Option<u64>)> {
    use crate::infrastructure::{df, extents};

    let dir = extents::open_directory(path).ok()?;
    let filesystem = df::cow_filesystem(&dir)?;
    let totals = if allocation_complete {
        extents::measure_directory(dir, cancel)
    } else {
        None
    };
    let note = if totals.is_some() {
        "FIEMAP reports logical extent lengths; encoded_bytes is not compressed size. \
         Measuring compressed size on Btrfs requires privileged extent accounting. \
         The estimated upper bound assumes shared references survive deletion; \
         it can be too low if all copies of a shared extent are inside the folder. \
         Compression can further reduce the gain."
    } else {
        "FIEMAP did not return a complete map (unsupported, inaccessible, pending writeback, \
         or scan budget exceeded). Measuring compressed size on Btrfs requires privileged extent accounting."
    };
    let bound = totals
        .as_ref()
        .map(|t| allocated_bytes.saturating_sub(t.shared_bytes));
    Some((
        json!({
            "filesystem": filesystem,
            "mapped_bytes": totals.as_ref().map(|t| t.mapped_bytes),
            "shared_bytes": totals.as_ref().map(|t| t.shared_bytes),
            "encoded_bytes": totals.as_ref().map(|t| t.encoded_bytes),
            "note": note,
        }),
        bound,
    ))
}

const BUILD_DIR_EXECUTION_NOTE: &str = "removed_logical_bytes is the sum of the removed files' sizes, \
not the space returned to the volume. volume_free_change_bytes is the change in free space of the volume \
holding the folder, measured before and after: it is net of any concurrent disk activity and null when \
it could not be measured. volume_settled tells whether pending writes were committed before the second \
reading (false: the commit timed out and the change can be understated on filesystems such as Btrfs that \
release space at their next commit; null: not applicable (dry run, another platform, or a filesystem that frees space immediately)). \
`bytes` and `freed` are deprecated aliases of allocated_bytes and removed_logical_bytes.";

/// `probe` measures the volume holding the folder and `record` writes the
/// history entry; tests inject controlled readings and keep the user's
/// history untouched.
fn delete_build_dir_with(
    args: &Value,
    cancel: Arc<AtomicBool>,
    probe: VolumeProbe<impl FnMut(&Path) -> Option<u64>, impl FnOnce(&Path) -> Option<bool>>,
    record: impl FnOnce(PathBuf, u64, Option<i128>),
) -> Result<Value, String> {
    let VolumeProbe {
        free: mut volume_free,
        settle,
    } = probe;
    let raw = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or("pass `path` (a project_builds finding from disk_guide) or `paths`")?;
    let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    let prepared = prepare_build_dir(raw, dry_run, &cancel)?;
    // validate_build_dir guarantees a parent; it stays on the same volume
    // after the folder itself is gone.
    let volume = prepared
        .path
        .parent()
        .ok_or("no parent directory")?
        .to_owned();
    let free_before = if dry_run { None } else { volume_free(&volume) };
    let (r, failures) = remove_build_dir(&prepared, dry_run);
    let volume_settled = if dry_run { None } else { settle(&volume) };
    let free_after = if dry_run { None } else { volume_free(&volume) };
    let volume_free_change_bytes = free_before
        .zip(free_after)
        .map(|(before, after)| i128::from(after) - i128::from(before));
    let removed_logical_bytes = (!dry_run).then_some(r.reclaimed_bytes);
    if !dry_run {
        record(
            prepared.path.clone(),
            r.reclaimed_bytes,
            volume_free_change_bytes,
        );
    }
    let mut value = json!({
        "dry_run": dry_run,
        "path": prepared.path,
        "kind": prepared.kind,
        "unmeasured_paths": prepared.unmeasured_paths,
        "allocated_bytes": prepared.allocated_bytes,
        "removed_logical_bytes": removed_logical_bytes,
        "volume_free_change_bytes": volume_free_change_bytes,
        "volume_settled": volume_settled,
        "bytes": prepared.allocated_bytes,
        "freed": removed_logical_bytes.unwrap_or(0),
        "note": if dry_run { BUILD_DIR_PREVIEW_NOTE } else { BUILD_DIR_EXECUTION_NOTE },
        "errors": r.errors,
        "error_detail": r.error_detail,
        "failed_paths": failures.failed_paths(),
        "failed_bytes": failures.failed_bytes,
        "failed_paths_total": failures.failed_paths_total(),
        "failed_paths_truncated": failures.failed_paths_truncated(),
    });
    if dry_run {
        add_preview_estimates(&mut value, &prepared, &cancel)?;
    }
    Ok(value)
}

/// Dry-run estimates beyond allocated_bytes: copy-on-write extents (Linux
/// Btrfs, ZFS, bcachefs) and snapshots that keep shared data allocated.
fn add_preview_estimates(
    value: &mut Value,
    prepared: &PreparedBuildDir,
    cancel: &AtomicBool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let (cow, bound) = cow_preview(
        &prepared.path,
        prepared.allocated_bytes,
        prepared.scan_complete,
        cancel,
    )
    .unwrap_or((Value::Null, None));
    #[cfg(not(target_os = "linux"))]
    let (cow, bound) = {
        // Extent maps (FIEMAP) are Linux-only.
        let _ = prepared.scan_complete;
        (Value::Null, None::<u64>)
    };
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    value["cow"] = cow;
    value["expected_gain_upper_bound_bytes"] = json!(bound);
    add_snapshot_hint(value, snapshots::status(&prepared.path));
    Ok(())
}

/// A validated build folder, measured and ready to remove.
struct PreparedBuildDir {
    path: PathBuf,
    kind: BuildKind,
    unmeasured_paths: Value,
    /// Allocated blocks, not file lengths.
    allocated_bytes: u64,
    /// Every entry was measured.
    scan_complete: bool,
    target: CleanTarget,
}

fn prepare_build_dir(
    raw: &str,
    dry_run: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<PreparedBuildDir, String> {
    let (path, kind) = validate_build_dir(&crate::domain::expand_tilde(raw))?;
    let data = explore::explore_cancellable(
        std::slice::from_ref(&path),
        ExploreOptions {
            big_file_min: u64::MAX,
            keep_dir_min: 0,
            io_priority: crate::config::target_config::IoPriority::Normal,
        },
        cancel.clone(),
        |_| {},
    );
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    // explore measures allocated blocks, not file lengths.
    let allocated_bytes = data.dirs.get(&path).map_or(0, |s| s.bytes);
    if !dry_run && data.errors != 0 {
        return Err("refusing deletion after an incomplete build directory scan".into());
    }
    let target = CleanTarget {
        name: "Project build".into(),
        path: path
            .to_str()
            .ok_or("invalid build directory path")?
            .to_owned()
            .into(),
        delete_entire: true,
        ..Default::default()
    };
    Ok(PreparedBuildDir {
        path,
        kind,
        unmeasured_paths: json!(data.unmeasured_paths),
        allocated_bytes,
        scan_complete: data.errors == 0,
        target,
    })
}

fn remove_build_dir(
    prepared: &PreparedBuildDir,
    dry_run: bool,
) -> (crate::domain::CleanResult, infra_cleaner::FailureDetails) {
    let mut failures = infra_cleaner::FailureDetails::default();
    let r = infra_cleaner::clean_target_detailed(
        &prepared.target,
        prepared.allocated_bytes,
        0,
        if dry_run {
            CleanMode::DryRun
        } else {
            CleanMode::Execute
        },
        &mut |_| {},
        &Default::default(),
        &mut failures,
    );
    (r, failures)
}

/// Most folders one `paths` call accepts, keeping the response bounded.
const BUILD_DIR_BATCH_LIMIT: usize = 50;

const BUILD_DIR_BATCH_NOTE: &str = "Each result's allocated_bytes is the space that folder occupies now \
(not a promise of free space gained) and removed_logical_bytes the sum of its removed files' sizes. \
volume_free_changes measures each volume once before and once after the whole batch: that is the \
space recovered, net of concurrent disk activity (change_bytes null when not measured).";

/// Side effects of a batch, injected by tests.
struct BatchEffects<F, S, R, A> {
    volumes: crate::infrastructure::df::VolumeTracker<F, S>,
    record: R,
    append: A,
}

fn delete_build_dirs_with<F, S, R, A>(
    raws: &[Value],
    dry_run: bool,
    cancel: &Arc<AtomicBool>,
    effects: BatchEffects<F, S, R, A>,
) -> Result<Value, String>
where
    F: FnMut(&Path) -> Option<u64>,
    S: FnMut(&Path) -> Option<bool>,
    R: FnMut(PathBuf, u64, Option<i128>),
    A: FnOnce(String),
{
    let BatchEffects {
        mut volumes,
        mut record,
        append,
    } = effects;
    if raws.is_empty() {
        return Err("`paths` is empty".into());
    }
    if raws.len() > BUILD_DIR_BATCH_LIMIT {
        return Err(format!(
            "pass at most {BUILD_DIR_BATCH_LIMIT} paths per call"
        ));
    }
    let mut prepared: Vec<PreparedBuildDir> = Vec::new();
    let mut refused = Vec::new();
    for raw in raws {
        let Some(raw) = raw.as_str() else {
            refused.push(json!({ "path": raw, "reason": "not a string" }));
            continue;
        };
        match prepare_build_dir(raw, dry_run, cancel) {
            Ok(dir) => {
                if let Some(other) = prepared
                    .iter()
                    .find(|p| dir.path.starts_with(&p.path) || p.path.starts_with(&dir.path))
                {
                    refused.push(json!({
                        "path": raw,
                        "reason": format!("overlaps {} in the same call", other.path.display()),
                    }));
                } else {
                    prepared.push(dir);
                }
            }
            Err(reason) => refused.push(json!({ "path": raw, "reason": reason })),
        }
    }
    if !dry_run {
        for dir in &prepared {
            volumes.track(dir.path.parent().unwrap_or(&dir.path));
        }
    }
    let mut results = Vec::new();
    let (mut total_allocated, mut total_removed, mut errors) = (0_u64, 0_u64, 0_u64);
    for dir in &prepared {
        let (r, failures) = remove_build_dir(dir, dry_run);
        total_allocated = total_allocated.saturating_add(dir.allocated_bytes);
        errors = errors.saturating_add(r.errors);
        let removed = (!dry_run).then_some(r.reclaimed_bytes);
        if !dry_run {
            total_removed = total_removed.saturating_add(r.reclaimed_bytes);
            // Per-folder volume changes cannot be told apart within a batch.
            record(dir.path.clone(), r.reclaimed_bytes, None);
        }
        let mut result = json!({
            "path": dir.path,
            "kind": dir.kind,
            "unmeasured_paths": dir.unmeasured_paths,
            "allocated_bytes": dir.allocated_bytes,
            "removed_logical_bytes": removed,
            "errors": r.errors,
            "error_detail": r.error_detail,
            "failed_paths": failures.failed_paths(),
            "failed_bytes": failures.failed_bytes,
            "failed_paths_total": failures.failed_paths_total(),
            "failed_paths_truncated": failures.failed_paths_truncated(),
        });
        if dry_run {
            add_preview_estimates(&mut result, dir, cancel)?;
        }
        results.push(result);
    }
    let volume_free_changes = if dry_run {
        Vec::new()
    } else {
        volumes.finish()
    };
    if !dry_run && !prepared.is_empty() {
        append(history::clean_completed_line(
            "mcp",
            prepared.len() as u64,
            total_removed,
            &volume_free_changes,
            errors,
        ));
    }
    Ok(json!({
        "dry_run": dry_run,
        "results": results,
        "refused": refused,
        "total_allocated_bytes": total_allocated,
        "total_removed_logical_bytes": (!dry_run).then_some(total_removed),
        "volume_free_changes": volume_free_changes,
        "errors": errors,
        "note": BUILD_DIR_BATCH_NOTE,
    }))
}

fn cleanup_history(args: &Value) -> Value {
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
    let entries = history::read_entries();
    let start = entries.len().saturating_sub(limit);
    let entries = &entries[start..];
    let events: Vec<history::HistoryEvent> = entries
        .iter()
        .map(|line| history::parse_entry(line))
        .collect();
    // `entries` keeps the raw lines for existing clients.
    json!({ "events": events, "entries": entries })
}

fn tool_definitions() -> Value {
    let categories = guide::category_slugs();
    json!([
        {
            "name":"maintenance","title":"App-specific maintenance",
            "description":"Preview an app maintenance target from list_targets. Explain the selection and obtain confirmation before dry_run=false. Never prunes Docker volumes.",
            "inputSchema":{"type":"object","required":["target"],"properties":{
                "target":{"type":"string","enum":maintenance_names()},
                "item":{"type":"string","description":"Exact path, ID, SDK package or version required by the selected target."},
                "days":{"type":"integer","minimum":0},
                "dry_run":{"type":"boolean","default":true}
            }}
        },
        {
            "name": "disk_status",
            "title": "Disk status",
            "description": "Disk health: free space, alert level, highlights from the last saved report, and a snapshot retention hint when snapshots are detected on the volume. Call this first.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "disk_guide",
            "title": "Explain disk usage",
            "description": "Where the disk space went: findings by category (games, media, downloads, project builds, caches, toolchains, containers, VMs, large files, other folders) with risk, hint and suggested command, plus totals, next steps and a live snapshot retention hint when detected on the report volume. Returns the saved report when younger than max_age_days; refresh=true rescans the home folder (can take minutes).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh": { "type": "boolean", "description": "Rescan instead of using the saved report", "default": false },
                    "max_age_days": { "type": "integer", "minimum": 0, "default": 7 },
                    "category": { "type": "string", "enum": categories, "description": "Return every finding of one category" },
                },
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "largest_paths",
            "title": "Largest folders and files",
            "description": "du-style: the largest directories and files under a path (same filesystem, hard links once). Use it to drill into a finding.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory to inspect (~ allowed)" },
                    "top": { "type": "integer", "minimum": 1, "default": 20 },
                    "min_size": { "type": "string", "default": "100MB" },
                },
                "required": ["path"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "list_targets",
            "title": "List cleanup targets",
            "description": "Caches and other locations acari knows how to clean (built-in and the user's custom targets), with danger and sudo flags.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "scan_targets",
            "title": "Measure cleanup targets",
            "description": "Measure how much space cleanup targets hold. Omit `targets` to measure all (can take a minute).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" }, "description": "Target names from list_targets" },
                },
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "clean_targets",
            "title": "Clean targets",
            "description": "Clean acari targets. dry_run defaults to true. Only apply after the user agrees. Dangerous targets need allow_dangerous=true; administrator operations are report-only. Per result: estimated_logical_bytes is the logical size of the files found before cleaning, not a promise of free space; removed_logical_bytes is the logical size of the removed files (or a supported command's own report), not the space returned to the volume; volume_free_change_bytes is the volume's free-space change measured before and after (volume_settled: pending writes committed first), net of concurrent activity, null when not measured. estimated_bytes, bytes, freed and total_bytes are deprecated aliases.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean", "default": true },
                    "allow_dangerous": { "type": "boolean", "default": false },
                },
                "required": ["targets"],
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "delete_build_dir",
            "title": "Delete a project build folder",
            "description": "Delete one regenerable build folder (e.g. target/ next to Cargo.toml, node_modules/ next to package.json) inside the home directory. Anything else is refused. dry_run defaults to true; pass dry_run=false only after the user agrees. allocated_bytes is the filesystem's reported allocation (on compressed Btrfs the uncompressed size, often several times the real gain). In dry run, cow reports shared and encoded logical extent bytes on Linux Btrfs, ZFS or bcachefs when FIEMAP is available (null on other filesystems). expected_gain_upper_bound_bytes is allocated_bytes minus shared_bytes when measured, assuming shared references survive; compression can lower the gain. snapshots_detected is true, false (none seen) or null (unknown). After deletion, report volume_free_change_bytes (net volume free-space change, null when unmeasured) as space recovered. removed_logical_bytes counts the removed files' lengths. bytes and freed are deprecated aliases. With paths (up to 50 folders), invalid or overlapping folders are listed in refused and the rest proceed; each result carries the same per-folder fields, and volume_free_changes the measured change of each volume across the batch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "One build folder" },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": BUILD_DIR_BATCH_LIMIT,
                        "description": "Several build folders in one call (instead of path); each volume is measured once for the whole batch",
                    },
                    "dry_run": { "type": "boolean", "default": true },
                },
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "cleanup_history",
            "title": "Cleanup history",
            "description": "Recent cleanups performed by acari (terminal, desktop and MCP). `events` are parsed entries: kind clean_completed (a run) or path_cleanup (one removed folder) or other. removed_logical_bytes is the logical size of removed files, not space returned to the volume; volume_free_change_bytes / volume_free_changes are the measured free-space changes (null or empty when not measured). `entries` keeps the raw log lines.",
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "default": 20 } },
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
    ])
}

/// Entry point for `acari mcp`.
pub fn run_mcp(lang: Language) -> anyhow::Result<()> {
    let server = Server::new(lang);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    server.serve(stdin.lock(), stdout)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn call(server: &Server, line: &str) -> Value {
        server.handle_line(line).expect("response")
    }

    #[test]
    fn handshake_and_tool_listing() {
        let server = Server::new(Language::English);
        let init = call(
            &server,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "acari");
        assert!(
            server
                .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        let list = call(&server, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"disk_guide"));
        assert!(names.contains(&"clean_targets"));
    }

    #[test]
    fn unknown_methods_and_bad_json_are_errors() {
        let server = Server::new(Language::English);
        let r = call(&server, r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#);
        assert_eq!(r["error"]["code"], -32601);
        let r = call(&server, "{not json");
        assert_eq!(r["error"]["code"], -32700);
        let r = call(
            &server,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope","arguments":{}}}"#,
        );
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn requests_without_method_get_an_invalid_request_error() {
        let server = Server::new(Language::English);
        let r = call(&server, r#"{"jsonrpc":"2.0","id":9}"#);
        assert_eq!(r["error"]["code"], -32600);
        assert!(server.handle_line(r#"{"jsonrpc":"2.0"}"#).is_none());
    }

    #[test]
    fn disk_status_tool_returns_structured_content() {
        let server = Server::new(Language::English);
        let r = call(
            &server,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"disk_status","arguments":{}}}"#,
        );
        assert!(
            r["result"]["structuredContent"]["status"]["total"]
                .as_u64()
                .unwrap()
                > 0
        );
    }

    #[test]
    fn build_dir_validation_requires_marker_and_refuses_other_dirs() {
        let home = dirs::home_dir().unwrap().canonicalize().unwrap();
        let temp = tempfile::tempdir_in(&home).unwrap();
        let project = temp.path().join("proj");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::create_dir_all(project.join("src")).unwrap();
        assert!(
            validate_build_dir(&project.join("target")).is_err(),
            "no Cargo.toml yet"
        );
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        let (path, kind) = validate_build_dir(&project.join("target")).unwrap();
        assert_eq!(kind, BuildKind::Cargo);
        assert!(path.ends_with("proj/target"));
        assert!(validate_build_dir(&project.join("src")).is_err());

        let outside = tempfile::tempdir().unwrap();
        if !outside.path().canonicalize().unwrap().starts_with(&home) {
            fs::write(outside.path().join("Cargo.toml"), "").unwrap();
            fs::create_dir(outside.path().join("target")).unwrap();
            assert!(validate_build_dir(&outside.path().join("target")).is_err());
        }
    }

    #[test]
    fn cleanup_history_returns_parsed_events_and_raw_entries() {
        let v = cleanup_history(&json!({ "limit": 5 }));
        assert!(v["events"].is_array());
        assert_eq!(
            v["events"].as_array().unwrap().len(),
            v["entries"].as_array().unwrap().len()
        );
    }

    #[test]
    fn delete_build_dir_defaults_to_dry_run() {
        let home = dirs::home_dir().unwrap().canonicalize().unwrap();
        let temp = tempfile::tempdir_in(&home).unwrap();
        let project = temp.path().join("app");
        fs::create_dir_all(project.join("node_modules/x")).unwrap();
        fs::write(project.join("package.json"), "{}").unwrap();
        fs::write(project.join("node_modules/x/i.js"), vec![1u8; 10_000]).unwrap();
        let target = project.join("node_modules");

        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "delete_build_dir", "arguments": { "path": target } },
        });
        let mut output = Vec::new();
        Server::new(Language::English)
            .serve(request.to_string().as_bytes(), &mut output)
            .unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        let dry = &response["result"]["structuredContent"];
        assert_eq!(dry["dry_run"], true);
        assert!(target.exists());
        assert!(dry["allocated_bytes"].as_u64().unwrap() >= 10_000);
        assert_eq!(dry["bytes"], dry["allocated_bytes"], "deprecated alias");
        assert_eq!(dry["removed_logical_bytes"], Value::Null);
        assert_eq!(dry["volume_free_change_bytes"], Value::Null);
        assert_eq!(dry["volume_settled"], Value::Null);
        assert!(dry.get("cow").is_some());
        assert!(dry.get("expected_gain_upper_bound_bytes").is_some());
        assert!(dry.get("snapshots_detected").is_some());
        if let Some(shared) = dry["cow"]["shared_bytes"].as_u64() {
            let allocated = dry["allocated_bytes"].as_u64().unwrap();
            assert_eq!(
                dry["expected_gain_upper_bound_bytes"],
                allocated.saturating_sub(shared)
            );
        } else {
            assert_eq!(dry["expected_gain_upper_bound_bytes"], Value::Null);
        }
        assert_eq!(
            dry["freed"], 0,
            "deprecated alias keeps its v1.0.1 dry-run value"
        );
        assert!(dry["note"].as_str().unwrap().contains("not a promise"));
        assert_eq!(dry["failed_paths"], json!([]));
        assert_eq!(dry["failed_bytes"], 0);
        assert_eq!(dry["failed_paths_total"], 0);
        assert_eq!(dry["failed_paths_truncated"], false);
    }

    /// Project with a sparse file: 64 MiB of logical length, almost nothing allocated.
    #[cfg(unix)]
    fn sparse_build_dir() -> (tempfile::TempDir, PathBuf) {
        const LOGICAL: u64 = 64 * 1024 * 1024;
        let home = dirs::home_dir().unwrap().canonicalize().unwrap();
        let temp = tempfile::tempdir_in(&home).unwrap();
        let project = temp.path().join("crate");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::File::create(project.join("target/debug/sparse.bin"))
            .unwrap()
            .set_len(LOGICAL)
            .unwrap();
        (temp, project.join("target"))
    }

    // Regression: v1.0.1 previewed allocated bytes as `bytes` but reported the
    // removed files' logical length as `freed`, and neither was the volume's
    // free-space change.
    #[cfg(unix)]
    #[test]
    fn delete_build_dir_separates_allocated_logical_and_volume_change() {
        let (_temp, target) = sparse_build_dir();

        let dry = delete_build_dir_with(
            &json!({ "path": target }),
            Arc::default(),
            VolumeProbe {
                free: |_: &Path| -> Option<u64> { panic!("a dry run must not measure the volume") },
                settle: |_: &Path| -> Option<bool> { panic!("a dry run must not sync the volume") },
            },
            |_, _, _| panic!("a dry run must not write history"),
        )
        .unwrap();
        let allocated = dry["allocated_bytes"].as_u64().unwrap();
        assert!(
            allocated < 64 * 1024 * 1024 / 2,
            "sparse file allocated {allocated}"
        );
        assert!(target.exists());

        let mut readings = [1_000_000_u64, 1_250_000].into_iter();
        let mut volumes = Vec::new();
        let mut recorded = None;
        let done = delete_build_dir_with(
            &json!({ "path": target, "dry_run": false }),
            Arc::default(),
            VolumeProbe {
                free: |volume: &Path| {
                    volumes.push(volume.to_owned());
                    readings.next()
                },
                settle: |_: &Path| Some(true),
            },
            |path, logical, change| recorded = Some((path, logical, change)),
        )
        .unwrap();
        assert!(!target.exists());
        assert_eq!(done["errors"], 0, "{done}");
        let logical = done["removed_logical_bytes"].as_u64().unwrap();
        assert_eq!(logical, 64 * 1024 * 1024);
        assert!(logical > done["allocated_bytes"].as_u64().unwrap());
        assert_eq!(done["volume_free_change_bytes"], 250_000);
        assert_eq!(done["volume_settled"], true);
        assert!(done.get("cow").is_none());
        assert!(done.get("expected_gain_upper_bound_bytes").is_none());
        assert_eq!(
            done["freed"], logical,
            "deprecated alias of removed_logical_bytes"
        );
        assert_eq!(done["bytes"], done["allocated_bytes"]);
        assert_eq!(volumes, vec![target.parent().unwrap().to_owned(); 2]);
        assert_eq!(
            recorded,
            Some((target.clone(), logical, Some(250_000))),
            "history keeps the logical size apart from the volume change"
        );
    }

    #[cfg(unix)]
    #[test]
    fn delete_build_dir_reports_unmeasured_volume_change_as_null() {
        for readings in [[None, Some(5)], [Some(5), None]] {
            let (_temp, target) = sparse_build_dir();
            let mut readings = readings.into_iter();
            let done = delete_build_dir_with(
                &json!({ "path": target, "dry_run": false }),
                Arc::default(),
                VolumeProbe {
                    free: |_: &Path| readings.next().flatten(),
                    settle: |_: &Path| Some(false),
                },
                |_, _, change| assert_eq!(change, None),
            )
            .unwrap();
            assert_eq!(done["volume_free_change_bytes"], Value::Null, "{done}");
            assert!(done["removed_logical_bytes"].as_u64().unwrap() > 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn delete_build_dir_reports_a_shrinking_volume_as_negative_change() {
        let (_temp, target) = sparse_build_dir();
        let mut readings = [900_u64, 400].into_iter();
        let done = delete_build_dir_with(
            &json!({ "path": target, "dry_run": false }),
            Arc::default(),
            VolumeProbe {
                free: |_: &Path| readings.next(),
                settle: |_: &Path| None,
            },
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(done["volume_free_change_bytes"], -500);
        assert_eq!(done["volume_settled"], Value::Null);
    }

    #[cfg(unix)]
    #[test]
    fn delete_build_dirs_measures_each_volume_once_for_the_batch() {
        use crate::infrastructure::df::VolumeTracker;
        let (_a, first) = sparse_build_dir();
        let (_b, second) = sparse_build_dir();
        let nested = first.join("debug");
        let paths = json!([first, second, "/etc", nested]);

        let dry = delete_build_dirs_with(
            paths.as_array().unwrap(),
            true,
            &Arc::default(),
            BatchEffects {
                volumes: VolumeTracker::new(
                    |_: &Path| -> Option<u64> { panic!("a dry run must not measure") },
                    |_: &Path| -> Option<bool> { panic!("a dry run must not sync") },
                ),
                record: |_, _, _| panic!("a dry run must not write history"),
                append: |_: String| panic!("a dry run must not write history"),
            },
        )
        .unwrap();
        assert_eq!(dry["results"].as_array().unwrap().len(), 2, "{dry}");
        assert_eq!(dry["refused"].as_array().unwrap().len(), 2, "{dry}");
        assert_eq!(dry["total_removed_logical_bytes"], Value::Null);
        for result in dry["results"].as_array().unwrap() {
            assert!(result.get("cow").is_some(), "{result}");
            assert!(result.get("expected_gain_upper_bound_bytes").is_some());
            assert!(result.get("snapshots_detected").is_some());
        }
        assert_eq!(dry["volume_free_changes"], json!([]));
        assert!(first.exists() && second.exists());

        let mut readings = [1_000_u64, 9_000].into_iter();
        let mut reads = 0;
        let mut recorded = Vec::new();
        let mut line = None;
        let done = delete_build_dirs_with(
            json!([first, second]).as_array().unwrap(),
            false,
            &Arc::default(),
            BatchEffects {
                volumes: VolumeTracker::new(
                    |_: &Path| {
                        reads += 1;
                        readings.next()
                    },
                    |_: &Path| Some(true),
                ),
                record: |path, logical, change| recorded.push((path, logical, change)),
                append: |l: String| line = Some(l),
            },
        )
        .unwrap();
        assert!(!first.exists() && !second.exists());
        assert_eq!(reads, 2, "one volume: one reading before and one after");
        assert_eq!(done["total_removed_logical_bytes"], 2 * 64 * 1024 * 1024);
        assert_eq!(done["volume_free_changes"][0]["change_bytes"], 8_000);
        assert_eq!(done["errors"], 0);
        assert_eq!(recorded.len(), 2);
        assert!(
            recorded
                .iter()
                .all(|(_, logical, change)| *logical == 64 * 1024 * 1024 && change.is_none())
        );
        let line = line.unwrap();
        assert!(line.contains("Clean completed (mcp) | targets=2"), "{line}");
        assert!(line.contains(":8000]"), "{line}");
    }

    #[test]
    fn delete_build_dir_rejects_path_with_paths_and_oversized_batches() {
        let both = delete_build_dir(&json!({ "path": "/x", "paths": ["/y"] }), Arc::default());
        assert!(both.unwrap_err().contains("not both"));
        let many = vec![json!("/nope"); BUILD_DIR_BATCH_LIMIT + 1];
        let too_many = delete_build_dir(&json!({ "paths": many }), Arc::default());
        assert!(too_many.unwrap_err().contains("at most"));
        assert!(
            delete_build_dir(&json!({ "paths": [] }), Arc::default())
                .unwrap_err()
                .contains("empty")
        );
    }
}
