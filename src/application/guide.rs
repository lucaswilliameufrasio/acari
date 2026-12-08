//! `acari guide`: explain where the disk went and walk the user to the next
//! cleanup step, including space no built-in target covers.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::domain::insights::{Category, Finding};
use crate::i18n::Language;

mod diff;
mod plan;
mod render;
mod report;
mod report_io;

pub use render::render_text;
pub use report::{build_report, build_report_cancellable, only_category};
pub use report_io::{SAVED_REPORT, load_saved_report, report_age_days, run_guide, save_report};

#[derive(Debug, Clone)]
pub struct GuideOptions {
    pub diff: bool,
    pub free_goal: Option<u64>,
    /// Paths to explore; empty means the home directory (plus the system
    /// temp directory when it lives on the same disk).
    pub paths: Vec<PathBuf>,
    pub min_bytes: u64,
    pub stale_days: u64,
    pub category: Option<Category>,
    /// Items shown per category in text output (0 = all).
    pub per_category: usize,
    pub show_progress: bool,
    /// Low I/O priority, no output: only refresh the saved report.
    pub background: bool,
}

impl Default for GuideOptions {
    fn default() -> Self {
        Self {
            diff: false,
            free_goal: None,
            paths: Vec::new(),
            min_bytes: 1_000_000_000,
            stale_days: 30,
            category: None,
            per_category: 5,
            show_progress: true,
            background: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    pub path: PathBuf,
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootUsage {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategorySummary {
    pub category: Category,
    pub label: String,
    pub bytes: u64,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Totals {
    /// Everything the findings explain (nested findings counted once).
    pub explained: u64,
    /// Regenerates on its own: caches and build outputs.
    pub safe: u64,
    /// Managed by an application (games, VMs...).
    pub app: u64,
    /// User data or unknown content.
    pub review: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NextStep {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuideReport {
    #[serde(default)]
    pub requires_admin: Vec<AdminFinding>,
    #[serde(default = "report_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub min_bytes: Option<u64>,
    /// When the report was produced (unix seconds).
    #[serde(default)]
    pub generated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<Volume>,
    pub roots: Vec<RootUsage>,
    /// Volume used minus measured bytes on that volume, including inaccessible
    /// subtrees, snapshots, metadata and usage outside the roots (legacy name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_roots: Option<u64>,
    pub categories: Vec<CategorySummary>,
    pub findings: Vec<Finding>,
    pub totals: Totals,
    pub next_steps: Vec<NextStep>,
    pub scan_errors: u64,
    #[serde(default)]
    pub unmeasured_paths: std::collections::BTreeSet<PathBuf>,
    #[serde(default)]
    pub denied_paths: std::collections::BTreeSet<PathBuf>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminFinding {
    pub target: String,
    pub reason: String,
    pub command: String,
    pub bytes: Option<u64>,
}

fn report_version() -> u32 {
    1
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn tr(lang: Language, pt: &'static str, en: &'static str) -> &'static str {
    match lang {
        Language::Portuguese => pt,
        Language::English => en,
    }
}

pub fn category_slug(category: Category) -> &'static str {
    match category {
        Category::Recurring => "recurring",
        Category::Games => "games",
        Category::Media => "media",
        Category::Downloads => "downloads",
        Category::ProjectBuilds => "project-builds",
        Category::Worktrees => "worktrees",
        Category::DevCaches => "dev-caches",
        Category::Toolchains => "toolchains",
        Category::Containers => "containers",
        Category::VirtualMachines => "vms",
        Category::LargeFiles => "large-files",
        Category::Temp => "temp",
        Category::Trash => "trash",
        Category::Other => "other",
    }
}

pub fn parse_category(raw: &str) -> Option<Category> {
    const ALL: [Category; 14] = [
        Category::Recurring,
        Category::Games,
        Category::Media,
        Category::Downloads,
        Category::ProjectBuilds,
        Category::Worktrees,
        Category::DevCaches,
        Category::Toolchains,
        Category::Containers,
        Category::VirtualMachines,
        Category::LargeFiles,
        Category::Temp,
        Category::Trash,
        Category::Other,
    ];
    ALL.into_iter().find(|c| category_slug(*c) == raw)
}

pub fn category_slugs() -> Vec<&'static str> {
    [
        "recurring",
        "games",
        "media",
        "downloads",
        "project-builds",
        "worktrees",
        "dev-caches",
        "toolchains",
        "containers",
        "vms",
        "large-files",
        "temp",
        "trash",
        "other",
    ]
    .to_vec()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::config::target_config::TargetConfig;
    use crate::domain::format_bytes;
    use crate::domain::insights::{Action, ExploreData, Risk};

    use super::report::explain_recurring;
    use super::*;

    #[test]
    fn historical_regrowth_changes_advice_without_inflating_current_size() {
        let history = include_str!("../../tests/fixtures/recurring/history.log")
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut findings = vec![Finding {
            path: "/repo/target".into(),
            bytes: 100,
            files: 1,
            category: Category::ProjectBuilds,
            label: "build".into(),
            risk: Risk::Safe,
            action: Action::Review,
            hint: String::new(),
            idle_days: None,
            details: vec![],
        }];
        let now =
            crate::infrastructure::timestamps::legacy_utc_seconds("2026-11-26 09:00:00").unwrap();
        explain_recurring(&mut findings, &history, &ExploreData::default(), &[], now);
        assert_eq!(findings[0].category, Category::Recurring);
        assert!(findings[0].hint.contains(&format_bytes(38_000_000_000)));
        assert!(findings[0].hint.contains("CARGO_TARGET_DIR"));
        assert_eq!(findings[0].bytes, 100);
    }

    #[test]
    fn recurring_hint_reports_measured_volume_gain_apart_from_logical_size() {
        let now = 1_800_000_000;
        let entry = |at: u64, change: Option<i64>| {
            format!(
                r#"path-cleanup {{"path":"/repo/target","removed_logical_bytes":3000000000,"volume_free_change_bytes":{},"at":{at},"repository":null}}"#,
                change.map_or("null".to_owned(), |c| c.to_string())
            )
        };
        let history = vec![
            entry(now - 3_600, Some(1_000_000_000)),
            entry(now - 7_200, Some(500_000_000)),
            entry(now - 10_800, None),
        ];
        let mut findings = vec![Finding {
            path: "/repo/target".into(),
            bytes: 100,
            files: 1,
            category: Category::ProjectBuilds,
            label: "build".into(),
            risk: Risk::Safe,
            action: Action::Review,
            hint: String::new(),
            idle_days: None,
            details: vec![],
        }];
        explain_recurring(&mut findings, &history, &ExploreData::default(), &[], now);
        let hint = &findings[0].hint;
        assert!(
            hint.contains(&format!(
                "{} of files removed (logical size) across 3 cleanups",
                format_bytes(9_000_000_000)
            )),
            "{hint}"
        );
        assert!(
            hint.contains(&format!(
                "regained {} in the 2 cleanup(s) where it was measured",
                format_bytes(1_500_000_000)
            )),
            "{hint}"
        );
    }

    #[test]
    fn a_negative_volume_change_is_reported_as_a_loss() {
        let now = 1_800_000_000;
        let entry = |at: u64, change: i64| {
            format!(
                r#"path-cleanup {{"path":"/repo/target","removed_logical_bytes":3000000000,"volume_free_change_bytes":{change},"at":{at},"repository":null}}"#
            )
        };
        let history = vec![entry(now - 3_600, -2_000_000_000), entry(now - 7_200, 0)];
        let mut findings = vec![Finding {
            path: "/repo/target".into(),
            bytes: 100,
            files: 1,
            category: Category::ProjectBuilds,
            label: "build".into(),
            risk: Risk::Safe,
            action: Action::Review,
            hint: String::new(),
            idle_days: None,
            details: vec![],
        }];
        explain_recurring(&mut findings, &history, &ExploreData::default(), &[], now);
        let hint = &findings[0].hint;
        assert!(
            hint.contains(&format!(
                "The volume lost {} in the 2 cleanup(s)",
                format_bytes(2_000_000_000)
            )),
            "{hint}"
        );
        assert!(!hint.contains("regained 0 B"), "{hint}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn root_totals_from_another_volume_do_not_claim_compression() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let report = GuideReport {
            requires_admin: Vec::new(),
            schema_version: 1,
            min_bytes: Some(1),
            generated_at: 0,
            volume: Some(Volume {
                path: root.clone(),
                total: 100,
                used: 10,
                free: 90,
            }),
            roots: vec![
                RootUsage {
                    path: root,
                    bytes: 5,
                },
                RootUsage {
                    path: PathBuf::from("/proc"),
                    bytes: 1_000,
                },
            ],
            outside_roots: None,
            categories: Vec::new(),
            findings: Vec::new(),
            totals: Totals {
                explained: 0,
                safe: 0,
                app: 0,
                review: 0,
            },
            next_steps: Vec::new(),
            scan_errors: 0,
            unmeasured_paths: Default::default(),
            denied_paths: Default::default(),
            elapsed_secs: 0.0,
        };
        let text = render_text(&report, &GuideOptions::default(), Language::English);
        assert!(
            !text.contains("Root totals"),
            "another volume's roots must not be summed in: {text}"
        );
    }

    #[test]
    fn category_slugs_round_trip() {
        for slug in category_slugs() {
            let cat = parse_category(slug).expect("known slug");
            assert_eq!(category_slug(cat), slug);
        }
        assert_eq!(parse_category("nope"), None);
    }

    #[test]
    fn a_sub_megabyte_build_is_reported_when_min_size_is_lower() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("app");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(project.join("target/debug/small"), vec![1u8; 500_000]).unwrap();

        let opts = GuideOptions {
            paths: vec![root.clone()],
            min_bytes: 1_000_000,
            show_progress: false,
            ..GuideOptions::default()
        };
        let report = build_report(&opts, &TargetConfig::default(), Language::English);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.category == Category::ProjectBuilds && f.path == project.join("target")),
            "a 500 kB build must survive the --min-size 1 MB scan: {:#?}",
            report.findings
        );
    }

    #[test]
    fn a_build_outside_the_configured_roots_points_to_setup() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("app");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(project.join("target/debug/big"), vec![1u8; 3_000_000]).unwrap();

        let mut cfg = TargetConfig::default();
        cfg.project_scan.roots = vec![root.join("elsewhere").display().to_string()];

        let opts = GuideOptions {
            paths: vec![root.clone()],
            min_bytes: 1_000_000,
            stale_days: 0,
            show_progress: false,
            ..GuideOptions::default()
        };
        let report = build_report(&opts, &cfg, Language::English);
        let step = report
            .next_steps
            .iter()
            .find(|s| s.title.starts_with("Delete"))
            .expect("stale build step");
        assert_eq!(
            step.command.as_deref(),
            Some("acari setup"),
            "acari project would not reach a build outside the roots"
        );
    }

    #[test]
    fn report_explains_a_project_tree_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("app");
        fs::create_dir_all(project.join("target/debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(project.join("target/debug/big"), vec![1u8; 3_000_000]).unwrap();

        let opts = GuideOptions {
            paths: vec![root.clone()],
            min_bytes: 1_000_000,
            show_progress: false,
            ..GuideOptions::default()
        };
        let cfg = TargetConfig::default();
        let report = build_report(&opts, &cfg, Language::English);

        let build = report
            .findings
            .iter()
            .find(|f| f.category == Category::ProjectBuilds)
            .expect("cargo target found");
        assert_eq!(build.path, project.join("target"));
        assert!(report.totals.safe >= 3_000_000);
        // Fresh build: no "stale builds" step, but setup is suggested since
        // no project roots are configured.
        assert!(
            report
                .next_steps
                .iter()
                .any(|s| s.command.as_deref() == Some("acari setup"))
        );

        let text = render_text(&report, &opts, Language::English);
        assert!(text.contains("PROJECT BUILDS"), "{text}");
        assert!(text.contains("cargo clean --manifest-path"), "{text}");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["findings"][0]["category"], "project_builds");
    }
}
