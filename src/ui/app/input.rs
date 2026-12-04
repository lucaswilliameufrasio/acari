use std::collections::VecDeque;

use crossterm::event::KeyCode;

use crate::domain::{CleanTarget, format_bytes};
use crate::i18n::{Language, msg};

use super::{Phase, SortMode, TargetState, UiCommand};

pub(super) fn handle_error_popup_key(
    error_popups: &mut VecDeque<String>,
    key_code: KeyCode,
) -> KeyCode {
    if error_popups.is_empty() {
        key_code
    } else {
        if matches!(key_code, KeyCode::Enter | KeyCode::Esc) {
            error_popups.pop_front();
        }
        KeyCode::Null
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_key(
    rows: &mut [(CleanTarget, TargetState)],
    selected_idx: &mut usize,
    phase: &mut Phase,
    status_line: &mut String,
    key_code: KeyCode,
    lang: Language,
    has_active_scan: bool,
    sort_mode: &mut SortMode,
    search_filter: &mut Option<String>,
) -> UiCommand {
    // While editing a search filter, route printable/editing keys to the filter.
    if let Some(filter) = search_filter.as_mut() {
        match key_code {
            KeyCode::Char(c) => {
                filter.push(c);
                UiCommand::None
            }
            KeyCode::Backspace => {
                filter.pop();
                UiCommand::None
            }
            KeyCode::Esc | KeyCode::Enter => {
                *search_filter = None;
                *status_line = String::from(msg::tui_ready_status(lang));
                UiCommand::None
            }
            _ => UiCommand::None,
        }
    } else {
        match key_code {
            KeyCode::Char('p') if matches!(phase, Phase::ReadyToClean | Phase::Finished) => {
                UiCommand::ConfigureProjects
            }
            KeyCode::Char('/') if *phase == Phase::ReadyToClean => {
                *search_filter = Some(String::new());
                *status_line = String::from("Search: ");
                UiCommand::None
            }
            KeyCode::Char('n') | KeyCode::Esc
                if matches!(phase, Phase::Confirming(_))
                    || matches!(phase, Phase::ConfirmingDangerous(_)) =>
            {
                *phase = Phase::ReadyToClean;
                *status_line = String::from(msg::tui_ready_status(lang));
                UiCommand::None
            }
            KeyCode::Char('y')
                if matches!(phase, Phase::Confirming(_))
                    || matches!(phase, Phase::ConfirmingDangerous(_)) =>
            {
                let sel = match phase {
                    Phase::Confirming(selected) | Phase::ConfirmingDangerous(selected) => {
                        std::mem::take(selected)
                    }
                    _ => return UiCommand::None,
                };
                *phase = Phase::Cleaning {
                    completed_targets: 0,
                    total_targets: sel.len() as u64,
                    elapsed_seconds: 0,
                };
                *status_line = String::from(msg::tui_cleaning_status(lang));
                UiCommand::Clean(sel)
            }
            KeyCode::Char('q') => {
                if *phase == Phase::Scanning && has_active_scan {
                    UiCommand::CancelScan
                } else if matches!(phase, Phase::Cleaning { .. }) {
                    UiCommand::CancelCleaning
                } else {
                    UiCommand::Quit
                }
            }
            KeyCode::Esc if matches!(phase, Phase::Cleaning { .. }) => UiCommand::CancelCleaning,
            KeyCode::Esc => UiCommand::Quit,
            KeyCode::Char('d') if *phase == Phase::ReadyToClean => UiCommand::ToggleDryRun,
            KeyCode::Char('s') if *phase == Phase::ReadyToClean => {
                *sort_mode = sort_mode.next();
                *status_line = match sort_mode {
                    SortMode::BytesDesc => msg::sort_bytes_desc(lang).to_string(),
                    SortMode::BytesAsc => msg::sort_bytes_asc(lang).to_string(),
                    SortMode::NameAsc => msg::sort_name_asc(lang).to_string(),
                    SortMode::FilesDesc => msg::sort_files_desc(lang).to_string(),
                };
                UiCommand::SortBySize
            }
            KeyCode::Char('r')
                if *phase != Phase::Scanning && !matches!(phase, Phase::Cleaning { .. }) =>
            {
                UiCommand::Rescan
            }
            KeyCode::Up if *phase == Phase::ReadyToClean || *phase == Phase::Finished => {
                *selected_idx = selected_idx.saturating_sub(1);
                UiCommand::None
            }
            KeyCode::Down if *phase == Phase::ReadyToClean || *phase == Phase::Finished => {
                if *selected_idx + 1 < rows.len() {
                    *selected_idx += 1;
                }
                UiCommand::None
            }
            KeyCode::Char(' ') if *phase == Phase::ReadyToClean => {
                if let Some((_, state)) = rows.get_mut(*selected_idx) {
                    if state.scan_errors == 0 {
                        state.selected = !state.selected;
                    } else {
                        *status_line = msg::incomplete_scan(lang)
                            .replace("{errors}", &state.scan_errors.to_string());
                    }
                }
                UiCommand::None
            }
            KeyCode::Char('a') if *phase == Phase::ReadyToClean => {
                let should_select_all = rows
                    .iter()
                    .any(|(_, state)| state.scan_errors == 0 && !state.selected);
                for (_, state) in rows {
                    state.selected = should_select_all && state.scan_errors == 0;
                }
                UiCommand::None
            }
            KeyCode::Char('i') if *phase == Phase::ReadyToClean => {
                for (_, state) in rows {
                    if state.scan_errors == 0 {
                        state.selected = !state.selected;
                    }
                }
                UiCommand::None
            }
            KeyCode::Char('c') if *phase == Phase::ReadyToClean => {
                for (_, state) in rows {
                    state.selected = false;
                }
                UiCommand::None
            }
            KeyCode::Enter if *phase == Phase::ReadyToClean => {
                let selected: Vec<(CleanTarget, u64, u64)> = rows
                    .iter()
                    .filter(|(_, s)| s.selected && s.scan_errors == 0)
                    .map(|(target, s)| (target.clone(), s.bytes, s.files))
                    .collect();

                if selected.is_empty() {
                    *status_line = String::from(msg::tui_no_selection(lang));
                    UiCommand::None
                } else {
                    let has_dangerous = selected.iter().any(|(t, _, _)| t.is_dangerous());
                    if has_dangerous {
                        let total_bytes: u64 = selected.iter().map(|(_, b, _)| *b).sum();
                        *status_line = msg::confirm_dangerous(lang)
                            .replace("{n}", &selected.len().to_string())
                            .replace("{size}", &format_bytes(total_bytes));
                    } else {
                        *status_line = String::from(msg::confirm_prompt(lang));
                    }
                    UiCommand::Confirm(selected, has_dangerous)
                }
            }
            _ => UiCommand::None,
        }
    }
}

pub(super) fn block_incomplete_discovery(
    command: UiCommand,
    discovery_errors: u64,
    lang: Language,
    status_line: &mut String,
) -> UiCommand {
    if discovery_errors == 0 {
        return command;
    }
    match command {
        UiCommand::Confirm(_, _) | UiCommand::Clean(_) => {
            *status_line =
                msg::incomplete_scan(lang).replace("{errors}", &discovery_errors.to_string());
            UiCommand::None
        }
        other => other,
    }
}
