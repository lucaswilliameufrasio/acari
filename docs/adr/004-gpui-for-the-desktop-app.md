# ADR 004: GPUI replaces egui as the desktop interface

- **Status:** Accepted
- **Date:** December 6, 2026
- **Decision makers:** Lucas Eufrasio

## Context

The desktop app (`acari --desktop`) is built with egui/eframe in
`src/ui/desktop/`. Two read-only prototypes were evaluated against the same
journey (choose a folder, scan, navigate, cancel), see
[gpui-migration.md](../gpui-migration.md):

- `examples/gpui_preview.rs`, built on `gpui-kit` behind the `gpui-kit` feature;
- `examples/rune-preview`, a separate manifest because Rune needs patched GPU,
  text and windowing dependencies.

Both rendered on Linux and arm64 macOS and passed the scan, navigation and
cancellation test.

## Decision

Migrate the desktop interface to GPUI and stop evaluating Rune. The egui app
stays the active entry point until every journey in `gpui-migration.md` has
reached parity and been verified; only then does `acari --desktop` switch.

## Consequences

- Rune's dependency patches stay out of the main manifest; the Rune example is
  removed when the GPUI app becomes the active desktop interface.
- GPUI work follows the parity table in `gpui-migration.md`, with tests that use
  synthetic fixtures and never real user data.
- The `gpui-kit` feature compiles GPUI only when requested until the switch.
