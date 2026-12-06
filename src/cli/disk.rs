use acari::application::commands::{prepare_targets, start_scan};
use acari::config::target_config;
use acari::domain::project_scan;
use acari::domain::{CleanTarget, format_bytes};
use acari::i18n::{Language, msg};
use anyhow::{Context, Result};

pub(super) async fn run_df(breakdown: bool, lang: Language) -> Result<()> {
    print_df(lang);
    if breakdown {
        print_df_breakdown(lang).await;
    }
    Ok(())
}

fn print_df(lang: Language) {
    use acari::infrastructure::df::disk_overview;
    let overview = disk_overview();
    println!("{}", msg::df_title(lang));
    println!("  {} {}", msg::df_device(lang), overview.device);
    if !overview.available {
        println!("  {}", msg::df_unavailable(lang));
        return;
    }
    println!("  {} {}", msg::df_total(lang), format_bytes(overview.total));
    println!("  {} {}", msg::df_used(lang), format_bytes(overview.used));
    println!("  {} {}", msg::df_free(lang), format_bytes(overview.free));
    println!("  {} {:.0}%", msg::df_usage(lang), overview.usage_percent);
    if let Some(purgeable) = overview.purgeable {
        println!("  {} {}", msg::df_purgeable(lang), format_bytes(purgeable));
    }
}

/// Scan the given targets silently and return the grand total that counts
/// every scanned path exactly once (nested/duplicate targets count once).
async fn scan_targets_total(
    targets: Vec<CleanTarget>,
    cfg: &target_config::TargetConfig,
) -> (u64, u64, u64) {
    use std::collections::HashMap;

    use acari::application::headless::count_non_overlapping_total;
    use acari::domain::AppEvent;

    let lookup: HashMap<String, CleanTarget> = targets
        .iter()
        .cloned()
        .map(|target| (target.name.to_string(), target))
        .collect();
    let (_tx, mut rx, handle) = start_scan(
        targets,
        cfg.scan.exclude_patterns.clone(),
        cfg.scan.io_priority,
        true,
    );
    let mut completed: HashMap<String, (CleanTarget, u64, u64)> = HashMap::new();
    let mut errors = 0_u64;
    while let Some(event) = rx.recv().await {
        match event {
            AppEvent::TargetCompleted {
                target_name,
                target_path: _,
                total_bytes,
                files_scanned,
                scan_errors,
            } => {
                errors = errors.saturating_add(scan_errors);
                if let Some(target) = lookup.get(&target_name) {
                    completed.insert(target_name, (target.clone(), total_bytes, files_scanned));
                }
            }
            AppEvent::ScanFinished => break,
            _ => {}
        }
    }
    if handle.await.is_err() {
        errors = errors.saturating_add(1);
    }
    let dangerous = completed
        .iter()
        .filter(|(_, (target, _, _))| target.is_dangerous())
        .map(|(name, row)| (name.clone(), row.clone()))
        .collect();
    (
        count_non_overlapping_total(&completed),
        count_non_overlapping_total(&dangerous),
        errors,
    )
}

/// Estimates by source, deliberately not an exact partition of volume usage.
async fn print_df_breakdown(lang: Language) {
    let cfg = target_config::load_config();
    println!("{}", msg::df_breakdown_scanning(lang));

    let targets = prepare_targets(&[], &[], &cfg.custom_targets);
    let (junk_total, dangerous, mut errors) = scan_targets_total(targets, &cfg).await;

    let (project_total, project_dangerous) = if cfg.project_scan.roots.is_empty() {
        (0, 0)
    } else {
        let roots: Vec<&str> = cfg.project_scan.roots.iter().map(String::as_str).collect();
        let discovery = project_scan::discover_junk_dirs_report(
            &roots,
            &cfg.project_scan.patterns,
            false,
            &cfg.scan.exclude_patterns,
        );
        errors = errors.saturating_add(discovery.errors);
        let discovered = discovery.targets;
        if discovered.is_empty() {
            (0, 0)
        } else {
            let (bytes, dangerous, scan_errors) = scan_targets_total(discovered, &cfg).await;
            errors = errors.saturating_add(scan_errors);
            (bytes, dangerous)
        }
    };

    println!("  {}", msg::df_breakdown_title(lang));
    println!(
        "    {} {}",
        msg::df_breakdown_junk_targets(lang),
        format_bytes(junk_total)
    );
    if cfg.project_scan.roots.is_empty() {
        println!("    {}", msg::project_not_scanned(lang));
        println!("    {}", msg::project_setup_help(lang));
    } else {
        println!(
            "    {} {}",
            msg::df_breakdown_junk_projects(lang),
            format_bytes(project_total)
        );
        for root in &cfg.project_scan.roots {
            println!("      {root}");
        }
    }
    println!(
        "    {} {}",
        if lang == Language::Portuguese {
            "Incluído nos alvos gerais, perigosos:"
        } else {
            "Included in general targets, dangerous:"
        },
        format_bytes(dangerous)
    );
    if !cfg.project_scan.roots.is_empty() {
        println!(
            "    {} {}",
            if lang == Language::Portuguese {
                "Incluído nos projetos, perigosos:"
            } else {
                "Included in projects, dangerous:"
            },
            format_bytes(project_dangerous)
        );
    }
    println!("  {}", msg::estimate_caveat(lang));
    if errors > 0 {
        println!(
            "  {}",
            msg::incomplete_scan(lang).replace("{errors}", &errors.to_string())
        );
    }
}

/// `acari du [path]`: largest directories under a path, du-style, largest
/// first. This is what finds the multi-GB stragglers no cache target covers
/// (emulator images, toolchain stores, stray screenshot folders).
pub(super) fn run_du(path: Option<&str>, top: usize, min_size: &str, lang: Language) -> Result<()> {
    use acari::infrastructure::du;
    use acari::infrastructure::exec::parse_human_size;

    let root = match path {
        Some(raw) => acari::domain::expand_tilde(raw),
        None => dirs::home_dir().context("could not determine home directory")?,
    };
    let min_bytes = parse_human_size(min_size)
        .with_context(|| format!("invalid --min-size value: {min_size}"))?;

    println!(
        "{}",
        msg::du_title(lang)
            .replace("{path}", &root.display().to_string())
            .replace("{min}", min_size)
    );
    let entries = du::largest_dirs(&root, top, min_bytes);
    if entries.is_empty() {
        println!("{}", msg::du_empty(lang));
        return Ok(());
    }
    for entry in &entries {
        println!(
            "  {:>12}  {}",
            format_bytes(entry.bytes),
            entry.path.display()
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_guide_command(
    paths: &[String],
    min_size: &str,
    stale_days: u64,
    category: Option<&str>,
    all: bool,
    json: bool,
    background: bool,
    diff: bool,
    free: Option<&str>,
    lang: Language,
) -> Result<()> {
    use acari::application::guide::{self, GuideOptions};
    use acari::infrastructure::exec::parse_human_size;

    let min_bytes = parse_human_size(min_size)
        .with_context(|| format!("invalid --min-size value: {min_size}"))?;
    let category = match category {
        Some(raw) => Some(guide::parse_category(raw).with_context(|| {
            format!(
                "unknown category {raw:?}; use one of: {}",
                guide::category_slugs().join(", ")
            )
        })?),
        None => None,
    };
    let opts = GuideOptions {
        paths: paths
            .iter()
            .map(|p| acari::domain::expand_tilde(p))
            .collect(),
        min_bytes,
        stale_days,
        category,
        per_category: if all { 0 } else { 5 },
        show_progress: !json,
        background,
        diff,
        free_goal: free
            .map(|s| parse_human_size(s).with_context(|| format!("invalid --free value: {s}")))
            .transpose()?,
    };
    guide::run_guide(&opts, json, lang)
}

pub(super) fn run_check(
    hook: bool,
    notify: bool,
    json: bool,
    path: Option<&std::path::Path>,
    lang: Language,
) -> Result<()> {
    use acari::application::check::{CheckMode, run_check_at};
    let mode = if hook {
        CheckMode::Hook
    } else if notify {
        CheckMode::Notify
    } else if json {
        CheckMode::Json
    } else {
        CheckMode::Human
    };
    run_check_at(mode, lang, path)?;
    Ok(())
}
