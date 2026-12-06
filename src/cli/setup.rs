use acari::application::setup::SetupStep;
use acari::i18n::Language;
use anyhow::{Context, Result};

pub(super) fn run_doctor() -> Result<()> {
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
    Ok(())
}

pub(super) fn install_skill(global: bool, apply: bool) -> Result<()> {
    let base = if global {
        dirs::home_dir().context("home directory unavailable")?
    } else {
        std::env::current_dir()?
    };
    let content = include_str!("../../skills/disk-hygiene/SKILL.md");
    for root in [".agents/skills", ".claude/skills"] {
        let path = base.join(root).join("disk-hygiene/SKILL.md");
        println!("{}", path.display());
        if apply {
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
    Ok(())
}

pub(super) fn run_setup_command(steps: &[SetupStep], yes: bool, lang: Language) -> Result<()> {
    use acari::application::setup::{TerminalPrompter, run_setup};
    let mut prompter = TerminalPrompter::new(yes);
    run_setup(steps, &mut prompter, lang)?;
    Ok(())
}
