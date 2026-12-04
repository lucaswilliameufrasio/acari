use crossterm::event::KeyCode;

use super::input::handle_key;
use super::{Phase, SortMode, TargetState, UiCommand};
use crate::i18n::Language;

#[test]
fn incomplete_scan_cannot_be_selected_for_cleanup() {
    let target = crate::domain::build_targets(&[], &[]).remove(0);
    let mut rows = vec![(
        target,
        TargetState {
            scan_done: true,
            scan_errors: 1,
            ..Default::default()
        },
    )];
    let mut status = String::new();
    handle_key(
        &mut rows,
        &mut 0,
        &mut Phase::ReadyToClean,
        &mut status,
        KeyCode::Char(' '),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );
    assert!(!rows[0].1.selected);
    assert!(status.contains("Incomplete scan"));
    handle_key(
        &mut rows,
        &mut 0,
        &mut Phase::ReadyToClean,
        &mut status,
        KeyCode::Char('a'),
        Language::English,
        false,
        &mut SortMode::BytesDesc,
        &mut None,
    );
    assert!(!rows[0].1.selected);
}

#[test]
fn setup_shortcut_is_available_only_outside_scan_and_cleanup() {
    for mut phase in [
        Phase::ReadyToClean,
        Phase::Finished,
        Phase::Scanning,
        Phase::Cleaning {
            completed_targets: 0,
            total_targets: 1,
            elapsed_seconds: 0,
        },
    ] {
        let allowed = matches!(phase, Phase::ReadyToClean | Phase::Finished);
        let command = handle_key(
            &mut [],
            &mut 0,
            &mut phase,
            &mut String::new(),
            KeyCode::Char('p'),
            Language::English,
            false,
            &mut SortMode::BytesDesc,
            &mut None,
        );
        assert_eq!(matches!(command, UiCommand::ConfigureProjects), allowed);
    }
}
