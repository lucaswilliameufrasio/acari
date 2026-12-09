/// Disk usage overview for the primary data volume.
///
/// - On macOS the writable user data lives under `/System/Volumes/Data`.
/// - On Linux the root filesystem is `/`.
pub struct DiskOverview {
    pub device: String,
    /// Whether the volume statistics could be read (false if unavailable).
    pub available: bool,
    pub total: u64,
    pub used: u64,
    pub free: u64,
    pub usage_percent: f64,
    pub purgeable: Option<u64>,
}

#[cfg(unix)]
use std::mem::MaybeUninit;

#[cfg(unix)]
fn statvfs(path: &str) -> Option<(u64, u64, u64)> {
    unsafe {
        let mut s: libc::statvfs = MaybeUninit::zeroed().assume_init();
        let cpath = std::ffi::CString::new(path).ok()?;
        if libc::statvfs(cpath.as_ptr(), &mut s) != 0 {
            return None;
        }
        let frsize = s.f_frsize as u128;
        let total = ((s.f_blocks as u128).saturating_mul(frsize)) as u64;
        let free = ((s.f_bavail as u128).saturating_mul(frsize)) as u64;
        let used = total.saturating_sub(((s.f_bfree as u128).saturating_mul(frsize)) as u64);
        Some((total, used, free))
    }
}

/// Windows equivalent of `statvfs`, via `GetDiskFreeSpaceExW`.
#[cfg(windows)]
fn disk_usage_windows() -> Option<(u64, u64, u64)> {
    disk_usage_windows_at(&std::env::current_dir().ok()?)
}

#[cfg(windows)]
fn disk_usage_windows_at(dir: &std::path::Path) -> Option<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }

    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();

    let mut free_available: u64 = 0;
    let mut total: u64 = 0;
    let mut free_total: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            &mut total,
            &mut free_total,
        )
    };
    if ok == 0 {
        return None;
    }
    let used = total.saturating_sub(free_total);
    Some((total, used, free_available))
}

/// `(total, used, free)` bytes of the filesystem holding `path`.
pub fn volume_usage(path: &std::path::Path) -> Option<(u64, u64, u64)> {
    #[cfg(unix)]
    {
        statvfs(path.to_str()?)
    }
    #[cfg(windows)]
    {
        disk_usage_windows_at(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

#[cfg(target_os = "linux")]
fn cow_filesystem_name(fs_type: u32) -> Option<&'static str> {
    match fs_type {
        0x9123_683E => Some("btrfs"),
        0x2FC1_2FC1 => Some("zfs"),
        0xCA45_1A4E => Some("bcachefs"),
        _ => None,
    }
}

/// CoW filesystems whose deleted space is released at transaction commit.
#[cfg(target_os = "linux")]
pub fn cow_filesystem(dir: &std::fs::File) -> Option<&'static str> {
    use std::os::fd::AsRawFd;
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes the output on success; dir owns a valid fd.
    if unsafe { libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // The magic is 32-bit even if f_type is a signed machine word.
    cow_filesystem_name(unsafe { stat.assume_init() }.f_type as u32)
}

/// Commit pending writes of the filesystem holding `path` (Linux `syncfs`)
/// so space released by a deletion is visible to the next free-space
/// reading. It only flushes data the kernel would write within seconds
/// anyway; it never discards anything. It runs only on filesystems that
/// release space at commit (Btrfs, ZFS, bcachefs): `syncfs` flushes every
/// pending write of the filesystem and can be slow on a busy disk.
/// Returns `Some(true)` when pending writes were committed, `Some(false)`
/// when the commit timed out or failed (the space reading can be
/// understated), and `None` where it does not apply (another platform or a
/// filesystem that frees space immediately).
pub fn settle_volume(path: &std::path::Path, timeout: std::time::Duration) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let dir = match std::fs::File::open(path) {
            Ok(dir) => dir,
            Err(_) => return Some(false),
        };
        cow_filesystem(&dir)?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: the descriptor stays open while `dir` lives in this thread.
            let ok = unsafe { libc::syncfs(dir.as_raw_fd()) } == 0;
            let _ = tx.send(ok);
        });
        match rx.recv_timeout(timeout) {
            Ok(true) => Some(true),
            Ok(false) | Err(_) => Some(false),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, timeout);
        None
    }
}

pub use crate::domain::VolumeFreeChange;

/// Longest wait for a volume to commit a deletion before measuring.
pub const SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Reads each touched volume's free space once before a cleanup and once
/// after it, so several targets on one volume are not measured against
/// each other's deletions.
pub struct VolumeTracker<F, S> {
    free: F,
    settle: S,
    volumes: Vec<(VolumeKey, std::path::PathBuf, Option<u64>)>,
}

type VolumeKey = std::path::PathBuf;

/// Identify the volume of `path` (its device on Unix, its root elsewhere),
/// using the nearest existing ancestor.
fn volume_key(path: &std::path::Path) -> Option<(VolumeKey, std::path::PathBuf)> {
    let existing = path.ancestors().find(|p| p.exists())?.to_path_buf();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::metadata(&existing).ok()?.dev();
        Some((std::path::PathBuf::from(dev.to_string()), existing))
    }
    #[cfg(not(unix))]
    {
        let root = existing.components().next()?.as_os_str().into();
        Some((root, existing))
    }
}

impl VolumeTracker<fn(&std::path::Path) -> Option<u64>, fn(&std::path::Path) -> Option<bool>> {
    pub fn system() -> Self {
        Self::new(
            |path| volume_usage(path).map(|(_, _, free)| free),
            |path| settle_volume(path, SETTLE_TIMEOUT),
        )
    }
}

/// Whether two paths live on the same filesystem (using the nearest existing
/// ancestor for a path that is gone).
pub fn same_volume(a: &std::path::Path, b: &std::path::Path) -> Option<bool> {
    Some(volume_key(a)?.0 == volume_key(b)?.0)
}

impl<F, S> VolumeTracker<F, S>
where
    F: FnMut(&std::path::Path) -> Option<u64>,
    S: FnMut(&std::path::Path) -> Option<bool>,
{
    pub fn new(free: F, settle: S) -> Self {
        Self {
            free,
            settle,
            volumes: Vec::new(),
        }
    }

    /// Record the volume holding `path` before anything on it is removed.
    pub fn track(&mut self, path: &std::path::Path) {
        let Some((key, probe)) = volume_key(path) else {
            return;
        };
        if self.volumes.iter().any(|(k, _, _)| *k == key) {
            return;
        }
        let before = (self.free)(&probe);
        self.volumes.push((key, probe, before));
    }

    /// Commit pending writes and read every tracked volume again.
    pub fn finish(mut self) -> Vec<VolumeFreeChange> {
        self.volumes
            .into_iter()
            .map(|(_, probe, before)| {
                // The probe may be gone (it was the parent of a removed
                // target): settle and read through its nearest ancestor.
                let existing = probe
                    .ancestors()
                    .find(|p| p.exists())
                    .unwrap_or(&probe)
                    .to_path_buf();
                let settled = (self.settle)(&existing);
                let after = (self.free)(&existing);
                VolumeFreeChange {
                    volume: probe,
                    change_bytes: before
                        .zip(after)
                        .map(|(before, after)| i128::from(after) - i128::from(before)),
                    settled,
                }
            })
            .collect()
    }
}

pub fn disk_overview() -> DiskOverview {
    #[cfg(target_os = "macos")]
    let path = "/System/Volumes/Data";
    #[cfg(target_os = "linux")]
    let path = "/";
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let path = "/";

    let device = path.to_string();

    #[cfg(unix)]
    let stats = statvfs(path);
    #[cfg(windows)]
    let stats = disk_usage_windows();
    #[cfg(not(any(unix, windows)))]
    let stats: Option<(u64, u64, u64)> = None;

    let (available, total, used, free) = match stats {
        Some((total, used, free)) => (true, total, used, free),
        None => (false, 0, 0, 0),
    };

    let usage_percent = if total > 0 {
        (used as f64 / total as f64) * 100.0
    } else {
        0.0
    };

    let purgeable = crate::infrastructure::exec::purgeable_bytes();

    DiskOverview {
        device,
        available,
        total,
        used,
        free,
        usage_percent,
        purgeable,
    }
}

#[cfg(test)]
mod tracker_tests {
    use super::*;

    #[test]
    fn one_reading_per_volume_before_and_after() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut readings = [100_u64, 160].into_iter();
        let mut calls = 0;
        let mut tracker = VolumeTracker::new(
            |_: &std::path::Path| {
                calls += 1;
                readings.next()
            },
            |_: &std::path::Path| Some(true),
        );
        tracker.track(&a);
        tracker.track(&b);
        std::fs::remove_dir(&a).unwrap();
        let changes = tracker.finish();
        assert_eq!(calls, 2, "same volume measured once before and once after");
        assert_eq!(
            changes,
            vec![VolumeFreeChange {
                volume: a,
                change_bytes: Some(60),
                settled: Some(true),
            }]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn same_volume_compares_the_filesystem_device() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(same_volume(temp.path(), temp.path()), Some(true));
        assert_eq!(
            same_volume(temp.path(), std::path::Path::new("/proc")),
            Some(false)
        );
    }

    #[test]
    fn failed_reading_is_unmeasured_not_zero() {
        let temp = tempfile::tempdir().unwrap();
        let mut readings = [Some(5_u64), None].into_iter();
        let mut tracker = VolumeTracker::new(
            |_: &std::path::Path| readings.next().flatten(),
            |_: &std::path::Path| None,
        );
        tracker.track(temp.path());
        assert_eq!(tracker.finish()[0].change_bytes, None);
    }
}

#[cfg(test)]
mod settle_tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn settle_volume_commits_only_copy_on_write_filesystems() {
        use std::os::fd::AsRawFd;
        assert_eq!(super::cow_filesystem_name(0x9123_683E), Some("btrfs"));
        assert_eq!(super::cow_filesystem_name(0x2FC1_2FC1), Some("zfs"));
        assert_eq!(super::cow_filesystem_name(0xCA45_1A4E), Some("bcachefs"));
        assert_eq!(super::cow_filesystem_name(0xEF53), None);
        assert_eq!(super::cow_filesystem_name(0x0102_1994), None);
        // Wherever the temp dir lives, the answer follows its filesystem.
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::open(dir.path()).unwrap();
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::fstatfs(file.as_raw_fd(), &mut stat) }, 0);
        let expected = super::cow_filesystem_name(stat.f_type as u32).map(|_| true);
        let result = super::settle_volume(dir.path(), std::time::Duration::from_secs(30));
        assert_eq!(result, expected);
        assert_eq!(
            super::settle_volume(
                &dir.path().join("missing"),
                std::time::Duration::from_secs(1)
            ),
            Some(false),
            "an unopenable path is a failed settle, not a non-applicable one"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_usage_reads_the_home_volume() {
        let home = dirs::home_dir().expect("home dir");
        let (total, used, free) = volume_usage(&home).expect("volume usage");
        assert!(total > 0);
        assert!(used <= total);
        assert!(free <= total);
    }

    #[test]
    fn overview_returns_zero_or_positive_on_any_platform() {
        let o = disk_overview();
        assert!(!o.device.is_empty());
        // Values may be 0 on unsupported platforms, but never inconsistent.
        assert!(o.total >= o.used);
    }
}
