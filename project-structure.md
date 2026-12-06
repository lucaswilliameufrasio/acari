# Project Structure

The Rust CLI, TUI and desktop app share a layered architecture
(`ui -> application -> domain <- infrastructure`).

## High-level layout

```txt
.
├── build.rs
├── src/
│   ├── main.rs
│   ├── lib.rs
│   ├── ui/
│   ├── application/
│   ├── domain/
│   ├── infrastructure/
│   ├── config/
│   └── bin/
│       ├── acari-desktop.rs
│       └── headless_cleaner.rs
├── tests/
├── docs/
├── target/
├── Cargo.toml
├── Cargo.lock
└── README.md
```

## Layering and dependency rules

```txt
ui -> application -> domain
ui -> application -> infrastructure
infrastructure -> domain
```

Rules:
- `domain` remains pure Rust.
- `application` orchestrates background work and channels.
- `ui` contains the Ratatui TUI (`ui/app`), GPUI desktop screens (`ui/gpui`),
  toolkit-independent desktop state and workflows (`ui/desktop_core`), and
  terminal project-root screens (`ui/project`).
- `infrastructure` owns OS-specific behaviors.
- `src/main.rs` builds `acari` (CLI, TUI and MCP server), which runs without
  graphical libraries. `src/bin/acari-desktop.rs` builds its GPUI companion.
  On Linux the companion requires `libxcb1`, `libxkbcommon0` and
  `libxkbcommon-x11-0` (Debian/Ubuntu package names).
