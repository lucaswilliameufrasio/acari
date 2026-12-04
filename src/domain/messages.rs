#[derive(Debug, Clone)]
pub enum AppEvent {
    Tick,
    ScanProgress {
        target_name: String,
        target_path: String,
        bytes_found: u64,
        files_scanned: u64,
    },
    TargetCompleted {
        target_name: String,
        target_path: String,
        total_bytes: u64,
        files_scanned: u64,
        scan_errors: u64,
    },
    ScanFinished,
    TargetCleaned {
        failed_paths: Vec<std::path::PathBuf>,
        failed_bytes: u64,
        failed_paths_total: u64,
        target_name: String,
        reclaimed_bytes: u64,
        removed_entries: u64,
        errors: u64,
        error_detail: Option<String>,
    },
    CleaningProgress {
        target_name: String,
        completed_targets: u64,
        total_targets: u64,
        elapsed_seconds: u64,
    },
    CleaningFinished {
        cleaned_targets: u64,
        /// Execution: logical size of the removed files. Dry run: the estimate.
        reclaimed_bytes: u64,
        errors: u64,
        cancelled: bool,
        /// Measured free-space change per touched volume (execution only).
        volume_free_changes: Vec<VolumeFreeChange>,
    },
}

/// Free-space change of one volume across a cleanup: net of concurrent
/// activity, `None` when either reading failed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct VolumeFreeChange {
    /// A path on the volume (the first cleaned location seen on it).
    pub volume: std::path::PathBuf,
    pub change_bytes: Option<i128>,
    /// Whether pending writes were committed before the second reading;
    /// `None` where that does not apply.
    pub settled: Option<bool>,
}
