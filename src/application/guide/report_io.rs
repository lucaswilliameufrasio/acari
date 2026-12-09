use crate::config::target_config;
use crate::i18n::Language;

use super::diff::compare_saved_report;
use super::plan::plan_recovery;
use super::{GuideOptions, GuideReport, build_report, now_secs, only_category, render_text};

/// File name of the last full report, inside the acari data dir.
pub const SAVED_REPORT: &str = "report.json";

pub fn save_report(report: &GuideReport) -> std::io::Result<()> {
    crate::infrastructure::state::write_json(SAVED_REPORT, report)
}

pub fn load_saved_report() -> Option<GuideReport> {
    crate::infrastructure::state::read_json(SAVED_REPORT)
}

/// Age of a report in whole days.
pub fn report_age_days(report: &GuideReport) -> u64 {
    now_secs().saturating_sub(report.generated_at) / 86_400
}

/// Entry point for the CLI.
pub fn run_guide(opts: &GuideOptions, json: bool, lang: Language) -> anyhow::Result<()> {
    let cfg = target_config::load_config();
    let mut report = build_report(opts, &cfg, lang);
    let mut requested_steps = Vec::new();
    if opts.diff {
        compare_saved_report(&report, &mut requested_steps);
    }
    if let Some(goal) = opts.free_goal {
        plan_recovery(&report, goal, &mut requested_steps);
    }
    if opts.paths.is_empty() && opts.min_bytes == GuideOptions::default().min_bytes {
        // Only full default-scope scans are reused by check, hooks and MCP:
        // saving a filtered report would present it as the whole picture.
        if let Err(e) = save_report(&report) {
            eprintln!("warning: could not save the report: {e}");
        }
    }
    if opts.background {
        return Ok(());
    }
    requested_steps.append(&mut report.next_steps);
    report.next_steps = requested_steps;
    if let Some(category) = opts.category {
        report = only_category(report, category, lang);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render_text(&report, opts, lang));
    }
    Ok(())
}
