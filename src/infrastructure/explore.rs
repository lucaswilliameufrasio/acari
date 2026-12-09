//! One read-only pass over the scan roots that collects everything
//! `domain::insights` needs: recursive directory totals, big files, project
//! build outputs and linked git worktrees.
//!
//! Sizes are allocated bytes (what the disk actually spends), hard links are
//! counted once, and the walk never leaves the root's filesystem.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rayon::{ThreadPool, ThreadPoolBuilder};

use crate::config::target_config::IoPriority;
use crate::domain::insights::{BigFile, BuildDir, BuildKind, DirStat, ExploreData, Worktree};

#[derive(Debug, Clone, Copy)]
pub struct ExploreOptions {
    /// Files at least this large are reported individually.
    pub big_file_min: u64,
    /// Directories smaller than this are dropped after aggregation to keep
    /// memory bounded (they can never become findings).
    pub keep_dir_min: u64,
    pub io_priority: IoPriority,
}

impl Default for ExploreOptions {
    fn default() -> Self {
        Self {
            big_file_min: 1_000_000_000,
            keep_dir_min: 10_000_000,
            io_priority: IoPriority::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ExploreProgress {
    pub entries: u64,
    pub bytes: u64,
}

#[derive(Default, Clone, Copy)]
struct Own {
    bytes: u64,
    files: u64,
    newest: u64,
}

/// Walk every root and return the merged exploration data.
pub fn explore(
    roots: &[PathBuf],
    opts: ExploreOptions,
    progress: impl FnMut(ExploreProgress),
) -> ExploreData {
    explore_cancellable(roots, opts, Arc::default(), progress)
}

const MAX_ENTRIES: usize = 32_768;
const DIRECTORY_TIMEOUT: Duration = Duration::from_secs(2);
const POOL_THREADS: usize = 4;
/// Generations a pool may keep around while their abandoned syscalls still
/// run. Each holds `POOL_THREADS` workers, so this bounds the threads that a
/// stuck filesystem can cost to `POOL_THREADS * (MAX_RETIRED + 1)`.
const MAX_RETIRED: usize = 2;

const JOB_RUNNING: u8 = 0;
const JOB_FINISHED: u8 = 1;
const JOB_ABANDONED: u8 = 2;

/// One unit of blocking filesystem work. Its state tells the worker whether
/// the caller already gave up, so a slot that comes back late is returned to
/// the pool instead of being counted as lost forever.
struct JobTicket {
    state: std::sync::atomic::AtomicU8,
    generation: Arc<PoolGeneration>,
}

impl JobTicket {
    fn finish(&self) {
        self.generation.live.fetch_sub(1, Ordering::AcqRel);
        if self.state.swap(JOB_FINISHED, Ordering::AcqRel) == JOB_ABANDONED {
            self.generation.abandoned.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn abandon(&self) {
        // Count the abandonment *before* publishing the state: a `finish` that
        // observes `JOB_ABANDONED` decrements the same counter, so incrementing
        // afterwards would let both sides adjust it and drive the `usize` below
        // zero. If this caller did not own the transition it takes the
        // increment back, which stays balanced even against a concurrent
        // `finish`.
        self.generation.abandoned.fetch_add(1, Ordering::AcqRel);
        if self
            .state
            .compare_exchange(
                JOB_RUNNING,
                JOB_ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.generation.abandoned.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// A scheduled blocking call, plus the deadline the caller promised to wait
/// for it.
struct JobHandle {
    deadline: Instant,
    ticket: Arc<JobTicket>,
}

impl JobHandle {
    fn abandon(&self) {
        self.ticket.abandon();
    }
}

/// Result of reading one directory on the pool.
type DirectoryRead = std::io::Result<Vec<(PathBuf, Entry)>>;

/// The directory reads a walk is still waiting for.
///
/// Dropping the queue — a cancelled or failed walk — marks every read that has
/// not come back yet as abandoned, so a syscall that never returns cannot keep
/// its worker accounted as live work.
#[derive(Default)]
struct InFlight {
    queue:
        std::collections::VecDeque<(PathBuf, JobHandle, std::sync::mpsc::Receiver<DirectoryRead>)>,
}

impl InFlight {
    fn len(&self) -> usize {
        self.queue.len()
    }

    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    fn push(
        &mut self,
        dir: PathBuf,
        handle: JobHandle,
        recv: std::sync::mpsc::Receiver<DirectoryRead>,
    ) {
        self.queue.push_back((dir, handle, recv));
    }

    fn pop_front(
        &mut self,
    ) -> Option<(PathBuf, JobHandle, std::sync::mpsc::Receiver<DirectoryRead>)> {
        self.queue.pop_front()
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        for (_, handle, _) in &self.queue {
            handle.abandon();
        }
    }
}

/// One set of workers and the counters that describe it: `live` jobs still
/// owned by a thread and `abandoned` jobs whose caller stopped waiting.
struct PoolGeneration {
    pool: ThreadPool,
    live: AtomicUsize,
    abandoned: AtomicUsize,
}

impl PoolGeneration {
    fn new(threads: usize) -> Self {
        Self {
            pool: ThreadPoolBuilder::new()
                .num_threads(threads)
                .thread_name(|i| format!("acari-explore-{i}"))
                .build()
                .expect("explore I/O pool"),
            live: AtomicUsize::new(0),
            abandoned: AtomicUsize::new(0),
        }
    }
}

/// Process-wide pool for blocking path operations.
///
/// A request that gives up stops waiting after `DIRECTORY_TIMEOUT` instead of
/// pinning the scan (and the MCP worker). A syscall that never returns still
/// owns its worker, so once the abandoned ones would consume every slot the
/// pool hands new work to a fresh generation: the stuck workers stay behind in
/// a retired generation instead of starving unrelated operations. Drained
/// generations are dropped and their capacity reused, and when the budget is
/// genuinely spent the pool fails fast rather than queueing work behind a
/// syscall that can only time out.
struct ExplorePool {
    threads: usize,
    state: Mutex<PoolState>,
}

struct PoolState {
    current: Arc<PoolGeneration>,
    retired: Vec<Arc<PoolGeneration>>,
}

impl ExplorePool {
    fn new(threads: usize) -> Self {
        Self {
            threads,
            state: Mutex::new(PoolState {
                current: Arc::new(PoolGeneration::new(threads)),
                retired: Vec::new(),
            }),
        }
    }

    fn acquire(&self) -> Option<Arc<PoolGeneration>> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let lost = state.current.abandoned.load(Ordering::Acquire);
        if lost < self.threads.saturating_sub(1).max(1) {
            return Some(Arc::clone(&state.current));
        }
        // Only generations with nothing left to wait for can be joined and
        // dropped; the rest keep their worker until the blocking call returns.
        state.retired.retain(|generation| {
            generation.abandoned.load(Ordering::Acquire) > 0
                || generation.live.load(Ordering::Acquire) > 0
        });
        if state.retired.len() < MAX_RETIRED {
            let fresh = Arc::new(PoolGeneration::new(self.threads));
            let previous = std::mem::replace(&mut state.current, fresh);
            state.retired.push(previous);
            return Some(Arc::clone(&state.current));
        }
        if lost < self.threads {
            // One worker is still expected to come back, so the job waits in
            // its own generation rather than being refused outright.
            return Some(Arc::clone(&state.current));
        }
        None
    }

    fn schedule(
        &self,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
        job: impl FnOnce(Instant) + Send + 'static,
    ) -> Option<JobHandle> {
        let generation = self.acquire()?;
        let deadline = Instant::now() + timeout;
        let ticket = Arc::new(JobTicket {
            state: std::sync::atomic::AtomicU8::new(JOB_RUNNING),
            generation: Arc::clone(&generation),
        });
        generation.live.fetch_add(1, Ordering::AcqRel);
        let worker_ticket = Arc::clone(&ticket);
        let flag = Arc::clone(cancel);
        generation.pool.spawn(move || {
            // A job queued behind blocked work must not run once its caller
            // has already given up: skipping it here avoids feeding a channel
            // nobody reads and returns the slot as soon as it is granted.
            if !flag.load(Ordering::Relaxed) && Instant::now() < deadline {
                job(deadline);
            }
            worker_ticket.finish();
        });
        Some(JobHandle { deadline, ticket })
    }

    fn run<T: Send + 'static>(
        &self,
        timeout: Duration,
        cancel: &Arc<AtomicBool>,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let handle = self.schedule(timeout, cancel, move |_| {
            let _ = send.send(task());
        })?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                // The task may still be inside its blocking call: give the slot
                // back as abandoned so a cancelled request never keeps a worker
                // counted as live work that the pool cannot retire.
                handle.abandon();
                return None;
            }
            match recv.recv_timeout(Duration::from_millis(25)) {
                Ok(value) => return Some(value),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    if Instant::now() < handle.deadline => {}
                Err(_) => {
                    handle.abandon();
                    return None;
                }
            }
        }
    }
}

fn protected(path: &Path) -> bool {
    // Only macOS's provider mount point is protected: an ordinary project
    // folder that happens to be named CloudStorage must stay visible.
    path.ends_with("Library/CloudStorage")
        || path.ends_with("Library/Developer/CoreSimulator/Devices")
        || path.ends_with("Library/Application Support/FileProvider")
        || (path.ends_with("data")
            && path
                .parent()
                .and_then(Path::parent)
                .is_some_and(|p| p.ends_with("CoreSimulator/Devices")))
}

fn dataless(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // SF_DATALESS from Darwin's sys/stat.h: reading may hydrate it.
        meta.st_flags() & 0x4000_0000 != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = meta;
        false
    }
}

enum Entry {
    Directory(Option<BuildKind>),
    File(std::fs::Metadata, Option<Option<PathBuf>>),
    Skipped,
    Error(std::io::Error),
}

fn list_directory(
    dir: &Path,
    device: Option<u64>,
    deadline: Instant,
    cancel: &AtomicBool,
) -> std::io::Result<Vec<(PathBuf, Entry)>> {
    let mut result = Vec::new();
    for (index, child) in std::fs::read_dir(dir)?.enumerate() {
        if index >= MAX_ENTRIES || Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "directory budget exceeded",
            ));
        }
        let child = child?;
        let path = child.path();
        let entry = if protected(&path) {
            Entry::Skipped
        } else {
            match std::fs::symlink_metadata(&path) {
                Err(error) => Entry::Error(error),
                Ok(meta) if dataless(&meta) => Entry::Skipped,
                Ok(meta) if meta.is_dir() && metadata_device(&meta) == device => {
                    let name = child.file_name();
                    let mut kind =
                        BuildKind::detect(&name.to_string_lossy(), |m| dir.join(m).is_file());
                    if name == "DerivedData" && path.join("Build").is_dir() {
                        kind = Some(BuildKind::Swift);
                    }
                    Entry::Directory(kind)
                }
                Ok(meta) if meta.is_file() => {
                    let repo = if child.file_name() == ".git" && meta.len() <= 8192 {
                        linked_worktree_repo(&path)
                    } else {
                        None
                    };
                    Entry::File(meta, repo)
                }
                _ => continue,
            }
        };
        result.push((path, entry));
    }
    Ok(result)
}

pub fn explore_cancellable(
    roots: &[PathBuf],
    opts: ExploreOptions,
    cancel: Arc<AtomicBool>,
    progress: impl FnMut(ExploreProgress),
) -> ExploreData {
    // A blocked OS read cannot be interrupted portably. Keep a bounded process-wide
    // pool so abandoning a request never waits for that syscall, and let the pool
    // retire the workers a stuck syscall holds so they cannot starve the scan.
    static POOL: std::sync::OnceLock<ExplorePool> = std::sync::OnceLock::new();
    let pool = POOL.get_or_init(|| ExplorePool::new(POOL_THREADS));
    explore_with_pool(pool, roots, opts, cancel, progress)
}

fn explore_with_pool(
    pool: &ExplorePool,
    roots: &[PathBuf],
    opts: ExploreOptions,
    cancel: Arc<AtomicBool>,
    mut progress: impl FnMut(ExploreProgress),
) -> ExploreData {
    // Test-only: hold the walk until the caller cancels, so a cancellation
    // test does not race a scan that finishes first. acari never sets this.
    // The deadline keeps an accidental setting from hanging the process.
    if std::env::var_os("ACARI_TEST_PAUSE_SCAN").is_some() {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return ExploreData::default();
    }
    let mut data = ExploreData::default();
    let mut own: HashMap<PathBuf, Own> = HashMap::new();
    let mut seen_inodes = HashSet::new();
    let mut counter = ExploreProgress::default();
    // Canonicalise and sort shallowest first so a parent given after its
    // child still wins and the child is not walked twice.
    let mut canonical: Vec<PathBuf> = Vec::new();
    for root in roots {
        if cancel.load(Ordering::Relaxed) {
            return data;
        }
        if root.ancestors().any(protected) {
            data.unmeasured_paths.insert(root.clone());
            data.errors += 1;
            continue;
        }
        let Some(resolved) = pool.run(DIRECTORY_TIMEOUT, &cancel, {
            let root = root.clone();
            move || root.canonicalize()
        }) else {
            if cancel.load(Ordering::Relaxed) {
                return data;
            }
            data.unmeasured_paths.insert(root.clone());
            data.errors += 1;
            continue;
        };
        match resolved {
            Ok(root) => canonical.push(root),
            Err(err) => {
                data.errors += 1;
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    data.denied_paths.insert(root.clone());
                }
            }
        }
    }
    canonical.sort_by_key(|r| r.components().count());

    for root in canonical {
        let Some((dataless_on_path, is_dir, root_device)) = pool.run(DIRECTORY_TIMEOUT, &cancel, {
            let root = root.clone();
            move || {
                let dataless_on_path = root
                    .ancestors()
                    .any(|p| std::fs::symlink_metadata(p).is_ok_and(|m| dataless(&m)));
                let metadata = std::fs::symlink_metadata(&root).ok();
                (
                    dataless_on_path,
                    metadata.as_ref().is_some_and(std::fs::Metadata::is_dir),
                    metadata.as_ref().and_then(metadata_device),
                )
            }
        }) else {
            if cancel.load(Ordering::Relaxed) {
                return data;
            }
            data.unmeasured_paths.insert(root);
            data.errors += 1;
            continue;
        };
        if root.ancestors().any(protected) || dataless_on_path {
            data.unmeasured_paths.insert(root);
            data.errors += 1;
            continue;
        }
        if !is_dir
            || data
                .roots
                .iter()
                .any(|r| root.starts_with(r) && device_of(r) == root_device)
        {
            continue;
        }
        data.roots.push(root.clone());
        own.entry(root.clone()).or_default();
        let root_dev = root_device;
        // A scan root may itself be the build folder (e.g. `acari guide
        // project/target`); classify it like any child before walking.
        let root_name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut root_kind = BuildKind::detect(&root_name, |marker| {
            root.parent()
                .is_some_and(|parent| parent.join(marker).is_file())
        });
        if root_name == "DerivedData" && root.join("Build").is_dir() {
            root_kind = Some(BuildKind::Swift);
        }
        if let Some(kind) = root_kind {
            data.build_dirs.push(BuildDir {
                path: root.clone(),
                kind,
            });
        }

        let parallelism = match opts.io_priority {
            IoPriority::Low => 1,
            IoPriority::Normal => 2,
            IoPriority::High => 4,
        };
        let mut pending = vec![root.clone()];
        let mut in_flight = InFlight::default();
        while !pending.is_empty() || !in_flight.is_empty() {
            if cancel.load(Ordering::Relaxed) {
                return data;
            }
            while in_flight.len() < parallelism
                && let Some(dir) = pending.pop()
            {
                let (send, recv) = std::sync::mpsc::sync_channel(1);
                let path = dir.clone();
                let flag = cancel.clone();
                let Some(handle) = pool.schedule(DIRECTORY_TIMEOUT, &cancel, move |deadline| {
                    let _ = send.send(list_directory(&path, root_dev, deadline, &flag));
                }) else {
                    // The pool has no slot that could finish: report the
                    // directory instead of queueing forever.
                    data.unmeasured_paths.insert(dir);
                    data.errors += 1;
                    continue;
                };
                in_flight.push(dir, handle, recv);
            }
            // The fill loop only leaves the queue empty once every remaining
            // directory was reported, so a drained queue means the walk is done.
            let Some((dir, handle, recv)) = in_flight.pop_front() else {
                break;
            };
            let entries = loop {
                if cancel.load(Ordering::Relaxed) {
                    // Stop waiting and hand this read back as abandoned; the
                    // queue drop marks the rest the same way.
                    handle.abandon();
                    return data;
                }
                match recv.recv_timeout(Duration::from_millis(25)) {
                    Ok(Ok(entries)) => break entries,
                    Ok(Err(error)) => {
                        if error.kind() == std::io::ErrorKind::PermissionDenied {
                            data.denied_paths.insert(dir.clone());
                        }
                        data.unmeasured_paths.insert(dir.clone());
                        data.errors += 1;
                        break Vec::new();
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                        if Instant::now() < handle.deadline =>
                    {
                        continue;
                    }
                    Err(_) => {
                        // The blocking read is still inside the syscall; give
                        // its slot back so it cannot starve the next roots.
                        handle.abandon();
                        data.unmeasured_paths.insert(dir.clone());
                        data.errors += 1;
                        break Vec::new();
                    }
                }
            };
            for (path, entry) in entries {
                if cancel.load(Ordering::Relaxed) {
                    return data;
                }
                counter.entries += 1;
                let meta = match entry {
                    Entry::Skipped => {
                        data.unmeasured_paths.insert(path);
                        data.errors += 1;
                        continue;
                    }
                    Entry::Error(error) => {
                        if error.kind() == std::io::ErrorKind::PermissionDenied {
                            data.denied_paths.insert(path.clone());
                        }
                        data.unmeasured_paths.insert(path);
                        data.errors += 1;
                        continue;
                    }
                    Entry::Directory(kind) => {
                        if let Some(kind) = kind {
                            data.build_dirs.push(BuildDir {
                                path: path.clone(),
                                kind,
                            });
                        }
                        own.entry(path.clone()).or_default();
                        pending.push(path);
                        continue;
                    }
                    Entry::File(meta, repo) => {
                        if let Some(main_repo) = repo {
                            data.worktrees.push(Worktree {
                                path: dir.clone(),
                                main_repo,
                            });
                        }
                        meta
                    }
                };
                if let Some(key) = hard_link_key(&meta)
                    && !seen_inodes.insert(key)
                {
                    continue;
                }
                let bytes = allocated_size(&meta);
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                let slot = own.entry(dir.clone()).or_default();
                slot.bytes = slot.bytes.saturating_add(bytes);
                slot.files = slot.files.saturating_add(1);
                slot.newest = slot.newest.max(modified);
                if bytes >= opts.big_file_min {
                    data.big_files.push(BigFile {
                        path,
                        bytes,
                        modified,
                    });
                }
                counter.bytes = counter.bytes.saturating_add(bytes);
            }
            if counter.entries > 0 {
                progress(counter);
            }
        }
    }
    progress(counter);

    data.dirs = aggregate(own, opts.keep_dir_min, &data.roots);
    data.big_files.sort_by_key(|f| std::cmp::Reverse(f.bytes));
    data
}

/// Propagate own totals bottom-up so every directory holds its subtree.
fn aggregate(
    own: HashMap<PathBuf, Own>,
    keep_min: u64,
    roots: &[PathBuf],
) -> HashMap<PathBuf, DirStat> {
    let mut items: Vec<(PathBuf, Own)> = own.into_iter().collect();
    items.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    let index: HashMap<PathBuf, usize> = items
        .iter()
        .enumerate()
        .map(|(i, (path, _))| (path.clone(), i))
        .collect();
    for i in 0..items.len() {
        if roots.contains(&items[i].0) {
            continue;
        }
        let Some(parent) = items[i].0.parent() else {
            continue;
        };
        if let Some(&pi) = index.get(parent)
            && pi != i
        {
            let child = items[i].1;
            let slot = &mut items[pi].1;
            slot.bytes = slot.bytes.saturating_add(child.bytes);
            slot.files = slot.files.saturating_add(child.files);
            slot.newest = slot.newest.max(child.newest);
        }
    }
    items
        .into_iter()
        .filter(|(path, own)| own.bytes >= keep_min || roots.contains(path))
        .map(|(path, own)| {
            (
                path,
                DirStat {
                    bytes: own.bytes,
                    files: own.files,
                    newest: own.newest,
                },
            )
        })
        .collect()
}

/// A `.git` *file* whose `gitdir:` points into another repository's
/// `worktrees/` folder marks a linked worktree (submodules point into
/// `modules/` instead). Returns `Some(main_repo)` for worktrees, where the
/// inner option is the owning repository when it can be derived.
pub(crate) fn linked_worktree_repo(dot_git: &Path) -> Option<Option<PathBuf>> {
    let content = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = content
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))?
        .trim();
    let gitdir = Path::new(gitdir);
    let gitdir = if gitdir.is_relative() {
        dot_git.parent()?.join(gitdir)
    } else {
        gitdir.to_path_buf()
    };
    // <common-dir>/worktrees/<name>
    let worktrees = gitdir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees.parent();
    Some(common.map(|common| {
        if common.file_name().is_some_and(|n| n == ".git") {
            common.parent().unwrap_or(common).to_path_buf()
        } else {
            common.to_path_buf()
        }
    }))
}

fn allocated_size(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

fn hard_link_key(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.nlink() > 1).then(|| (meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn metadata_device(meta: &std::fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Filesystem device of a path (unix only).
pub fn device_of(path: &Path) -> Option<u64> {
    std::fs::symlink_metadata(path)
        .ok()
        .and_then(|meta| metadata_device(&meta))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write(path: &Path, size: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1u8; size]).unwrap();
    }

    fn opts() -> ExploreOptions {
        ExploreOptions {
            big_file_min: 300_000,
            keep_dir_min: 0,
            io_priority: IoPriority::Low,
        }
    }

    #[test]
    fn bounded_operation_gives_up_when_the_task_blocks() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let result = pool.run(Duration::from_millis(20), &cancel, || {
            std::thread::sleep(Duration::from_millis(200));
            7
        });
        assert!(result.is_none());
        assert!(started.elapsed() < Duration::from_millis(150));
    }

    #[test]
    fn expired_queued_operation_is_discarded_before_it_starts() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let occupied = pool.schedule(Duration::from_secs(5), &cancel, move |_| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        assert!(occupied.is_some());
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        let timed_out = pool.run(Duration::from_millis(30), &cancel, move || {
            flag.store(true, Ordering::Relaxed);
            7
        });
        assert_eq!(timed_out, None);

        // The queued job is picked up only after its deadline; it must be
        // dropped without touching the filesystem or the marker.
        release_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!ran.load(Ordering::Relaxed));

        // The abandoned slot was replaced, so a healthy operation completes
        // instead of queueing behind work that no longer matters.
        let healthy = pool.run(Duration::from_secs(1), &cancel, || 42);
        assert_eq!(healthy, Some(42));
    }

    #[test]
    fn abandoned_resolutions_never_take_every_slot() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut releases = Vec::new();
        // Every parked resolution is abandoned once; the pool must keep
        // handing work to a fresh worker instead of losing capacity.
        for round in 0..=MAX_RETIRED {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let scheduled = pool.schedule(Duration::from_secs(5), &cancel, move |_| {
                let _ = wait.recv();
            });
            assert!(
                scheduled.is_some(),
                "round {round} must still be accepted by a fresh worker"
            );
            assert!(
                pool.run(Duration::from_millis(20), &cancel, || 1u32)
                    .is_none(),
                "round {round} is queued behind the blocked worker"
            );
            releases.push(release);
        }
        assert!(
            pool.schedule(Duration::from_secs(5), &cancel, |_| {})
                .is_none(),
            "the parked-thread budget must stay bounded"
        );
        let started = Instant::now();
        assert_eq!(pool.run(Duration::from_secs(2), &cancel, || 9u32), None);
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "an exhausted pool fails fast instead of queueing behind a blocked syscall"
        );
        drop(releases);
        std::thread::sleep(Duration::from_millis(50));
    }

    fn current_generation(pool: &ExplorePool) -> Arc<PoolGeneration> {
        let state = pool.state.lock().unwrap_or_else(|error| error.into_inner());
        Arc::clone(&state.current)
    }

    fn wait_until_idle(generation: &PoolGeneration) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if generation.live.load(Ordering::Acquire) == 0
                && generation.abandoned.load(Ordering::Acquire) == 0
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "pool did not settle: live={}, abandoned={}",
            generation.live.load(Ordering::Acquire),
            generation.abandoned.load(Ordering::Acquire)
        );
    }

    #[test]
    fn cancelling_a_waiting_operation_hands_its_slot_back_as_abandoned() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = current_generation(&pool);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        // Occupy the only worker with a healthy job that is still running.
        let occupied = pool.schedule(Duration::from_secs(5), &cancel, move |_| {
            let _ = release_rx.recv();
        });
        assert!(occupied.is_some());

        // The caller gives up while its job still waits for the worker.
        let run_cancel = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let flag = Arc::clone(&run_cancel);
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                flag.store(true, Ordering::Relaxed);
            });
            assert_eq!(pool.run(Duration::from_secs(5), &run_cancel, || 7u32), None);
        });
        assert_eq!(
            generation.abandoned.load(Ordering::Acquire),
            1,
            "a cancelled wait must be accounted as abandoned, not left as live work"
        );

        drop(release_tx);
        wait_until_idle(&generation);
    }

    #[test]
    fn dropping_the_in_flight_queue_abandons_unreturned_reads() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = current_generation(&pool);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let handle = pool
            .schedule(Duration::from_secs(5), &cancel, move |_| {
                let _ = release_rx.recv();
                let read: DirectoryRead = Ok(Vec::new());
                let _ = send.send(read);
            })
            .expect("the empty pool accepts one read");
        {
            let mut in_flight = InFlight::default();
            in_flight.push(PathBuf::from("/cancelled"), handle, recv);
            assert_eq!(in_flight.len(), 1);
        }
        assert_eq!(
            generation.abandoned.load(Ordering::Acquire),
            1,
            "dropping the queue must hand every pending read back as abandoned"
        );

        drop(release_tx);
        wait_until_idle(&generation);
    }

    #[test]
    fn abandoning_a_ticket_twice_counts_one_abandonment() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = current_generation(&pool);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let handle = pool
            .schedule(Duration::from_secs(5), &cancel, move |_| {
                let _ = release_rx.recv();
            })
            .expect("the empty pool accepts one job");

        handle.abandon();
        handle.abandon();
        assert_eq!(
            generation.abandoned.load(Ordering::Acquire),
            1,
            "the state and the counter must move together"
        );

        drop(release_tx);
        wait_until_idle(&generation);
    }

    #[test]
    fn exhausted_pool_reports_roots_instead_of_panicking() {
        let pool = ExplorePool::new(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut releases = Vec::new();
        // Park every generation the pool may keep, so it refuses new work.
        for round in 0..=MAX_RETIRED {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            assert!(
                pool.schedule(Duration::from_secs(5), &cancel, move |_| {
                    let _ = wait.recv();
                })
                .is_some(),
                "round {round} must still be accepted by a fresh worker"
            );
            assert!(
                pool.run(Duration::from_millis(20), &cancel, || 1u32)
                    .is_none()
            );
            releases.push(release);
        }
        assert!(
            pool.schedule(Duration::from_secs(5), &cancel, |_| {})
                .is_none()
        );

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        write(&root.join("file.bin"), 400_000);
        let data = explore_with_pool(
            &pool,
            std::slice::from_ref(&root),
            opts(),
            Arc::clone(&cancel),
            |_| {},
        );

        assert_eq!(data.errors, 1);
        assert!(data.unmeasured_paths.contains(&root));
        assert!(data.big_files.is_empty());
        assert!(data.dirs.is_empty());

        drop(releases);
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn prunes_simulator_and_cloud_roots_before_descending() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let devices = root.join("Library/Developer/CoreSimulator/Devices");
        let data = devices.join("UDID/data");
        let cloud = root.join("Library/CloudStorage");
        let provider = root.join("Library/Application Support/FileProvider");
        for child in [&data.join("Library/CloudStorage/uuid"), &cloud, &provider] {
            write(&child.join("large"), 400_000);
        }
        write(&root.join("normal"), 400_000);
        let result = explore(std::slice::from_ref(&root), opts(), |_| {});
        assert_eq!(result.dirs[&root].files, 1);
        assert_eq!(result.big_files[0].path, root.join("normal"));
        assert_eq!(result.unmeasured_paths, [devices, cloud, provider].into());
        assert!(!result.dirs.contains_key(&data));
        let direct = explore(std::slice::from_ref(&data), opts(), |_| {});
        assert!(direct.unmeasured_paths.contains(&data));
        assert!(direct.big_files.is_empty());
    }

    #[test]
    fn a_project_folder_named_cloud_storage_is_not_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("project/CloudStorage");
        write(&folder.join("large"), 400_000);
        let result = explore(std::slice::from_ref(&root), opts(), |_| {});
        assert_eq!(result.dirs[&root].files, 1);
        assert_eq!(result.big_files[0].path, folder.join("large"));
        assert!(result.unmeasured_paths.is_empty());
    }

    #[test]
    fn cancelling_an_active_walk_skips_remaining_directories() {
        let temp = tempfile::tempdir().unwrap();
        for i in 0..32 {
            write(&temp.path().join(format!("{i}/large")), 400_000);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = explore_cancellable(&[temp.path().into()], opts(), cancelled.clone(), |p| {
            if p.bytes > 0 {
                cancelled.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result.big_files.len(), 1);
    }

    #[test]
    fn a_build_directory_used_as_a_root_is_still_classified() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("proj");
        write(&project.join("Cargo.toml"), 10);
        write(&project.join("target/debug/big.rlib"), 400_000);
        let target = project.join("target");
        let data = explore(std::slice::from_ref(&target), opts(), |_| {});
        assert_eq!(data.build_dirs.len(), 1);
        assert_eq!(data.build_dirs[0].path, target);
    }

    #[test]
    fn aggregates_hidden_dirs_and_finds_builds_files_and_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        write(&root.join(".local/share/app/data.bin"), 200_000);
        write(&root.join("proj/Cargo.toml"), 10);
        write(&root.join("proj/target/debug/big.rlib"), 400_000);
        write(&root.join("notproj/target/x"), 10);
        write(&root.join("wt/.git"), 0);
        let gitdir = root.join("repo/.git/worktrees/wt");
        fs::write(
            root.join("wt/.git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        write(&root.join("sub/.git"), 0);
        fs::write(root.join("sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();

        let data = explore(std::slice::from_ref(&root), opts(), |_| {});

        let local = data.dirs.get(&root.join(".local")).expect(".local counted");
        assert!(local.bytes >= 200_000);
        let root_stat = data.dirs[&root];
        assert!(root_stat.bytes >= 600_000);
        assert!(root_stat.newest > 0);

        assert_eq!(data.build_dirs.len(), 1);
        assert_eq!(data.build_dirs[0].path, root.join("proj/target"));
        assert_eq!(data.big_files.len(), 1);
        assert!(data.big_files[0].path.ends_with("big.rlib"));
        assert_eq!(
            data.worktrees,
            vec![Worktree {
                path: root.join("wt"),
                main_repo: Some(root.join("repo")),
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn counts_hard_links_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        write(&root.join("a/file.bin"), 500_000);
        fs::create_dir_all(root.join("b")).unwrap();
        fs::hard_link(root.join("a/file.bin"), root.join("b/file.bin")).unwrap();

        let data = explore(std::slice::from_ref(&root), opts(), |_| {});
        let total = data.dirs[&root].bytes;
        assert!(total < 1_000_000, "hard link counted twice: {total}");
    }

    #[test]
    fn nested_roots_are_walked_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        write(&root.join("inner/f.bin"), 1000);
        let data = explore(&[root.clone(), root.join("inner")], opts(), |_| {});
        assert_eq!(data.roots, vec![root.clone()]);
        let data = explore(&[root.join("inner"), root.clone()], opts(), |_| {});
        assert_eq!(data.roots, vec![root]);
    }
}
