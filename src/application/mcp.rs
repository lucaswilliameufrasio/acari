//! `acari mcp`: a Model Context Protocol server over stdio (newline-delimited
//! JSON-RPC 2.0). Agents get the same guidance a human gets from
//! `acari guide`, plus guarded cleanup tools that default to dry runs.
//!
//! stdout carries protocol messages only; diagnostics go to stderr.

use crate::i18n::Language;

mod build_dirs;
mod cleanup;
mod guide_tools;
mod history;
mod maintenance;
mod protocol;
mod resources;
mod schemas;
mod tools;

#[cfg(test)]
mod tests;

pub struct Server {
    lang: Language,
    runtime: Option<tokio::runtime::Handle>,
}

impl Server {
    pub fn new(lang: Language) -> Self {
        Self {
            lang,
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }
}

/// Entry point for `acari mcp`.
pub fn run_mcp(lang: Language) -> anyhow::Result<()> {
    let server = Server::new(lang);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    server.serve(stdin.lock(), stdout)?;
    Ok(())
}
