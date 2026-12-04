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
            format!("{}:{change}", v.volume.display())
        })
        .collect();
    let source = if source.is_empty() {
        String::new()
    } else {
        format!(" ({source})")
    };
    format!(
        "{} | Clean completed{source} | targets={targets} removed_logical_bytes={removed_logical_bytes} volume_free_changes=[{}] errors={errors}",
        format_local_time(),
        changes.join(",")
    )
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
    fn history_path_ends_with_history_log() {
        let p = history_path();
        assert!(p.to_string_lossy().ends_with("history.log"));
    }
}
