use acari::config::{Cli, Commands, SkillAction};
use acari::i18n::Language;
use anyhow::{Context, Result};

mod desktop;
mod disk;
mod history;
mod project;
mod scan;
mod setup;
mod targets;
mod worktrees;

pub(super) async fn dispatch(cli: &Cli, lang: Language) -> Result<()> {
    if cli.desktop {
        return acari::ui::desktop::run_desktop();
    }

    match &cli.command {
        Some(Commands::Clean(options)) => {
            std::process::exit(acari::application::automation::run(options, None)?)
        }
        Some(Commands::Ensure { free, options }) => {
            let goal = acari::infrastructure::exec::parse_human_size(free)
                .filter(|n| *n > 0)
                .context("expected positive --free size, e.g. 10GiB")?;
            std::process::exit(acari::application::automation::run(options, Some(goal))?)
        }
        Some(Commands::Doctor) => setup::run_doctor(),
        Some(Commands::Maintain {
            target,
            item,
            days,
            apply,
        }) => acari::application::maintenance::run(*target, item.as_deref(), *days, *apply),
        Some(Commands::Desktop { action }) => desktop::desktop_command(action.as_ref()),
        Some(Commands::Skill {
            action: SkillAction::Install { global, apply, .. },
        }) => setup::install_skill(*global, *apply),
        Some(Commands::Worktrees {
            ticket_regex,
            repo,
            stale_days,
            remove,
            apply,
        }) => worktrees::run_worktrees(repo, *stale_days, remove.as_deref(), *apply, ticket_regex),
        Some(Commands::Check {
            hook,
            notify,
            json,
            path,
        }) => disk::run_check(*hook, *notify, *json, path.as_deref(), lang),
        Some(Commands::Mcp) => {
            // Blocking stdio loop; scans inside it re-enter the runtime.
            tokio::task::spawn_blocking(move || acari::application::mcp::run_mcp(lang)).await?
        }
        Some(Commands::Setup { steps, yes }) => setup::run_setup_command(steps, *yes, lang),
        Some(Commands::Guide {
            diff,
            free,
            paths,
            min_size,
            stale_days,
            category,
            all,
            json,
            background,
        }) => disk::run_guide_command(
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
        ),
        Some(Commands::History { clear, json }) => {
            history::run_history(*clear, *json, lang);
            Ok(())
        }
        Some(Commands::Df { breakdown }) => disk::run_df(*breakdown, lang).await,
        Some(Commands::Du {
            path,
            top,
            min_size,
        }) => disk::run_du(path.as_deref(), *top, min_size, lang),
        Some(Commands::Target { action }) => targets::run_target(action, lang),
        Some(Commands::Project { action }) => {
            project::run_project(action.as_ref(), cli.allocated_size, lang).await
        }
        None => scan::run_scan(cli, lang).await,
    }
}
