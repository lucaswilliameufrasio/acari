use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::application::commands::prepare_targets;
use crate::config::target_config::TargetConfig;
use crate::domain::format_bytes;
use crate::domain::insights::{
    self, Action, Category, ExploreData, Finding, InsightOptions, KnownDirs, KnownTarget, Risk,
    display_path, non_overlapping_total,
};
use crate::i18n::Language;
use crate::infrastructure::df;
use crate::infrastructure::explore::{self, ExploreOptions, ExploreProgress};

use super::{
    AdminFinding, CategorySummary, GuideOptions, GuideReport, NextStep, RootUsage, Totals, Volume,
    now_secs, report_version, tr,
};

fn known_dirs(home: &Path) -> KnownDirs {
    // XDG user dirs are localised ("Vídeos"); dirs resolves them properly.
    let keep = |dir: Option<PathBuf>| dir.filter(|d| d != home && d.is_dir());
    KnownDirs {
        home: home.to_path_buf(),
        videos: keep(dirs::video_dir()),
        music: keep(dirs::audio_dir()),
        pictures: keep(dirs::picture_dir()),
        downloads: keep(dirs::download_dir()),
        temp: std::env::temp_dir().canonicalize().ok(),
    }
}

fn default_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![home.to_path_buf()];
    // The temp dir often hides gigabytes, but only matters when it is on the
    // same disk (a tmpfs /tmp lives in RAM).
    if let Ok(temp) = std::env::temp_dir().canonicalize()
        && !temp.starts_with(home)
        && explore::device_of(&temp).is_some()
        && explore::device_of(&temp) == explore::device_of(home)
    {
        roots.push(temp);
    }
    roots
}

fn known_targets(cfg: &TargetConfig) -> Vec<KnownTarget> {
    prepare_targets(&[], &[], &cfg.custom_targets)
        .into_iter()
        .filter(|t| !t.is_command() && !t.path.is_empty())
        .filter_map(|t| {
            let path = t.resolved_path().canonicalize().ok()?;
            Some(KnownTarget {
                name: t.name.to_string(),
                path,
                description: t.description.to_string(),
                // A user-defined path is not a cache acari knows how to
                // regenerate, so it must never be offered as a safe cleanup.
                dangerous: t.is_dangerous() || t.is_custom(),
            })
        })
        .collect()
}

/// Run the exploration and assemble the report (no printing besides the
/// optional progress line on stderr).
pub fn build_report(opts: &GuideOptions, cfg: &TargetConfig, lang: Language) -> GuideReport {
    build_report_cancellable(opts, cfg, lang, Default::default()).expect("uncancelled scan")
}

pub fn build_report_cancellable(
    opts: &GuideOptions,
    cfg: &TargetConfig,
    lang: Language,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<GuideReport> {
    let started = Instant::now();
    let home = dirs::home_dir()
        .and_then(|h| h.canonicalize().ok())
        .unwrap_or_else(|| PathBuf::from("/"));
    let roots = if opts.paths.is_empty() {
        let mut roots = default_roots(&home);
        roots.extend(
            cfg.project_scan
                .roots
                .iter()
                .map(|root| crate::domain::expand_tilde(root)),
        );
        roots
    } else {
        opts.paths.clone()
    };

    let progress_enabled =
        opts.show_progress && !opts.background && std::io::stderr().is_terminal();
    let data = explore::explore_cancellable(
        &roots,
        ExploreOptions {
            big_file_min: opts.min_bytes,
            // Keep directories that can still become findings: a build only
            // needs to reach min_build_bytes (a tenth of min_bytes), so a
            // fixed 1 MB floor would hide small --min-size scans.
            keep_dir_min: (opts.min_bytes / 100).max(1),
            io_priority: if opts.background {
                crate::config::target_config::IoPriority::Low
            } else {
                cfg.scan.io_priority
            },
        },
        cancel.clone(),
        |p: ExploreProgress| {
            if progress_enabled {
                let label = match lang {
                    Language::Portuguese => "varrendo",
                    Language::English => "scanning",
                };
                eprint!(
                    "\r\x1b[2K[guide] {label}: {} itens, {}",
                    p.entries,
                    format_bytes(p.bytes)
                );
                let _ = std::io::stderr().flush();
            }
        },
    );
    if progress_enabled {
        eprint!("\r\x1b[2K");
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let known = known_dirs(&home);
    let insight_opts = InsightOptions {
        min_bytes: opts.min_bytes,
        min_build_bytes: opts.min_bytes / 10,
        stale_days: opts.stale_days,
        now: now_secs(),
    };
    let mut findings =
        insights::build_findings(&data, &known, &known_targets(cfg), &insight_opts, lang);
    let entries = crate::infrastructure::history::retained_entries();
    let samples = crate::infrastructure::state::read_json::<Vec<crate::domain::alerts::Sample>>(
        "disk-samples.json",
    )
    .unwrap_or_default();
    explain_recurring(&mut findings, &entries, &data, &samples, insight_opts.now);
    let mut report = assemble(data, findings, cfg, opts, &home, lang, started);
    if let Some(volume) = &report.volume
        && explore::device_of(&volume.path) == explore::device_of(&home)
        && let (Some(first), Some(last)) = (
            samples.iter().min_by_key(|s| s.at),
            samples.iter().max_by_key(|s| s.at),
        )
        && last.at.saturating_sub(first.at) >= 86400
        && first.free > last.free
    {
        let days = volume.free as f64 / (first.free - last.free) as f64
            * (last.at - first.at) as f64
            / 86400.;
        report.next_steps.push(NextStep {
            title: format!("At the sampled rate this volume will fill in about {days:.1} days."),
            command: None,
        });
    }
    Some(report)
}

/// Repeated removals of one build output within the window.
#[derive(Clone, Copy)]
struct Recurrence {
    count: u64,
    /// Logical size of the removed files.
    removed_logical: u64,
    /// Net measured volume free-space change, over `measured` cleanups.
    volume_gain: i128,
    measured: u64,
    first: u64,
    last: u64,
}

pub(super) fn explain_recurring(
    findings: &mut Vec<Finding>,
    entries: &[String],
    data: &ExploreData,
    samples: &[crate::domain::alerts::Sample],
    now: u64,
) {
    let group = |path: &Path, recorded: Option<&Path>| {
        let name = path.file_name().unwrap_or_default();
        let is_build = crate::domain::insights::BuildKind::RULES
            .iter()
            .any(|(dir, _, _)| name == *dir);
        if !is_build {
            return path.to_owned();
        }
        if let Some(repo) = recorded {
            return repo.join(name);
        }
        for tree in &data.worktrees {
            if let Some(repo) = &tree.main_repo
                && path.starts_with(&tree.path)
            {
                return repo.join(name);
            }
        }
        if let Some(root) = path.ancestors().skip(1).find(|d| d.join(".git").is_dir()) {
            return root.join(name);
        }
        path.to_owned()
    };
    let mut totals = BTreeMap::new();
    for entry in entries {
        let crate::infrastructure::history::HistoryEvent::PathCleanup {
            at,
            path,
            removed_logical_bytes: bytes,
            volume_free_change_bytes,
            repository,
        } = crate::infrastructure::history::parse_entry(entry)
        else {
            continue;
        };
        let key = group(&path, repository.as_deref());
        if at > now || now - at > 7 * 86400 || bytes == 0 {
            continue;
        }
        let t = totals.entry(key).or_insert(Recurrence {
            count: 0,
            removed_logical: 0,
            volume_gain: 0,
            measured: 0,
            first: at,
            last: at,
        });
        t.count += 1;
        t.removed_logical = t.removed_logical.saturating_add(bytes);
        if let Some(change) = volume_free_change_bytes {
            t.volume_gain += change;
            t.measured += 1;
        }
        t.first = t.first.min(at);
        t.last = t.last.max(at);
    }
    let represented: std::collections::HashSet<_> =
        findings.iter().map(|f| group(&f.path, None)).collect();
    for (path, t) in &totals {
        if t.count < 2
            || represented.contains(path)
            || !data.roots.iter().any(|root| path.starts_with(root))
        {
            continue;
        }
        // A just-cleaned directory can be absent or below the display threshold.
        // Keep historical bytes out of current usage and reclamation estimates.
        findings.push(Finding {
            path: path.clone(),
            bytes: 0,
            files: 0,
            category: Category::Recurring,
            label: String::new(),
            risk: Risk::Review,
            action: Action::Review,
            hint: String::new(),
            idle_days: None,
            details: vec![],
        });
    }
    for f in findings.iter_mut() {
        let Some(t) = totals.get(&group(&f.path, None)) else {
            continue;
        };
        let Recurrence {
            count,
            removed_logical: total,
            first,
            last,
            ..
        } = *t;
        if count < 2 {
            continue;
        }
        let prevention = match f.path.file_name().and_then(|s| s.to_str()) {
            Some("target") => "Share a per-repository CARGO_TARGET_DIR or use sccache.",
            Some("node_modules") => "Use pnpm's shared store and reuse the worktree.",
            Some(".dart_tool") => "Share the FVM SDK and close finished worktrees.",
            Some(".gradle") => "Enable org.gradle.caching=true and share the wrapper.",
            Some("vendor") => "Reuse Composer's global cache and keep vendor out of Git.",
            Some("mod") => {
                "Go modules already share a global cache; use GOFLAGS=-modcacherw when needed."
            }
            Some("DerivedData") => {
                "Share compatible Xcode DerivedData and keep one simulator runtime per major."
            }
            _ => "Reuse a development worktree and close completed worktrees.",
        };
        f.category = Category::Recurring;
        f.label = "Repeated cleanup".into();
        f.action = Action::Review;
        f.hint = format!(
            "{} of files removed (logical size) across {count} cleanups in {} day(s); builds or installs likely recreated this output. {prevention}",
            format_bytes(total),
            (last - first).div_ceil(86400).max(1)
        );
        if t.measured > 0 {
            let (verb, amount) = if t.volume_gain < 0 {
                (
                    "lost",
                    u64::try_from(t.volume_gain.unsigned_abs()).unwrap_or(u64::MAX),
                )
            } else {
                ("regained", u64::try_from(t.volume_gain).unwrap_or(u64::MAX))
            };
            f.hint.push_str(&format!(
                " The volume {verb} {} in the {} cleanup(s) where it was measured.",
                format_bytes(amount),
                t.measured
            ));
        }
        if let Some(sample) = samples.iter().rev().find(|s| s.at >= first && s.at <= now) {
            f.hint.push_str(&format!(
                " Volume free at last sample: {}.",
                format_bytes(sample.free)
            ));
        }
    }
}

fn assemble(
    data: ExploreData,
    findings: Vec<Finding>,
    cfg: &TargetConfig,
    opts: &GuideOptions,
    home: &Path,
    lang: Language,
    started: Instant,
) -> GuideReport {
    let roots: Vec<RootUsage> = data
        .roots
        .iter()
        .map(|r| RootUsage {
            path: r.clone(),
            bytes: data.dirs.get(r).map_or(0, |s| s.bytes),
        })
        .collect();

    let volume = data
        .roots
        .first()
        .and_then(|r| df::volume_usage(r).map(|(total, used, free)| (r, total, used, free)))
        .map(|(r, total, used, free)| Volume {
            path: r.clone(),
            total,
            used,
            free,
        });
    let outside_roots = volume.as_ref().map(|v| {
        let dev = explore::device_of(&v.path);
        let on_volume: u64 = roots
            .iter()
            .filter(|r| explore::device_of(&r.path) == dev)
            .map(|r| r.bytes)
            .sum();
        v.used.saturating_sub(on_volume)
    });

    let totals = Totals {
        explained: non_overlapping_total(&findings),
        safe: non_overlapping_total(findings.iter().filter(|f| f.risk == Risk::Safe)),
        app: non_overlapping_total(findings.iter().filter(|f| f.risk == Risk::App)),
        review: non_overlapping_total(findings.iter().filter(|f| f.risk == Risk::Review)),
    };
    let mut next_steps = next_steps(&findings, cfg, opts, outside_roots, home, lang);
    next_steps.push(NextStep {
        title: tr(lang, "Para um hook antes do build/deploy, escolha o perfil e a meta de espaço. Use --guard-cmd ou --lock antes de aplicar. Códigos: 0 OK, 1 erro, 2 meta não atingida, 3 bloqueado.",
            "For a pre-build/deploy hook, select a profile and space goal. Use --guard-cmd or --lock before applying. Exit codes: 0 OK, 1 error, 2 below goal, 3 blocked.").into(),
        command: Some("acari ensure --free 20GiB --profile dev-workstation --dry-run --json".into()),
    });
    next_steps.push(NextStep {
        title: tr(lang,"Prevenção para agentes: instale a skill disk-hygiene. Veja `acari maintain --help` para manutenção por aplicativo.",
            "Prevent repeated builds with the disk-hygiene agent skill. See `acari maintain --help` for app-specific maintenance.").into(),
        command: Some("acari skill install --project".into()),
    });
    if data.errors > 0
        || volume
            .as_ref()
            .zip(outside_roots)
            .is_some_and(|(v, gap)| gap > v.used / 10)
    {
        next_steps.insert(0, NextStep {
            title: tr(lang, "Cobertura parcial: a diferença inclui dados fora das raízes e dados não medidos.", "Partial coverage: the gap includes data outside the scan roots and unmeasured data.").into(),
            command: None,
        });
        #[cfg(target_os = "macos")]
        {
            next_steps.push(NextStep { title: "Full Disk Access: authorize the terminal or acari in Privacy & Security, then rescan. Compare allocated blocks (du -h) with apparent size (du -Ah or stat) for OrbStack data.img, Docker.raw and UTM images.".into(), command: None });
            for cmd in [
                &["tmutil", "listlocalsnapshots", "/"][..],
                &["xcrun", "simctl", "runtime", "list"][..],
            ] {
                let inventory = crate::infrastructure::exec::run_command_get_stdout(cmd)
                    .unwrap_or_else(|e| format!("unavailable: {e}"));
                next_steps.push(NextStep {
                    title: format!("{}:\n{}", cmd.join(" "), inventory.trim()),
                    command: None,
                });
                if inventory.contains("com.apple.os.update")
                    || inventory.contains("MSUPrepareUpdate")
                {
                    next_steps.push(NextStep {
                        title: "Install the pending macOS update to release update snapshots."
                            .into(),
                        command: None,
                    });
                }
            }
        }
    }

    let categories = summarize_categories(&findings, lang);

    GuideReport {
        requires_admin: prepare_targets(&[], &[], &[])
            .into_iter()
            .filter(|t| t.requires_sudo)
            .map(|t| AdminFinding {
                target: t.name.into_owned(),
                reason: t.description.into_owned(),
                command: t.command.join(" "),
                bytes: None,
            })
            .collect(),
        schema_version: report_version(),
        min_bytes: Some(opts.min_bytes),
        generated_at: now_secs(),
        volume,
        roots,
        outside_roots,
        categories,
        findings,
        totals,
        next_steps,
        scan_errors: data.errors,
        denied_paths: data.denied_paths,
        unmeasured_paths: data.unmeasured_paths,
        elapsed_secs: started.elapsed().as_secs_f64(),
    }
}

fn summarize_categories(findings: &[Finding], lang: Language) -> Vec<CategorySummary> {
    let mut by_cat: BTreeMap<Category, Vec<&Finding>> = BTreeMap::new();
    for f in findings {
        by_cat.entry(f.category).or_default().push(f);
    }
    let mut categories: Vec<CategorySummary> = by_cat
        .into_iter()
        .map(|(category, items)| CategorySummary {
            category,
            label: category.label(lang).to_string(),
            bytes: non_overlapping_total(items.iter().copied()),
            count: items.len(),
        })
        .collect();
    categories.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    categories
}

/// Keep only one category's findings (totals and next steps stay global).
pub fn only_category(mut report: GuideReport, category: Category, lang: Language) -> GuideReport {
    report.findings.retain(|f| f.category == category);
    report.categories = summarize_categories(&report.findings, lang);
    report
}

fn next_steps(
    findings: &[Finding],
    cfg: &TargetConfig,
    opts: &GuideOptions,
    outside_roots: Option<u64>,
    home: &Path,
    lang: Language,
) -> Vec<NextStep> {
    let mut steps = Vec::new();
    let covered_by_config = |path: &Path| {
        cfg.project_scan
            .roots
            .iter()
            .any(|root| path.starts_with(crate::domain::expand_tilde(root)))
    };

    // 1. Stale project builds: the cheapest big win.
    let stale: Vec<&Finding> = findings
        .iter()
        .filter(|f| {
            f.category == Category::ProjectBuilds
                && f.idle_days.is_some_and(|d| d >= opts.stale_days)
        })
        .collect();
    if !stale.is_empty() {
        let bytes = non_overlapping_total(stale.iter().copied());
        let title = match lang {
            Language::Portuguese => format!(
                "Apagar {} builds de projetos parados há {}+ dias ({}).",
                stale.len(),
                opts.stale_days,
                format_bytes(bytes)
            ),
            Language::English => format!(
                "Delete {} project builds idle for {}+ days ({}).",
                stale.len(),
                opts.stale_days,
                format_bytes(bytes)
            ),
        };
        let command = if stale.iter().all(|f| covered_by_config(&f.path)) {
            Some("acari project".to_string())
        } else {
            // `acari project` only scans configured roots; point the user to
            // add the folders that actually hold the builds first.
            Some("acari setup".to_string())
        };
        steps.push(NextStep { title, command });
    } else if findings
        .iter()
        .any(|f| f.category == Category::ProjectBuilds && !covered_by_config(&f.path))
    {
        steps.push(NextStep {
            title: tr(
                lang,
                "Configure suas pastas de projetos para limpar builds com `acari project`.",
                "Configure your project folders to clean builds with `acari project`.",
            )
            .to_string(),
            command: Some("acari setup".into()),
        });
    }

    // 2. Caches acari cleans by itself.
    let mut safe_targets: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.risk == Risk::Safe && matches!(f.action, Action::AcariTarget { .. }))
        .collect();
    safe_targets.sort_by_key(|f| std::cmp::Reverse(f.bytes));
    if !safe_targets.is_empty() {
        let bytes = non_overlapping_total(safe_targets.iter().copied());
        let args: Vec<String> = safe_targets
            .iter()
            .take(4)
            .filter_map(|f| match &f.action {
                Action::AcariTarget { target } => Some(format!("-t {}", quote_arg(target))),
                _ => None,
            })
            .collect();
        let title = match lang {
            Language::Portuguese => format!(
                "Limpar caches que se regeneram sozinhos ({}).",
                format_bytes(bytes)
            ),
            Language::English => format!(
                "Clean caches that regenerate on their own ({}).",
                format_bytes(bytes)
            ),
        };
        steps.push(NextStep {
            title,
            command: Some(format!("acari {}", args.join(" "))),
        });
    }

    // 3. The largest things only the user can decide about.
    let mut decide: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.risk != Risk::Safe && f.category != Category::Other)
        .collect();
    decide.sort_by_key(|f| std::cmp::Reverse(f.bytes));
    for f in decide.iter().take(3) {
        let title = match lang {
            Language::Portuguese => format!(
                "Revisar {} ({}): {}",
                display_or_label(f, home),
                format_bytes(f.bytes),
                f.hint
            ),
            Language::English => format!(
                "Review {} ({}): {}",
                display_or_label(f, home),
                format_bytes(f.bytes),
                f.hint
            ),
        };
        steps.push(NextStep {
            title,
            command: f.action.command_line(),
        });
    }

    // 4. Space outside the explored folders.
    if let Some(outside) = outside_roots
        && outside >= opts.min_bytes.saturating_mul(10)
        && opts.paths.is_empty()
    {
        let title = match lang {
            Language::Portuguese => format!(
                "{} não foram contabilizados. Para inspecionar outras pastas do volume:",
                format_bytes(outside)
            ),
            Language::English => format!(
                "{} was not accounted for. To inspect other folders on this volume:",
                format_bytes(outside)
            ),
        };
        steps.push(NextStep {
            title,
            command: Some("acari guide /var /opt /usr".into()),
        });
    }

    steps
}

fn display_or_label(f: &Finding, home: &Path) -> String {
    let shown = display_path(&f.path, home);
    if f.label == shown || f.label.starts_with(&shown) {
        f.label.clone()
    } else {
        format!("{} ({shown})", f.label)
    }
}

fn quote_arg(raw: &str) -> String {
    insights::shell_quote(Path::new(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::target_config::CustomTargetEntry;

    #[test]
    fn custom_targets_are_never_presented_as_safe_caches() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let cfg = TargetConfig {
            custom_targets: vec![CustomTargetEntry {
                name: "My data".into(),
                path: path.display().to_string(),
                description: "user data".into(),
            }],
            ..TargetConfig::default()
        };
        let targets = known_targets(&cfg);
        let custom = targets
            .iter()
            .find(|t| t.name == "My data")
            .expect("custom target is reported");
        assert!(
            custom.dangerous,
            "a custom target is not a regenerable cache"
        );
    }
}
