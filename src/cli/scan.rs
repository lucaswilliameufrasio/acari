use acari::application::cleaner::CleanMode;
use acari::application::commands::{
    enforce_headless_clean_safety_l10n, merge_excludes, prepare_targets, start_scan,
};
use acari::application::headless::run_headless;
use acari::config::Cli;
use acari::config::target_config::{self, format_modified_time};
use acari::i18n::{Language, msg};
use acari::infrastructure::distro;
use acari::ui::app::run_tui;
use anyhow::Result;

pub(super) async fn run_scan(cli: &Cli, lang: Language) -> Result<()> {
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
