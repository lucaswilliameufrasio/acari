use crate::application::{cleaner::CleanMode, commands::prepare_targets};
use crate::config::{AutomationArgs, target_config};
use crate::domain::CleanTarget;
use crate::infrastructure::{cleaner, df, history, scanner};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::PathBuf, process::Command, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    targets: Vec<ProfileEntry>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ProfileEntry {
    Cache(String),
    Maintenance {
        maintenance: String,
        days: Option<u64>,
        item: Option<String>,
    },
}

enum Selected<'a> {
    Cache(&'a CleanTarget),
    Maintenance { name: String, command: Box<Command> },
}

fn load_profile(name: &str) -> Result<Profile> {
    ensure!(
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid profile name"
    );
    let file = format!("{name}.toml");
    let home = dirs::home_dir().context("home unavailable")?;
    let dir = std::env::var_os("ACARI_CONFIG_HOME")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let path = dir.join("acari/profiles").join(file);
    let contents = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => match name {
            "dev-workstation" => include_str!("../../profiles/dev-workstation.toml"),
            "macos-build-host" => include_str!("../../profiles/macos-build-host.toml"),
            "linux-build-host" => include_str!("../../profiles/linux-build-host.toml"),
            _ => bail!("unknown profile {name}"),
        }
        .to_owned(),
        Err(e) => return Err(e.into()),
    };
    Ok(toml::from_str(&contents)?)
}

struct HeldLock(PathBuf);
impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("release {}: {error}", self.0.display());
        }
    }
}

fn guards(options: &AutomationArgs) -> Result<Option<HeldLock>> {
    let mut held = None;
    if let Some(path) = &options.lock {
        if options.hold_lock {
            fs::File::create_new(path)
                .with_context(|| format!("cannot acquire {}", path.display()))?;
            held = Some(HeldLock(path.clone()));
        } else {
            match fs::symlink_metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Ok(_) => bail!("lock exists: {}", path.display()),
                Err(error) => return Err(error.into()),
            }
        }
    }
    if let Some(script) = &options.guard_cmd {
        #[cfg(windows)]
        let shell = ("cmd", "/C");
        #[cfg(not(windows))]
        let shell = ("sh", "-c");
        let result = Command::new(shell.0).args([shell.1, script]).output()?;
        ensure!(
            result.status.success(),
            "guard blocked cleanup: {}",
            result.status
        );
    }
    Ok(held)
}

pub fn run(options: &AutomationArgs, goal: Option<u64>) -> Result<i32> {
    match run_checked(options, goal) {
        Err(error) if options.json => {
            println!(
                "{}",
                json!({"schema_version":1,"dry_run":!options.apply,"exit_code":1,"error":error.to_string()})
            );
            Ok(1)
        }
        other => other,
    }
}

fn run_checked(options: &AutomationArgs, goal: Option<u64>) -> Result<i32> {
    let home = dirs::home_dir()
        .context("home unavailable")?
        .canonicalize()?;
    if let Some(path) = &options.home {
        ensure!(
            path.canonicalize()? == home,
            "--home must match the invoking user's home"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                fs::metadata(path)?.uid() == unsafe { libc::geteuid() },
                "--home is not owned by the invoking user"
            );
        }
    }
    let names = if options.targets.is_empty() {
        load_profile(options.profile.as_deref().unwrap_or("dev-workstation"))?.targets
    } else {
        options
            .targets
            .iter()
            .cloned()
            .map(ProfileEntry::Cache)
            .collect()
    };
    ensure!(!names.is_empty(), "empty target list");
    let config = target_config::load_config();
    let catalog = prepare_targets(&[], &[], &config.custom_targets);
    let mut targets = Vec::new();
    let mut admin = Vec::new();
    for entry in names {
        let name = match entry {
            ProfileEntry::Cache(name) => name,
            ProfileEntry::Maintenance {
                maintenance,
                days,
                item,
            } => {
                use clap::ValueEnum;
                crate::application::maintenance::Target::from_str(&maintenance, false)
                    .map_err(anyhow::Error::msg)?;
                let mut command = Command::new(std::env::current_exe()?);
                command.args(["maintain", &maintenance]);
                if options.apply {
                    command.arg("--apply");
                }
                if let Some(days) = days {
                    command.arg("--days").arg(days.to_string());
                }
                if let Some(item) = item {
                    command.arg("--").arg(item);
                }
                targets.push(Selected::Maintenance {
                    name: maintenance,
                    command: Box::new(command),
                });
                continue;
            }
        };
        let matches: Vec<_> = catalog
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(&name))
            .collect();
        let [target] = matches.as_slice() else {
            bail!("unknown or ambiguous target: {name}")
        };
        if target.requires_sudo {
            admin.push(json!({"target": name, "command": target.command.join(" "), "reason": "requires administrator privileges"}));
            continue;
        }
        ensure!(
            !target.is_command() && !target.is_dangerous() && !target.is_custom(),
            "{name} requires individual review"
        );
        targets.push(Selected::Cache(target));
    }
    let measure = || {
        df::volume_usage(&home)
            .map(|(_, _, free)| free)
            .context("volume measurement unavailable")
    };
    // After a removal, commit pending writes first: on Btrfs the space shows
    // up only at the next commit, and an understated reading would make the
    // goal look unmet and clean more targets than needed.
    let measure_settled = || {
        df::settle_volume(&home, df::SETTLE_TIMEOUT);
        measure()
    };
    let before = measure()?;
    let mut after = before;
    let mut results: Vec<Value> = Vec::new();
    let mut error = None;
    let mut code = 0;
    let mut held = None;
    if options.apply && goal.is_none_or(|min| before < min) {
        match guards(options) {
            Ok(lock) => held = lock,
            Err(e) => {
                code = 3;
                error = Some(e.to_string());
            }
        }
    }
    let pool = Arc::new(rayon::ThreadPoolBuilder::new().num_threads(2).build()?);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(rx);
    for target in targets {
        if code == 3 || goal.is_some_and(|min| after >= min) {
            break;
        }
        let target = match target {
            Selected::Cache(cache) => cache,
            Selected::Maintenance { name, mut command } => {
                let out = command.output()?;
                let error = if out.status.success() {
                    None
                } else {
                    code = 1;
                    Some(String::from_utf8_lossy(&out.stderr))
                };
                let previous = after;
                after = measure_settled()?;
                results.push(json!({"target":name, "details":String::from_utf8_lossy(&out.stdout), "freed":null,
                    "removed_logical_bytes":null,"volume_free_change_bytes":i128::from(after)-i128::from(previous),"error":error}));
                continue;
            }
        };
        let path = target.resolved_path();
        if !path.try_exists()? {
            results.push(json!({
                "target": target.name, "estimated_bytes": 0, "freed": 0, "removed_logical_bytes": 0,
                "volume_free_change_bytes": null, "error": null,
                "failed_paths": [], "failed_bytes": 0, "failed_paths_total": 0, "failed_paths_truncated": false,
            }));
            continue;
        }
        ensure!(
            path.canonicalize()? == path && path.starts_with(&home),
            "refusing redirected or non-home target: {}",
            path.display()
        );
        let scan = scanner::scan_target(target, &tx, &config.scan.exclude_patterns, &pool, false);
        let mut failures = cleaner::FailureDetails::default();
        let mut freed = 0;
        let mut issue = None;
        let mut volume_free_change_bytes = None;
        if !options.apply {
            failures = cleaner::removal_warnings(target);
        } else {
            if scan.scan_errors != 0 || !config.scan.exclude_patterns.is_empty() {
                issue = Some("incomplete or filtered scan".to_owned());
            } else {
                let result = cleaner::clean_target_detailed(
                    target,
                    scan.bytes,
                    scan.files_scanned,
                    CleanMode::Execute,
                    &mut |_| {},
                    &Default::default(),
                    &mut failures,
                );
                freed = result.reclaimed_bytes;
                let previous = after;
                after = measure_settled()?;
                let change = i128::from(after) - i128::from(previous);
                volume_free_change_bytes = Some(change);
                history::record_path_cleanup(path, freed, Some(change));
                if result.errors != 0 {
                    issue = Some(
                        result
                            .error_detail
                            .unwrap_or_else(|| "partial cleanup".into()),
                    );
                }
            }
        }
        if issue.is_some() {
            code = 1;
        }
        results.push(json!({
            // `freed` is a deprecated alias of removed_logical_bytes.
            "target": target.name, "estimated_bytes": scan.bytes, "freed": freed,
            "removed_logical_bytes": freed, "volume_free_change_bytes": volume_free_change_bytes, "error": issue,
            "failed_paths": failures.failed_paths(), "failed_bytes": failures.failed_bytes,
            "failed_paths_total": failures.failed_paths_total(),
            "failed_paths_truncated": failures.failed_paths_truncated(),
        }));
    }
    drop(held);
    let missing = goal.unwrap_or(0).saturating_sub(after);
    if code == 0 && missing > 0 {
        code = 2;
    }
    if options.json {
        println!(
            "{}",
            json!({"schema_version":1,"dry_run":!options.apply,"free_before":before,"free_after":after,"missing_bytes":missing,"targets":results,"requires_admin":admin,"error":error,"exit_code":code})
        );
    } else {
        println!("Free: {before} → {after} bytes; missing: {missing} bytes");
        for row in results.iter().chain(&admin) {
            println!("{row}");
        }
        if let Some(error) = error {
            eprintln!("{error}");
        }
    }
    Ok(code)
}
