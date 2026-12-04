use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crate::application::cleaner::CleanMode;
use crate::domain::{CleanResult, CleanTarget};
use crate::infrastructure::exec;

use super::failures::command_error;

const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const DOCKER_VOLUME_PRUNE_TARGET: &str = "Docker Volumes Prune";

fn command_timeout() -> Duration {
    std::env::var("ACARI_COMMAND_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_COMMAND_TIMEOUT)
}

pub(super) fn run_cancellable_command(
    mut command: std::process::Command,
    cancel: &Arc<AtomicBool>,
    progress: &mut dyn FnMut(u64),
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start command: {error}"))?;
    let stdout = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr = child.stderr.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let started = Instant::now();
    let status = loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("command was cancelled".into());
        }
        if started.elapsed() >= command_timeout() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("command timed out".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                progress(started.elapsed().as_secs());
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("error waiting for command: {error}"));
            }
        }
    };
    let stdout = stdout
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

pub(super) fn is_builtin_docker_builder_prune(target: &CleanTarget) -> bool {
    target.origin == crate::domain::TargetOrigin::Builtin
        && target.name == "Docker Builder Prune"
        && target.command
            == [
                "sh",
                "-c",
                "docker buildx ls --format '{{.Name}}' | while IFS= read -r builder; do [ -z \"$builder\" ] || [ \"$builder\" = default ] || docker buildx prune -a -f --builder \"$builder\" || exit; done",
            ]
}

pub(super) fn clean_docker_builder_prune(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
    docker_executable: &std::ffi::OsStr,
) -> CleanResult {
    if mode == CleanMode::DryRun {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: estimated_bytes,
            removed_entries: estimated_entries,
            errors: 0,
            error_detail: None,
        };
    }
    let started = Instant::now();
    let builders = match std::process::Command::new(docker_executable)
        .args(["buildx", "ls", "--format", "{{.Name}}"])
        .output()
    {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        Ok(output) => {
            return command_failure(target, "docker buildx ls", output.status, &output.stderr);
        }
        Err(error) => {
            return command_error(target, format!("failed to run docker buildx ls: {error}"));
        }
    };

    let mut reclaimed_bytes = 0_u64;
    let mut cleaned_builders = 0_u64;
    for builder in builders
        .lines()
        .map(str::trim)
        .filter(|builder| !builder.is_empty() && *builder != "default")
    {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes,
                removed_entries: cleaned_builders,
                errors: 1,
                error_detail: Some("Docker builder cleanup was cancelled".into()),
            };
        }
        let mut child = match std::process::Command::new(docker_executable)
            .args(["buildx", "prune", "-a", "-f", "--builder"])
            .arg(builder)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                return command_error_with_partial(
                    target,
                    format!("failed to run docker buildx prune: {error}"),
                    reclaimed_bytes,
                    cleaned_builders,
                );
            }
        };
        let stdout_reader = child.stdout.take().map(|mut stream| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut output = String::new();
                let _ = stream.read_to_string(&mut output);
                output
            })
        });
        let stderr_reader = child.stderr.take().map(|mut stream| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut output = String::new();
                let _ = stream.read_to_string(&mut output);
                output
            })
        });
        let status = loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes,
                    removed_entries: cleaned_builders,
                    errors: 1,
                    error_detail: Some("Docker builder cleanup was cancelled".into()),
                };
            }
            if started.elapsed() >= command_timeout() {
                let _ = child.kill();
                let _ = child.wait();
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes,
                    removed_entries: cleaned_builders,
                    errors: 1,
                    error_detail: Some("Docker builder cleanup timed out".into()),
                };
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    progress(started.elapsed().as_secs());
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return command_error_with_partial(
                        target,
                        format!("error waiting for docker buildx prune: {error}"),
                        reclaimed_bytes,
                        cleaned_builders,
                    );
                }
            }
        };
        if !status.success() {
            let stderr = stderr_reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default();
            return command_failure_with_partial(
                target,
                "docker buildx prune",
                status,
                stderr.as_bytes(),
                reclaimed_bytes,
                cleaned_builders,
            );
        }
        let stdout = stdout_reader
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let _ = stderr_reader.and_then(|reader| reader.join().ok());
        let Some(builder_reclaimed_bytes) = exec::parse_total_reclaimed_space(&stdout) else {
            return command_error_with_partial(
                target,
                "docker buildx prune completed for a builder, but its reclaimed-space summary could not be read".into(),
                reclaimed_bytes,
                cleaned_builders.saturating_add(1),
            );
        };
        reclaimed_bytes = reclaimed_bytes.saturating_add(builder_reclaimed_bytes);
        cleaned_builders = cleaned_builders.saturating_add(1);
    }

    CleanResult {
        target: target.clone(),
        reclaimed_bytes,
        removed_entries: cleaned_builders,
        errors: 0,
        error_detail: None,
    }
}

fn command_error_with_partial(
    target: &CleanTarget,
    error_detail: String,
    reclaimed_bytes: u64,
    removed_entries: u64,
) -> CleanResult {
    CleanResult {
        target: target.clone(),
        reclaimed_bytes,
        removed_entries,
        errors: 1,
        error_detail: Some(error_detail),
    }
}

fn command_failure(
    target: &CleanTarget,
    command: &str,
    status: std::process::ExitStatus,
    stderr: &[u8],
) -> CleanResult {
    let details = String::from_utf8_lossy(stderr).trim().to_string();
    command_error(
        target,
        if details.is_empty() {
            format!("{command} failed ({status})")
        } else {
            format!("{command} failed: {details}")
        },
    )
}

fn command_failure_with_partial(
    target: &CleanTarget,
    command: &str,
    status: std::process::ExitStatus,
    stderr: &[u8],
    reclaimed_bytes: u64,
    removed_entries: u64,
) -> CleanResult {
    let mut result = command_failure(target, command, status, stderr);
    result.reclaimed_bytes = reclaimed_bytes;
    result.removed_entries = removed_entries;
    result
}

pub(super) fn clean_command_target(
    target: &CleanTarget,
    estimated_bytes: u64,
    estimated_entries: u64,
    mode: CleanMode,
    progress: &mut dyn FnMut(u64),
    cancel: &Arc<AtomicBool>,
) -> CleanResult {
    if mode == CleanMode::DryRun {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: estimated_bytes,
            removed_entries: estimated_entries,
            errors: 0,
            error_detail: None,
        };
    }

    let cmd = target.command;
    if cmd.is_empty() {
        return CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some("command target has no command configured".into()),
        };
    }

    let captures_docker_volume_prune_output = target.name == DOCKER_VOLUME_PRUNE_TARGET;
    let mut child = match std::process::Command::new(cmd[0])
        .args(&cmd[1..])
        .stdin(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::null()
        })
        .stdout(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else if captures_docker_volume_prune_output {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stderr(if target.requires_sudo {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::piped()
        })
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some(format!("failed to run {}: {e}", cmd[0])),
            };
        }
    };
    let stdout = child.stdout.take().map(|stdout| {
        std::thread::spawn(move || {
            crate::infrastructure::exec::parse_docker_volume_prune_output(std::io::BufReader::new(
                stdout,
            ))
        })
    });
    let stderr = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut output = String::new();
            let _ = stderr.read_to_string(&mut output);
            output
        })
    });

    let started = Instant::now();
    let status = loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some("command was cancelled".into()),
            };
        }
        if started.elapsed() >= command_timeout() {
            let timeout_seconds = command_timeout().as_secs();
            let _ = child.kill();
            let _ = child.wait();
            return CleanResult {
                target: target.clone(),
                reclaimed_bytes: 0,
                removed_entries: 0,
                errors: 1,
                error_detail: Some(format!(
                    "command timed out after {timeout_seconds}s: {}",
                    cmd[0]
                )),
            };
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                progress(started.elapsed().as_secs());
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            Err(e) => {
                return CleanResult {
                    target: target.clone(),
                    reclaimed_bytes: 0,
                    removed_entries: 0,
                    errors: 1,
                    error_detail: Some(format!("error waiting for {}: {e}", cmd[0])),
                };
            }
        }
    };

    if status.success() {
        let docker_prune_result = captures_docker_volume_prune_output
            .then(|| stdout.and_then(|handle| handle.join().ok()).flatten());
        let (reclaimed_bytes, removed_entries, errors, error_detail) = match docker_prune_result {
            Some(Some((reclaimed_bytes, removed_entries))) => {
                (reclaimed_bytes, removed_entries, 0, None)
            }
            Some(None) => (
                0,
                0,
                1,
                Some(String::from(
                    "docker volume prune completed, but its reclaimed-space summary could not be read",
                )),
            ),
            None => (estimated_bytes, estimated_entries, 0, None),
        };
        CleanResult {
            target: target.clone(),
            reclaimed_bytes,
            removed_entries,
            errors,
            error_detail,
        }
    } else {
        let details = stderr
            .and_then(|handle| handle.join().ok())
            .map(|output| output.trim_end().to_string())
            .filter(|output| !output.trim().is_empty())
            .unwrap_or_default();
        let error_detail = if details.is_empty() {
            format!("command failed: {} ({status})", cmd[0])
        } else {
            format!("command failed: {details}")
        };
        CleanResult {
            target: target.clone(),
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some(error_detail),
        }
    }
}
