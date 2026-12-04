use std::collections::{HashMap, VecDeque};
use std::io::{self, Stdout};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::application::cleaner::{
    CancellationToken, CleanMode, new_cancellation_token, start_background_clean_with_cancel,
};
use crate::application::commands::start_scan;
use crate::config::target_config::IoPriority;
use crate::domain::{AppEvent, CleanTarget, format_bytes};
use crate::i18n::{Language, msg};

mod events;
mod input;
mod render;

#[cfg(test)]
mod project_shortcut_tests;
#[cfg(test)]
mod tests;

use events::handle_event;
use input::{block_incomplete_discovery, handle_error_popup_key, handle_key};
use render::draw_ui;

#[derive(Clone, Copy, Debug, Default)]
struct TargetState {
    bytes: u64,
    files: u64,
    scan_done: bool,
    scan_errors: u64,
    selected: bool,
    cleaned: bool,
    removed_entries: u64,
    clean_errors: u64,
    reclaimed_bytes: u64,
    unmeasured: bool,
    /// True when this target's displayed bytes are only the remainder not
    /// covered by nested targets (e.g. User Caches minus its children).
    remainder: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Phase {
    Scanning,
    ReadyToClean,
    Confirming(Vec<(CleanTarget, u64, u64)>),
    ConfirmingDangerous(Vec<(CleanTarget, u64, u64)>),
    Cleaning {
        completed_targets: u64,
        total_targets: u64,
        elapsed_seconds: u64,
    },
    Finished,
}

enum UiCommand {
    None,
    Quit,
    CancelScan,
    CancelCleaning,
    Rescan,
    ToggleDryRun,
    SortBySize,
    ConfigureProjects,
    Confirm(Vec<(CleanTarget, u64, u64)>, bool),
    Clean(Vec<(CleanTarget, u64, u64)>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SortMode {
    BytesDesc,
    BytesAsc,
    NameAsc,
    FilesDesc,
}

impl SortMode {
    fn next(self) -> Self {
        match self {
            SortMode::BytesDesc => SortMode::BytesAsc,
            SortMode::BytesAsc => SortMode::NameAsc,
            SortMode::NameAsc => SortMode::FilesDesc,
            SortMode::FilesDesc => SortMode::BytesDesc,
        }
    }
}

struct ScanResources {
    tx: UnboundedSender<AppEvent>,
    rx: UnboundedReceiver<AppEvent>,
    handle: tokio::task::JoinHandle<()>,
}

pub fn run_tui(
    targets: &[CleanTarget],
    excludes: Vec<String>,
    lang: Language,
    io_priority: IoPriority,
    allocated: bool,
    project_scan: bool,
    discovery_errors: u64,
) -> Result<()> {
    let mut terminal = setup_terminal()?;
    let result = run_loop(
        &mut terminal,
        targets,
        excludes,
        lang,
        io_priority,
        allocated,
        project_scan,
        discovery_errors,
    );
    restore_terminal(&mut terminal)?;
    result
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    targets: &[CleanTarget],
    excludes: Vec<String>,
    lang: Language,
    io_priority: IoPriority,
    allocated: bool,
    project_scan: bool,
    discovery_errors: u64,
) -> Result<()> {
    let targets_owned = targets.to_vec();
    let mut rows: Vec<(CleanTarget, TargetState)> = targets_owned
        .iter()
        .cloned()
        .map(|t| (t, TargetState::default()))
        .collect();

    let mut by_name: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(idx, (t, _))| (t.name.to_string(), idx))
        .collect();

    let total_targets = rows.len() as u64;
    let mut scan_res: Option<ScanResources> = Some(start_new_scan(
        &targets_owned,
        &excludes,
        io_priority,
        allocated,
    ));
    let mut finished_targets = 0_u64;
    let mut total_scanned_bytes = 0_u64;
    let mut phase = Phase::Scanning;
    let mut selected_idx = 0_usize;
    let mut status_line = String::from(msg::tui_scanning_status(lang));
    let mut dry_run = false;
    let mut target_scroll = 0_usize;
    let mut sort_mode = SortMode::BytesDesc;
    let mut search_filter: Option<String> = None;
    let mut clean_handle: Option<tokio::task::JoinHandle<()>> = None;
    let mut clean_cancel: Option<CancellationToken> = None;
    let mut error_popups = VecDeque::new();
    let mut roots_missing = !project_scan
        && crate::config::target_config::load_config()
            .project_scan
            .roots
            .is_empty();
    let mut project_roots_changed = false;

    let frame_time = Duration::from_millis(16);
    let mut last_tick = Instant::now();

    loop {
        if let Some(ref mut res) = scan_res {
            while let Ok(event) = res.rx.try_recv() {
                handle_event(
                    &mut rows,
                    &mut by_name,
                    &mut finished_targets,
                    &mut total_scanned_bytes,
                    &mut phase,
                    &mut status_line,
                    event,
                    dry_run,
                    lang,
                    &mut error_popups,
                );
            }
        }

        let mut visible_status = status_line.clone();
        if roots_missing {
            visible_status = format!("{} {}", msg::project_not_scanned(lang), visible_status);
        }
        if project_roots_changed {
            visible_status = format!("{} {}", msg::project_roots_changed(lang), visible_status);
        }
        if discovery_errors > 0 {
            visible_status = format!(
                "{} {}",
                msg::incomplete_scan(lang).replace("{errors}", &discovery_errors.to_string()),
                visible_status
            );
        }
        terminal.draw(|frame| {
            draw_ui(
                frame.area(),
                frame,
                &rows,
                selected_idx,
                finished_targets,
                total_targets,
                total_scanned_bytes,
                &phase,
                &visible_status,
                dry_run,
                lang,
                &mut target_scroll,
                sort_mode,
                search_filter.as_deref(),
                error_popups.front().map(String::as_str),
            )
        })?;

        if event::poll(Duration::from_millis(1))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            let key_code = handle_error_popup_key(&mut error_popups, key.code);
            let command = handle_key(
                &mut rows,
                &mut selected_idx,
                &mut phase,
                &mut status_line,
                key_code,
                lang,
                scan_res.is_some(),
                &mut sort_mode,
                &mut search_filter,
            );
            let command =
                block_incomplete_discovery(command, discovery_errors, lang, &mut status_line);
            match command {
                UiCommand::None => {}
                UiCommand::Quit => break,
                UiCommand::ConfigureProjects => {
                    restore_terminal(terminal)?;
                    let roots_before = crate::config::target_config::load_config()
                        .project_scan
                        .roots;
                    let result = crate::ui::project::run_project_tui(
                        &crate::config::target_config::load_config(),
                        lang,
                    );
                    *terminal = setup_terminal()?;
                    result?;
                    let roots_after = crate::config::target_config::load_config()
                        .project_scan
                        .roots;
                    project_roots_changed |= roots_before != roots_after;
                    roots_missing = !project_scan && roots_after.is_empty();
                }
                UiCommand::CancelScan => {
                    if let Some(res) = scan_res.as_mut() {
                        res.handle.abort();
                    }
                    phase = Phase::ReadyToClean;
                    status_line = String::from(msg::tui_cancelled_status(lang));
                }
                UiCommand::CancelCleaning => {
                    if let Some(cancel) = &clean_cancel {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        status_line = msg::cleaning_cancel_requested(lang).to_string();
                    }
                }
                UiCommand::Rescan => {
                    if let Some(ref res) = scan_res {
                        res.handle.abort();
                    }
                    if let Some(h) = clean_handle.take() {
                        h.abort();
                    }
                    clean_cancel = None;
                    scan_res = Some(start_new_scan(
                        &targets_owned,
                        &excludes,
                        io_priority,
                        allocated,
                    ));
                    for (_, state) in &mut rows {
                        *state = TargetState::default();
                    }
                    finished_targets = 0;
                    total_scanned_bytes = 0;
                    phase = Phase::Scanning;
                    target_scroll = 0;
                    status_line = String::from(msg::tui_scanning_status(lang));
                }
                UiCommand::ToggleDryRun => {
                    dry_run = !dry_run;
                    status_line = if dry_run {
                        msg::mode_dry_run(lang).to_string()
                    } else {
                        msg::mode_execute(lang).to_string()
                    };
                }
                UiCommand::SortBySize => {
                    match sort_mode {
                        SortMode::BytesDesc => {
                            rows.sort_by_key(|b| std::cmp::Reverse(b.1.bytes));
                        }
                        SortMode::BytesAsc => {
                            rows.sort_by_key(|b| b.1.bytes);
                        }
                        SortMode::NameAsc => {
                            rows.sort_by(|a, b| a.0.name.cmp(&b.0.name));
                        }
                        SortMode::FilesDesc => {
                            rows.sort_by_key(|b| std::cmp::Reverse(b.1.files));
                        }
                    }
                    for (i, (t, _)) in rows.iter().enumerate() {
                        by_name.insert(t.name.to_string(), i);
                    }
                    selected_idx = 0;
                }
                UiCommand::Confirm(selected, dangerous) => {
                    let total_bytes: u64 = selected.iter().map(|(_, b, _)| *b).sum();
                    let count = selected.len();
                    if dangerous {
                        status_line = msg::confirm_dangerous(lang)
                            .replace("{n}", &count.to_string())
                            .replace("{size}", &format_bytes(total_bytes));
                        phase = Phase::ConfirmingDangerous(selected);
                    } else {
                        status_line = msg::confirm_clean(lang)
                            .replace("{n}", &count.to_string())
                            .replace("{size}", &format_bytes(total_bytes));
                        phase = Phase::Confirming(selected);
                    }
                }
                UiCommand::Clean(selected) => {
                    if let Some(ref res) = scan_res {
                        let mode = if dry_run {
                            CleanMode::DryRun
                        } else {
                            CleanMode::Execute
                        };
                        let cancel = new_cancellation_token();
                        let h = start_background_clean_with_cancel(
                            res.tx.clone(),
                            selected.clone(),
                            mode,
                            cancel.clone(),
                        );
                        clean_handle = Some(h);
                        clean_cancel = Some(cancel);
                    }
                }
            }
        }

        let elapsed = last_tick.elapsed();
        if elapsed < frame_time {
            thread::sleep(frame_time - elapsed);
        }
        last_tick = Instant::now();
    }

    if let Some(res) = scan_res {
        res.handle.abort();
    }

    Ok(())
}

fn start_new_scan(
    targets: &[CleanTarget],
    excludes: &[String],
    io_priority: IoPriority,
    allocated: bool,
) -> ScanResources {
    let (tx, rx, handle) = start_scan(targets.to_vec(), excludes.to_vec(), io_priority, allocated);
    ScanResources { tx, rx, handle }
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}
