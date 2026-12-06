use acari::config::TargetAction;
use acari::config::target_config::{self, format_modified_time};
use acari::i18n::{Language, msg};
use anyhow::{Context, Result};

pub(super) fn run_target(action: &TargetAction, lang: Language) -> Result<()> {
    match action {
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
    }
    Ok(())
}
