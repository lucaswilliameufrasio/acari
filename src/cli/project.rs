use acari::application::cleaner::CleanMode;
use acari::application::commands::{
    enforce_headless_clean_safety_l10n, merge_excludes, start_scan,
};
use acari::config::ProjectAction;
use acari::config::target_config::{self, format_modified_time};
use acari::domain::project_scan::{self, builtin_patterns};
use acari::i18n::{Language, msg};
use acari::ui::app::run_tui;
use anyhow::Result;

pub(super) async fn run_project(
    action: Option<&ProjectAction>,
    allocated_size: bool,
    lang: Language,
) -> Result<()> {
    match action {
        Some(ProjectAction::Setup { paths }) => {
            let mut cfg = target_config::load_config();
            if paths.is_empty() {
                println!("{}", msg::project_setup_help(lang));
                print_project_roots(lang, &cfg);
                println!("{}", msg::project_suggestions_note(lang));
                if let Some(home) = dirs::home_dir() {
                    for path in target_config::suggested_project_roots(&home) {
                        println!("  acari project add-root {:?}", path.display().to_string());
                    }
                }
            } else {
                for path in paths {
                    cfg.add_project_root(path)?;
                }
                target_config::save_config(&cfg)?;
                print_project_roots(lang, &cfg);
            }
        }
        None => {
            let cfg = target_config::load_config();
            acari::ui::project::run_project_tui(&cfg, lang)?;
        }
        Some(ProjectAction::AddRoot { path }) => {
            let mut cfg = target_config::load_config();
            if !cfg.add_project_root(path)? {
                println!("{}", msg::root_already_exists(lang).replace("{path}", path));
            } else {
                target_config::save_config(&cfg)?;
                let time = format_modified_time().unwrap_or_default();
                println!("{}", msg::root_added(lang).replace("{path}", path));
                println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
            }
        }
        Some(ProjectAction::RemoveRoot { path }) => {
            let mut cfg = target_config::load_config();
            if cfg.remove_project_root(path) {
                target_config::save_config(&cfg)?;
                let time = format_modified_time().unwrap_or_default();
                println!("{}", msg::root_removed(lang).replace("{path}", path));
                println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
            } else {
                println!("{}", msg::root_not_found(lang).replace("{path}", path));
            }
        }
        Some(ProjectAction::ListRoots) => {
            let cfg = target_config::load_config();
            print_project_roots(lang, &cfg);
        }
        Some(ProjectAction::AddPattern { pattern }) => {
            let mut cfg = target_config::load_config();
            let builtins = builtin_patterns();
            if builtins.iter().any(|p| p == pattern) {
                println!(
                    "{}",
                    msg::pattern_is_builtin(lang).replace("{pattern}", pattern)
                );
            } else {
                match cfg.add_pattern(pattern) {
                    Ok(true) => {
                        target_config::save_config(&cfg)?;
                        let time = format_modified_time().unwrap_or_default();
                        println!("{}", msg::pattern_added(lang).replace("{pattern}", pattern));
                        println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
                    }
                    Ok(false) => {
                        println!(
                            "{}",
                            msg::pattern_exists(lang).replace("{pattern}", pattern)
                        );
                    }
                    Err(e) => {
                        println!("{}", msg::pattern_invalid_name(lang));
                        eprintln!("  ({e})");
                    }
                }
            }
        }
        Some(ProjectAction::RemovePattern { pattern }) => {
            let mut cfg = target_config::load_config();
            let len = cfg.project_scan.patterns.len();
            cfg.project_scan.patterns.retain(|p| p != pattern);
            if cfg.project_scan.patterns.len() < len {
                target_config::save_config(&cfg)?;
                let time = format_modified_time().unwrap_or_default();
                println!(
                    "{}",
                    msg::pattern_removed(lang).replace("{pattern}", pattern)
                );
                println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
            } else {
                println!(
                    "{}",
                    msg::pattern_not_found(lang).replace("{pattern}", pattern)
                );
            }
        }
        Some(ProjectAction::ListPatterns) => {
            let cfg = target_config::load_config();
            print_project_patterns(lang, &cfg);
        }
        Some(ProjectAction::ClearPatterns) => {
            let mut cfg = target_config::load_config();
            let count = cfg.project_scan.patterns.len();
            cfg.project_scan.patterns.clear();
            target_config::save_config(&cfg)?;
            println!(
                "{}",
                msg::patterns_cleared(lang).replace("{n}", &count.to_string())
            );
            if let Some(time) = format_modified_time() {
                println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
            }
        }
        Some(ProjectAction::Scan {
            roots,
            patterns,
            no_default_patterns,
            headless,
            clean,
            dry_run,
            yes,
            excludes,
            json,
        }) => {
            let cfg = target_config::load_config();
            let io_priority = cfg.scan.io_priority;

            let roots = if roots.is_empty() {
                cfg.project_scan.roots.clone()
            } else {
                roots.to_vec()
            };

            if roots.is_empty() {
                anyhow::bail!(
                    "{}\n{}",
                    msg::project_not_scanned(lang),
                    msg::project_setup_help(lang)
                );
            }

            let all_excludes = merge_excludes(excludes, &cfg.scan.exclude_patterns);
            let all_patterns = merge_excludes(patterns, &cfg.project_scan.patterns);

            let discovery = collect_project_targets(
                &roots,
                &all_patterns,
                *no_default_patterns,
                &all_excludes,
                lang,
            );
            let discovered = discovery.targets;

            if discovered.is_empty() && !(*headless && *json) {
                return Ok(());
            }

            if *headless {
                enforce_headless_clean_safety_l10n(*headless, *clean, *dry_run, *yes, lang)?;
                let clean_mode = if *dry_run {
                    CleanMode::DryRun
                } else {
                    CleanMode::Execute
                };
                let (tx, rx, _scan_handle) = start_scan(
                    discovered.clone(),
                    all_excludes,
                    io_priority,
                    allocated_size,
                );
                acari::application::headless::run_headless_with_discovery_errors(
                    tx,
                    rx,
                    discovered,
                    *clean,
                    clean_mode,
                    lang,
                    *json,
                    discovery.errors,
                )
                .await?;
            } else {
                run_tui(
                    &discovered,
                    all_excludes,
                    lang,
                    io_priority,
                    allocated_size,
                    true,
                    discovery.errors,
                )?;
            }
        }
    }
    Ok(())
}

fn print_project_patterns(lang: Language, cfg: &target_config::TargetConfig) {
    println!("{}", msg::builtin_patterns_header(lang));
    let builtins = builtin_patterns();
    for chunk in builtins.chunks(5) {
        println!("  {}", chunk.join("  "));
    }
    println!(
        "  {}",
        msg::pattern_count(lang).replace("{n}", &builtins.len().to_string())
    );
    println!();
    if cfg.project_scan.patterns.is_empty() {
        println!("{}", msg::no_custom_patterns(lang));
    } else {
        println!("{}", msg::custom_patterns_header(lang));
        for p in &cfg.project_scan.patterns {
            println!("  {}", p);
        }
    }
}

fn print_project_roots(lang: Language, cfg: &target_config::TargetConfig) {
    if cfg.project_scan.roots.is_empty() {
        println!("{}", msg::no_roots_configured(lang));
    } else {
        println!("{}", msg::roots_header(lang));
        for r in &cfg.project_scan.roots {
            println!("  {}", r);
        }
    }
}

fn collect_project_targets(
    roots: &[String],
    patterns: &[String],
    no_default_patterns: bool,
    excludes: &[String],
    lang: Language,
) -> project_scan::DiscoveryReport {
    let roots: Vec<&str> = roots.iter().map(|s| s.as_str()).collect();
    let discovered =
        project_scan::discover_junk_dirs_report(&roots, patterns, no_default_patterns, excludes);
    if discovered.targets.is_empty() {
        eprintln!("{}", msg::no_junk_found(lang));
    } else {
        eprintln!(
            "[project-scan] {}",
            msg::junk_found(lang).replace("{n}", &discovered.targets.len().to_string())
        );
    }
    discovered
}
