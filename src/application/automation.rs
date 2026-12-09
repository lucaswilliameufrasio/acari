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
    let measure_settled = || -> Result<(u64, Option<bool>)> {
        let settled = df::settle_volume(&home, df::SETTLE_TIMEOUT);
        Ok((measure()?, settled))
    };
    let before = measure()?;
    let mut after = before;
    let mut results: Vec<Value> = Vec::new();
    let mut error = None;
    let mut code = 0;
    let mut unsettled = false;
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
        if code == 3 || unsettled || goal.is_some_and(|min| after >= min) {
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
                let (next, settled) = measure_settled()?;
                after = next;
                unsettled = settled == Some(false) && goal.is_some();
                results.push(json!({"target":name, "details":String::from_utf8_lossy(&out.stdout), "freed":null,
                    "removed_logical_bytes":null,"volume_free_change_bytes":i128::from(after)-i128::from(previous),"error":error}));
                continue;
            }
        };
        let path = target.resolved_path();
        if !path.try_exists()? {
            results.push(json!({
                "target": target.name, "estimated_bytes": 0, "freed": 0,
                "removed_logical_bytes": options.apply.then_some(0),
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
        // A target under home can still live on another mounted volume. Give
        // it its own measurement instead of attributing home's change to it.
        let own_volume = options.apply && df::same_volume(&path, &home) == Some(false);
        let own_before: Option<u64> = if own_volume {
            df::volume_usage(&path).map(|(_, _, free)| free)
        } else {
            None
        };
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
                let (next, settled) = measure_settled()?;
                after = next;
                unsettled = settled == Some(false) && goal.is_some();
                let change = if own_volume {
                    let probe = if path.exists() {
                        path.as_path()
                    } else {
                        path.parent().unwrap_or(&path)
                    };
                    df::settle_volume(probe, df::SETTLE_TIMEOUT);
                    own_before
                        .zip(df::volume_usage(probe).map(|(_, _, free)| free))
                        .map(|(before, after)| i128::from(after) - i128::from(before))
                } else {
                    Some(i128::from(after) - i128::from(previous))
                };
                volume_free_change_bytes = change;
                history::record_path_cleanup(path, freed, change);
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
            "removed_logical_bytes": options.apply.then_some(freed),
            "volume_free_change_bytes": volume_free_change_bytes, "error": issue,
            "failed_paths": failures.failed_paths(), "failed_bytes": failures.failed_bytes,
            "failed_paths_total": failures.failed_paths_total(),
            "failed_paths_truncated": failures.failed_paths_truncated(),
        }));
    }
    drop(held);
    if unsettled {
        code = 1;
        error.get_or_insert_with(|| {
            "volume measurement did not settle; stopped before confirming the goal".into()
        });
    }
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
        print!(
            "{}",
            render_text(&TextReport {
                dry_run: !options.apply,
                goal,
                before,
                after,
                missing,
                results: &results,
                admin: &admin,
            })
        );
        if let Some(error) = error {
            eprintln!("{error}");
        }
    }
    Ok(code)
}

struct TextReport<'a> {
    dry_run: bool,
    goal: Option<u64>,
    before: u64,
    after: u64,
    missing: u64,
    results: &'a [Value],
    admin: &'a [Value],
}

/// The terminal view of a run: one row per target, each size named for what
/// it measures. `--json` keeps the exact numbers.
fn render_text(report: &TextReport) -> String {
    use crate::domain::format::format_bytes;
    use std::fmt::Write;

    let bytes = |value: &Value| value.as_u64().map_or_else(|| "—".to_owned(), format_bytes);
    let change = |value: &Value| match value.as_i64() {
        Some(n) if n < 0 => format!("−{}", format_bytes(n.unsigned_abs())),
        Some(n) => format!("+{}", format_bytes(n.unsigned_abs())),
        None => "—".to_owned(),
    };
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}",
        if report.dry_run {
            "Preview: nothing was deleted."
        } else {
            "Cleanup applied."
        }
    );
    let _ = write!(
        out,
        "Free space: {} → {}",
        format_bytes(report.before),
        format_bytes(report.after)
    );
    match report.goal {
        Some(goal) if report.missing > 0 => {
            let _ = writeln!(
                out,
                " (goal {}, {} still missing)",
                format_bytes(goal),
                format_bytes(report.missing)
            );
        }
        Some(goal) => {
            let _ = writeln!(out, " (goal {} reached)", format_bytes(goal));
        }
        None => out.push('\n'),
    }
    let name_width = report
        .results
        .iter()
        .filter_map(|row| row["target"].as_str())
        .map(|name| name.chars().count())
        .chain([6])
        .max()
        .unwrap_or(6);
    if !report.results.is_empty() {
        let _ = writeln!(
            out,
            "\n{:<name_width$}  {:>11}  {:>11}  {:>12}  Notes",
            "Target", "Found", "Removed", "Free change"
        );
    }
    for row in report.results {
        let mut notes = Vec::new();
        // One line per target: the full text stays in --json.
        if let Some(error) = row["error"]
            .as_str()
            .and_then(|e| e.lines().find(|l| !l.trim().is_empty()))
        {
            notes.push(error.trim().to_owned());
        }
        let failed = row["failed_paths_total"].as_u64().unwrap_or(0);
        if failed > 0 {
            notes.push(format!(
                "{failed} path(s) {}",
                if report.dry_run {
                    "likely not removable"
                } else {
                    "not removed"
                }
            ));
        }
        if let Some(details) = row["details"].as_str().and_then(|d| d.lines().next()) {
            notes.push(details.trim().to_owned());
        }
        let _ = writeln!(
            out,
            "{:<name_width$}  {:>11}  {:>11}  {:>12}  {}",
            row["target"].as_str().unwrap_or("?"),
            bytes(&row["estimated_bytes"]),
            if report.dry_run {
                "—".to_owned()
            } else {
                bytes(&row["removed_logical_bytes"])
            },
            change(&row["volume_free_change_bytes"]),
            notes.join("; ")
        );
    }
    for row in report.admin {
        let _ = writeln!(
            out,
            "Needs an administrator: {} ({})",
            row["target"].as_str().unwrap_or("?"),
            row["command"].as_str().unwrap_or("")
        );
    }
    if !report.results.is_empty() {
        let _ = writeln!(
            out,
            "\nFound and Removed are logical file sizes; Free change is the measured change in free space."
        );
    }
    if report.dry_run {
        let _ = writeln!(out, "Pass --apply to clean.");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_names_each_size_and_omits_removal() {
        let results = vec![json!({
            "target": "NPM Cache", "estimated_bytes": 213_316_722_u64, "removed_logical_bytes": 0,
            "volume_free_change_bytes": null, "error": null, "failed_paths_total": 2,
        })];
        let text = render_text(&TextReport {
            dry_run: true,
            goal: Some(10 << 30),
            before: 5 << 30,
            after: 5 << 30,
            missing: 5 << 30,
            results: &results,
            admin: &[],
        });
        assert!(text.starts_with("Preview: nothing was deleted.\n"));
        assert!(
            text.contains("Free space: 5.00 GB → 5.00 GB (goal 10.00 GB, 5.00 GB still missing)")
        );
        assert!(text.contains("NPM Cache"));
        assert!(text.contains("203.43 MB"), "{text}");
        assert!(text.contains("2 path(s) likely not removable"));
        assert!(text.contains("Pass --apply to clean."));
        assert!(!text.contains("{\""), "no raw JSON: {text}");
    }

    #[test]
    fn applied_run_shows_removed_and_signed_volume_change() {
        let results = vec![json!({
            "target": "Go Build Cache", "estimated_bytes": 2048, "removed_logical_bytes": 2048,
            "volume_free_change_bytes": -512, "error": "partial cleanup\nsecond line", "failed_paths_total": 0,
        })];
        let admin = vec![json!({"target": "Snapshots", "command": "tmutil thinlocalsnapshots /"})];
        let text = render_text(&TextReport {
            dry_run: false,
            goal: None,
            before: 100,
            after: 50,
            missing: 0,
            results: &results,
            admin: &admin,
        });
        assert!(text.starts_with("Cleanup applied.\nFree space: 100 B → 50 B\n"));
        assert!(text.contains("2.00 KB"));
        assert!(text.contains("−512 B"));
        assert!(text.contains("partial cleanup"));
        assert!(!text.contains("second line"));
        assert!(text.contains("Needs an administrator: Snapshots (tmutil thinlocalsnapshots /)"));
        assert!(!text.contains("Pass --apply"));
    }
}
