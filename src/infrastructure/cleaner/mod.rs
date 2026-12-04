use std::sync::{Arc, atomic::AtomicBool};

use crate::application::cleaner::CleanMode;
use crate::domain::{CleanResult, CleanTarget};

mod commands;
mod failures;
mod preview;
mod removal;

#[cfg(test)]
mod tests;

use commands::{clean_command_target, clean_docker_builder_prune, is_builtin_docker_builder_prune};
use removal::clean_file_target;

pub use failures::FailureDetails;
pub use preview::removal_warnings;

pub fn clean_target(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
) -> CleanResult {
    clean_target_with_progress(
        target,
        estimated_bytes,
        estimated_entries,
        mode,
        &mut |_| {},
        &Arc::new(AtomicBool::new(false)),
    )
}

pub fn clean_target_with_progress(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> CleanResult {
    clean_target_detailed(
        target,
        estimated_bytes,
        estimated_entries,
        mode,
        progress,
        cancel,
        &mut FailureDetails::default(),
    )
}

pub fn clean_target_detailed(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    failures: &mut FailureDetails,
) -> CleanResult {
    if target.requires_sudo && mode == CleanMode::Execute {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some(format!("requires_admin: {}", target.command.join(" "))),
        };
    }
    if target.is_command() {
        if is_builtin_docker_builder_prune(target) {
            return clean_docker_builder_prune(
                target,
                estimated_bytes,
                estimated_entries,
                mode,
                progress,
                cancel,
                std::ffi::OsStr::new("docker"),
            );
        }
        return clean_command_target(
            target,
            estimated_bytes,
            estimated_entries,
            mode,
            progress,
            cancel,
        );
    }

    clean_file_target(
        target,
        estimated_bytes,
        estimated_entries,
        mode,
        progress,
        cancel,
        failures,
    )
}
