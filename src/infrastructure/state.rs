//! Small JSON state files kept next to the history log (saved guide report,
//! free-space samples, notification bookkeeping).

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// `$ACARI_DATA_HOME`, or the platform data dir + `acari`.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ACARI_DATA_HOME") {
        return PathBuf::from(dir);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("acari")
}

pub fn path_of(name: &str) -> PathBuf {
    data_dir().join(name)
}

pub fn read_json<T: DeserializeOwned>(name: &str) -> Option<T> {
    read_json_at(&path_of(name))
}

pub fn write_json<T: Serialize>(name: &str, value: &T) -> std::io::Result<()> {
    write_json_at(&path_of(name), value)
}

pub fn read_json_at<T: DeserializeOwned>(path: &Path) -> Option<T> {
    try_read_json_at(path).ok().flatten()
}

pub fn try_read_json_at<T: DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "expected a regular state file",
        ));
    }
    let mut content = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut content)?;
    serde_json::from_slice(&content)
        .map(Some)
        .map_err(std::io::Error::other)
}

/// Serialize the full read/modify/write transaction across CLI and MCP processes.
pub fn with_file_lock<T>(
    path: &Path,
    operation: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    operation()
}

/// Write atomically (temp file + rename) so readers never see half a file.
pub fn write_json_at<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
    serde_json::to_writer(&mut tmp, value).map_err(std::io::Error::other)?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_transactions_preserve_both_updates() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("samples.json");
        std::thread::scope(|s| {
            for n in 0..8 {
                let path = &path;
                s.spawn(move || {
                    with_file_lock(path, || {
                        let mut entries = try_read_json_at::<Vec<u32>>(path)?.unwrap_or_default();
                        entries.push(n);
                        write_json_at(path, &entries)
                    })
                    .unwrap()
                });
            }
        });
        let mut values: Vec<u32> = read_json_at(&path).unwrap();
        values.sort_unstable();
        assert_eq!(values, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn distinguishes_bad_report_from_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        assert!(try_read_json_at::<u64>(&path).unwrap().is_none());
        std::fs::write(&path, "{").unwrap();
        assert!(try_read_json_at::<u64>(&path).is_err());
    }

    #[test]
    fn round_trips_json_in_given_dir() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("nested/x.json");
        write_json_at(&path, &vec![1, 2, 3]).unwrap();
        let back: Vec<i32> = read_json_at(&path).unwrap();
        assert_eq!(back, vec![1, 2, 3]);
        assert!(read_json_at::<Vec<i32>>(&temp.path().join("missing.json")).is_none());
    }
}
