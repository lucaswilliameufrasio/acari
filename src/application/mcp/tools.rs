use serde_json::{Value, json};

use crate::application::guide;

use super::build_dirs::BUILD_DIR_BATCH_LIMIT;
use super::maintenance::maintenance_names;
use super::schemas;

pub(super) fn tool_definitions() -> Value {
    let categories = guide::category_slugs();
    json!([
        {
            "name":"maintenance","title":"App-specific maintenance",
            "description":"Preview an app maintenance target from list_targets. Explain the selection and obtain confirmation before dry_run=false. Never prunes Docker volumes.",
            "inputSchema":{"type":"object","required":["target"],"properties":{
                "target":{"type":"string","enum":maintenance_names()},
                "item":{"type":"string","description":"Exact path, ID, SDK package or version required by the selected target."},
                "days":{"type":"integer","minimum":0},
                "dry_run":{"type":"boolean","default":true}
            }},
            "outputSchema": schemas::maintenance(),
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false },
        },
        {
            "name": "disk_status",
            "title": "Disk status",
            "description": "Disk health: free space, alert level, highlights from the last saved report, and a snapshot retention hint when snapshots are detected on the volume. Call this first.",
            "inputSchema": { "type": "object", "properties": {} },
            "outputSchema": schemas::disk_status(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "disk_guide",
            "title": "Explain disk usage",
            "description": "Where the disk space went: findings by category (games, media, downloads, project builds, caches, toolchains, containers, VMs, large files, other folders) with risk, hint and suggested command, plus totals, next steps and a live snapshot retention hint when detected on the report volume. Returns the saved report when younger than max_age_days; refresh=true rescans the home folder (can take minutes).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh": { "type": "boolean", "description": "Rescan instead of using the saved report", "default": false },
                    "max_age_days": { "type": "integer", "minimum": 0, "default": 7 },
                    "category": { "type": "string", "enum": categories, "description": "Return every finding of one category" },
                },
            },
            "outputSchema": schemas::disk_guide(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "largest_paths",
            "title": "Largest folders and files",
            "description": "du-style: the largest directories and files under a path (same filesystem, hard links once). Use it to drill into a finding.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory to inspect (~ allowed)" },
                    "top": { "type": "integer", "minimum": 1, "default": 20 },
                    "min_size": { "type": "string", "default": "100MB" },
                },
                "required": ["path"],
            },
            "outputSchema": schemas::largest_paths(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "list_targets",
            "title": "List cleanup targets",
            "description": "Caches and other locations acari knows how to clean (built-in and the user's custom targets), with danger and sudo flags.",
            "inputSchema": { "type": "object", "properties": {} },
            "outputSchema": schemas::list_targets(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "scan_targets",
            "title": "Measure cleanup targets",
            "description": "Measure how much space cleanup targets hold. Omit `targets` to measure all (can take a minute).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" }, "description": "Target names from list_targets" },
                },
            },
            "outputSchema": schemas::scan_targets(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "clean_targets",
            "title": "Clean targets",
            "description": "Clean acari targets. dry_run defaults to true. Only apply after the user agrees. Dangerous targets need allow_dangerous=true; administrator operations are report-only. Per result: estimated_logical_bytes is the logical size of the files found before cleaning, not a promise of free space; removed_logical_bytes is the logical size of the removed files (or a supported command's own report), not the space returned to the volume; volume_free_change_bytes is the volume's free-space change measured before and after (volume_settled: pending writes committed first), net of concurrent activity, null when not measured. estimated_bytes, bytes, freed and total_bytes are deprecated aliases.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean", "default": true },
                    "allow_dangerous": { "type": "boolean", "default": false },
                },
                "required": ["targets"],
            },
            "outputSchema": schemas::clean_targets(),
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "delete_build_dir",
            "title": "Delete a project build folder",
            "description": "Delete one regenerable build folder (e.g. target/ next to Cargo.toml, node_modules/ next to package.json) inside the home directory. Anything else is refused. dry_run defaults to true; pass dry_run=false only after the user agrees. allocated_bytes is the filesystem's reported allocation (on compressed Btrfs the uncompressed size, often several times the real gain). In dry run, cow reports shared and encoded logical extent bytes on Linux Btrfs, ZFS or bcachefs when FIEMAP is available (null on other filesystems). expected_gain_upper_bound_bytes is allocated_bytes minus shared_bytes when measured, assuming shared references survive; compression can lower the gain. snapshots_detected is true, false (none seen) or null (unknown). After deletion, report volume_free_change_bytes (net volume free-space change, null when unmeasured) as space recovered. removed_logical_bytes counts the removed files' lengths. bytes and freed are deprecated aliases. With paths (up to 50 folders), invalid or overlapping folders are listed in refused and the rest proceed; each result carries the same per-folder fields, and volume_free_changes the measured change of each volume across the batch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "One build folder" },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": BUILD_DIR_BATCH_LIMIT,
                        "description": "Several build folders in one call (instead of path); each volume is measured once for the whole batch",
                    },
                    "dry_run": { "type": "boolean", "default": true },
                },
            },
            "outputSchema": schemas::delete_build_dir(),
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "cleanup_history",
            "title": "Cleanup history",
            "description": "Recent cleanups performed by acari (terminal, desktop and MCP). `events` are parsed entries: kind clean_completed (a run) or path_cleanup (one removed folder) or other. removed_logical_bytes is the logical size of removed files, not space returned to the volume; volume_free_change_bytes / volume_free_changes are the measured free-space changes (null or empty when not measured). `entries` keeps the raw log lines.",
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "default": 20 } },
            },
            "outputSchema": schemas::cleanup_history(),
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
    ])
}
