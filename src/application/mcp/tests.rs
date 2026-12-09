use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::application::guide::{self, GuideOptions};
use crate::config::target_config::{self, TargetConfig};
use crate::domain::insights::BuildKind;
use crate::i18n::Language;
use crate::infrastructure::history;

use super::Server;
use super::build_dirs::{
    BUILD_DIR_BATCH_LIMIT, BatchEffects, VolumeProbe, delete_build_dir, delete_build_dir_with,
    delete_build_dirs_with, validate_build_dir,
};
use super::maintenance::maintenance_output;
use super::schemas;
use super::tools::tool_definitions;

fn call(server: &Server, line: &str) -> Value {
    server.handle_line(line).expect("response")
}

fn matches_json_type(value: &Value, kind: &Value) -> bool {
    match kind.as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        Some("number") => value.is_number(),
        Some("integer") => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
        }
        _ => panic!("unsupported JSON Schema type: {kind}"),
    }
}

fn assert_matches_schema(value: &Value, schema: &Value, path: &str) {
    if let Some(kind) = schema.get("type") {
        let matches = match kind.as_array() {
            Some(kinds) => kinds.iter().any(|kind| matches_json_type(value, kind)),
            None => matches_json_type(value, kind),
        };
        assert!(matches, "{path}: expected {kind}, got {value}");
    }
    if let Some(choices) = schema.get("enum") {
        assert!(
            choices.as_array().unwrap().contains(value),
            "{path}: {value} not in {choices}"
        );
    }
    if let Some(fields) = value.as_object() {
        if let Some(required) = schema.get("required") {
            for field in required.as_array().unwrap() {
                let field = field.as_str().unwrap();
                assert!(fields.contains_key(field), "{path}: missing {field}");
            }
        }
        if let Some(properties) = schema.get("properties") {
            for (key, property) in properties.as_object().unwrap() {
                if let Some(field) = fields.get(key) {
                    assert_matches_schema(field, property, &format!("{path}.{key}"));
                }
            }
        }
    }
    if let (Some(values), Some(items)) = (value.as_array(), schema.get("items")) {
        for (index, item) in values.iter().enumerate() {
            assert_matches_schema(item, items, &format!("{path}[{index}]"));
        }
    }
}

fn output_schema(server: &Server, name: &str) -> Value {
    let list = call(server, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    let tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing from tools/list"));
    assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
    tool["outputSchema"].clone()
}

fn assert_tool_result(server: &Server, name: &str, result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{name}: {result}");
    let value = result
        .get("structuredContent")
        .unwrap_or_else(|| panic!("{name} did not return structuredContent: {result}"));
    assert_matches_schema(value, &output_schema(server, name), name);
    value.clone()
}

fn call_with_schema(server: &Server, name: &str, arguments: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let response = call(server, &request.to_string());
    assert_tool_result(server, name, &response["result"])
}

#[test]
fn handshake_and_tool_listing() {
    let server = Server::new(Language::English);
    let init = call(
        &server,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "acari");
    assert!(
        server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    let list = call(&server, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"disk_guide"));
    assert!(names.contains(&"clean_targets"));
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["outputSchema"]["type"], "object", "{}", tool["name"]);
    }
}

#[test]
fn negotiates_the_newest_protocol_for_new_and_unknown_clients() {
    let server = Server::new(Language::English);
    for (requested, expected) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2099-01-01", "2025-11-25"),
    ] {
        let init = call(
            &server,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{requested}","capabilities":{{}},"clientInfo":{{"name":"t","version":"1"}}}}}}"#
            ),
        );
        assert_eq!(init["result"]["protocolVersion"], expected, "{requested}");
    }
}

#[test]
fn every_tool_declares_whether_it_changes_the_disk() {
    let tools = tool_definitions();
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let annotations = &tool["annotations"];
        let read_only = annotations["readOnlyHint"]
            .as_bool()
            .unwrap_or_else(|| panic!("{name} lacks readOnlyHint"));
        let writes = matches!(name, "clean_targets" | "delete_build_dir" | "maintenance");
        assert_eq!(read_only, !writes, "{name}");
        if writes {
            assert_eq!(annotations["destructiveHint"], true, "{name}");
        }
    }
}

#[test]
fn unknown_methods_and_bad_json_are_errors() {
    let server = Server::new(Language::English);
    let r = call(&server, r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#);
    assert_eq!(r["error"]["code"], -32601);
    let r = call(&server, "{not json");
    assert_eq!(r["error"]["code"], -32700);
    let r = call(
        &server,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope","arguments":{}}}"#,
    );
    assert_eq!(r["result"]["isError"], true);
}

#[test]
fn requests_without_method_get_an_invalid_request_error() {
    let server = Server::new(Language::English);
    let r = call(&server, r#"{"jsonrpc":"2.0","id":9}"#);
    assert_eq!(r["error"]["code"], -32600);
    assert!(server.handle_line(r#"{"jsonrpc":"2.0"}"#).is_none());
}

#[test]
fn tool_outputs_match_schemas_with_isolated_data() {
    const FIXTURE_ENV: &str = "ACARI_MCP_SCHEMA_TEST_DIR";
    // As in the CLI tests, set HOME and Acari's data/config directories
    // for a child process without changing the environment of other tests.
    if let Some(root) = std::env::var_os(FIXTURE_ENV) {
        validate_fixture_outputs(&PathBuf::from(root));
        return;
    }
    let home = dirs::home_dir().unwrap();
    let temp = tempfile::tempdir_in(home).unwrap();
    let root = temp.path().canonicalize().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "application::mcp::tests::tool_outputs_match_schemas_with_isolated_data",
        ])
        .env(FIXTURE_ENV, &root)
        .env("HOME", &root)
        .env("ACARI_CONFIG_HOME", root.join("config"))
        .env("ACARI_DATA_HOME", root.join("data"))
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn validate_fixture_outputs(root: &Path) {
    let project = root.join("project");
    let target = project.join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]").unwrap();
    fs::write(target.join("fixture.bin"), vec![1_u8; 10_000]).unwrap();
    let cfg = TargetConfig {
        custom_targets: vec![target_config::CustomTargetEntry {
            name: "Schema Fixture".into(),
            path: target.to_str().unwrap().into(),
            description: "Temporary build fixture".into(),
        }],
        ..TargetConfig::default()
    };
    target_config::save_config(&cfg).unwrap();
    history::append_entry("other fixture event");
    history::append_entry(
        r#"path-cleanup {"path":"old/target","at":1000,"removed_logical_bytes":250,"volume_free_change_bytes":null}"#,
    );
    history::append_entry(
        "2026-01-01 10:00:00 | Clean completed (mcp) | targets=1 removed_logical_bytes=250 volume_free_changes=[volume:-50] errors=0",
    );
    let report = guide::build_report(
        &GuideOptions {
            paths: vec![project.clone()],
            min_bytes: 1,
            show_progress: false,
            ..GuideOptions::default()
        },
        &cfg,
        Language::English,
    );
    guide::save_report(&report).unwrap();

    let server = Server::new(Language::English);
    let list = call_with_schema(&server, "list_targets", json!({}));
    assert!(
        list["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["name"] == "Schema Fixture" && entry["custom"] == true })
    );

    let history = call_with_schema(&server, "cleanup_history", json!({ "limit": 5 }));
    let events = history["events"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(history["entries"].as_array().unwrap().len(), events.len());
    assert_eq!(events[0]["kind"], "other");
    assert_eq!(events[1]["kind"], "path_cleanup");
    assert_eq!(events[1]["volume_free_change_bytes"], Value::Null);
    assert_eq!(events[2]["kind"], "clean_completed");
    assert_eq!(events[2]["volume_free_changes"][0]["change_bytes"], -50);

    let disk = call_with_schema(&server, "disk_status", json!({}));
    assert!(disk["status"]["total"].as_u64().unwrap() > 0);

    let guide = call_with_schema(&server, "disk_guide", json!({}));
    assert_eq!(guide["source"], "saved");
    assert!(!guide["findings"].as_array().unwrap().is_empty());

    let largest = call_with_schema(
        &server,
        "largest_paths",
        json!({ "path": project, "min_size": "1B" }),
    );
    assert!(!largest["directories"].as_array().unwrap().is_empty());
    let fixture_path = json!(target.join("fixture.bin"));
    assert!(
        largest["large_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == fixture_path)
    );

    let scan = call_with_schema(
        &server,
        "scan_targets",
        json!({ "targets": ["Schema Fixture"] }),
    );
    assert_eq!(scan["targets"].as_array().unwrap().len(), 1);
    assert_eq!(scan["targets"][0]["bytes"], 10_000);

    let preview = call_with_schema(
        &server,
        "clean_targets",
        json!({ "targets": ["Schema Fixture", "No such target"], "dry_run": true }),
    );
    assert_eq!(preview["unknown"], json!(["No such target"]));
    assert_eq!(preview["results"][0]["estimated_logical_bytes"], 10_000);
    assert_eq!(
        preview["results"][0]["volume_free_change_bytes"],
        Value::Null
    );

    // On platforms that expose a dangerous target, exercise the refused
    // entry without allowing the command or path to be scanned.
    if let Some(refused) = list["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["dangerous"] == true)
    {
        let preview = call_with_schema(
            &server,
            "clean_targets",
            json!({ "targets": [refused["name"]], "dry_run": true }),
        );
        assert_eq!(preview["results"], json!([]));
        assert_eq!(preview["refused"][0]["target"], refused["name"]);
    }

    let batch = call_with_schema(
        &server,
        "delete_build_dir",
        json!({ "paths": [target, project.join("missing"), 42], "dry_run": true }),
    );
    assert_eq!(batch["results"].as_array().unwrap().len(), 1);
    assert_eq!(batch["refused"].as_array().unwrap().len(), 2);
    assert_eq!(batch["refused"][1]["path"], 42);
    assert!(target.join("fixture.bin").exists());

    // The executed cleanup has a different shape (measured fields filled,
    // preview-only fields null); it must match the same schema. The target is
    // the temporary fixture above.
    let applied = call_with_schema(
        &server,
        "clean_targets",
        json!({ "targets": ["Schema Fixture"], "dry_run": false }),
    );
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["results"][0]["likely_not_removable"], Value::Null);
    if applied["results"][0]["errors"] == 0 {
        assert!(!target.join("fixture.bin").exists());
        assert_eq!(applied["results"][0]["removed_logical_bytes"], 10_000);
    }
}

#[test]
fn maintenance_output_matches_schema() {
    // The library test executable does not implement the `maintain` CLI.
    let server = Server::new(Language::English);
    let schema = output_schema(&server, "maintenance");
    let value = maintenance_output("pnpm-store", true, b"preview\n");
    assert_matches_schema(&value, &schema, "maintenance");
}

#[test]
fn build_dir_validation_requires_marker_and_refuses_other_dirs() {
    let home = dirs::home_dir().unwrap().canonicalize().unwrap();
    let temp = tempfile::tempdir_in(&home).unwrap();
    let project = temp.path().join("proj");
    fs::create_dir_all(project.join("target/debug")).unwrap();
    fs::create_dir_all(project.join("src")).unwrap();
    assert!(
        validate_build_dir(&project.join("target")).is_err(),
        "no Cargo.toml yet"
    );
    fs::write(project.join("Cargo.toml"), "[package]").unwrap();
    let (path, kind) = validate_build_dir(&project.join("target")).unwrap();
    assert_eq!(kind, BuildKind::Cargo);
    assert!(path.ends_with("proj/target"));
    assert!(validate_build_dir(&project.join("src")).is_err());

    let outside = tempfile::tempdir().unwrap();
    if !outside.path().canonicalize().unwrap().starts_with(&home) {
        fs::write(outside.path().join("Cargo.toml"), "").unwrap();
        fs::create_dir(outside.path().join("target")).unwrap();
        assert!(validate_build_dir(&outside.path().join("target")).is_err());
    }
}

#[test]
fn delete_build_dir_defaults_to_dry_run() {
    let home = dirs::home_dir().unwrap().canonicalize().unwrap();
    let temp = tempfile::tempdir_in(&home).unwrap();
    let project = temp.path().join("app");
    fs::create_dir_all(project.join("node_modules/x")).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("node_modules/x/i.js"), vec![1u8; 10_000]).unwrap();
    let target = project.join("node_modules");

    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "delete_build_dir", "arguments": { "path": target } },
    });
    let mut output = Vec::new();
    let server = Server::new(Language::English);
    server
        .serve(request.to_string().as_bytes(), &mut output)
        .unwrap();
    let response: Value = serde_json::from_slice(&output).unwrap();
    let dry = assert_tool_result(&server, "delete_build_dir", &response["result"]);
    assert_eq!(dry["dry_run"], true);
    assert!(target.exists());
    assert!(dry["allocated_bytes"].as_u64().unwrap() >= 10_000);
    assert_eq!(dry["bytes"], dry["allocated_bytes"], "deprecated alias");
    assert_eq!(dry["removed_logical_bytes"], Value::Null);
    assert_eq!(dry["volume_free_change_bytes"], Value::Null);
    assert_eq!(dry["volume_settled"], Value::Null);
    assert!(dry.get("cow").is_some());
    assert!(dry.get("expected_gain_upper_bound_bytes").is_some());
    assert!(dry.get("snapshots_detected").is_some());
    if let Some(shared) = dry["cow"]["shared_bytes"].as_u64() {
        let allocated = dry["allocated_bytes"].as_u64().unwrap();
        assert_eq!(
            dry["expected_gain_upper_bound_bytes"],
            allocated.saturating_sub(shared)
        );
    } else {
        assert_eq!(dry["expected_gain_upper_bound_bytes"], Value::Null);
    }
    assert_eq!(
        dry["freed"], 0,
        "deprecated alias keeps its v1.0.1 dry-run value"
    );
    assert!(dry["note"].as_str().unwrap().contains("not a promise"));
    assert_eq!(dry["failed_paths"], json!([]));
    assert_eq!(dry["failed_bytes"], 0);
    assert_eq!(dry["failed_paths_total"], 0);
    assert_eq!(dry["failed_paths_truncated"], false);
}

/// Project with a sparse file: 64 MiB of logical length, almost nothing allocated.
#[cfg(unix)]
fn sparse_build_dir() -> (tempfile::TempDir, PathBuf) {
    const LOGICAL: u64 = 64 * 1024 * 1024;
    let home = dirs::home_dir().unwrap().canonicalize().unwrap();
    let temp = tempfile::tempdir_in(&home).unwrap();
    let project = temp.path().join("crate");
    fs::create_dir_all(project.join("target/debug")).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]").unwrap();
    fs::File::create(project.join("target/debug/sparse.bin"))
        .unwrap()
        .set_len(LOGICAL)
        .unwrap();
    (temp, project.join("target"))
}

// Regression: v1.0.1 previewed allocated bytes as `bytes` but reported the
// removed files' logical length as `freed`, and neither was the volume's
// free-space change.
#[cfg(unix)]
#[test]
fn delete_build_dir_separates_allocated_logical_and_volume_change() {
    let (_temp, target) = sparse_build_dir();

    let dry = delete_build_dir_with(
        &json!({ "path": target }),
        Arc::default(),
        VolumeProbe {
            free: |_: &Path| -> Option<u64> { panic!("a dry run must not measure the volume") },
            settle: |_: &Path| -> Option<bool> { panic!("a dry run must not sync the volume") },
        },
        |_, _, _| panic!("a dry run must not write history"),
    )
    .unwrap();
    let allocated = dry["allocated_bytes"].as_u64().unwrap();
    assert!(
        allocated < 64 * 1024 * 1024 / 2,
        "sparse file allocated {allocated}"
    );
    assert!(target.exists());

    let mut readings = [1_000_000_u64, 1_250_000].into_iter();
    let mut volumes = Vec::new();
    let mut recorded = None;
    let done = delete_build_dir_with(
        &json!({ "path": target, "dry_run": false }),
        Arc::default(),
        VolumeProbe {
            free: |volume: &Path| {
                volumes.push(volume.to_owned());
                readings.next()
            },
            settle: |_: &Path| Some(true),
        },
        |path, logical, change| recorded = Some((path, logical, change)),
    )
    .unwrap();
    assert_matches_schema(&done, &schemas::delete_build_dir(), "delete_build_dir");
    assert!(!target.exists());
    assert_eq!(done["errors"], 0, "{done}");
    let logical = done["removed_logical_bytes"].as_u64().unwrap();
    assert_eq!(logical, 64 * 1024 * 1024);
    assert!(logical > done["allocated_bytes"].as_u64().unwrap());
    assert_eq!(done["volume_free_change_bytes"], 250_000);
    assert_eq!(done["volume_settled"], true);
    assert!(done.get("cow").is_none());
    assert!(done.get("expected_gain_upper_bound_bytes").is_none());
    assert_eq!(
        done["freed"], logical,
        "deprecated alias of removed_logical_bytes"
    );
    assert_eq!(done["bytes"], done["allocated_bytes"]);
    assert_eq!(
        volumes,
        vec![target.clone(), target.parent().unwrap().to_owned()],
        "measure the folder's own volume before removal, the parent after"
    );
    assert_eq!(
        recorded,
        Some((target.clone(), logical, Some(250_000))),
        "history keeps the logical size apart from the volume change"
    );
}

#[cfg(unix)]
#[test]
fn delete_build_dir_reports_unmeasured_volume_change_as_null() {
    for readings in [[None, Some(5)], [Some(5), None]] {
        let (_temp, target) = sparse_build_dir();
        let mut readings = readings.into_iter();
        let done = delete_build_dir_with(
            &json!({ "path": target, "dry_run": false }),
            Arc::default(),
            VolumeProbe {
                free: |_: &Path| readings.next().flatten(),
                settle: |_: &Path| Some(false),
            },
            |_, _, change| assert_eq!(change, None),
        )
        .unwrap();
        assert_eq!(done["volume_free_change_bytes"], Value::Null, "{done}");
        assert!(done["removed_logical_bytes"].as_u64().unwrap() > 0);
    }
}

#[cfg(unix)]
#[test]
fn delete_build_dir_reports_a_shrinking_volume_as_negative_change() {
    let (_temp, target) = sparse_build_dir();
    let mut readings = [900_u64, 400].into_iter();
    let done = delete_build_dir_with(
        &json!({ "path": target, "dry_run": false }),
        Arc::default(),
        VolumeProbe {
            free: |_: &Path| readings.next(),
            settle: |_: &Path| None,
        },
        |_, _, _| {},
    )
    .unwrap();
    assert_eq!(done["volume_free_change_bytes"], -500);
    assert_eq!(done["volume_settled"], Value::Null);
}

#[cfg(unix)]
#[test]
fn delete_build_dirs_measures_each_volume_once_for_the_batch() {
    use crate::infrastructure::df::VolumeTracker;
    let (_a, first) = sparse_build_dir();
    let (_b, second) = sparse_build_dir();
    let nested = first.join("debug");
    let paths = json!([first, second, "/etc", nested]);

    let dry = delete_build_dirs_with(
        paths.as_array().unwrap(),
        true,
        &Arc::default(),
        BatchEffects {
            volumes: VolumeTracker::new(
                |_: &Path| -> Option<u64> { panic!("a dry run must not measure") },
                |_: &Path| -> Option<bool> { panic!("a dry run must not sync") },
            ),
            record: |_, _, _| panic!("a dry run must not write history"),
            append: |_: String| panic!("a dry run must not write history"),
        },
    )
    .unwrap();
    assert_eq!(dry["results"].as_array().unwrap().len(), 2, "{dry}");
    assert_eq!(dry["refused"].as_array().unwrap().len(), 2, "{dry}");
    assert_eq!(dry["total_removed_logical_bytes"], Value::Null);
    for result in dry["results"].as_array().unwrap() {
        assert!(result.get("cow").is_some(), "{result}");
        assert!(result.get("expected_gain_upper_bound_bytes").is_some());
        assert!(result.get("snapshots_detected").is_some());
    }
    assert_eq!(dry["volume_free_changes"], json!([]));
    assert!(first.exists() && second.exists());

    let mut readings = [1_000_u64, 9_000].into_iter();
    let mut reads = 0;
    let mut recorded = Vec::new();
    let mut line = None;
    let done = delete_build_dirs_with(
        json!([first, second]).as_array().unwrap(),
        false,
        &Arc::default(),
        BatchEffects {
            volumes: VolumeTracker::new(
                |_: &Path| {
                    reads += 1;
                    readings.next()
                },
                |_: &Path| Some(true),
            ),
            record: |path, logical, change| recorded.push((path, logical, change)),
            append: |l: String| line = Some(l),
        },
    )
    .unwrap();
    assert_matches_schema(&done, &schemas::delete_build_dir(), "delete_build_dir");
    assert!(!first.exists() && !second.exists());
    assert_eq!(reads, 2, "one volume: one reading before and one after");
    assert_eq!(done["total_removed_logical_bytes"], 2 * 64 * 1024 * 1024);
    assert_eq!(done["volume_free_changes"][0]["change_bytes"], 8_000);
    assert_eq!(done["errors"], 0);
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded
            .iter()
            .all(|(_, logical, change)| *logical == 64 * 1024 * 1024 && change.is_none())
    );
    let line = line.unwrap();
    assert!(line.contains("Clean completed (mcp) | targets=2"), "{line}");
    assert!(line.contains(":8000]"), "{line}");
}

#[test]
fn delete_build_dir_rejects_path_with_paths_and_oversized_batches() {
    let both = delete_build_dir(&json!({ "path": "/x", "paths": ["/y"] }), Arc::default());
    assert!(both.unwrap_err().contains("not both"));
    let many = vec![json!("/nope"); BUILD_DIR_BATCH_LIMIT + 1];
    let too_many = delete_build_dir(&json!({ "paths": many }), Arc::default());
    assert!(too_many.unwrap_err().contains("at most"));
    assert!(
        delete_build_dir(&json!({ "paths": [] }), Arc::default())
            .unwrap_err()
            .contains("empty")
    );
}

#[test]
fn resources_list_and_read_cleanup_history() {
    let server = Server::new(Language::English);
    let init = call(
        &server,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
    );
    assert_eq!(
        init["result"]["capabilities"]["resources"]["subscribe"],
        false
    );
    let list = call(
        &server,
        r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
    );
    let uris: Vec<&str> = list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(uris, ["acari://history", "acari://report"]);
    let read = call(
        &server,
        r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"acari://history"}}"#,
    );
    let content = &read["result"]["contents"][0];
    assert_eq!(content["mimeType"], "application/json");
    let history: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
    assert!(history["events"].is_array());
    let missing = call(
        &server,
        r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"acari://nope"}}"#,
    );
    assert_eq!(missing["error"]["code"], -32002);
    let no_uri = call(
        &server,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{}}"#,
    );
    assert_eq!(no_uri["error"]["code"], -32602);
}
