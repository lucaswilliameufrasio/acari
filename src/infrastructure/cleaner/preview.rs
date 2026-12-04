use std::path::PathBuf;

use crate::domain::CleanTarget;

use super::FailureDetails;

/// Preview only: open Unix files may unlink successfully but retain blocks
/// until their last descriptor closes. Do not present them as a failure.
pub fn removal_warnings(target: &CleanTarget) -> FailureDetails {
    let mut details = FailureDetails::default();
    if target.is_command() {
        return details;
    }
    let path = target.resolved_path();
    #[cfg(unix)]
    let open_files: std::collections::HashSet<PathBuf> = {
        use std::os::unix::ffi::OsStrExt;
        let mut command = std::process::Command::new("lsof");
        command.args(["-nP", "-Fn0"]);
        if path.is_dir() {
            command.arg("+D");
        }
        command.arg(&path);
        command
            .output()
            .ok()
            .into_iter()
            .flat_map(|out| {
                out.stdout
                    .split(|b| *b == 0)
                    .filter_map(|field| {
                        let name = field.strip_prefix(b"n")?;
                        Some(PathBuf::from(std::ffi::OsStr::from_bytes(name)))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    #[cfg(not(unix))]
    let open_files = std::collections::HashSet::<PathBuf>::new();
    for entry in jwalk::WalkDir::new(&path)
        .skip_hidden(false)
        .follow_links(false)
        .parallelism(jwalk::Parallelism::Serial)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                if let Some(p) = e.path() {
                    details.record(p, 0);
                }
                continue;
            }
        };
        if entry
            .read_children
            .as_ref()
            .and_then(|c| c.error())
            .is_some()
        {
            details.record(&entry.path(), 0);
        } else if entry.file_type().is_file()
            && let Some(parent) = entry.path().parent()
            && (open_files.contains(&entry.path())
                || parent.metadata().is_ok_and(|m| m.permissions().readonly()))
        {
            details.record(&entry.path(), entry.metadata().map_or(0, |m| m.len()));
        }
    }
    details
}
