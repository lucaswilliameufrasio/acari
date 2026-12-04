//! Linux FIEMAP: logical extent lengths, including shared and encoded ranges.
//! See https://docs.kernel.org/filesystems/fiemap.html.

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions, ReadDir};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const BATCH: usize = 128;
const LAST: u32 = 0x0001;
const UNKNOWN: u32 = 0x0002;
const DELALLOC: u32 = 0x0004;
const ENCODED: u32 = 0x0008;
const SHARED: u32 = 0x2000;
const MAX_ENTRIES: usize = 50_000;
const SCAN_BUDGET: Duration = Duration::from_secs(2);

#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped_extents: u32,
    extent_count: u32,
    reserved: u32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct Request {
    header: Fiemap,
    extents: [Extent; BATCH],
}

const FS_IOC_FIEMAP: libc::Ioctl = libc::_IOWR::<Fiemap>(b'f' as u32, 11);

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ExtentTotals {
    pub mapped_bytes: u64,
    pub shared_bytes: u64,
    pub encoded_bytes: u64,
}

fn measure_file(file: &File, totals: &mut ExtentTotals, stopped: &impl Fn() -> bool) -> Option<()> {
    let mut request = Request {
        header: Fiemap {
            start: 0,
            length: u64::MAX,
            // Do not force writeback in a preview.
            flags: 0,
            mapped_extents: 0,
            extent_count: BATCH as u32,
            reserved: 0,
        },
        extents: [Extent::default(); BATCH],
    };
    while !stopped() {
        request.header.mapped_extents = 0;
        // SAFETY: this buffer has the Linux UAPI header followed by space
        // for extent_count entries, and file owns a valid descriptor.
        if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut request) } != 0 {
            return None;
        }
        let extents = request
            .extents
            .get(..request.header.mapped_extents as usize)?;
        let Some(last) = extents.last() else {
            return Some(());
        };
        for extent in extents {
            if extent.flags & (UNKNOWN | DELALLOC) != 0 {
                return None;
            }
            totals.mapped_bytes = totals.mapped_bytes.checked_add(extent.length)?;
            if extent.flags & SHARED != 0 {
                totals.shared_bytes = totals.shared_bytes.checked_add(extent.length)?;
            }
            if extent.flags & ENCODED != 0 {
                totals.encoded_bytes = totals.encoded_bytes.checked_add(extent.length)?;
            }
        }
        if last.flags & LAST != 0 {
            return Some(());
        }
        let next = last.logical.checked_add(last.length)?;
        if next <= request.header.start {
            return None;
        }
        request.header.start = next;
        request.header.length = u64::MAX - next;
    }
    None
}

pub fn open_directory(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn open_child(dir: &File, entry: &fs::DirEntry) -> Option<File> {
    let name = CString::new(entry.file_name().as_bytes()).ok()?;
    // Open only a path reference so a racing replacement with a device or
    // FIFO is harmless. O_NOFOLLOW makes a symlink refer to itself.
    // SAFETY: dir owns the fd and name is a valid NUL-terminated pathname.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: openat returned a fresh owned descriptor.
    Some(unsafe { File::from_raw_fd(fd) })
}

/// Measure a directory without following child symlinks or crossing device
/// boundaries (including separately numbered Btrfs subvolumes). No partial
/// results: unsupported FIEMAP, unreadable entries, or exhaustion of the
/// two-second / 50,000-entry budget return None. The deadline and cancellation
/// are checked between syscalls; an in-flight filesystem operation may overrun.
pub fn measure_directory(root: File, cancel: &AtomicBool) -> Option<ExtentTotals> {
    let deadline = Instant::now() + SCAN_BUDGET;
    let stopped = || cancel.load(Ordering::Relaxed) || Instant::now() >= deadline;
    let root_meta = root.metadata().ok()?;
    let device = root_meta.dev();
    let mut seen = HashSet::from([root_meta.ino()]);
    let mut totals = ExtentTotals::default();
    let mut visited = 0;
    let mut stack: Vec<(ReadDir, File)> = vec![(fs::read_dir(fd_path(&root)).ok()?, root)];
    while let Some((entries, dir)) = stack.last_mut() {
        if stopped() {
            return None;
        }
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        visited += 1;
        if visited > MAX_ENTRIES {
            return None;
        }
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let child = open_child(dir, &entry)?;
        let meta = child.metadata().ok()?;
        if meta.dev() != device || (!meta.is_dir() && !meta.is_file()) || !seen.insert(meta.ino()) {
            continue;
        }
        if meta.is_dir() {
            stack.push((fs::read_dir(fd_path(&child)).ok()?, child));
        } else {
            let file = File::open(fd_path(&child)).ok()?;
            measure_file(&file, &mut totals, &stopped)?;
        }
    }
    Some(totals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    fn home_temp() -> tempfile::TempDir {
        dirs::home_dir()
            .and_then(|home| tempfile::tempdir_in(home).ok())
            .unwrap_or_else(|| tempfile::tempdir().unwrap())
    }

    fn write_file(path: &Path, bytes: usize) {
        let mut file = File::create(path).unwrap();
        file.write_all(&vec![b'x'; bytes]).unwrap();
        file.sync_all().unwrap();
    }

    fn measure(dir: &Path) -> Option<ExtentTotals> {
        measure_directory(open_directory(dir).unwrap(), &AtomicBool::default())
    }

    #[test]
    fn normal_sparse_hardlinked_and_fragmented_files() {
        let temp = home_temp();
        let dir = temp.path();
        let source = dir.join("original");
        let mut file = File::create(&source).unwrap();
        // One more extent than fits in the ioctl buffer, with holes between.
        for i in 0..=BATCH {
            file.seek(SeekFrom::Start(i as u64 * 128 * 1024)).unwrap();
            file.write_all(&[42; 4096]).unwrap();
        }
        file.sync_all().unwrap();
        let Some(original) = measure(dir) else {
            eprintln!("skipping: FIEMAP unavailable on the temporary filesystem");
            return;
        };
        assert_eq!(original.shared_bytes, 0);
        assert_eq!(original.mapped_bytes, (BATCH as u64 + 1) * 4096);
        fs::hard_link(&source, dir.join("hardlink")).unwrap();
        std::os::unix::fs::symlink(&source, dir.join("symlink")).unwrap();
        File::create(dir.join("sparse"))
            .unwrap()
            .set_len(1024 * 1024)
            .unwrap();
        assert_eq!(measure(dir), Some(original));
        assert!(measure_directory(open_directory(dir).unwrap(), &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn reflink_has_shared_extents() {
        let temp = home_temp();
        let dir = temp.path();
        let source = dir.join("original");
        let clone = dir.join("clone");
        write_file(&source, 1024 * 1024);
        let result = std::process::Command::new("cp")
            .arg("--reflink=always")
            .args([&source, &clone])
            .output();
        if !result.is_ok_and(|r| r.status.success()) {
            eprintln!("skipping: cp --reflink=always unavailable on the temporary filesystem");
            return;
        }
        let Some(totals) = measure(dir) else {
            eprintln!("skipping: FIEMAP unavailable on the reflink-capable filesystem");
            return;
        };
        eprintln!("reflink totals: {totals:?}");
        assert!(totals.shared_bytes > 0);
    }

    #[test]
    fn compressed_btrfs_has_encoded_extents() {
        let temp = home_temp();
        let dir = temp.path();
        if super::super::df::cow_filesystem(&open_directory(dir).unwrap()) != Some("btrfs") {
            eprintln!("skipping: temporary filesystem is not Btrfs");
            return;
        }
        write_file(&dir.join("compressible"), 4 * 1024 * 1024);
        let totals = measure(dir).expect("Btrfs FIEMAP for a synced file");
        if totals.encoded_bytes == 0 {
            let options = std::process::Command::new("findmnt")
                .args(["-n", "-o", "OPTIONS", "-T"])
                .arg(dir)
                .output()
                .ok()
                .filter(|o| o.status.success());
            assert!(
                !options.is_some_and(|o| String::from_utf8_lossy(&o.stdout)
                    .split(',')
                    .any(|option| option.starts_with("compress=")
                        || option.starts_with("compress-force="))),
                "expected FIEMAP to flag encoded data on a compressed Btrfs mount"
            );
            eprintln!("skipping: no compression detected on the Btrfs test mount");
            return;
        }
        eprintln!("compressed file totals: {totals:?}");
        assert_eq!(totals.encoded_bytes, totals.mapped_bytes);
        assert_eq!(totals.shared_bytes, 0);
    }
}
