# Desktop visual tests

The GPUI Kit test windows run the production view and send real GPUI pointer
and keyboard events. They cover input, chart navigation, project roots,
cleanup preview, confirmation, dry-run worker completion, partial results and
accessible controls. The fixtures live in temporary directories.

```sh
CARGO_TARGET_DIR=$PWD/target cargo test --locked --lib ui::desktop::tests
```

The six PNGs in `desktop/` capture the production view offscreen at 1120 × 760
in dark mode with reduced motion. The pixel test only runs on Linux because
the references use Linux system fonts, and it is ignored by default because it
needs an offscreen Vulkan adapter. It uses synthetic worker events.
Fewer than 4,000 pixels may differ by
more than 40 in a channel, to allow temporary-path glyphs and rasterization
differences.

```sh
CARGO_TARGET_DIR=$PWD/target cargo test --locked --lib desktop_visual_snapshots -- --ignored
UPDATE_SNAPSHOTS=1 CARGO_TARGET_DIR=$PWD/target cargo test --locked --lib desktop_visual_snapshots -- --ignored
```

Inspect the PNGs before accepting changes. Offscreen tests do not exercise
the native folder dialog, compositor decorations or installed icon.
