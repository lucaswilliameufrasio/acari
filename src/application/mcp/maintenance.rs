use serde_json::{Value, json};

pub(super) fn maintenance_names() -> Vec<String> {
    use clap::ValueEnum;
    crate::application::maintenance::Target::value_variants()
        .iter()
        .filter_map(|t| t.to_possible_value().map(|v| v.get_name().to_owned()))
        .collect()
}

pub(super) fn maintenance(args: &Value) -> Result<Value, String> {
    let target = args["target"]
        .as_str()
        .ok_or("missing maintenance target")?;
    if !maintenance_names().iter().any(|name| name == target) {
        return Err("unknown maintenance target".into());
    }
    let dry_run = match args.get("dry_run") {
        None => true,
        Some(v) => v.as_bool().ok_or("dry_run must be boolean")?,
    };
    let mut cmd = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    cmd.args(["maintain", target]);
    if !dry_run {
        cmd.arg("--apply");
    }
    if let Some(days) = args.get("days") {
        cmd.arg("--days")
            .arg(days.as_u64().ok_or("days must be an integer")?.to_string());
    }
    if let Some(item) = args.get("item") {
        cmd.arg("--")
            .arg(item.as_str().ok_or("item must be a string")?);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(maintenance_output(target, dry_run, &out.stdout))
}

pub(super) fn maintenance_output(target: &str, dry_run: bool, stdout: &[u8]) -> Value {
    json!({ "target": target, "dry_run": dry_run, "details": String::from_utf8_lossy(stdout) })
}
