use std::fs;
use std::io::Write;
use std::path::PathBuf;

const MAX_LOG_SIZE: u64 = 102_400; // 100 KB

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[cfg(unix)]
fn set_restrictive_permissions(path: &PathBuf) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o600);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_restrictive_permissions(_path: &PathBuf) {}

fn history_path() -> PathBuf {
    if let Ok(dir) = std::env::var("ACARI_DATA_HOME") {
        return PathBuf::from(dir).join("history.log");
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("acari").join("history.log")
}

fn maybe_rotate(path: &PathBuf) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() > MAX_LOG_SIZE
    {
        let rotated = path.with_extension("log.old");
        let _ = fs::rename(path, &rotated);
        set_restrictive_permissions(&rotated);
    }
}

pub fn append_entry(line: &str) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    maybe_rotate(&path);
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
    set_restrictive_permissions(&path);
}

/// One removed folder. Entries written up to v1.0.1 store the logical size
/// as `bytes` and have no volume measurement.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PathCleanup {
    pub path: PathBuf,
    /// Sum of the removed files' lengths. Not the space returned to the volume.
    #[serde(alias = "bytes")]
    pub removed_logical_bytes: u64,
    /// Free-space change of the folder's volume measured around the removal,
    /// net of concurrent activity; `None` when it was not measured.
    #[serde(default)]
    pub volume_free_change_bytes: Option<i128>,
    pub at: u64,
    pub repository: Option<PathBuf>,
}

pub fn record_path_cleanup(
    path: PathBuf,
    removed_logical_bytes: u64,
    volume_free_change_bytes: Option<i128>,
) {
    if removed_logical_bytes == 0 {
        return;
    }
    let repository = path
        .parent()
        .and_then(|parent| parent.ancestors().find(|d| d.join(".git").exists()))
        .and_then(|dir| {
            let git = dir.join(".git");
            if git.is_dir() {
                return Some(dir.to_owned());
            }
            super::explore::linked_worktree_repo(&git).flatten()
        });
    let event = PathCleanup {
        path,
        removed_logical_bytes,
        volume_free_change_bytes,
        repository,
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    if let Ok(line) = serde_json::to_string(&event) {
        append_entry(&format!("path-cleanup {line}"));
    }
}

/// Volume paths are written inside a comma-separated list, so commas (and the
/// `]` that closes it) are percent-encoded. That encoding was introduced with
/// `volume_free_changes_v2`; older lines stored the path literally and are read
/// that way, so a `%2C` in them is part of the name, not an encoded comma.
fn escape_volume(raw: &str) -> String {
    raw.replace('%', "%25")
        .replace(',', "%2C")
        .replace(']', "%5D")
        .replace(':', "%3A")
}

fn unescape_volume(raw: &str) -> String {
    raw.replace("%3A", ":")
        .replace("%5D", "]")
        .replace("%2C", ",")
        .replace("%25", "%")
}

/// `Clean completed` line. Sizes are logical sizes of removed files; each
/// volume's measured free-space change is listed separately.
pub fn clean_completed_line(
    source: &str,
    targets: u64,
    removed_logical_bytes: u64,
    volumes: &[crate::domain::VolumeFreeChange],
    errors: u64,
) -> String {
    let changes: Vec<String> = volumes
        .iter()
        .map(|v| {
            let change = v
                .change_bytes
                .map_or_else(|| "unmeasured".to_owned(), |c| c.to_string());
            format!(
                "{}:{change}",
                escape_volume(&v.volume.display().to_string())
            )
        })
        .collect();
    let source = if source.is_empty() {
        String::new()
    } else {
        format!(" ({source})")
    };
    format!(
        "{} | Clean completed{source} | targets={targets} removed_logical_bytes={removed_logical_bytes} volume_free_changes_v2=[{}] errors={errors}",
        format_local_time(),
        changes.join(",")
    )
}

/// One history line, parsed. Every size is the logical size of removed
/// files; only `volume_free_change*` fields measure recovered space.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryEvent {
    /// A cleanup run (terminal, TUI, desktop, headless or MCP).
    CleanCompleted {
        /// Local time as written in the log.
        at: String,
        /// `mcp` for the MCP server; `None` for the other surfaces.
        source: Option<String>,
        targets: Option<u64>,
        /// `None` when the run could not measure it (`unmeasured`).
        removed_logical_bytes: Option<u64>,
        /// Per volume; empty for lines written before v1.0.2.
        volume_free_changes: Vec<VolumeChangeEntry>,
        errors: Option<u64>,
    },
    /// One removed folder (`path-cleanup` JSON, or the legacy MCP line).
    PathCleanup {
        /// Seconds since the Unix epoch.
        at: u64,
        path: PathBuf,
        removed_logical_bytes: u64,
        volume_free_change_bytes: Option<i128>,
        repository: Option<PathBuf>,
    },
    /// Any other line, kept verbatim.
    Other { line: String },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct VolumeChangeEntry {
    pub volume: PathBuf,
    pub change_bytes: Option<i128>,
}

/// Parse a `volume:change` list. `escaped` tells whether the volumes use the
/// percent encoding of `volume_free_changes_v2`.
fn parse_volume_changes(list: &str, escaped: bool) -> Vec<VolumeChangeEntry> {
    list.split(',')
        .filter(|item| !item.is_empty())
        .filter_map(|item| {
            let (volume, change) = item.rsplit_once(':')?;
            let volume = if escaped {
                unescape_volume(volume)
            } else {
                volume.to_owned()
            };
            Some(VolumeChangeEntry {
                volume: PathBuf::from(volume),
                change_bytes: change.parse().ok(),
            })
        })
        .collect()
}

/// Parse one history line; unknown formats become [`HistoryEvent::Other`].
pub fn parse_entry(line: &str) -> HistoryEvent {
    if let Some(json) = line.strip_prefix("path-cleanup ")
        && let Ok(e) = serde_json::from_str::<PathCleanup>(json)
    {
        return HistoryEvent::PathCleanup {
            at: e.at,
            path: e.path,
            removed_logical_bytes: e.removed_logical_bytes,
            volume_free_change_bytes: e.volume_free_change_bytes,
            repository: e.repository,
        };
    }
    let other = || HistoryEvent::Other {
        line: line.to_owned(),
    };
    let mut parts = line.splitn(3, " | ");
    let (Some(stamp), Some(kind), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return other();
    };
    if kind == "Build folder deleted (mcp)" {
        let Some((path, bytes)) = rest
            .strip_prefix("path=")
            .and_then(|r| r.rsplit_once(" reclaimed="))
        else {
            return other();
        };
        let (Ok(bytes), Ok(at)) = (
            bytes.parse::<u64>(),
            crate::infrastructure::timestamps::legacy_utc_seconds(stamp),
        ) else {
            return other();
        };
        return HistoryEvent::PathCleanup {
            at,
            path: PathBuf::from(path),
            removed_logical_bytes: bytes,
            volume_free_change_bytes: None,
            repository: None,
        };
    }
    let Some(source) = kind.strip_prefix("Clean completed") else {
        return other();
    };
    let source = source
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .map(str::to_owned);
    // New lines escape the volume paths; legacy lines are read literally so a
    // literal `%2C` in an old record is not silently decoded into a comma.
    let split_changes = |marker: &str, escaped: bool| -> Option<(String, Vec<VolumeChangeEntry>)> {
        let (head, tail) = rest.split_once(marker)?;
        let (list, after) = tail.rsplit_once(']')?;
        Some((
            format!("{head}{after}"),
            parse_volume_changes(list, escaped),
        ))
    };
    let (rest, volume_free_changes) = if rest.contains(" volume_free_changes_v2=[") {
        let Some((rest, changes)) = split_changes(" volume_free_changes_v2=[", true) else {
            return other();
        };
        (rest, changes)
    } else if rest.contains(" volume_free_changes=[") {
        let Some((rest, changes)) = split_changes(" volume_free_changes=[", false) else {
            return other();
        };
        (rest, changes)
    } else {
        (rest.to_owned(), Vec::new())
    };
    let field = |name: &str| {
        rest.split_whitespace()
            .find_map(|token| token.strip_prefix(name)?.strip_prefix('='))
    };
    HistoryEvent::CleanCompleted {
        at: stamp.to_owned(),
        source,
        targets: field("targets").and_then(|v| v.parse().ok()),
        removed_logical_bytes: field("removed_logical_bytes")
            .or_else(|| field("reclaimed"))
            .and_then(|v| v.parse().ok()),
        volume_free_changes,
        errors: field("errors").and_then(|v| v.parse().ok()),
    }
}

/// Read all history log entries (most recent last), or an empty vec if none.
pub fn read_entries() -> Vec<String> {
    read_entries_at(&history_path())
}

pub fn retained_entries() -> Vec<String> {
    let path = history_path();
    let mut entries = read_entries_at(&path.with_extension("log.old"));
    entries.extend(read_entries_at(&path));
    entries
}

fn read_entries_at(path: &std::path::Path) -> Vec<String> {
    match fs::read_to_string(path) {
        Ok(content) => content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Remove the history log entirely.
pub fn clear() -> std::io::Result<()> {
    let path = history_path();
    for file in [path.with_extension("log.old"), path] {
        if let Err(e) = fs::remove_file(file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

/// Path to the history log (exposed for tests and the `history` command).
pub fn log_path() -> PathBuf {
    history_path()
}

pub fn format_local_time() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::config::target_config::unix_secs_to_local(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_cleanup_reads_legacy_entries_and_writes_explicit_fields() {
        let legacy: PathCleanup =
            serde_json::from_str(r#"{"path":"/r/target","bytes":7,"at":1,"repository":null}"#)
                .unwrap();
        assert_eq!(legacy.removed_logical_bytes, 7);
        assert_eq!(legacy.volume_free_change_bytes, None);

        let line = serde_json::to_value(PathCleanup {
            volume_free_change_bytes: Some(-3),
            ..legacy
        })
        .unwrap();
        assert_eq!(line["removed_logical_bytes"], 7);
        assert_eq!(line["volume_free_change_bytes"], -3);
        assert!(line.get("bytes").is_none());
    }

    #[test]
    fn parses_every_history_format() {
        let legacy =
            parse_entry("2026-01-01 00:00:00 | Clean completed | targets=1 reclaimed=100 errors=0");
        assert_eq!(
            legacy,
            HistoryEvent::CleanCompleted {
                at: "2026-01-01 00:00:00".into(),
                source: None,
                targets: Some(1),
                removed_logical_bytes: Some(100),
                volume_free_changes: vec![],
                errors: Some(0),
            }
        );
        let current = parse_entry(
            "2026-12-03 10:00:00 | Clean completed (mcp) | targets=2 removed_logical_bytes=unmeasured volume_free_changes=[/home/me:-5,/tmp/a b:unmeasured] errors=1",
        );
        assert_eq!(
            current,
            HistoryEvent::CleanCompleted {
                at: "2026-12-03 10:00:00".into(),
                source: Some("mcp".into()),
                targets: Some(2),
                removed_logical_bytes: None,
                volume_free_changes: vec![
                    VolumeChangeEntry {
                        volume: "/home/me".into(),
                        change_bytes: Some(-5)
                    },
                    VolumeChangeEntry {
                        volume: "/tmp/a b".into(),
                        change_bytes: None
                    },
                ],
                errors: Some(1),
            }
        );
        let path = parse_entry(
            r#"path-cleanup {"path":"/r/target","removed_logical_bytes":9,"volume_free_change_bytes":4,"at":7,"repository":null}"#,
        );
        assert!(matches!(
            path,
            HistoryEvent::PathCleanup {
                removed_logical_bytes: 9,
                volume_free_change_bytes: Some(4),
                at: 7,
                ..
            }
        ));
        let old_mcp = parse_entry(
            "2026-11-01 08:00:00 | Build folder deleted (mcp) | path=/repo/target reclaimed=99",
        );
        assert!(matches!(
            old_mcp,
            HistoryEvent::PathCleanup {
                removed_logical_bytes: 99,
                volume_free_change_bytes: None,
                ..
            }
        ));
        assert_eq!(
            parse_entry("something else"),
            HistoryEvent::Other {
                line: "something else".into()
            }
        );
    }

    #[test]
    fn clean_completed_line_round_trips() {
        let line = clean_completed_line(
            "mcp",
            3,
            42,
            &[crate::domain::VolumeFreeChange {
                volume: "/home".into(),
                change_bytes: Some(10),
                settled: Some(true),
            }],
            0,
        );
        let HistoryEvent::CleanCompleted {
            source,
            removed_logical_bytes,
            volume_free_changes,
            ..
        } = parse_entry(&line)
        else {
            panic!("{line}");
        };
        assert_eq!(source.as_deref(), Some("mcp"));
        assert_eq!(removed_logical_bytes, Some(42));
        assert_eq!(volume_free_changes[0].change_bytes, Some(10));
    }

    #[test]
    fn a_volume_path_with_a_comma_round_trips() {
        let volume = std::path::PathBuf::from("/mnt/data,backup");
        let line = clean_completed_line(
            "",
            1,
            10,
            &[crate::domain::VolumeFreeChange {
                volume: volume.clone(),
                change_bytes: Some(-5),
                settled: None,
            }],
            0,
        );
        let HistoryEvent::CleanCompleted {
            volume_free_changes,
            ..
        } = parse_entry(&line)
        else {
            panic!("{line}");
        };
        assert_eq!(volume_free_changes.len(), 1, "{line}");
        assert_eq!(volume_free_changes[0].volume, volume);
        assert_eq!(volume_free_changes[0].change_bytes, Some(-5));
    }

    #[test]
    fn a_volume_path_with_percent_escapes_round_trips() {
        let volume = std::path::PathBuf::from("/mnt/100%,full]x");
        let line = clean_completed_line(
            "",
            1,
            10,
            &[crate::domain::VolumeFreeChange {
                volume: volume.clone(),
                change_bytes: Some(-5),
                settled: None,
            }],
            0,
        );
        assert!(line.contains("volume_free_changes_v2=["), "{line}");
        let HistoryEvent::CleanCompleted {
            volume_free_changes,
            ..
        } = parse_entry(&line)
        else {
            panic!("{line}");
        };
        assert_eq!(volume_free_changes[0].volume, volume);
    }

    #[test]
    fn legacy_volume_paths_are_read_literally() {
        // Before the versioned field, `%2C` was part of the path itself; a
        // parser that decodes it would silently show a different volume.
        let line = "2026-12-03 10:00:00 | Clean completed (mcp) | targets=1 removed_logical_bytes=10 volume_free_changes=[/mnt/data%2Cbackup:-5] errors=0";
        let HistoryEvent::CleanCompleted {
            volume_free_changes,
            ..
        } = parse_entry(line)
        else {
            panic!("{line}");
        };
        assert_eq!(
            volume_free_changes[0].volume,
            std::path::PathBuf::from("/mnt/data%2Cbackup")
        );
        assert_eq!(volume_free_changes[0].change_bytes, Some(-5));
    }

    #[test]
    fn history_path_ends_with_history_log() {
        let p = history_path();
        assert!(p.to_string_lossy().ends_with("history.log"));
    }
}
