//! Read-only snapshot hints. Unavailable probes never imply absence.

use std::path::Path;

#[derive(Default)]
pub struct SnapshotStatus {
    pub snapshots_detected: Option<bool>,
    pub snapshots_hint: Option<&'static str>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl SnapshotStatus {
    fn from_probe(detected: Option<bool>) -> Self {
        let hint = match detected {
            Some(true) => Some(
                "Snapshots detected; deleted data shared with them stays allocated until they expire.",
            ),
            None => Some("Snapshot check incomplete; snapshots may still retain deleted data."),
            Some(false) => None,
        };
        Self {
            snapshots_detected: detected,
            snapshots_hint: hint,
        }
    }
}

pub fn status(path: &Path) -> SnapshotStatus {
    #[cfg(target_os = "linux")]
    {
        linux::detect(path).unwrap_or_default()
    }
    #[cfg(target_os = "macos")]
    {
        apfs_mount(path)
            .map(|mount| SnapshotStatus::from_probe(time_machine_count(&mount).map(|n| n > 0)))
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        SnapshotStatus::default()
    }
}

#[cfg(target_os = "macos")]
pub fn time_machine_count(mount: &str) -> Option<u64> {
    use super::exec;
    // disk_status serves the MCP reader; a hung tmutil must not freeze it.
    let output = exec::run_command_get_stdout_timeout(
        &["tmutil", "listlocalsnapshots", mount],
        std::time::Duration::from_secs(5),
    )
    .ok()?;
    exec::parse_tmutil_list_output_checked(&output)
}

#[cfg(target_os = "macos")]
fn apfs_mount(path: &Path) -> Option<String> {
    use std::ffi::{CStr, CString};
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: statfs writes the output for a valid NUL-terminated path.
    if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statfs succeeded; the type and mount point are C strings.
    let stat = unsafe { stat.assume_init() };
    if unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }.to_bytes() != b"apfs" {
        return None;
    }
    let mount = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) };
    Some(mount.to_str().ok()?.to_owned())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::{df, extents};
    use super::SnapshotStatus;
    use std::fs::{self, File};
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const MAX_CHILDREN: usize = 256;
    const SUBVOLUME_ROOT_INODE: u64 = 256;

    // Prefix of btrfs_ioctl_fs_info_args; the remaining fields are unused.
    #[repr(C)]
    struct BtrfsFsInfo {
        max_id: u64,
        num_devices: u64,
        fsid: [u8; 16],
        remaining: [u8; 992],
    }

    fn fsid(dir: &File) -> Option<[u8; 16]> {
        let mut info = BtrfsFsInfo {
            max_id: 0,
            num_devices: 0,
            fsid: [0; 16],
            remaining: [0; 992],
        };
        let request = libc::_IOR::<BtrfsFsInfo>(0x94, 31);
        // SAFETY: dir owns the fd and info is a writable 1024-byte UAPI buffer.
        if unsafe { libc::ioctl(dir.as_raw_fd(), request, &mut info) } != 0 {
            return None;
        }
        Some(info.fsid)
    }

    pub(super) fn detect(path: &Path) -> Option<SnapshotStatus> {
        let dir = extents::open_directory(path).ok()?;
        if df::cow_filesystem(&dir) != Some("btrfs") {
            return None;
        }
        Some(SnapshotStatus::from_probe(detect_btrfs(path, &dir)))
    }

    fn detect_btrfs(path: &Path, dir: &File) -> Option<bool> {
        // st_dev differs across Btrfs subvolumes. Compare filesystem UUIDs
        // so a snapshot on an unrelated Btrfs volume cannot trigger the hint.
        let volume = fsid(dir)?;
        let path = path.canonicalize().ok()?;
        detect_layouts(Path::new("/"), &path, |candidate| {
            let meta = match fs::symlink_metadata(candidate) {
                Ok(meta) => meta,
                Err(err) if err.kind() == ErrorKind::NotFound => return Some(false),
                Err(_) => return None,
            };
            if !meta.is_dir() || meta.ino() != SUBVOLUME_ROOT_INODE {
                return Some(false);
            }
            let snapshot = extents::open_directory(candidate).ok()?;
            if df::cow_filesystem(&snapshot) != Some("btrfs") {
                return Some(false);
            }
            Some(fsid(&snapshot)? == volume)
        })
    }

    // Only examine known layout levels and never enumerate the contents of a
    // snapshot. A denied or capped listing leaves the result unknown.
    fn any_directory(
        path: &Path,
        deadline: Instant,
        mut probe: impl FnMut(&Path) -> Option<bool>,
    ) -> Option<bool> {
        if Instant::now() >= deadline {
            return None;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Some(false),
            Err(_) => return None,
        };
        if !meta.is_dir() {
            return Some(false);
        }
        let mut result = Some(false);
        for (i, entry) in fs::read_dir(path).ok()?.enumerate() {
            if i == MAX_CHILDREN || Instant::now() >= deadline {
                return None;
            }
            let found = entry.ok().and_then(|entry| {
                if !entry.file_type().ok()?.is_dir() {
                    return Some(false);
                }
                probe(&entry.path())
            });
            if found == Some(true) {
                return found;
            }
            result = result.zip(found).map(|_| false);
        }
        result
    }

    fn timeshift(
        path: &Path,
        deadline: Instant,
        is_snapshot: &impl Fn(&Path) -> Option<bool>,
    ) -> Option<bool> {
        any_directory(&path.join("snapshots"), deadline, |dated| {
            any_directory(dated, deadline, is_snapshot)
        })
    }

    // `root` is injectable so tests never inspect system snapshot paths.
    fn detect_layouts(
        root: &Path,
        path: &Path,
        is_snapshot: impl Fn(&Path) -> Option<bool>,
    ) -> Option<bool> {
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut complete = true;
        let mut found = |result: Option<bool>| {
            complete &= result.is_some();
            result == Some(true)
        };
        for ancestor in path.ancestors().take_while(|p| p.starts_with(root)) {
            if found(any_directory(
                &ancestor.join(".snapshots"),
                deadline,
                |entry| {
                    if !entry
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.parse::<u64>().is_ok())
                    {
                        return Some(false);
                    }
                    is_snapshot(&entry.join("snapshot"))
                },
            )) {
                return Some(true);
            }
        }
        for name in ["timeshift", "timeshift-btrfs"] {
            if found(timeshift(&root.join(name), deadline, &is_snapshot)) {
                return Some(true);
            }
        }
        if found(any_directory(
            &root.join("run/timeshift"),
            deadline,
            |runtime| {
                timeshift(
                    &runtime.join("backup/timeshift-btrfs"),
                    deadline,
                    &is_snapshot,
                )
            },
        )) {
            return Some(true);
        }
        if Instant::now() >= deadline {
            return None;
        }
        // Config files alone don't prove any snapshot exists. Their presence
        // means a snapshot store may be outside the visible layout.
        match fs::read_dir(root.join("etc/snapper/configs")) {
            Ok(mut entries) => (complete && entries.next().is_none()).then_some(false),
            Err(err) if err.kind() == ErrorKind::NotFound => complete.then_some(false),
            Err(_) => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn snapper_layout_requires_visible_snapshot_or_reports_unknown() {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let home = root.join("home");
            fs::create_dir_all(home.join(".snapshots/12")).unwrap();
            let detect = || detect_layouts(root, &home, |path| Some(path.is_dir()));
            assert_eq!(detect(), Some(false));
            fs::create_dir_all(root.join("etc/snapper/configs")).unwrap();
            fs::write(root.join("etc/snapper/configs/home"), "").unwrap();
            assert_eq!(detect(), None);
            fs::create_dir(home.join(".snapshots/12/snapshot")).unwrap();
            assert_eq!(detect(), Some(true));
            assert_eq!(detect_layouts(root, &home, |_| Some(false)), None);
        }

        #[test]
        fn timeshift_runtime_layout_checks_candidate_volume() {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let snapshot =
                root.join("run/timeshift/42/backup/timeshift-btrfs/snapshots/2026-12-04/@home");
            fs::create_dir_all(&snapshot).unwrap();
            assert_eq!(detect_layouts(root, root, |_| Some(false)), Some(false));
            assert_eq!(detect_layouts(root, root, |_| None), None);
            assert_eq!(
                detect_layouts(root, root, |candidate| Some(candidate == snapshot)),
                Some(true)
            );
        }
    }
}
