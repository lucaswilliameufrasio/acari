use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};

use crossterm::event::KeyCode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::domain::{AppEvent, CleanTarget, TargetOrigin};
use crate::i18n::Language;

use ratatui::widgets::ListItem;

use super::events::handle_event;
use super::input::{block_incomplete_discovery, handle_error_popup_key, handle_key};
use super::render::{clean_target_status, draw_ui, format_scanning_label, visible_target_list};
use super::{Phase, SortMode, TargetState, UiCommand};
use crate::ui::resolve_scroll;

fn build_rows() -> Vec<(CleanTarget, TargetState)> {
    vec![
        (
            CleanTarget {
                name: Cow::Borrowed("A"),
                path: Cow::Borrowed("/tmp/a"),
                description: Cow::Borrowed("a"),
                command: &[],
                requires_sudo: false,
                dangerous: false,
                delete_entire: false,
                origin: TargetOrigin::Builtin,
            },
            TargetState::default(),
        ),
        (
            CleanTarget {
                name: Cow::Borrowed("B"),
                path: Cow::Borrowed("/tmp/b"),
                description: Cow::Borrowed("b"),
                command: &[],
                requires_sudo: false,
                dangerous: false,
                delete_entire: false,
                origin: TargetOrigin::Builtin,
            },
            TargetState::default(),
        ),
    ]
}

#[test]
fn scan_finished_moves_to_ready_phase() {
    let mut rows = build_rows();
    let mut by_name = HashMap::from([(String::from("A"), 0_usize), (String::from("B"), 1_usize)]);
    let mut finished_targets = 0_u64;
    let mut total_bytes = 0_u64;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::ScanFinished,
        false,
        Language::English,
        &mut VecDeque::new(),
    );

    assert_eq!(phase, Phase::ReadyToClean);
    assert!(status.contains("arrows") || status.contains("↑/↓"));
}

#[test]
fn target_clean_error_is_queued_for_modal_display() {
    let mut rows = build_rows();
    let mut by_name = HashMap::from([(String::from("A"), 0_usize)]);
    let mut finished_targets = 0_u64;
    let mut total_bytes = 0_u64;
    let mut phase = Phase::Cleaning {
        completed_targets: 0,
        total_targets: 1,
        elapsed_seconds: 0,
    };
    let mut status = String::new();
    let mut popups = VecDeque::new();

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::TargetCleaned {
            target_name: String::from("A"),
            failed_paths: vec![],
            failed_bytes: 0,
            failed_paths_total: 0,
            reclaimed_bytes: 0,
            removed_entries: 0,
            errors: 1,
            error_detail: Some(String::from("permission denied")),
        },
        false,
        Language::English,
        &mut popups,
    );

    assert_eq!(
        popups.front().map(String::as_str),
        Some("permission denied")
    );
    assert_eq!(rows[0].1.clean_errors, 1);

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::TargetCleaned {
            target_name: String::from("A"),
            failed_paths: vec![],
            failed_bytes: 0,
            failed_paths_total: 0,
            reclaimed_bytes: 10,
            removed_entries: 1,
            errors: 0,
            error_detail: None,
        },
        false,
        Language::English,
        &mut popups,
    );
    assert_eq!(popups.len(), 1);
}

#[test]
fn a_dry_run_finish_reports_an_estimate_not_a_removal() {
    let mut rows: Vec<(CleanTarget, TargetState)> = Vec::new();
    let mut by_name = HashMap::new();
    let mut finished = 0;
    let mut total = 0;
    let mut phase = Phase::Cleaning {
        completed_targets: 0,
        total_targets: 1,
        elapsed_seconds: 0,
    };
    let mut status = String::new();
    let mut popups = VecDeque::new();
    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished,
        &mut total,
        &mut phase,
        &mut status,
        AppEvent::CleaningFinished {
            cleaned_targets: 1,
            reclaimed_bytes: 12_500_000_000,
            errors: 0,
            cancelled: false,
            volume_free_changes: Vec::new(),
        },
        true,
        Language::English,
        &mut popups,
    );
    assert!(status.starts_with("Dry run finished:"), "{status}");
    assert!(status.contains("estimated"), "{status}");
    assert!(!status.contains("removed"), "{status}");
}

#[test]
fn error_popup_is_dismissed_only_by_enter_or_escape() {
    let mut popups = VecDeque::from([String::from("failure")]);

    assert_eq!(
        handle_error_popup_key(&mut popups, KeyCode::Char('x')),
        KeyCode::Null
    );
    assert_eq!(popups.len(), 1);
    assert_eq!(
        handle_error_popup_key(&mut popups, KeyCode::Enter),
        KeyCode::Null
    );
    assert!(popups.is_empty());
    assert_eq!(
        handle_error_popup_key(&mut popups, KeyCode::Esc),
        KeyCode::Esc
    );
}

#[test]
fn clean_status_distinguishes_noop_from_reclaimed_space() {
    assert_eq!(clean_target_status(&TargetState::default()), "clean:--");
    assert_eq!(
        clean_target_status(&TargetState {
            cleaned: true,
            ..TargetState::default()
        }),
        "clean:0 B"
    );
    assert_eq!(
        clean_target_status(&TargetState {
            cleaned: true,
            reclaimed_bytes: 12_500_000_000,
            removed_entries: 2,
            ..TargetState::default()
        }),
        "clean:11.64 GB"
    );
    assert_eq!(
        clean_target_status(&TargetState {
            cleaned: true,
            clean_errors: 1,
            ..TargetState::default()
        }),
        "clean:err"
    );
}

#[test]
fn error_popup_renders_details_over_the_tui() {
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    let rows = build_rows();
    let mut scroll = 0;

    terminal
        .draw(|frame| {
            draw_ui(
                frame.area(),
                frame,
                &rows,
                0,
                0,
                1,
                0,
                &Phase::Finished,
                "finished",
                false,
                Language::English,
                &mut scroll,
                SortMode::BytesDesc,
                None,
                Some("docker daemon failed"),
            )
        })
        .expect("render error popup");

    let rendered = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Operation failed"));
    assert!(rendered.contains("docker daemon failed"));
    assert!(rendered.contains("Enter/Esc to close"));

    terminal
        .draw(|frame| {
            draw_ui(
                frame.area(),
                frame,
                &rows,
                0,
                0,
                1,
                0,
                &Phase::Finished,
                "finished",
                false,
                Language::English,
                &mut scroll,
                SortMode::BytesDesc,
                None,
                None,
            )
        })
        .expect("render without error popup");
    let rendered = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains("Operation failed"));
}

#[test]
fn scan_finished_sorts_by_bytes_descending() {
    let mut rows = build_rows();
    rows[0].1.bytes = 100;
    rows[1].1.bytes = 500;
    let mut by_name = HashMap::from([(String::from("A"), 0_usize), (String::from("B"), 1_usize)]);
    let mut finished_targets = 0_u64;
    let mut total_bytes = 0_u64;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::ScanFinished,
        false,
        Language::English,
        &mut VecDeque::new(),
    );

    assert_eq!(rows[0].0.name, "B", "500 bytes should be first");
    assert_eq!(rows[0].1.bytes, 500);
    assert_eq!(rows[1].0.name, "A", "100 bytes should be second");
    assert_eq!(rows[1].1.bytes, 100);
}

#[test]
fn scan_finished_status_shows_sorted() {
    let mut rows = build_rows();
    let mut by_name = HashMap::from([(String::from("A"), 0_usize), (String::from("B"), 1_usize)]);
    let mut finished_targets = 0_u64;
    let mut total_bytes = 0_u64;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::ScanFinished,
        false,
        Language::English,
        &mut VecDeque::new(),
    );

    assert!(
        status.contains("Sorted") || status.contains("Sort"),
        "status should mention sorted"
    );
}

#[test]
fn scan_finished_updates_by_name_map() {
    let mut rows = build_rows();
    rows[0].1.bytes = 100;
    rows[1].1.bytes = 500;
    let mut by_name = HashMap::from([(String::from("A"), 0_usize), (String::from("B"), 1_usize)]);
    let mut finished_targets = 0_u64;
    let mut total_bytes = 0_u64;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    handle_event(
        &mut rows,
        &mut by_name,
        &mut finished_targets,
        &mut total_bytes,
        &mut phase,
        &mut status,
        AppEvent::ScanFinished,
        false,
        Language::English,
        &mut VecDeque::new(),
    );

    assert_eq!(
        by_name.get("B"),
        Some(&0),
        "B (500 bytes) should be at index 0"
    );
    assert_eq!(
        by_name.get("A"),
        Some(&1),
        "A (100 bytes) should be at index 1"
    );
}

#[test]
fn space_toggles_selected_row() {
    let mut rows = build_rows();
    let mut idx = 1_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char(' '),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::None));
    assert!(rows[1].1.selected);
}

#[test]
fn enter_with_selected_rows_starts_cleaning() {
    let mut rows = build_rows();
    rows[0].1.selected = true;
    rows[0].1.bytes = 42;
    rows[0].1.files = 7;

    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Enter,
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert_eq!(phase, Phase::ReadyToClean);
    assert!(status.contains("confirmar") || status.contains("y"));
    match cmd {
        UiCommand::Confirm(selected, _dangerous) => {
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].0.name, "A");
            assert_eq!(selected[0].1, 42);
            assert_eq!(selected[0].2, 7);
        }
        _ => panic!("expected Confirm"),
    }
}

#[test]
fn q_during_scanning_returns_cancel() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('q'),
        Language::English,
        true,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::CancelScan));
}

#[test]
fn q_when_scan_done_returns_quit() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('q'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::Quit));
}

#[test]
fn r_in_ready_returns_rescan() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('r'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::Rescan));
}

#[test]
fn r_during_scanning_is_ignored() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::Scanning;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('r'),
        Language::English,
        true,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::None));
}

#[test]
fn i_inverts_selection() {
    let mut rows = build_rows();
    let mut incomplete = rows[1].clone();
    incomplete.0.name = Cow::Borrowed("C");
    rows.push(incomplete);
    rows[0].1.selected = true;
    rows[2].1.selected = true;
    rows[2].1.scan_errors = 1;
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('i'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::None));
    assert!(!rows[0].1.selected, "0 should now be deselected");
    assert!(rows[1].1.selected, "1 should now be selected");
    assert!(
        rows[2].1.selected,
        "incomplete rows should remain unchanged"
    );
}

#[test]
fn select_all_toggle_ignores_incomplete_rows_when_deselecting() {
    let mut rows = build_rows();
    let mut incomplete = rows[1].clone();
    incomplete.0.name = Cow::Borrowed("C");
    incomplete.1.scan_errors = 1;
    rows.push(incomplete);
    rows[0].1.selected = true;
    rows[1].1.selected = true;
    rows[2].1.selected = false;
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('a'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(!rows[0].1.selected);
    assert!(!rows[1].1.selected);
    assert!(!rows[2].1.selected);
}

#[test]
fn incomplete_project_discovery_blocks_clean_confirmation() {
    let mut status = String::new();
    let command = block_incomplete_discovery(
        UiCommand::Confirm(Vec::new(), false),
        2,
        Language::English,
        &mut status,
    );
    assert!(matches!(command, UiCommand::None));
    assert!(status.contains("2 error(s)"));
}

#[test]
fn complete_project_discovery_keeps_clean_confirmation() {
    let mut status = String::new();
    let command = block_incomplete_discovery(
        UiCommand::Confirm(Vec::new(), false),
        0,
        Language::English,
        &mut status,
    );
    assert!(matches!(command, UiCommand::Confirm(_, false)));
}

#[test]
fn c_clears_selection() {
    let mut rows = build_rows();
    for (_, s) in &mut rows {
        s.selected = true;
    }
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('c'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::None));
    assert!(rows.iter().all(|(_, s)| !s.selected));
}

#[test]
fn s_cycles_sort_mode() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();
    let mut sort_mode = SortMode::BytesDesc;

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('s'),
        Language::English,
        false,
        &mut sort_mode,
        &mut None,
    );

    assert!(matches!(cmd, UiCommand::SortBySize));
    assert_eq!(sort_mode, SortMode::BytesAsc, "should advance to next mode");
}

#[test]
fn search_filter_consumes_typed_chars() {
    let mut rows = build_rows();
    let mut idx = 0_usize;
    let mut phase = Phase::ReadyToClean;
    let mut status = String::new();
    let mut filter = Some(String::from("A"));

    let cmd = handle_key(
        &mut rows,
        &mut idx,
        &mut phase,
        &mut status,
        KeyCode::Char('x'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut filter,
    );

    assert!(matches!(cmd, UiCommand::None));
    assert_eq!(
        filter.as_deref(),
        Some("Ax"),
        "char should be appended to filter"
    );
}

// --- format_scanning_label ---

fn label_rows(done: &[(bool, u64)]) -> Vec<(CleanTarget, TargetState)> {
    done.iter()
        .map(|(scan_done, bytes)| {
            (
                CleanTarget {
                    name: Cow::Owned("x".into()),
                    path: Cow::Owned("/x".into()),
                    description: Cow::Owned("test".into()),
                    command: &[],
                    requires_sudo: false,
                    dangerous: false,
                    delete_entire: false,
                    origin: TargetOrigin::Builtin,
                },
                TargetState {
                    bytes: *bytes,
                    scan_done: *scan_done,
                    ..TargetState::default()
                },
            )
        })
        .collect()
}

#[test]
fn gauge_label_includes_in_progress_bytes() {
    let rows = label_rows(&[(true, 100), (false, 50)]);
    let label = format_scanning_label(&rows, 1, 2, 100, Language::English);
    assert!(
        label.contains("150"),
        "100 completed + 50 in-progress = 150"
    );
}

#[test]
fn gauge_label_all_done_shows_only_total() {
    let rows = label_rows(&[(true, 100), (true, 50)]);
    let label = format_scanning_label(&rows, 2, 2, 150, Language::English);
    assert!(label.contains("150"), "all done, no in-progress bytes");
}

#[test]
fn gauge_label_shows_progress_fraction() {
    let rows = label_rows(&[(false, 0), (false, 0)]);
    let label = format_scanning_label(&rows, 0, 2, 0, Language::English);
    assert!(label.contains("0/2") || label.contains("Scanning 0/2"));
}

// --- resolve_scroll ---

#[test]
fn resolve_scroll_above() {
    assert_eq!(resolve_scroll(0, 5, 3), 0);
}

#[test]
fn resolve_scroll_below() {
    assert_eq!(resolve_scroll(9, 5, 3), 7);
}

#[test]
fn resolve_scroll_stays_visible() {
    assert_eq!(resolve_scroll(6, 5, 3), 5);
}

#[test]
fn resolve_scroll_zero_visible() {
    assert_eq!(resolve_scroll(3, 5, 0), 0);
}

// --- visible_target_list ---

fn make_items<'a>(labels: &'a [&'a str]) -> Vec<ListItem<'a>> {
    labels
        .iter()
        .map(|l| ListItem::new(ratatui::text::Line::from(*l)))
        .collect()
}

#[test]
fn visible_list_scrolls_down_when_selected_below() {
    let labels = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let items = make_items(&labels);
    let (new_scroll, vis) = visible_target_list(&items, 8, 0, 3);
    assert_eq!(new_scroll, 6, "scroll should advance to show selected at 8");
    assert_eq!(vis.len(), 3, "3 visible items");
    assert_eq!(vis.len(), 3, "3 items visible");
}

#[test]
fn visible_list_scrolls_up_when_selected_above() {
    let labels = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let items = make_items(&labels);
    let (new_scroll, _vis) = visible_target_list(&items, 1, 5, 3);
    assert_eq!(new_scroll, 1, "scroll should go back to 1");
}

#[test]
fn visible_list_stays_when_selected_visible() {
    let labels = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let items = make_items(&labels);
    let (new_scroll, vis) = visible_target_list(&items, 6, 5, 3);
    assert_eq!(new_scroll, 5, "scroll unchanged");
    assert_eq!(vis.len(), 3);
}

#[test]
fn visible_list_handles_empty() {
    let items = vec![];
    let (new_scroll, vis) = visible_target_list(&items, 0, 0, 3);
    assert_eq!(new_scroll, 0);
    assert!(vis.is_empty());
}
