# Desktop GPUI migration: behavior and coverage

The desktop entry points `acari --desktop` and `acari desktop` launch the
adjacent `acari-desktop` (`acari-desktop.exe` on Windows), which uses GPUI Kit
0.12.0. The CLI, TUI and MCP server run without graphical libraries. On Linux,
`acari-desktop` requires `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0`
(Debian/Ubuntu package names). The egui app and the GPUI and Rune prototypes
were retired as described in [ADR 004](adr/004-gpui-for-the-desktop-app.md). Toolkit-independent
tests live in `src/ui/desktop_core/tests.rs`; GPUI interaction and offscreen
snapshot tests live in `src/ui/gpui/tests.rs`.

| Journey | Behavior in GPUI | Coverage |
| --- | --- | --- |
| Disk analysis | Enter a path, choose a mounted volume or open the native folder picker. The background scan is read-only and supports progress, cancellation and errors. | `desktop_visual_disk_analysis_navigation_and_input`, `disk_worker_reads_fixture_reports_progress_and_supports_navigation`, `failed_disconnected_and_cancelled_scans_do_not_show_success` |
| Explore results | Navigate with breadcrumbs, go up with Esc, inspect items using treemap, bars, sunburst or a paginated list, and switch size metric, filter and order. | `desktop_style_and_all_charts_render_at_small_and_large_sizes`, `desktop_visual_disk_analysis_navigation_and_input`, `disk_chart_order_toggle_switches_between_size_and_name`, `squarified_layout_preserves_area_proportions_and_skips_zeroes` |
| Project roots | Adding a root is opt-in, validates paths and deduplicates. Removing a root edits config only; inspecting a root starts read-only analysis. | `project_roots_page_validates_deduplicates_inspects_and_only_removes_configuration`, plus existing config tests |
| Cleanup preview | Target scans report progress and cancellation. Incomplete, expired and unsupported targets cannot be selected. Filtering, sorting and bulk selection remain available. | `desktop_visual_cleanup_preview_confirmation_and_partial_result`, `target_scan_progress_updates_only_matching_target_identity`, `expired_or_incomplete_previews_cannot_be_selected`, `cancelled_target_scan_does_not_mark_partial_preview_complete` |
| Cleanup confirmation | Snapshot selected targets and mode, revalidate the preview before running, reject overlapping paths and require individual confirmation for special targets. Privileged targets remain report-only in the desktop. | `desktop_visual_cleanup_preview_confirmation_and_partial_result`, `changing_selection_or_dry_run_invalidates_confirmation`, `overlapping_file_targets_are_rejected_before_cleanup_worker_starts`, `special_target_cannot_start_as_part_of_batch_cleanup`, `modified_privileged_target_is_disabled_and_rejected_before_worker_start` |
| Cleanup execution | Dry run retains the preview. Real cleanup and worker disconnection expire it. Report cancellation, unmeasured results, partial errors and volume changes. | `desktop_cleanup_dry_run_completes_through_worker_watch`, `cleanup_worker_dry_run_then_real_cleanup_only_touches_the_fixture`, `cleanup_completion_keeps_error_detail_and_partial_cancel_state`, `disconnected_cleanup_worker_releases_ui_and_reports_incomplete_result`, `desktop_visual_cleanup_preview_confirmation_and_partial_result` |
| Accessibility | Analysis and cleanup buttons and target checkboxes expose accessible labels and roles and fit within a 1120 × 760 window. | `desktop_visual_disk_analysis_accessibility`, `desktop_visual_cleanup_accessibility` (GPUI Kit frame queries) |

The six [snapshot cases](../tests/snapshots/README.md) passed offscreen on
Linux/Vulkan. Both desktop entry points also opened in a private X11 session,
where the GTK file picker selected a temporary folder and the app reported its
22-byte synthetic file without modifying it. X11 reported the configured title,
minimum size, app ID and bundled icon. Native Wayland, macOS and Windows still
require platform verification; GPUI Kit exposes the per-window icon option for
X11 only.
