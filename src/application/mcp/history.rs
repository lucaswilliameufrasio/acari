use std::path::PathBuf;

use serde_json::{Value, json};

use crate::application::guide;
use crate::infrastructure::history;

pub(super) fn history_newer_than_report() -> bool {
    let modified = |path: PathBuf| path.metadata().and_then(|m| m.modified()).ok();
    modified(history::log_path())
        .zip(modified(crate::infrastructure::state::path_of(
            guide::SAVED_REPORT,
        )))
        .is_some_and(|(history, report)| history > report)
}

pub(super) fn cleanup_history(args: &Value) -> Value {
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
    let entries = history::read_entries();
    let start = entries.len().saturating_sub(limit);
    let entries = &entries[start..];
    let events: Vec<history::HistoryEvent> = entries
        .iter()
        .map(|line| history::parse_entry(line))
        .collect();
    // `entries` keeps the raw lines for existing clients.
    json!({ "events": events, "entries": entries })
}
