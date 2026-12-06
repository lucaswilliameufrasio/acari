use std::path::Path;

use anyhow::Result;

pub(super) fn run_worktrees(
    repo: &Path,
    stale_days: u64,
    remove: Option<&Path>,
    apply: bool,
    ticket_regex: &str,
) -> Result<()> {
    let list = acari::application::worktrees::inspect_with_pattern(
        repo,
        stale_days,
        remove,
        apply,
        ticket_regex,
    )?;
    println!("{}", serde_json::to_string_pretty(&list)?);
    Ok(())
}
