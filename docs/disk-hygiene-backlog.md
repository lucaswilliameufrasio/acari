# Disk hygiene backlog

Order of delivery and acceptance:

1. **Corrections:** atomic setup writes; concurrent check samples; distinguish missing,
   corrupt and unreadable reports; environment reference; Go module cache and scoped
   permission retry; best-effort removal with per-path accounting and dry-run warnings;
   scan coverage and denied directories, APFS snapshots and simulator runtime inventory;
   responsive MCP during refresh; isolate TUI tests, migrate placeholder patterns and
   verify installer receipt ownership/version.
2. **Improvements:** explain coverage and inaccessible bytes; compare estimated and measured
   cleanup; evaluate Rune against the desktop path selection, scan, cancel and navigation
   journey on Linux and macOS. *Delivered:* `guide` reports partial coverage, the gap
   relative to the scan roots and each denied path; every cleanup surface reports the
   estimate (`estimated_logical_bytes`) next to the measured volume change
   (`volume_free_change_bytes`); GPUI was chosen over Rune
   ([ADR 004](adr/004-gpui-for-the-desktop-app.md)).
3. **Features:** comparable guide diffs; per-volume checks; space-recovery goals; installation
   doctor; conservative DEV/MERGED/STALE worktree lifecycle; pnpm, CoreSimulator, Gradle,
   Android SDK, inactive agent temporary files, offline SQLite and Docker/OrbStack actions;
   seven-day recurrence findings; bundled, installable agent prevention skill.
   *Delivered:* `guide --diff`, `check [PATH]`, `guide --free`, `doctor`, `worktrees`,
   `maintain` (pnpm, simulators, Gradle, Android SDK, agent temp files, SQLite,
   Docker/Podman, VM inventory), recurring findings and `acari skill install`.
   OrbStack machines are listed but never deleted: its delete command can stop a
   running machine.

Acceptance includes temporary Git worktrees, read-only Go cache and partial failure fixtures,
history replay, booted simulator protection and sub-second MCP metadata responses during
a scan. Cleanup previews are the default; worktree removal never uses force.

## Implementation and evidence

- `src/infrastructure/cleaner/`, `src/application/check.rs` and
  `src/infrastructure/changes.rs`: scoped permission retry, partial removal,
  read-only cache handling, state transactions and atomic replacement.
- `src/ui/project.rs` now takes its config destination explicitly. Both
  pattern-removal tests used to persist `.bar` and `.baz` to the default config.
  Migration matches the complete serialized fixture; custom configs are retained.
  It cannot recover values already overwritten by earlier tests.
- `src/application/guide.rs` and `src/application/mcp.rs`: coverage, recurrence,
  goal planning, comparable scans and a bounded scan worker. With 4,000 temporary
  directories and an active scanner thread on Linux, metadata requests took
  1.11 ms (`list_targets`) and 0.13 ms (`cleanup_history`).
- `src/application/worktrees.rs` and `src/application/maintenance.rs`: scoped
  worktree and app maintenance. `tests/disk_hygiene.rs` uses temporary Git repos,
  a real read-only Go cache, a partial removal fixture, permission denial, and a
  command recorder for simulator, pnpm and Docker commands.
- [`skills/disk-hygiene/SKILL.md`](../skills/disk-hygiene/SKILL.md) is embedded
  in the CLI and included by `cargo package --list`. Installation is covered
  for preview, apply, repeat and refusal to overwrite local edits.
- [Rune comparison](gpui-migration.md#rune-comparison): the isolated example
  builds and renders on Linux. Its runtime test exercises scanning a temporary
  directory, child/parent navigation and cancellation.

**Native macOS verification (arm64, macOS 27.2):** a scoped `guide --json`
over Group Containers returned 156 scan errors, identified the TCC-denied
OrbStack directory, and reported a 420,656,504,832-byte gap relative to those
roots. This is not a full-home measurement. The report included the Full Disk
Access hint, `MSUPrepareUpdate`, the update recommendation and the iOS 27.0
runtime. Read-only maintenance previews rejected a booted device and its active
runtime; the device remained booted. The Rune runtime test passed and the
renderer produced a 1440×1040 PNG. Manual native folder selection and keyboard
navigation remain unverified: the SSH session lacked Apple Events authorization
for System Events. No cleanup was applied to workstation data.

## Headless automation

The CLI exposes `clean` and `ensure`, ordered TOML profiles, a caller-supplied
guard command and an optional exclusive lock. `ensure` remeasures the home
volume after each target. The privileged helper and the bulk simulator reset,
Docker system prune and volume prune targets were removed. File cleanup on
Unix checks for open files; if inactivity cannot be established it refuses
the target. Cooperative guards remain necessary if another process can start
using a resource between the check and the owner's delete command.

Local verification: `cargo test --locked` passed 322 tests on Linux and 321 on
arm64 macOS. These include the exit statuses, lock release on guard failure,
preservation of an open file, the Docker command boundary, newest and active
simulator runtimes, and MCP responses during refresh. Neither suite deleted
workstation data or exercised real VM/container deletion. The Linux build,
format, Clippy, installer syntax and pinned license comparison passed.
