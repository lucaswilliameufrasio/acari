use acari::config::Cli;
use acari::i18n::detect_language;
use anyhow::Result;
use clap::Parser;

mod cli;

#[tokio::main]
async fn main() -> Result<()> {
    let lang = detect_language();
    let cli = Cli::parse();
    acari::application::commands::require_unprivileged_user()?;
    cli::dispatch(&cli, lang).await
}
