use std::path::{Path, PathBuf};

use serde::ser::SerializeStruct;

use crate::domain::{CleanResult, CleanTarget};

pub(super) const FAILED_PATHS_LIMIT: usize = 20;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FailureDetails {
    failed_paths: Vec<PathBuf>,
    pub failed_bytes: u64,
    failed_count: u64,
}

impl FailureDetails {
    pub(super) fn record(&mut self, path: &Path, bytes: u64) {
        self.failed_count = self.failed_count.saturating_add(1);
        self.failed_bytes = self.failed_bytes.saturating_add(bytes);
        if self.failed_paths.len() < FAILED_PATHS_LIMIT {
            self.failed_paths.push(path.to_owned());
        }
    }

    pub fn failed_paths(&self) -> &[PathBuf] {
        &self.failed_paths
    }

    pub fn into_failed_paths(self) -> Vec<PathBuf> {
        self.failed_paths
    }

    pub fn failed_paths_total(&self) -> u64 {
        self.failed_count
    }

    pub fn failed_paths_truncated(&self) -> bool {
        self.failed_count > self.failed_paths.len() as u64
    }
}

impl serde::Serialize for FailureDetails {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut fields = serializer.serialize_struct("FailureDetails", 4)?;
        fields.serialize_field("failed_paths", &self.failed_paths)?;
        fields.serialize_field("failed_bytes", &self.failed_bytes)?;
        fields.serialize_field("failed_paths_total", &self.failed_paths_total())?;
        fields.serialize_field("failed_paths_truncated", &self.failed_paths_truncated())?;
        fields.end()
    }
}

pub(super) fn command_error(target: &CleanTarget, error_detail: String) -> CleanResult {
    CleanResult {
        target: target.clone(),
        reclaimed_bytes: 0,
        removed_entries: 0,
        errors: 1,
        error_detail: Some(error_detail),
    }
}
