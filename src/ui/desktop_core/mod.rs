use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, atomic::AtomicBool};

use crate::application::cleaner;
use crate::config::target_config;
use crate::domain::{AppEvent, CleanTarget};
use crate::i18n::{self, Language};
use crate::infrastructure::disk_scan::{self, DiskNode, ScanProgress};

pub(in crate::ui) mod charts;
pub(in crate::ui) mod cleanup;
pub(in crate::ui) mod cleanup_screen;
pub(in crate::ui) mod disk;
mod projects;

#[cfg(test)]
mod tests;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum Page {
    #[default]
    Disk,
    Cleanup,
    Projects,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum ChartStyle {
    #[default]
    Treemap,
    Bars,
    Sunburst,
    List,
}

pub(in crate::ui) enum Message {
    Progress(ScanProgress),
    Finished(Result<DiskNode, String>),
}

pub(in crate::ui) struct DesktopCore {
    pub(in crate::ui) language: Language,
    pub(in crate::ui) config_path: PathBuf,
    pub(in crate::ui) project_config: target_config::TargetConfig,
    pub(in crate::ui) project_root_status: String,
    pub(in crate::ui) path: String,
    pub(in crate::ui) tree: Option<DiskNode>,
    current: Vec<usize>,
    pub(in crate::ui) selected: Option<PathBuf>,
    pub(in crate::ui) rx: Option<Receiver<Message>>,
    pub(in crate::ui) progress: ScanProgress,
    pub(in crate::ui) error: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    pub(in crate::ui) mounts: Vec<PathBuf>,
    pub(in crate::ui) page: Page,
    pub(in crate::ui) targets: Vec<(CleanTarget, u64, u64, bool)>,
    pub(in crate::ui) incomplete_scan_targets: HashSet<String>,
    pub(in crate::ui) target_scan_progress: HashMap<(String, String), (u64, u64)>,
    pub(in crate::ui) target_rx: Option<tokio::sync::mpsc::UnboundedReceiver<AppEvent>>,
    target_scan_cancel: Option<Arc<AtomicBool>>,
    pub(in crate::ui) clean_rx: Option<tokio::sync::mpsc::UnboundedReceiver<AppEvent>>,
    clean_cancel: Option<cleaner::CancellationToken>,
    pub(in crate::ui) target_scan_done: bool,
    pub(in crate::ui) target_scan_busy: bool,
    pub(in crate::ui) dry_run: bool,
    pub(in crate::ui) confirm_clean: bool,
    confirmation_snapshot: Option<(Vec<(CleanTarget, PathBuf)>, bool)>,
    pub(in crate::ui) cleanup_status: String,
    pub(in crate::ui) cleanup_errors: Vec<String>,
    pub(in crate::ui) search: String,
    pub(in crate::ui) sort_largest_first: bool,
    pub(in crate::ui) cleanup_search: String,
    pub(in crate::ui) cleanup_sort_by_size: bool,
    pub(in crate::ui) allocated_size: bool,
    pub(in crate::ui) chart_style: ChartStyle,
}

impl Default for DesktopCore {
    fn default() -> Self {
        let mut core = Self::new(
            target_config::load_config(),
            dirs::home_dir().unwrap_or_default().display().to_string(),
            disk_scan::mounted_roots(),
        );
        core.language = i18n::detect_language();
        core.config_path = target_config::config_path();
        core
    }
}

impl DesktopCore {
    pub(in crate::ui) fn new(
        project_config: target_config::TargetConfig,
        path: String,
        mounts: Vec<PathBuf>,
    ) -> Self {
        Self {
            language: Language::Portuguese,
            config_path: PathBuf::new(),
            project_config,
            project_root_status: String::new(),
            path,
            tree: None,
            current: Vec::new(),
            selected: None,
            rx: None,
            progress: ScanProgress {
                entries: 0,
                bytes: 0,
            },
            error: None,
            cancel: None,
            mounts,
            page: Page::Disk,
            targets: Vec::new(),
            incomplete_scan_targets: HashSet::new(),
            target_scan_progress: HashMap::new(),
            target_rx: None,
            target_scan_cancel: None,
            clean_rx: None,
            clean_cancel: None,
            target_scan_done: false,
            target_scan_busy: false,
            dry_run: false,
            confirm_clean: false,
            confirmation_snapshot: None,
            cleanup_status: String::new(),
            cleanup_errors: Vec::new(),
            search: String::new(),
            sort_largest_first: true,
            cleanup_search: String::new(),
            cleanup_sort_by_size: true,
            allocated_size: false,
            chart_style: ChartStyle::default(),
        }
    }

    pub(in crate::ui) fn text(&self, pt: &'static str, en: &'static str) -> &'static str {
        i18n::msg::s(pt, en, self.language)
    }

    pub(in crate::ui) fn poll(&mut self) {
        self.poll_scan();
        self.poll_target_events();
    }

    pub(in crate::ui) fn busy(&self) -> bool {
        self.scanning_disk() || self.target_scan_busy || self.cleaning()
    }

    pub(in crate::ui) fn scanning_disk(&self) -> bool {
        self.rx.is_some()
    }

    pub(in crate::ui) fn cleaning(&self) -> bool {
        self.clean_rx.is_some()
    }
    pub(in crate::ui) fn cancel_workers(&self) {
        use std::sync::atomic::Ordering;

        for cancel in [&self.cancel, &self.target_scan_cancel, &self.clean_cancel]
            .into_iter()
            .flatten()
        {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}
