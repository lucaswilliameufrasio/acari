# Desktop visual tests

The `egui_kittest` harness uses the desktop's real styling, UI, and event
handlers at 1120 × 760 points (1 px/point, dark theme). Its synthetic targets
and disk tree are injected in memory; it does not start scan or cleanup
workers. `/acari-visual-fixture` represents a nonexistent location; do not
create it. The desktop checks path metadata when showing target scopes.

Run the AccessKit assertions without a GPU, display server, or screenshot
files:

```sh
cargo test --locked --lib desktop_visual
```

The pixel test is `#[ignore]` by default because the runner needs a compatible
wgpu adapter and pixel output can vary by driver. The Linux reference PNGs
were generated offscreen with Vulkan. On GPU-less Linux, Mesa lavapipe
(`mesa-vulkan-drivers` on Ubuntu) is a Vulkan software adapter. When available,
set `VK_DRIVER_FILES` to its installed ICD JSON to select it explicitly (run
`vulkaninfo --summary` to verify the adapter). Lavapipe and the hosted Ubuntu
runner were not validated for these baselines.

Run the ignored test locally, or update missing/mismatched baselines after an
intentional UI change:

```sh
WGPU_BACKEND=vulkan cargo test --locked --lib desktop_visual_snapshots -- --ignored
UPDATE_SNAPSHOTS=1 WGPU_BACKEND=vulkan cargo test --locked --lib desktop_visual_snapshots -- --ignored
```

The comparison uses a per-pixel YIQ threshold of `0.6`, with up to 10 pixels
allowed above it. Inspect changed PNGs and any `.diff.png` files before
accepting new baselines. To export the actual frames for review in either mode,
set `ACARI_SCREENSHOT_DIR` to an absolute directory outside the checkout.
