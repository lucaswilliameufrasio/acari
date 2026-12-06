use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

use crate::infrastructure::disk_scan::{self, DiskNode};

use super::{DesktopCore, Message};

impl DesktopCore {
    pub(in crate::ui) fn start_scan(&mut self) {
        if self.scanning_disk() {
            return;
        }
        let root = PathBuf::from(self.path.trim());
        if root.as_os_str().is_empty() {
            self.error = Some(
                self.text("Informe o caminho da pasta.", "Enter a folder path.")
                    .into(),
            );
            return;
        }
        let io_priority = self.project_config.scan.io_priority;
        let (tx, rx) = mpsc::channel();
        let (progress_tx, progress_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let progress_events = tx.clone();
        let forward_progress = thread::spawn(move || {
            for progress in progress_rx {
                if progress_events.send(Message::Progress(progress)).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let result = disk_scan::scan_tree_cancellable_with_priority(
                &root,
                Some(progress_tx),
                Some(worker_cancel),
                io_priority,
            )
            .map_err(|e| e.to_string());
            // The scanner drops the progress sender on return. Deliver the final
            // counters before publishing completion, even for very short scans.
            let _ = forward_progress.join();
            let _ = tx.send(Message::Finished(result));
        });
        self.rx = Some(rx);
        self.cancel = Some(cancel);
        self.tree = None;
        self.current.clear();
        self.selected = None;
        self.progress.entries = 0;
        self.progress.bytes = 0;
        self.error = None;
    }

    pub(in crate::ui) fn current_node(&self) -> Option<&DiskNode> {
        let mut node = self.tree.as_ref()?;
        for &index in &self.current {
            node = node.children.get(index)?;
        }
        Some(node)
    }

    pub(in crate::ui) fn poll_scan(&mut self) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok(Message::Progress(progress)) => self.progress = progress,
                Ok(Message::Finished(Ok(tree))) => {
                    self.tree = Some(tree);
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
                Ok(Message::Finished(Err(error))) => {
                    self.error = Some(if error == "scan cancelled" {
                        self.text("Análise cancelada.", "Analysis cancelled.")
                            .into()
                    } else {
                        error
                    });
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.error = Some(
                        self.text(
                            "A análise foi interrompida antes de concluir.",
                            "Analysis was interrupted before completion.",
                        )
                        .into(),
                    );
                    self.rx = None;
                    self.cancel = None;
                    break;
                }
            }
        }
    }

    pub(in crate::ui) fn cancel_scan(&self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(in crate::ui) fn breadcrumbs(&self) -> Vec<&str> {
        let mut names = Vec::new();
        if let Some(mut node) = self.tree.as_ref() {
            for &index in &self.current {
                let Some(child) = node.children.get(index) else {
                    break;
                };
                names.push(child.name.as_str());
                node = child;
            }
        }
        names
    }

    pub(in crate::ui) fn navigate_to_depth(&mut self, depth: usize) {
        apply_breadcrumb_navigation(&mut self.current, depth);
        self.selected = None;
    }

    pub(in crate::ui) fn up(&mut self) {
        self.navigate_to_depth(self.current.len().saturating_sub(1));
    }

    pub(in crate::ui) fn select_node(&mut self, path: PathBuf) {
        if let Some(node) = self.tree.as_ref().and_then(|root| find_node(root, &path)) {
            if node.is_dir
                && let Some(indices) = self
                    .tree
                    .as_ref()
                    .and_then(|root| indices_for_path(root, &path))
            {
                self.current = indices;
            }
            self.selected = Some(path);
        }
    }
}

fn find_child_indices(node: &DiskNode, path: &std::path::Path, indices: &mut Vec<usize>) -> bool {
    if node.path == path {
        return true;
    }
    for (index, child) in node.children.iter().enumerate() {
        indices.push(index);
        if find_child_indices(child, path, indices) {
            return true;
        }
        indices.pop();
    }
    false
}

pub(in crate::ui) fn indices_for_path(
    root: &DiskNode,
    path: &std::path::Path,
) -> Option<Vec<usize>> {
    let mut indices = Vec::new();
    find_child_indices(root, path, &mut indices).then_some(indices)
}

pub(in crate::ui) fn apply_breadcrumb_navigation(current: &mut Vec<usize>, depth: usize) {
    current.truncate(depth);
}

pub(in crate::ui) fn find_node<'a>(
    node: &'a DiskNode,
    path: &std::path::Path,
) -> Option<&'a DiskNode> {
    if node.path == path {
        return Some(node);
    }
    node.children
        .iter()
        .find_map(|child| find_node(child, path))
}
