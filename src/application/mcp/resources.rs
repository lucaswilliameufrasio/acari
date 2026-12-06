//! MCP resources: data an agent can read without running a tool. Both are
//! the same documents the tools return, read from acari's state directory.

use serde_json::{Value, json};

use crate::application::guide;

pub(super) const HISTORY_URI: &str = "acari://history";
pub(super) const REPORT_URI: &str = "acari://report";
/// The most recent cleanup events served by the history resource.
const HISTORY_LIMIT: u64 = 100;

pub(super) fn list() -> Value {
    json!({ "resources": [
        {
            "uri": HISTORY_URI,
            "name": "cleanup-history",
            "title": "Cleanup history",
            "description": "The last 100 cleanups by acari (terminal, desktop and MCP), as cleanup_history returns them. removed_logical_bytes is the removed files' logical size; volume_free_change_bytes is the measured free-space change.",
            "mimeType": "application/json",
        },
        {
            "uri": REPORT_URI,
            "name": "disk-report",
            "title": "Last disk report",
            "description": "The last saved disk_guide report with its age in days, without rescanning. Missing until a report was saved.",
            "mimeType": "application/json",
        },
    ]})
}

pub(super) fn read(params: &Value) -> Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or((-32602, "pass `uri`".to_owned()))?;
    let value = match uri {
        HISTORY_URI => super::history::cleanup_history(&json!({ "limit": HISTORY_LIMIT })),
        REPORT_URI => {
            let report = guide::load_saved_report().ok_or((
                -32002,
                "no saved report yet; call disk_guide first".to_owned(),
            ))?;
            let age = guide::report_age_days(&report);
            let mut value = serde_json::to_value(&report).map_err(|e| (-32603, e.to_string()))?;
            value["age_days"] = json!(age);
            value
        }
        _ => return Err((-32002, format!("resource not found: {uri}"))),
    };
    Ok(json!({ "contents": [{
        "uri": uri,
        "mimeType": "application/json",
        "text": serde_json::to_string_pretty(&value).unwrap_or_default(),
    }]}))
}
