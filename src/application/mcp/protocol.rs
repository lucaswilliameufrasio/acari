use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

use super::Server;
use super::build_dirs::delete_build_dir;
use super::cleanup::list_targets;
use super::guide_tools::largest_paths;
use super::history::cleanup_history;
use super::maintenance::maintenance;
use super::tools::tool_definitions;

/// Newest protocol revision this server implements.
const PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

const INSTRUCTIONS: &str = "acari explains what fills the user's disk and cleans it safely. \
Start with disk_status (instant). For a breakdown use disk_guide: it returns the last saved \
report when recent; refresh=true rescans the configured roots and can take minutes. \
Cleanup tools (clean_targets, delete_build_dir) default to dry_run=true: show the user what \
would be removed and the available estimates (not a promise of free space gained), and only \
call again with dry_run=false after the user explicitly agrees. After a cleanup, report the volume's \
measured free-space change (volume_free_change_bytes) as the space recovered, never the removed \
files' logical size. \
Games, media, downloads and app data are never deleted by acari: relay the finding's hint.";

struct ActiveRequest {
    cancel: Arc<AtomicBool>,
    cancel_on_eof: bool,
}

impl Server {
    /// Serve until stdin closes.
    pub fn serve(&self, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
        let output = std::sync::Mutex::new(output);
        let respond = |response| -> std::io::Result<()> {
            let mut writer = output
                .lock()
                .map_err(|_| std::io::Error::other("MCP output unavailable"))?;
            writeln!(writer, "{response}")?;
            writer.flush()
        };
        let active = Mutex::new(HashMap::<String, ActiveRequest>::new());
        std::thread::scope(|scope| {
            let (tx, rx) =
                std::sync::mpsc::sync_channel::<(Value, HashMap<String, Arc<AtomicBool>>)>(1);
            let registry = &active;
            let worker = scope.spawn(move || -> std::io::Result<()> {
                for (request, flags) in rx {
                    let response = self.handle_request(request, &flags);
                    let mut active = registry.lock().unwrap();
                    for key in flags.keys() {
                        active.remove(key);
                    }
                    drop(active);
                    if let Some(response) = response {
                        respond(response)?;
                    }
                }
                Ok(())
            });
            let read_result = (|| -> std::io::Result<()> {
                for line in input.lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    let Ok(request) = serde_json::from_str::<Value>(&line) else {
                        if let Some(response) = self.handle_line(&line) {
                            respond(response)?;
                        }
                        continue;
                    };
                    let messages = request
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| std::slice::from_ref(&request));
                    let mut pending = HashMap::new();
                    for msg in messages {
                        if msg["method"] == "notifications/cancelled"
                            && let Some(id) = msg.pointer("/params/requestId")
                            && let Some(request) = active.lock().unwrap().get(&id.to_string())
                        {
                            request.cancel.store(true, Ordering::Relaxed);
                        }
                        if msg["method"] != "tools/call" {
                            continue;
                        }
                        let cancel_on_eof =
                            match msg.pointer("/params/name").and_then(Value::as_str) {
                                Some("disk_guide" | "largest_paths") => Some(true),
                                Some("delete_build_dir")
                                    if msg
                                        .pointer("/params/arguments/dry_run")
                                        .and_then(Value::as_bool)
                                        != Some(false) =>
                                {
                                    // A one-shot client can close stdin and still read its preview.
                                    Some(false)
                                }
                                _ => None,
                            };
                        if let (Some(cancel_on_eof), Some(id)) = (cancel_on_eof, msg.get("id")) {
                            pending.insert(
                                id.to_string(),
                                ActiveRequest {
                                    cancel: Arc::default(),
                                    cancel_on_eof,
                                },
                            );
                        }
                    }
                    if pending.is_empty() {
                        if let Some(response) = self.handle_request(request, &HashMap::new()) {
                            respond(response)?;
                        }
                        continue;
                    }
                    let mut registered = active.lock().unwrap();
                    let flags = pending
                        .iter()
                        .map(|(id, request)| (id.clone(), request.cancel.clone()))
                        .collect();
                    if pending.keys().all(|k| !registered.contains_key(k))
                        && tx.try_send((request.clone(), flags)).is_ok()
                    {
                        registered.extend(pending);
                    } else {
                        drop(registered);
                        let mut errors: Vec<_> = messages
                            .iter()
                            .filter_map(|msg| msg.get("id"))
                            .map(|id| error_response(id.clone(), -32000, "scan worker busy"))
                            .collect();
                        if request.is_array() {
                            respond(Value::Array(errors))?;
                        } else {
                            respond(errors.remove(0))?;
                        }
                    }
                }
                Ok(())
            })();
            for request in active.lock().unwrap().values() {
                if request.cancel_on_eof || read_result.is_err() {
                    request.cancel.store(true, Ordering::Relaxed);
                }
            }
            drop(tx);
            read_result?;
            worker
                .join()
                .map_err(|_| std::io::Error::other("disk guide worker failed"))?
        })
    }

    /// Handle one JSON-RPC message; `None` for notifications.
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ));
            }
        };
        self.handle_request(message, &HashMap::new())
    }

    fn handle_request(
        &self,
        message: Value,
        flags: &HashMap<String, Arc<AtomicBool>>,
    ) -> Option<Value> {
        if let Value::Array(batch) = message {
            let responses: Vec<Value> = batch
                .into_iter()
                .filter_map(|m| self.handle_message(m, flags))
                .collect();
            return (!responses.is_empty()).then_some(Value::Array(responses));
        }
        self.handle_message(message, flags)
    }

    fn handle_message(
        &self,
        message: Value,
        flags: &HashMap<String, Arc<AtomicBool>>,
    ) -> Option<Value> {
        // Notifications (no id) never get a response, valid or not.
        let id = message.get("id").cloned()?;
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Some(error_response(
                id,
                -32600,
                "invalid request: missing method",
            ));
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(initialize_result(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "resources/list" => Ok(super::resources::list()),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => super::resources::read(&params),
            "tools/call" => Ok(self.call_tool(
                &params,
                flags.get(&id.to_string()).cloned().unwrap_or_default(),
            )),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, msg)) => error_response(id, code, &msg),
        })
    }

    fn call_tool(&self, params: &Value, cancel: Arc<AtomicBool>) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let outcome = match name {
            "disk_status" => self.disk_status(),
            "disk_guide" => self.disk_guide(&args, cancel),
            "largest_paths" => largest_paths(&args, cancel),
            "list_targets" => Ok(list_targets()),
            "scan_targets" => self.scan_targets(&args),
            "clean_targets" => self.clean_targets(&args),
            "delete_build_dir" => delete_build_dir(&args, cancel),
            "cleanup_history" => Ok(cleanup_history(&args)),
            "maintenance" => maintenance(&args),
            _ => Err(format!("unknown tool: {name}")),
        };
        match outcome {
            Ok(value) => json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                "structuredContent": value,
            }),
            Err(message) => json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            }),
        }
    }
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn initialize_result(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(PROTOCOL_VERSION);
    let version = if SUPPORTED_VERSIONS.contains(&requested) {
        requested
    } else {
        PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "listChanged": false, "subscribe": false },
        },
        "serverInfo": {
            "name": "acari",
            "title": "Acarí",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Explains what fills the disk and cleans regenerable data, with dry runs by default.",
            "websiteUrl": env!("CARGO_PKG_REPOSITORY"),
        },
        "instructions": INSTRUCTIONS,
    })
}
