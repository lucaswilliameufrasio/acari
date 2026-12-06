use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

use crate::application::check;
use crate::application::guide::{self, GuideOptions, GuideReport};
use crate::config::target_config;
use crate::domain::insights::Category;
use crate::i18n::Language;
use crate::infrastructure::exec::parse_human_size;
use crate::infrastructure::explore::{self, ExploreOptions};
use crate::infrastructure::snapshots;

use super::Server;
use super::history::history_newer_than_report;

/// Findings per category returned by disk_guide unless a category is given.
const GUIDE_ITEMS_PER_CATEGORY: usize = 8;

pub(super) fn add_snapshot_hint(value: &mut Value, status: snapshots::SnapshotStatus) {
    value["snapshots_detected"] = json!(status.snapshots_detected);
    value["snapshots_hint"] = json!(status.snapshots_hint);
}

impl Server {
    pub(super) fn disk_status(&self) -> Result<Value, String> {
        let cfg = target_config::load_config();
        let result = check::measure(&cfg).ok_or("could not read disk usage")?;
        let mut value = serde_json::to_value(&result).map_err(|e| e.to_string())?;
        value["summary"] = json!(check::headline(&result, self.lang));
        value["thresholds"] = serde_json::to_value(cfg.alerts).unwrap_or_default();
        add_snapshot_hint(&mut value, snapshots::status(&result.path));
        Ok(value)
    }

    pub(super) fn disk_guide(
        &self,
        args: &Value,
        cancel: Arc<AtomicBool>,
    ) -> Result<Value, String> {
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

pub(super) fn largest_paths(args: &Value, cancel: Arc<AtomicBool>) -> Result<Value, String> {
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
