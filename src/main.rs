use acari::application::cleaner::CleanMode;
use acari::application::commands::{
    enforce_headless_clean_safety_l10n, merge_excludes, prepare_targets, start_scan,
};
use acari::application::headless::run_headless;
use acari::config::target_config::{self, format_modified_time};
use acari::config::{Cli, Commands, ProjectAction, TargetAction};
use acari::domain::project_scan::{self, builtin_patterns};
use acari::domain::{CleanTarget, format_bytes};
use acari::i18n::{Language, detect_language, msg};
use acari::infrastructure::distro;
use acari::ui::app::run_tui;
use anyhow::{Context, Result};
use clap::Parser;

fn print_all_targets(lang: Language) {
    let cfg = target_config::load_config();
    let targets = prepare_targets(&[], &[], &cfg.custom_targets);
    let dinfo = distro::detect();
    println!(
        "{}",
        msg::distro_info(lang).replace("{os}", &dinfo.pretty_name)
    );
    println!();
    for target in &targets {
        let is_custom = target.is_custom();
        let origin = if is_custom {
            msg::target_list_custom(lang)
        } else {
            msg::target_list_builtin(lang)
        };
        println!("{} {}", target.name, origin);
        if !is_custom {
            println!("  {}{}", msg::target_path(lang), target.path);
            println!("  {}{}", msg::target_desc(lang), target.description);
        } else {
            println!("  (custom path, use 'acari target list' for details)");
        }
        println!();
    }
    if let Some(time) = format_modified_time() {
        println!(
            "{}",
            msg::config_last_modified(lang).replace("{time}", &time)
        );
    }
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

fn run_history(clear: bool, json: bool, lang: Language) {
    use acari::infrastructure::history;

    let entries = history::read_entries();
    let events: Vec<history::HistoryEvent> = entries
        .iter()
        .map(|line| history::parse_entry(line))
        .collect();
    if json {
        println!("{}", serde_json::json!({ "events": events }));
    } else if entries.is_empty() {
        println!("{}", msg::history_empty(lang));
    } else {
        println!("{}", msg::history_header(lang));
        for event in &events {
            println!("  {}", msg::history_event(lang, event));
        }
    }

    if clear {
        if let Err(e) = history::clear() {
            eprintln!(
                "{}",
                msg::history_clear_error(lang).replace("{err}", &e.to_string())
            );
        } else {
            println!("{}", msg::history_cleared(lang));
        }
    }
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
fn run_du(path: Option<&str>, top: usize, min_size: &str, lang: Language) -> Result<()> {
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
fn run_guide_command(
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

#[tokio::main]
async fn main() -> Result<()> {
    let lang = detect_language();
    let cli = Cli::parse();
    acari::application::commands::require_unprivileged_user()?;

    if cli.desktop {
        return acari::ui::desktop::run_desktop();
    }

    if let Some(cmd) = &cli.command {
        match cmd {
            Commands::Clean(options) => {
                std::process::exit(acari::application::automation::run(options, None)?)
            }
            Commands::Ensure { free, options } => {
                let goal = acari::infrastructure::exec::parse_human_size(free)
                    .filter(|n| *n > 0)
                    .context("expected positive --free size, e.g. 10GiB")?;
                std::process::exit(acari::application::automation::run(options, Some(goal))?)
            }
            Commands::Doctor => {
                use acari::infrastructure::{agents, schedule, state};
                let home = dirs::home_dir().context("home directory unavailable")?;
                let data = state::data_dir();
                let parent = data
                    .ancestors()
                    .find(|p| p.is_dir())
                    .context("missing state directory parent")?;
                match tempfile::NamedTempFile::new_in(parent) {
                    Ok(_) => println!("State {}: writable", data.display()),
                    Err(e) => println!(
                        "State {}: {e}; check permissions or ACARI_DATA_HOME",
                        data.display()
                    ),
                }
                for job in [schedule::Job::Check, schedule::Job::Report] {
                    println!(
                        "{job:?} schedule installed: {}; active: {:?} (acari setup reminders)",
                        schedule::is_installed(&home, job),
                        schedule::is_active(job)
                    );
                }
                for agent in agents::detect(&home) {
                    println!(
                        "{}: {:?} (acari setup agents)",
                        agent.name(),
                        agents::status(agent, &home)
                    );
                }
                return Ok(());
            }
            Commands::Maintain {
                target,
                item,
                days,
                apply,
            } => {
                acari::application::maintenance::run(*target, item.as_deref(), *days, *apply)?;
                return Ok(());
            }
            Commands::Skill {
                action: acari::config::SkillAction::Install { global, apply, .. },
            } => {
                let base = if *global {
                    dirs::home_dir().context("home directory unavailable")?
                } else {
                    std::env::current_dir()?
                };
                let content = include_str!("../skills/disk-hygiene/SKILL.md");
                for root in [".agents/skills", ".claude/skills"] {
                    let path = base.join(root).join("disk-hygiene/SKILL.md");
                    println!("{}", path.display());
                    if *apply {
                        std::fs::create_dir_all(path.parent().context("missing skill directory")?)?;
                        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
                        std::io::Write::write_all(&mut tmp, content.as_bytes())?;
                        if let Err(err) = tmp.persist_noclobber(&path)
                            && std::fs::read(&path).ok().as_deref() != Some(content.as_bytes())
                        {
                            anyhow::bail!("could not install {}: {err}", path.display());
                        }
                    }
                }
                if !apply {
                    println!("Preview only; pass --apply to install.");
                }
                return Ok(());
            }
            Commands::Worktrees {
                ticket_regex,
                repo,
                stale_days,
                remove,
                apply,
            } => {
                let list = acari::application::worktrees::inspect_with_pattern(
                    repo,
                    *stale_days,
                    remove.as_deref(),
                    *apply,
                    ticket_regex,
                )?;
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            Commands::Check {
                hook,
                notify,
                json,
                path,
            } => {
                use acari::application::check::{CheckMode, run_check_at};
                let mode = if *hook {
                    CheckMode::Hook
                } else if *notify {
                    CheckMode::Notify
                } else if *json {
                    CheckMode::Json
                } else {
                    CheckMode::Human
                };
                run_check_at(mode, lang, path.as_deref())?;
                return Ok(());
            }
            Commands::Mcp => {
                // Blocking stdio loop; scans inside it re-enter the runtime.
                tokio::task::spawn_blocking(move || acari::application::mcp::run_mcp(lang))
                    .await??;
                return Ok(());
            }
            Commands::Setup { steps, yes } => {
                use acari::application::setup::{TerminalPrompter, run_setup};
                let mut prompter = TerminalPrompter::new(*yes);
                run_setup(steps, &mut prompter, lang)?;
                return Ok(());
            }
            Commands::Guide {
                diff,
                free,
                paths,
                min_size,
                stale_days,
                category,
                all,
                json,
                background,
            } => {
                run_guide_command(
                    paths,
                    min_size,
                    *stale_days,
                    category.as_deref(),
                    *all,
                    *json,
                    *background,
                    *diff,
                    free.as_deref(),
                    lang,
                )?;
                return Ok(());
            }
            Commands::History { clear, json } => {
                run_history(*clear, *json, lang);
                return Ok(());
            }
            Commands::Df { breakdown } => {
                print_df(lang);
                if *breakdown {
                    print_df_breakdown(lang).await;
                }
                return Ok(());
            }
            Commands::Du {
                path,
                top,
                min_size,
            } => {
                run_du(path.as_deref(), *top, min_size, lang)?;
                return Ok(());
            }
            Commands::Target { action } => match action {
                TargetAction::Add {
                    name,
                    path,
                    description,
                } => {
                    let desc = description.as_deref().unwrap_or("");
                    let mut cfg = target_config::load_config();
                    if cfg.add(name, path, desc).context("Failed to add target")? {
                        target_config::save_config(&cfg)?;
                        let time = format_modified_time().unwrap_or_default();
                        println!("{}", msg::target_added(lang).replace("{name}", name));
                        println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
                    } else {
                        println!(
                            "{}",
                            msg::target_add_duplicate(lang).replace("{name}", name)
                        );
                    }
                }
                TargetAction::Remove { name } => {
                    let mut cfg = target_config::load_config();
                    if cfg.remove(name) {
                        target_config::save_config(&cfg)?;
                        let time = format_modified_time().unwrap_or_default();
                        println!("{}", msg::target_removed(lang).replace("{name}", name));
                        println!("{}", msg::config_updated_at(lang).replace("{time}", &time));
                    } else {
                        println!("{}", msg::target_not_found(lang).replace("{name}", name));
                    }
                }
                TargetAction::List => {
                    let cfg = target_config::load_config();
                    if cfg.custom_targets.is_empty() {
                        println!("{}", msg::target_list_empty(lang));
                    } else {
                        println!("{}", msg::target_list_header(lang));
                        for t in &cfg.custom_targets {
                            println!("  {} (path: {})", t.name, t.path);
                        }
                        if let Some(time) = format_modified_time() {
                            println!(
                                "\n{}",
                                msg::config_last_modified(lang).replace("{time}", &time)
                            );
                        }
                    }
                }
            },
            Commands::Project { action } => match action {
                Some(ProjectAction::Setup { paths }) => {
                    let mut cfg = target_config::load_config();
                    if paths.is_empty() {
                        println!("{}", msg::project_setup_help(lang));
                        print_project_roots(lang, &cfg);
                        println!("{}", msg::project_suggestions_note(lang));
                        if let Some(home) = dirs::home_dir() {
                            for path in target_config::suggested_project_roots(&home) {
                                println!(
                                    "  acari project add-root {:?}",
                                    path.display().to_string()
                                );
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
                                println!(
                                    "{}",
                                    msg::pattern_added(lang).replace("{pattern}", pattern)
                                );
                                println!(
                                    "{}",
                                    msg::config_updated_at(lang).replace("{time}", &time)
                                );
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
                        enforce_headless_clean_safety_l10n(
                            *headless, *clean, *dry_run, *yes, lang,
                        )?;
                        let clean_mode = if *dry_run {
                            CleanMode::DryRun
                        } else {
                            CleanMode::Execute
                        };
                        let (tx, rx, _scan_handle) = start_scan(
                            discovered.clone(),
                            all_excludes,
                            io_priority,
                            cli.allocated_size,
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
                            cli.allocated_size,
                            true,
                            discovery.errors,
                        )?;
                    }
                }
            },
        }
        return Ok(());
    }

    enforce_headless_clean_safety_l10n(cli.headless, cli.clean, cli.dry_run, cli.yes, lang)?;

    let cfg = target_config::load_config();
    if cfg.project_scan.roots.is_empty() && !cli.list {
        eprintln!(
            "{}\n{}",
            msg::project_not_scanned(lang),
            msg::project_setup_help(lang)
        );
    }
    let io_priority = cfg.scan.io_priority;
    let excludes = merge_excludes(&cli.excludes, &cfg.scan.exclude_patterns);
    let targets = prepare_targets(&cli.targets, &cli.scan_paths, &cfg.custom_targets);

    if cli.list {
        print_all_targets(lang);
        return Ok(());
    }

    if targets.is_empty() {
        println!("{}", msg::no_targets_matched(lang));
        return Ok(());
    }

    let (tx, rx, _scan_handle) = start_scan(
        targets.clone(),
        excludes.clone(),
        io_priority,
        cli.allocated_size,
    );

    if cli.headless {
        let clean_mode = if cli.dry_run {
            CleanMode::DryRun
        } else {
            CleanMode::Execute
        };
        run_headless(tx, rx, targets, cli.clean, clean_mode, lang, cli.json).await
    } else {
        run_tui(
            &targets,
            excludes,
            lang,
            io_priority,
            cli.allocated_size,
            false,
            0,
        )
    }
}
