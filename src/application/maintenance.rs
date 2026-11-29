//! Explicit maintenance of resources owned by other applications.
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Target {
    PnpmStore,
    DockerImages,
    PodmanImages,
    DockerBuilder,
    DockerContainers,
    PodmanContainers,
    SimulatorUnavailable,
    SimulatorDevice,
    SimulatorRuntime,
    SimulatorRuntimeCandidates,
    SimulatorOrphan,
    AgentTemp,
    Sqlite,
    AndroidPackage,
    GradleDaemon,
    GradleDistribution,
    BuildArtifact,
    XcodeArchive,
    XcodeDeviceSupport,
    TartVm,
    LimaVm,
    VmInventory,
}

fn output(tool: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(tool)
        .args(args)
        .output()
        .with_context(|| format!("start {tool}"))?;
    ensure!(
        out.status.success(),
        "{tool}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}

fn action(tool: &str, args: &[&str], apply: bool) -> Result<()> {
    println!("{tool} {args:?}");
    if apply {
        match output(tool, args) {
            Err(error)
                if tool == "xcrun"
                    && [
                        "permission denied",
                        "not permitted",
                        "requires administrator",
                    ]
                    .iter()
                    .any(|s| error.to_string().to_lowercase().contains(s)) =>
            {
                bail!(
                    "requires_admin: {error}; review separately: {tool} {}",
                    args.join(" ")
                );
            }
            result => println!("{}", result?),
        }
    }
    Ok(())
}

fn stopped_containers(engine: &str, days: u64, apply: bool) -> Result<()> {
    let ids = output(
        engine,
        &["ps", "-aq", "--no-trunc", "--filter", "status=exited"],
    )?;
    for id in ids.lines() {
        ensure!(
            id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid container ID"
        );
        let raw = output(engine, &["container", "inspect", id])?;
        let entries: Vec<Value> = serde_json::from_str(&raw)?;
        let [entry] = entries.as_slice() else {
            bail!("ambiguous container inventory")
        };
        let state = &entry["State"];
        if entry["Id"] != id || state["Status"] != "exited" {
            continue;
        }
        let stopped = chrono::DateTime::parse_from_rfc3339(
            state["FinishedAt"]
                .as_str()
                .context("unknown container stop time")?,
        )?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        if now
            .checked_sub(stopped.timestamp().try_into()?)
            .is_some_and(|age| age >= days.saturating_mul(86400))
        {
            action(engine, &["container", "rm", id], apply)?;
        }
    }
    Ok(())
}

pub(crate) fn idle(path: &Path) -> Result<()> {
    let mut cmd = Command::new("lsof");
    cmd.arg("-nP");
    if path.is_dir() {
        cmd.arg("+D");
    }
    let out = cmd
        .arg(path)
        .output()
        .context("lsof required to verify inactivity")?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut unrelated_mount = false;
    for line in stderr.lines() {
        if let Some(mount) = line
            .strip_prefix("lsof: WARNING: can't stat() ")
            .and_then(|l| l.split_once(" file system ").map(|(_, p)| Path::new(p)))
            && mount.is_absolute()
            && !path.starts_with(mount)
            && !mount.starts_with(path)
        {
            unrelated_mount = true;
            continue;
        }
        if unrelated_mount && line.trim() == "Output information may be incomplete." {
            unrelated_mount = false;
            continue;
        }
        bail!("cannot verify {} is idle: {line}", path.display());
    }
    ensure!(
        out.status.code() == Some(1) && out.stdout.is_empty(),
        "in use or could not establish inactivity: {}",
        path.display()
    );
    Ok(())
}

fn owned_directory(path: &Path, allowed: &Path, apply: bool) -> Result<()> {
    let root = allowed.canonicalize()?;
    ensure!(
        path.parent() == Some(root.as_path()) && path.is_dir() && !path.is_symlink(),
        "outside expected target: {}",
        path.display()
    );
    idle(path)?;
    println!("Remove {}", path.display());
    if apply {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn simulator_devices(data: &Value) -> Result<Vec<(&str, &str, &str)>> {
    let mut list = Vec::new();
    for (runtime, devices) in data["devices"]
        .as_object()
        .context("missing device inventory")?
    {
        for device in devices.as_array().context("invalid device inventory")? {
            list.push((
                device["udid"].as_str().context("missing UDID")?,
                device["state"].as_str().context("missing state")?,
                runtime.as_str(),
            ));
        }
    }
    Ok(list)
}

fn removable_device(devices: &[(&str, &str, &str)], id: &str) -> bool {
    devices
        .iter()
        .any(|&(udid, state, _)| udid == id && state == "Shutdown")
}

fn simulator(target: Target, id: &str, home: &Path, days: u64, apply: bool) -> Result<()> {
    let data: Value =
        serde_json::from_str(&output("xcrun", &["simctl", "list", "devices", "-j"])?)?;
    let devices = simulator_devices(&data)?;
    match target {
        Target::SimulatorUnavailable => {
            // Do not run a bulk command if an unavailable device isn't shut down.
            for ds in data["devices"].as_object().unwrap().values() {
                for d in ds.as_array().unwrap() {
                    ensure!(
                        d["state"] == "Shutdown" || d["isAvailable"] == true,
                        "unavailable simulator is active"
                    );
                }
            }
            action("xcrun", &["simctl", "delete", "unavailable"], apply)
        }
        Target::SimulatorDevice => {
            ensure!(
                removable_device(&devices, id),
                "select a registered Shutdown device; Booted and transitioning devices are protected"
            );
            action("xcrun", &["simctl", "delete", id], apply)
        }
        Target::SimulatorRuntime => {
            // Use a concrete disk-image UUID, never 'all' or an age selector.
            let raw: Value =
                serde_json::from_str(&output("xcrun", &["simctl", "runtime", "list", "-j"])?)?;
            let runtime = raw
                .as_object()
                .and_then(|m| m.get(id))
                .context("unknown runtime image UUID")?;
            ensure!(is_uuid(id), "expected image UUID");
            let ident = runtime["runtimeIdentifier"]
                .as_str()
                .context("could not map runtime image to devices")?;
            ensure!(
                !devices
                    .iter()
                    .any(|&(_, state, r)| state != "Shutdown" && r == ident),
                "runtime has an active device"
            );
            let platform = runtime["platformIdentifier"]
                .as_str()
                .context("unknown runtime platform")?;
            let version = |image: &Value| -> Result<Vec<u32>> {
                image["version"]
                    .as_str()
                    .context("unknown runtime version")?
                    .split('.')
                    .map(|part| Ok(part.parse()?))
                    .collect()
            };
            let selected_version = version(runtime)?;
            let mut newer = false;
            for image in raw.as_object().unwrap().values() {
                if image["platformIdentifier"] == platform
                    && image["state"] == "Ready"
                    && version(image)? > selected_version
                {
                    newer = true;
                }
            }
            ensure!(newer, "preserving newest usable runtime on this platform");
            let last = chrono::DateTime::parse_from_rfc3339(
                runtime["lastUsedAt"]
                    .as_str()
                    .context("missing runtime last-use date")?,
            )?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let last = u64::try_from(last.timestamp())?;
            ensure!(
                now.checked_sub(last)
                    .is_some_and(|age| age >= days.saturating_mul(86400)),
                "runtime used recently"
            );
            action("xcrun", &["simctl", "runtime", "delete", id], apply)
        }
        Target::SimulatorOrphan => {
            ensure!(
                is_uuid(id) && !devices.iter().any(|&(u, _, _)| u.eq_ignore_ascii_case(id)),
                "registered or invalid device"
            );
            let root = home
                .join("Library/Developer/CoreSimulator/Devices")
                .canonicalize()?;
            let plist = output(
                "plutil",
                &[
                    "-convert",
                    "json",
                    "-o",
                    "-",
                    root.join("device_set.plist")
                        .to_str()
                        .context("invalid path")?,
                ],
            )?;
            ensure!(
                !plist.to_lowercase().contains(&id.to_lowercase()),
                "registered in device_set.plist"
            );
            owned_directory(&root.join(id), &root, apply)
        }
        _ => unreachable!(),
    }
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

pub fn run(target: Target, item: Option<&str>, days: u64, apply: bool) -> Result<()> {
    let home = dirs::home_dir().context("home unavailable")?;
    let required = || item.context("choose one explicit item");
    match target {
        Target::SimulatorRuntimeCandidates => {
            ensure!(
                !apply,
                "candidate inventory is read-only; select one exact runtime UUID"
            );
            for filter in ["--unusable", "--outdated"] {
                println!(
                    "{filter}: {}",
                    output(
                        "xcrun",
                        &["simctl", "runtime", "delete", filter, "--dry-run"]
                    )?
                );
            }
            Ok(())
        }
        Target::VmInventory => {
            let (tool, args): (&str, &[&str]) = match required()? {
                "tart" => ("tart", &["list", "--format", "json"]),
                "lima" => ("limactl", &["list", "--json"]),
                "colima" => ("colima", &["list", "--json"]),
                "orbstack" => ("orbctl", &["list", "--format", "json"]),
                "utm" => ("utmctl", &["list"]),
                "docker-desktop" => ("docker", &["desktop", "status"]),
                _ => bail!("select tart, lima, colima, orbstack, utm or docker-desktop"),
            };
            println!("{}", output(tool, args)?);
            Ok(())
        }
        Target::XcodeDeviceSupport => {
            let name = required()?;
            let version = |s: &str| -> Option<Vec<u32>> {
                s.split_whitespace()
                    .next()?
                    .split('.')
                    .map(|n| n.parse().ok())
                    .collect()
            };
            let selected =
                version(name).context("expected DeviceSupport version directory name")?;
            let root = home
                .join("Library/Developer/Xcode/iOS DeviceSupport")
                .canonicalize()?;
            let mut newer = false;
            for entry in std::fs::read_dir(&root)? {
                let entry = entry?;
                if entry.file_type()?.is_dir()
                    && version(&entry.file_name().to_string_lossy()).is_some_and(|v| v > selected)
                {
                    newer = true;
                }
            }
            ensure!(newer, "preserving newest DeviceSupport version");
            owned_directory(&root.join(name), &root, apply)
        }
        Target::TartVm | Target::LimaVm => {
            let name = required()?;
            ensure!(
                !name.is_empty()
                    && !name.starts_with('-')
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "expected exact local VM name"
            );
            let (tool, stopped) = if matches!(target, Target::TartVm) {
                let list: Vec<Value> =
                    serde_json::from_str(&output("tart", &["list", "--format", "json"])?)?;
                (
                    "tart",
                    list.iter().any(|vm| {
                        vm["Source"] == "local"
                            && vm["Name"] == name
                            && vm["State"]
                                .as_str()
                                .is_some_and(|s| s.eq_ignore_ascii_case("stopped"))
                    }),
                )
            } else {
                let list = output("limactl", &["list", "--json"])?;
                let mut stopped = false;
                for row in list.lines() {
                    let vm: Value = serde_json::from_str(row)?;
                    if vm["name"] == name && vm["status"] == "Stopped" {
                        stopped = true;
                    }
                }
                ("limactl", stopped)
            };
            ensure!(
                stopped,
                "VM is not confirmed stopped in the local inventory"
            );
            action(tool, &["delete", name], apply)
        }
        Target::BuildArtifact | Target::XcodeArchive => {
            let path = Path::new(required()?);
            ensure!(
                path.is_absolute() && !path.is_symlink(),
                "expected absolute non-symlink artifact path"
            );
            let path = path.canonicalize()?;
            let roots = if matches!(target, Target::XcodeArchive) {
                vec![home.join("Library/Developer/Xcode/Archives")]
            } else {
                crate::config::target_config::load_config()
                    .project_scan
                    .roots
                    .iter()
                    .map(|r| crate::domain::expand_tilde(r))
                    .collect()
            };
            ensure!(
                roots
                    .iter()
                    .filter_map(|r| r.canonicalize().ok())
                    .any(|root| path != root && path.starts_with(root)),
                "outside configured artifact roots"
            );
            let archive = path.extension().is_some_and(|e| e == "xcarchive")
                && path.is_dir()
                && path.join("Info.plist").is_file();
            let package = matches!(target, Target::BuildArtifact)
                && path.is_file()
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("ipa" | "apk" | "aab")
                );
            ensure!(archive || package, "expected native build artifact");
            for entry in jwalk::WalkDir::new(&path)
                .skip_hidden(false)
                .follow_links(false)
            {
                let entry = entry?;
                ensure!(
                    entry
                        .read_children
                        .as_ref()
                        .and_then(|c| c.error())
                        .is_none(),
                    "incomplete artifact scan"
                );
                ensure!(
                    std::fs::symlink_metadata(entry.path())?
                        .modified()?
                        .elapsed()?
                        .as_secs()
                        >= days.saturating_mul(86400),
                    "artifact has recent activity"
                );
            }
            idle(&path)?;
            println!("Remove {}", path.display());
            if apply {
                if archive {
                    std::fs::remove_dir_all(path)?;
                } else {
                    std::fs::remove_file(path)?;
                }
            }
            Ok(())
        }
        Target::PnpmStore => {
            println!("Store: {}", output("pnpm", &["store", "path"])?.trim());
            action("pnpm", &["store", "prune"], apply)
        }
        Target::DockerImages
        | Target::PodmanImages
        | Target::DockerBuilder
        | Target::DockerContainers
        | Target::PodmanContainers => {
            let engine = if matches!(target, Target::PodmanImages | Target::PodmanContainers) {
                "podman"
            } else {
                "docker"
            };
            println!("{}", output(engine, &["system", "df"])?);
            let age = format!("until={}h", days.checked_mul(24).context("invalid age")?);
            match target {
                Target::DockerBuilder => action(
                    engine,
                    &["builder", "prune", "--filter", &age, "--force"],
                    apply,
                ),
                Target::PodmanContainers | Target::DockerContainers => {
                    stopped_containers(engine, days, apply)
                }
                _ => action(engine, &["image", "prune", "--force"], apply),
            }
        }
        Target::SimulatorDevice
        | Target::SimulatorUnavailable
        | Target::SimulatorRuntime
        | Target::SimulatorOrphan => simulator(target, item.unwrap_or(""), &home, days, apply),
        Target::Sqlite => {
            let path = Path::new(required()?).canonicalize()?;
            ensure!(path.is_file(), "expected existing database");
            let db = path.to_str().context("invalid database path")?;
            if path.file_name().is_some_and(|s| s == "opencode.db") {
                let running = Command::new("pgrep")
                    .args(["-x", "opencode"])
                    .output()
                    .context("pgrep required to verify opencode is closed")?;
                ensure!(
                    running.status.code() == Some(1),
                    "close opencode before vacuuming its database"
                );
            }
            idle(&path)?;
            for suffix in ["-wal", "-shm", "-journal"] {
                let side = PathBuf::from(format!("{db}{suffix}"));
                if side.exists() {
                    idle(&side)?;
                }
            }
            let pages = output("sqlite3", &["-readonly", db, "PRAGMA freelist_count;"])?;
            println!("Unused pages: {}", pages.trim());
            ensure!(pages.trim().parse::<u64>()? > 0, "no free pages to reclaim");
            if apply {
                let (_, _, free) = crate::infrastructure::df::volume_usage(&path)
                    .context("cannot verify VACUUM workspace")?;
                ensure!(
                    free >= path.metadata()?.len().saturating_mul(2),
                    "insufficient temporary space for VACUUM"
                );
            }
            action(
                "sqlite3",
                &[db, "PRAGMA locking_mode=EXCLUSIVE; VACUUM;"],
                apply,
            )
        }
        Target::AgentTemp => {
            let raw = Path::new(required()?);
            ensure!(!raw.is_symlink(), "refusing symlink");
            let path = raw.canonicalize()?;
            let parent = path.parent().context("invalid temp item")?;
            let open = std::env::temp_dir().canonicalize()?.join("opencode");
            let temp = std::env::temp_dir().canonicalize()?;
            let claude = [
                Some(temp.as_path()),
                Some(Path::new("/private/tmp")),
                Some(Path::new("/tmp")),
            ]
            .contains(&parent.parent())
                && parent
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with("claude-"));
            ensure!(
                (parent == open && !open.is_symlink()) || claude,
                "outside agent temporary directories"
            );
            for entry in jwalk::WalkDir::new(&path)
                .skip_hidden(false)
                .follow_links(false)
            {
                let entry = entry?;
                ensure!(
                    entry
                        .read_children
                        .as_ref()
                        .and_then(|c| c.error())
                        .is_none(),
                    "incomplete scan"
                );
                ensure!(
                    std::fs::symlink_metadata(entry.path())?
                        .modified()?
                        .elapsed()?
                        .as_secs()
                        > days.saturating_mul(86400),
                    "recent activity; keep {}",
                    path.display()
                );
            }
            if path.is_file() {
                idle(&path)?;
                println!("Remove {}", path.display());
                if apply {
                    std::fs::remove_file(path)?;
                }
                Ok(())
            } else {
                owned_directory(&path, parent, apply)
            }
        }
        Target::GradleDaemon => {
            let root = home.join(".gradle/daemon").canonicalize()?;
            let version = required()?;
            ensure!(valid_version(version), "invalid daemon version");
            owned_directory(&root.join(version), &root, apply)
        }
        Target::GradleDistribution => gradle_distribution(&home, required()?, apply),
        Target::AndroidPackage => android_package(required()?, apply),
    }
}

fn valid_version(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit())
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn gradle_distribution(home: &Path, name: &str, apply: bool) -> Result<()> {
    let version = name
        .strip_prefix("gradle-")
        .and_then(|v| v.strip_suffix("-bin").or_else(|| v.strip_suffix("-all")))
        .context("expected gradle-VERSION-bin or -all")?;
    ensure!(valid_version(version), "invalid Gradle version");
    let cfg = crate::config::target_config::load_config();
    ensure!(
        !cfg.project_scan.roots.is_empty(),
        "configure all project roots first: acari setup projects"
    );
    for root in cfg.project_scan.roots {
        for entry in jwalk::WalkDir::new(crate::domain::expand_tilde(&root)).skip_hidden(false) {
            let entry = entry?;
            ensure!(
                entry
                    .read_children
                    .as_ref()
                    .and_then(|c| c.error())
                    .is_none(),
                "incomplete project scan"
            );
            if entry.file_name == "gradle-wrapper.properties" {
                let text = std::fs::read_to_string(entry.path())?;
                ensure!(
                    !text.contains(&format!("gradle-{version}-")),
                    "version referenced by {}",
                    entry.path().display()
                );
            }
        }
    }
    let root = home.join(".gradle/wrapper/dists").canonicalize()?;
    owned_directory(&root.join(name), &root, apply)
}

fn android_package(item: &str, apply: bool) -> Result<()> {
    let (kind, version) = item
        .split_once(';')
        .context("expected SDK package, e.g. build-tools;34.0.0")?;
    ensure!(
        matches!(kind, "ndk" | "build-tools" | "platforms"),
        "unsupported SDK package"
    );
    let parse = |s: &str| -> Option<Vec<u32>> {
        s.strip_prefix("android-")
            .unwrap_or(s)
            .split('.')
            .map(|v| v.parse().ok())
            .collect()
    };
    let selected = parse(version).context("invalid version")?;
    let inventory = output("sdkmanager", &["--list_installed"])?;
    let packages: Vec<_> = inventory
        .lines()
        .filter_map(|l| l.split_once('|').map(|(p, _)| p.trim()))
        .collect();
    ensure!(packages.contains(&item), "package is not installed");
    if kind != "ndk"
        && !packages
            .iter()
            .filter_map(|p| p.split_once(';'))
            .any(|(k, v)| k == kind && parse(v).is_some_and(|v| v > selected))
    {
        bail!("keep the newest installed {kind}");
    }
    action("sdkmanager", &["--uninstall", item], apply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn booted_and_transitioning_devices_are_never_removable() {
        let ds = [
            ("a", "Booted", "r"),
            ("b", "Shutdown", "r"),
            ("c", "Booting", "r"),
        ];
        assert!(!removable_device(&ds, "a"));
        assert!(removable_device(&ds, "b"));
        assert!(!removable_device(&ds, "c"));
        assert!(!removable_device(&ds, "all"));
    }
}
