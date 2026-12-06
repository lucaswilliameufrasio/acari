//! Output schemas for the values emitted by MCP tools.

use serde_json::{Value, json};

use crate::application::guide;
use crate::domain::insights::BuildKind;

use super::maintenance::maintenance_names;

const REMOVED_LOGICAL: &str = "Logical size of removed files in bytes, not free space gained.";
const VOLUME_CHANGE: &str = "Measured change in volume free space in bytes, net of concurrent activity; null when not measured.";
const FAILED_BYTES: &str = "Known logical size in bytes of entries that could not be removed.";
const ALLOCATED: &str =
    "Filesystem-reported allocation in bytes, not a promise of free space gained.";

fn object(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties })
}

fn array(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

fn strings() -> Value {
    array(json!({ "type": "string" }))
}

fn bytes(description: &str) -> Value {
    json!({ "type": "integer", "description": description })
}

fn nullable_bytes(description: &str) -> Value {
    json!({ "type": ["integer", "null"], "description": description })
}

fn deprecated(mut schema: Value) -> Value {
    schema["deprecated"] = json!(true);
    schema
}

pub(super) fn maintenance() -> Value {
    object(
        &["target", "dry_run", "details"],
        json!({
            "target": { "type": "string", "enum": maintenance_names() },
            "dry_run": { "type": "boolean" },
            "details": { "type": "string", "description": "Maintenance command output." },
        }),
    )
}

pub(super) fn disk_status() -> Value {
    let reasons = object(
        &["type"],
        json!({
            "type": { "type": "string", "description": "Alert reason, e.g. low_free_percent, low_free_bytes or fast_fill." },
            "percent": { "type": "number" },
            "threshold": {
                "type": ["number", "null"],
                "description": "Alert threshold as a percentage or in bytes; null for a non-finite percentage.",
            },
            "free": bytes("Available space in bytes."),
            "lost": bytes("Decrease in available space in bytes."),
            "hours": { "type": "integer" },
        }),
    );
    let status = object(
        &["total", "used", "free", "free_percent", "level", "reasons"],
        json!({
            "total": bytes("Volume capacity in bytes."),
            "used": bytes("Used volume space in bytes."),
            "free": bytes("Available volume space in bytes."),
            "free_percent": { "type": "number" },
            "level": { "type": "string", "description": "Alert level, e.g. ok, warning or critical." },
            "reasons": array(reasons),
        }),
    );
    let thresholds = object(
        &["min_free_percent", "min_free_gb", "fast_fill_gb"],
        json!({
            "min_free_percent": { "type": ["number", "null"] },
            "min_free_gb": { "type": "integer", "description": "Minimum free space in decimal GB." },
            "fast_fill_gb": { "type": "integer", "description": "Free-space loss in decimal GB that triggers an alert." },
        }),
    );
    object(
        &[
            "path",
            "status",
            "highlights",
            "summary",
            "thresholds",
            "snapshots_detected",
            "snapshots_hint",
        ],
        json!({
            "path": { "type": "string" },
            "status": status,
            "report_age_days": { "type": "integer" },
            "highlights": strings(),
            "report_error": { "type": "string" },
            "regenerable": bytes("Size in bytes of regenerable data in the saved report."),
            "summary": { "type": "string" },
            "thresholds": thresholds,
            "snapshots_detected": { "type": ["boolean", "null"] },
            "snapshots_hint": { "type": ["string", "null"] },
        }),
    )
}

pub(super) fn disk_guide() -> Value {
    let category = json!({
        "type": "string",
        "enum": guide::category_slugs().into_iter().filter_map(guide::parse_category).collect::<Vec<_>>(),
    });
    let action = object(
        &["type"],
        json!({
            "type": { "type": "string", "description": "Kind of suggested action, e.g. acari_target, command, use_app or review." },
            "target": { "type": "string" },
            "command": { "type": "string" },
            "app": { "type": "string" },
        }),
    );
    let detail = object(
        &["name", "bytes"],
        json!({
            "name": { "type": "string" },
            "bytes": bytes("Size of the named item in bytes."),
        }),
    );
    let finding = object(
        &[
            "path", "bytes", "files", "category", "label", "risk", "action", "hint",
        ],
        json!({
            "path": { "type": "string" },
            "bytes": bytes("Space attributed to this finding in bytes."),
            "files": { "type": "integer" },
            "category": category,
            "label": { "type": "string" },
            "risk": { "type": "string", "description": "Risk of acting on the finding, e.g. safe, app or review." },
            "action": action,
            "hint": { "type": "string" },
            "idle_days": { "type": "integer" },
            "details": array(detail),
        }),
    );
    let category_summary = object(
        &["category", "label", "bytes", "count"],
        json!({
            "category": category,
            "label": { "type": "string" },
            "bytes": bytes("Space attributed to this category in bytes, without double-counting nested findings."),
            "count": { "type": "integer" },
        }),
    );
    let totals = object(
        &["explained", "safe", "app", "review"],
        json!({
            "explained": bytes("Space explained by the findings in bytes, counting nested findings once."),
            "safe": bytes("Size of regenerable data in bytes."),
            "app": bytes("Size of app-managed data in bytes."),
            "review": bytes("Size of user or unknown data in bytes."),
        }),
    );
    let volume = object(
        &["path", "total", "used", "free"],
        json!({
            "path": { "type": "string" },
            "total": bytes("Volume capacity in bytes."),
            "used": bytes("Used volume space in bytes."),
            "free": bytes("Available volume space in bytes."),
        }),
    );
    let admin_finding = object(
        &["target", "reason", "command", "bytes"],
        json!({
            "target": { "type": "string" },
            "reason": { "type": "string" },
            "command": { "type": "string" },
            "bytes": nullable_bytes("Size of the target in bytes, null when not measured."),
        }),
    );
    let next_step = object(
        &["title"],
        json!({ "title": { "type": "string" }, "command": { "type": "string" } }),
    );
    object(
        &[
            "requires_admin",
            "schema_version",
            "min_bytes",
            "generated_at",
            "roots",
            "categories",
            "findings",
            "totals",
            "next_steps",
            "scan_errors",
            "unmeasured_paths",
            "denied_paths",
            "elapsed_secs",
            "source",
            "age_days",
            "snapshots_detected",
            "snapshots_hint",
        ],
        json!({
            "requires_admin": array(admin_finding),
            "schema_version": { "type": "integer" },
            "min_bytes": bytes("Scan size threshold in bytes."),
            "generated_at": { "type": "integer" },
            "volume": volume,
            "roots": array(path_size("Measured space under this root in bytes.")),
            "outside_roots": bytes("Used volume space in bytes not accounted for by the measured roots."),
            "categories": array(category_summary),
            "findings": array(finding),
            "totals": totals,
            "next_steps": array(next_step),
            "scan_errors": { "type": "integer" },
            "unmeasured_paths": strings(),
            "denied_paths": strings(),
            "elapsed_secs": { "type": "number" },
            "source": { "type": "string", "enum": ["saved", "fresh"] },
            "age_days": { "type": "integer" },
            "snapshots_detected": { "type": ["boolean", "null"] },
            "snapshots_hint": { "type": ["string", "null"] },
        }),
    )
}

fn path_size(description: &str) -> Value {
    object(
        &["path", "bytes"],
        json!({ "path": { "type": "string" }, "bytes": bytes(description) }),
    )
}

pub(super) fn largest_paths() -> Value {
    object(
        &[
            "directories",
            "large_files",
            "scan_errors",
            "unmeasured_paths",
            "note",
        ],
        json!({
            "directories": array(path_size("Filesystem-reported allocation for the directory tree in bytes.")),
            "large_files": array(path_size("Filesystem-reported allocation for the file in bytes.")),
            "scan_errors": { "type": "integer" },
            "unmeasured_paths": strings(),
            "note": { "type": "string" },
        }),
    )
}

pub(super) fn list_targets() -> Value {
    let target = object(
        &[
            "name",
            "path",
            "description",
            "command",
            "dangerous",
            "requires_sudo",
            "custom",
        ],
        json!({
            "name": { "type": "string" },
            "path": { "type": ["string", "null"], "description": "Null for command targets." },
            "description": { "type": "string" },
            "command": { "type": "boolean" },
            "dangerous": { "type": "boolean" },
            "requires_sudo": { "type": "boolean" },
            "custom": { "type": "boolean" },
        }),
    );
    object(
        &["maintenance_targets", "targets"],
        json!({ "maintenance_targets": strings(), "targets": array(target) }),
    )
}

pub(super) fn scan_targets() -> Value {
    let target = object(
        &[
            "target",
            "bytes",
            "files",
            "scan_errors",
            "dangerous",
            "requires_sudo",
        ],
        json!({
            "target": { "type": "string" },
            "bytes": bytes("Logical file size in bytes or a command target's size estimate, not free space gained."),
            "files": { "type": "integer" },
            "scan_errors": { "type": "integer" },
            "dangerous": { "type": "boolean" },
            "requires_sudo": { "type": "boolean" },
        }),
    );
    object(
        &["targets", "note"],
        json!({ "targets": array(target), "note": { "type": "string" } }),
    )
}

pub(super) fn clean_targets() -> Value {
    let mut warnings = object(
        &[
            "failed_paths",
            "failed_bytes",
            "failed_paths_total",
            "failed_paths_truncated",
        ],
        json!({
            "failed_paths": strings(),
            "failed_bytes": bytes("Known logical size in bytes of entries likely to fail removal."),
            "failed_paths_total": { "type": "integer" },
            "failed_paths_truncated": { "type": "boolean" },
        }),
    );
    warnings["type"] = json!(["object", "null"]);
    let result = object(
        &[
            "target",
            "estimated_logical_bytes",
            "removed_logical_bytes",
            "estimated_bytes",
            "removed_entries",
            "volume_free_change_bytes",
            "volume_settled",
            "scan_errors",
            "likely_not_removable",
            "note",
            "bytes",
            "errors",
            "freed",
            "failed_paths",
            "failed_bytes",
            "failed_paths_total",
            "failed_paths_truncated",
            "error_detail",
        ],
        json!({
            "target": { "type": "string" },
            "estimated_logical_bytes": bytes("Estimated logical size in bytes before cleanup, not free space gained."),
            "removed_logical_bytes": nullable_bytes(REMOVED_LOGICAL),
            "estimated_bytes": deprecated(bytes("Alias for estimated_logical_bytes.")),
            "removed_entries": { "type": "integer" },
            "volume_free_change_bytes": nullable_bytes(VOLUME_CHANGE),
            "volume_settled": { "type": ["boolean", "null"] },
            "scan_errors": { "type": "integer" },
            "likely_not_removable": warnings,
            "note": { "type": "string" },
            "bytes": deprecated(nullable_bytes("Estimated logical size in dry run; removed logical size on execution.")),
            "errors": { "type": "integer" },
            "freed": deprecated(nullable_bytes("Zero in dry run; removed logical size on execution.")),
            "failed_paths": strings(),
            "failed_bytes": bytes(FAILED_BYTES),
            "failed_paths_total": { "type": "integer" },
            "failed_paths_truncated": { "type": "boolean" },
            "error_detail": { "type": ["string", "null"] },
        }),
    );
    let refused = object(
        &["target", "reason"],
        json!({
            "target": { "type": "string" },
            "reason": { "type": "string" },
            "command": { "type": "string" },
        }),
    );
    object(
        &[
            "dry_run",
            "results",
            "total_estimated_logical_bytes",
            "total_removed_logical_bytes",
            "total_bytes",
            "refused",
            "unknown",
        ],
        json!({
            "dry_run": { "type": "boolean" },
            "results": array(result),
            "total_estimated_logical_bytes": nullable_bytes("Total estimated logical size in bytes, not free space gained; null on execution."),
            "total_removed_logical_bytes": nullable_bytes(REMOVED_LOGICAL),
            "total_bytes": deprecated(nullable_bytes("Total estimated logical size in dry run; total removed logical size on execution.")),
            "refused": array(refused),
            "unknown": strings(),
        }),
    )
}

fn build_folder() -> Value {
    let mut kinds = Vec::new();
    for &(_, kind, _) in BuildKind::RULES {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let mut cow = object(
        &[
            "filesystem",
            "mapped_bytes",
            "shared_bytes",
            "encoded_bytes",
            "note",
        ],
        json!({
            "filesystem": { "type": "string" },
            "mapped_bytes": nullable_bytes("Logical length in bytes of mapped extents."),
            "shared_bytes": nullable_bytes("Logical length in bytes of extents marked shared."),
            "encoded_bytes": nullable_bytes("Logical length in bytes of encoded extents, not their compressed size."),
            "note": { "type": "string" },
        }),
    );
    cow["type"] = json!(["object", "null"]);
    object(
        &[
            "path",
            "kind",
            "unmeasured_paths",
            "allocated_bytes",
            "removed_logical_bytes",
            "errors",
            "error_detail",
            "failed_paths",
            "failed_bytes",
            "failed_paths_total",
            "failed_paths_truncated",
        ],
        json!({
            "path": { "type": "string" },
            "kind": { "type": "string", "enum": kinds },
            "unmeasured_paths": strings(),
            "allocated_bytes": bytes(ALLOCATED),
            "removed_logical_bytes": nullable_bytes(REMOVED_LOGICAL),
            "errors": { "type": "integer" },
            "error_detail": { "type": ["string", "null"] },
            "failed_paths": strings(),
            "failed_bytes": bytes(FAILED_BYTES),
            "failed_paths_total": { "type": "integer" },
            "failed_paths_truncated": { "type": "boolean" },
            "cow": cow,
            "expected_gain_upper_bound_bytes": nullable_bytes("Estimated upper bound on free-space gain in bytes if shared references survive."),
            "snapshots_detected": { "type": ["boolean", "null"] },
            "snapshots_hint": { "type": ["string", "null"] },
        }),
    )
}

pub(super) fn delete_build_dir() -> Value {
    let mut schema = build_folder();
    schema["required"] = json!(["dry_run", "note"]);
    let properties = &mut schema["properties"];
    properties["results"] = array(build_folder());
    properties["dry_run"] = json!({ "type": "boolean" });
    properties["note"] = json!({ "type": "string" });
    properties["volume_free_change_bytes"] = nullable_bytes(VOLUME_CHANGE);
    properties["volume_settled"] = json!({ "type": ["boolean", "null"] });
    properties["bytes"] = deprecated(bytes("Alias for allocated_bytes."));
    properties["freed"] = deprecated(bytes(
        "Alias for removed_logical_bytes, or zero in dry run.",
    ));
    properties["refused"] = array(object(
        &["path", "reason"],
        json!({
            "path": { "description": "Original input value, including invalid non-string entries." },
            "reason": { "type": "string" },
        }),
    ));
    properties["total_allocated_bytes"] = bytes(ALLOCATED);
    properties["total_removed_logical_bytes"] = nullable_bytes(REMOVED_LOGICAL);
    properties["volume_free_changes"] = array(object(
        &["volume", "change_bytes", "settled"],
        json!({
            "volume": { "type": "string" },
            "change_bytes": nullable_bytes(VOLUME_CHANGE),
            "settled": { "type": ["boolean", "null"] },
        }),
    ));
    schema
}

pub(super) fn cleanup_history() -> Value {
    let change = object(
        &["volume", "change_bytes"],
        json!({
            "volume": { "type": "string" },
            "change_bytes": nullable_bytes(VOLUME_CHANGE),
        }),
    );
    let event = object(
        &["kind"],
        json!({
            "kind": { "type": "string", "enum": ["clean_completed", "path_cleanup", "other"] },
            "at": { "type": ["string", "integer"], "description": "Local time for a run, Unix seconds for a path cleanup." },
            "source": { "type": ["string", "null"] },
            "targets": { "type": ["integer", "null"] },
            "removed_logical_bytes": nullable_bytes(REMOVED_LOGICAL),
            "volume_free_changes": array(change),
            "errors": { "type": ["integer", "null"] },
            "path": { "type": "string" },
            "volume_free_change_bytes": nullable_bytes(VOLUME_CHANGE),
            "repository": { "type": ["string", "null"] },
            "line": { "type": "string" },
        }),
    );
    object(
        &["events", "entries"],
        json!({ "events": array(event), "entries": deprecated(strings()) }),
    )
}
