use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, Paragraph, Wrap};

use crate::domain::{CleanTarget, format_bytes};
use crate::i18n::{Language, msg};
use crate::infrastructure::distro;
use crate::ui::resolve_scroll;

use super::{Phase, SortMode, TargetState};

pub(super) fn clean_target_status(state: &TargetState) -> String {
    if !state.cleaned {
        String::from("clean:--")
    } else if state.clean_errors > 0 {
        String::from("clean:err")
    } else if state.unmeasured {
        String::from("clean:n/a")
    } else {
        format!("clean:{}", format_bytes(state.reclaimed_bytes))
    }
}

pub(super) fn format_scanning_label(
    rows: &[(CleanTarget, TargetState)],
    finished_targets: u64,
    total_targets: u64,
    total_scanned_bytes: u64,
    lang: Language,
) -> String {
    let live: u64 = rows
        .iter()
        .filter(|(_, s)| !s.scan_done)
        .map(|(_, s)| s.bytes)
        .sum();
    format!(
        "{} | {}",
        msg::scanning_progress(lang)
            .replace("{n}", &finished_targets.to_string())
            .replace("{total}", &total_targets.to_string()),
        format_bytes(total_scanned_bytes.saturating_add(live))
    )
}

pub(super) fn visible_target_list<'a>(
    all_items: &'a [ListItem<'a>],
    selected: usize,
    scroll: usize,
    visible_rows: usize,
) -> (usize, Vec<ListItem<'a>>) {
    let new_scroll = resolve_scroll(selected, scroll, visible_rows);
    let start = new_scroll.min(all_items.len());
    let end = (start + visible_rows).min(all_items.len());
    (new_scroll, all_items[start..end].to_vec())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_ui(
    area: Rect,
    frame: &mut ratatui::Frame,
    rows: &[(CleanTarget, TargetState)],
    selected_idx: usize,
    finished_targets: u64,
    total_targets: u64,
    total_scanned_bytes: u64,
    phase: &Phase,
    status_line: &str,
    dry_run: bool,
    lang: Language,
    target_scroll: &mut usize,
    sort_mode: SortMode,
    search_filter: Option<&str>,
    error_popup: Option<&str>,
) {
    let danger = matches!(phase, Phase::ConfirmingDangerous(_));
    let title_style = if danger {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD)
    };

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(area);

    let dinfo = distro::detect();
    let title_text = format!("{} | {}", msg::tui_title(lang), dinfo.pretty_name);
    let title = Paragraph::new(title_text).style(title_style).block(
        Block::default()
            .borders(Borders::ALL)
            .title(msg::panel_status(lang)),
    );
    frame.render_widget(title, vertical[0]);

    let ratio = match phase {
        Phase::Cleaning {
            completed_targets,
            total_targets,
            ..
        } if *total_targets > 0 => *completed_targets as f64 / *total_targets as f64,
        Phase::Cleaning { .. } => 0.0,
        _ if total_targets > 0 => finished_targets as f64 / total_targets as f64,
        _ => 0.0,
    };

    let progress_label = match phase {
        Phase::Scanning => format_scanning_label(
            rows,
            finished_targets,
            total_targets,
            total_scanned_bytes,
            lang,
        ),
        Phase::ReadyToClean => {
            msg::scan_done_progress(lang).replace("{size}", &format_bytes(total_scanned_bytes))
        }
        Phase::Confirming(_) | Phase::ConfirmingDangerous(_) => {
            msg::scan_done_progress(lang).replace("{size}", &format_bytes(total_scanned_bytes))
        }
        Phase::Cleaning { .. } => status_line.to_string(),
        Phase::Finished => msg::cleaning_finished_progress(lang).to_string(),
    };

    let gauge_style = if danger {
        Style::default().fg(Color::Red).bg(Color::Black)
    } else {
        Style::default().fg(Color::Yellow).bg(Color::Black)
    };
    let progress = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(msg::panel_progress(lang)),
        )
        .gauge_style(gauge_style)
        .ratio(ratio)
        .label(progress_label);
    frame.render_widget(progress, vertical[1]);

    // Determine which rows are visible given the active search filter.
    let filtered_indices: Vec<usize> = match search_filter {
        Some(pat) if !pat.is_empty() => {
            let needle = pat.to_lowercase();
            rows.iter()
                .enumerate()
                .filter(|(_, (t, _))| t.name.to_lowercase().contains(&needle))
                .map(|(i, _)| i)
                .collect()
        }
        _ => (0..rows.len()).collect(),
    };
    let display_sel = filtered_indices
        .iter()
        .position(|&i| i == selected_idx)
        .unwrap_or(0);

    let all_items: Vec<ListItem> = filtered_indices
        .iter()
        .map(|&row_idx| {
            let (target, state) = &rows[row_idx];
            let cursor = if (*phase == Phase::ReadyToClean || *phase == Phase::Finished)
                && row_idx == selected_idx
            {
                ">"
            } else {
                " "
            };
            let sel = if state.selected { "[x]" } else { "[ ]" };
            let scan_mark = if state.scan_errors > 0 {
                "scan:partial"
            } else if state.scan_done {
                "scan:ok"
            } else {
                "scan:.."
            };
            let clean_mark = clean_target_status(state);

            let cmd_label = if target.is_command() { " [cmd]" } else { "" };
            let sudo_label = if target.requires_sudo {
                " [requires_admin]"
            } else {
                ""
            };
            let danger_label = if target.is_dangerous() {
                " [dangerous]"
            } else {
                ""
            };
            let size_label = if state.remainder {
                format!(
                    "{} ({})",
                    format_bytes(state.bytes),
                    msg::bytes_remainder(lang)
                )
            } else {
                format_bytes(state.bytes)
            };
            let text = format!(
                "{cursor} {sel}{}{}{}{} | {scan_mark} | {} | {} files | {clean_mark}",
                cmd_label, sudo_label, danger_label, target.name, size_label, state.files,
            );

            let style = if (*phase == Phase::ReadyToClean || *phase == Phase::Finished)
                && row_idx == selected_idx
            {
                Style::default().fg(Color::Black).bg(Color::Yellow)
            } else {
                Style::default()
            };

            ListItem::new(text).style(style)
        })
        .collect();

    let list_area = vertical[2];
    let visible_rows = (list_area.height.saturating_sub(2)).max(1) as usize;
    let (new_scroll, visible_items) =
        visible_target_list(&all_items, display_sel, *target_scroll, visible_rows);
    *target_scroll = new_scroll;

    let sort_label = match sort_mode {
        SortMode::BytesDesc => msg::sort_bytes_desc(lang),
        SortMode::BytesAsc => msg::sort_bytes_asc(lang),
        SortMode::NameAsc => msg::sort_name_asc(lang),
        SortMode::FilesDesc => msg::sort_files_desc(lang),
    };
    let panel_title = if *phase == Phase::ReadyToClean || *phase == Phase::Finished {
        format!("{} | {}", msg::panel_targets(lang), sort_label)
    } else {
        msg::panel_targets(lang).to_string()
    };
    let list =
        List::new(visible_items).block(Block::default().borders(Borders::ALL).title(panel_title));
    frame.render_widget(list, list_area);

    let mut footer_text = status_line.to_string();
    if *phase == Phase::Scanning {
        footer_text = format!("{} | {}", msg::tui_cancel_hint(lang), footer_text);
    } else if *phase == Phase::ReadyToClean || *phase == Phase::Finished {
        let mode = if dry_run {
            msg::mode_dry_run(lang)
        } else {
            msg::mode_execute(lang)
        };
        footer_text = format!(
            "[{}] {} | {}",
            mode,
            msg::tui_rescan_hint(lang),
            footer_text
        );
    }

    let footer_style = if danger {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Green)
    };
    let footer = Paragraph::new(footer_text)
        .wrap(Wrap { trim: true })
        .style(footer_style)
        .block(Block::default().borders(Borders::ALL).title(format!(
            "{} | {}",
            msg::panel_footer(lang),
            msg::project_configure_shortcut(lang)
        )));
    frame.render_widget(footer, vertical[3]);

    if let Some(detail) = error_popup {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Percentage(31),
                Constraint::Percentage(38),
                Constraint::Percentage(31),
            ])
            .split(area);
        let popup_area = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(14),
                Constraint::Percentage(72),
                Constraint::Percentage(14),
            ])
            .split(rows[1])[1];
        frame.render_widget(Clear, popup_area);
        let popup = Paragraph::new(detail)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(Color::White))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Red))
                    .title(msg::tui_error_title(lang))
                    .title_bottom(msg::tui_error_dismiss(lang)),
            );
        frame.render_widget(popup, popup_area);
    }
}
