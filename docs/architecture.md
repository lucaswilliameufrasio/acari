# Architecture

> See also: [Security Glossary](glossary.md) for terms like TOCTOU, TOFU, canonicalize, etc.

This project follows a layered architecture shared by its terminal and desktop interfaces.

## Layer Flow
`ui -> application -> domain <- infrastructure`

- UI (`src/ui`): Consumes `AppEvent` messages via `mpsc` and renders output.
- Application (`src/application`): Spawns workers and coordinates flow via `scanner`, `cleaner`, `headless`, and `commands`.
- Domain (`src/domain`): Core models (`CleanTarget`, `ScanResult`, `AppEvent`) and target composition (`targets`, `custom_targets`).
- Infrastructure (`src/infrastructure`): Filesystem scanning, disk overview (`df`), history log, and OS-specific modules.

## Concurrency Model

The UI loop must not block. I/O operations execute in background worker threads and emit updates using `mpsc::channel`.

## Desktop application

Both `acari --desktop` and `acari desktop` launch the sibling executable
`acari-desktop` (`acari-desktop.exe` on Windows) and propagate its exit code.
Only the desktop executable opens the GPUI Kit window; the CLI, TUI and MCP
server run without graphical libraries. Application menu launchers and the
Windows MSI shortcut use `acari --desktop`.
`src/ui/gpui/` renders the disk explorer, project roots, cleanup preview and
confirmation. Its window and input handlers delegate state transitions to
`src/ui/desktop_core/`, which has no dependency on a UI toolkit. The core
consumes the existing scanner and cleaner events, validates selections before
execution, and expires the preview when a cleanup changes data or the worker
disconnects. User-facing messages use `src/i18n.rs`.

The Linux desktop build uses Fontconfig, XCB and XKB. On Debian/Ubuntu install
`libfontconfig1-dev`, `libxcb1-dev`, `libxkbcommon-dev` and
`libxkbcommon-x11-dev` before building. At runtime, the Linux desktop executable
requires `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0` on Debian/Ubuntu;
the Debian package includes both binaries and declares those dependencies.
