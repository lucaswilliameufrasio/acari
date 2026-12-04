use std::collections::HashMap;

use crate::application::cleaner::CleanMode;
use crate::domain::{CleanTarget, format_bytes};
use crate::i18n::Language;
use crate::i18n::msg;

/// Emit a compact JSON object describing the completed scan.
/// Shape: {"targets":[{"name":...,"bytes":...,"files":...}],"total_bytes":...}
pub fn print_scan_finished_json(
    completed: &HashMap<String, (CleanTarget, u64, u64)>,
    total_bytes: u64,
    scan_errors: &HashMap<String, u64>,
    discovery_errors: u64,
) {
    let aggregate = crate::domain::aggregate_scan(
        completed
            .iter()
            .map(|(name, (target, bytes, _))| {
                (
                    name.clone(),
                    if target.is_command() {
                        None
                    } else {
                        Some(target.resolved_path())
                    },
                    *bytes,
                )
            })
            .collect(),
    );
    let counted: HashMap<_, _> = aggregate
        .entries
        .iter()
        .map(|entry| (&entry.name, entry.counted_bytes))
        .collect();
    let mut out = String::from("{\"targets\":[");
    let mut first = true;
    for (name, (target, bytes, files)) in completed {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!(
            "{{\"name\":{},\"bytes\":{},\"files\":{},\"counted_bytes\":{},\"dangerous\":{},\"command_estimate\":{},\"scan_errors\":{}}}",
            json_escape(name),
            bytes,
            files,
            counted.get(name).copied().unwrap_or(0),
            target.is_dangerous(),
            target.is_command(),
            scan_errors.get(name).copied().unwrap_or(0)
        ));
    }
    let errors: u64 = scan_errors
        .values()
        .sum::<u64>()
        .saturating_add(discovery_errors);
    out.push_str(&format!(
        "],\"total_bytes\":{total_bytes},\"scan_errors\":{errors},\"discovery_errors\":{discovery_errors},\"estimate_only\":true}}"
    ));
    println!("{out}");
}

/// Emit a compact JSON object describing the completed cleaning run.
pub fn print_cleaning_finished_json(
    results: &[serde_json::Value],
    cleaned_targets: u64,
    reclaimed_bytes: u64,
    errors: u64,
    mode: CleanMode,
    cancelled: bool,
    volume_free_changes: &[crate::domain::VolumeFreeChange],
) {
    println!(
        "{}",
        cleaning_finished_json(
            results,
            cleaned_targets,
            reclaimed_bytes,
            errors,
            mode,
            cancelled,
            volume_free_changes
        )
    );
}

/// `reclaimed_bytes` is a deprecated alias: the estimate in a dry run and
/// `removed_logical_bytes` otherwise. Only `volume_free_changes` measures
/// space returned to a volume.
pub(crate) fn cleaning_finished_json(
    results: &[serde_json::Value],
    cleaned_targets: u64,
    reclaimed_bytes: u64,
    errors: u64,
    mode: CleanMode,
    cancelled: bool,
    volume_free_changes: &[crate::domain::VolumeFreeChange],
) -> serde_json::Value {
    let dry_run = matches!(mode, CleanMode::DryRun);
    let measured =
        (dry_run || results.iter().all(|r| !r["freed"].is_null())).then_some(reclaimed_bytes);
    serde_json::json!({"cleaned_targets":cleaned_targets,"reclaimed_bytes":measured,
    "estimated_bytes": if dry_run { Some(reclaimed_bytes) } else { None },
    "removed_logical_bytes": if dry_run { None } else { measured },
    "volume_free_changes": volume_free_changes,
    "errors":errors,"cancelled":cancelled,"dry_run":dry_run,"results":results})
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn print_scan_progress(
    target_name: &str,
    bytes_found: u64,
    files_scanned: u64,
    lang: Language,
) {
    let fmt = msg::scan_progress(lang)
        .replace("{name}", target_name)
        .replace("{size}", &format_bytes(bytes_found))
        .replace("{files}", &files_scanned.to_string());
    println!("{fmt}");
}

pub fn print_target_done(target_name: &str, bytes: u64, files_scanned: u64, lang: Language) {
    let fmt = msg::target_done(lang)
        .replace("{name}", target_name)
        .replace("{size}", &format_bytes(bytes))
        .replace("{files}", &files_scanned.to_string());
    println!("{fmt}");
}

pub fn print_scan_finished(total_bytes: u64, lang: Language) {
    let fmt = msg::scan_finished(lang).replace("{total}", &format_bytes(total_bytes));
    println!("{fmt}");
}

pub fn print_start_cleaning(num_targets: usize, mode: CleanMode, lang: Language) {
    let tmpl = match mode {
        CleanMode::Execute => msg::start_cleaning(lang),
        CleanMode::DryRun => msg::start_dry_run(lang),
    };
    let fmt = tmpl.replace("{n}", &num_targets.to_string());
    println!("{fmt}");
}

pub fn print_target_cleaned(
    target_name: &str,
    reclaimed_bytes: u64,
    removed_entries: u64,
    errors: u64,
    mode: CleanMode,
    lang: Language,
) {
    let mode_label = match mode {
        CleanMode::Execute => msg::clean_execute_label(lang),
        CleanMode::DryRun => msg::clean_dry_run_label(lang),
    };

    let tmpl = if errors > 0 {
        msg::target_cleaned_with_errors(lang)
    } else {
        msg::target_cleaned(lang)
    };

    let fmt = tmpl
        .replace("{mode}", mode_label)
        .replace(
            "{size_label}",
            msg::target_size_label(lang, mode == CleanMode::DryRun),
        )
        .replace("{name}", target_name)
        .replace("{reclaimed}", &format_bytes(reclaimed_bytes))
        .replace("{removed}", &removed_entries.to_string())
        .replace("{errors}", &errors.to_string());
    println!("{fmt}");
}

pub fn print_cleaning_finished(
    cleaned_targets: u64,
    reclaimed_bytes: u64,
    errors: u64,
    mode: CleanMode,
    lang: Language,
    cancelled: bool,
    volume_free_changes: &[crate::domain::VolumeFreeChange],
) {
    let tmpl = match mode {
        CleanMode::Execute => msg::cleaning_finished(lang),
        CleanMode::DryRun => msg::dry_run_finished(lang),
    };
    let fmt = tmpl
        .replace("{n}", &cleaned_targets.to_string())
        .replace("{size}", &format_bytes(reclaimed_bytes))
        .replace("{errors}", &errors.to_string());
    let volumes = msg::volume_free_changes(lang, volume_free_changes);
    let fmt = if volumes.is_empty() {
        fmt
    } else {
        format!("{fmt}\n{volumes}")
    };
    if cancelled {
        println!("{fmt} ({})", msg::cleaning_cancelled(lang));
    } else {
        println!("{fmt}");
    }
}

#[cfg(test)]
mod finished_json_tests {
    use super::*;

    #[test]
    fn execution_separates_logical_size_and_volume_change() {
        let results = [serde_json::json!({"freed": 10, "removed_logical_bytes": 10})];
        let change = crate::domain::VolumeFreeChange {
            volume: "/home".into(),
            change_bytes: None,
            settled: Some(true),
        };
        let v = cleaning_finished_json(&results, 1, 10, 0, CleanMode::Execute, false, &[change]);
        assert_eq!(v["removed_logical_bytes"], 10);
        assert_eq!(v["reclaimed_bytes"], 10, "deprecated alias");
        assert_eq!(v["estimated_bytes"], serde_json::Value::Null);
        assert_eq!(
            v["volume_free_changes"][0]["change_bytes"],
            serde_json::Value::Null
        );
        assert_eq!(v["volume_free_changes"][0]["volume"], "/home");

        let dry = cleaning_finished_json(&results, 1, 99, 0, CleanMode::DryRun, false, &[]);
        assert_eq!(dry["estimated_bytes"], 99);
        assert_eq!(dry["removed_logical_bytes"], serde_json::Value::Null);
        assert_eq!(dry["volume_free_changes"], serde_json::json!([]));
    }
}
