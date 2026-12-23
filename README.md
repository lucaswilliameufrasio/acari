# 🐟 Acarí (Acari Cleaner)

**Acarí shows what is filling your disk and helps you clean it safely.** It runs on macOS and Linux,
as a desktop app, a terminal interface or plain commands. Windows builds are experimental (see
[Platform support](#platform-support)).

| See what takes up space | Preview before removing |
|:---:|:---:|
| <img src="docs/images/disk-analysis.png" width="430" alt="Disk analysis screen: a treemap with a 32 MB build-cache folder and a 16 MB archive.bin file"> | <img src="docs/images/dry-run.png" width="430" alt="Cleanup screen after a dry run: the build cache is selected, the estimate is 32 MB, and a target that could not be fully checked is blocked"> |

<sub>Real Acarí windows on Linux, rendered by the visual tests with sample files. The interface is in Portuguese.</sub>

## What it is for

- **Finding where the space went**, with `acari guide` or the desktop treemap.
- **Clearing developer caches**: Cargo, Go, npm, Xcode, Docker, Android and [many others](#developer-apple--app-caches).
- **Removing project leftovers** such as `node_modules`, `target` and `build` from your projects.
- **Keeping a build machine healthy**: `acari ensure --free 20GiB --apply` cleans in order and stops once the goal is met.

## What it solves

Developer tools leave gigabytes behind in folders that are hard to find and risky to delete by hand.
Acarí knows those folders and is careful with them:

- **Preview first.** `acari clean` only removes files when you add `--apply`.
- **Files in use stay.** `clean` and `ensure` confirm that nothing has the files open before removing them.
- **Docker cleans Docker.** Acarí calls Docker's own commands and never deletes its storage directories.
- **It tells you when it is unsure.** A target that could not be fully checked is blocked, and skipped paths are reported.

## 🤔 Why "Acarí"?

In the Amazon basin, the **Acarí** (also known as the armored catfish or *cascudo*) is a resilient bottom-dwelling fish. It naturally clings to the deepest, most inaccessible parts of its environment, relentlessly vacuuming up dirt, algae, and waste that nothing else will touch.

This TUI does exactly the same thing to your SSD. It ignores the superficial files and dives straight into the dark, forgotten depths of `~/Library/Caches` and `.cargo/registry` while keeping Docker's runtime storage under Docker's own control.

## ✨ Features

* **Parallel Traversal:** Powered by `jwalk`, Acarí scans massive, deeply nested directories across multiple threads.
* **Non-Blocking TUI:** Built with `ratatui` and `tokio`, keeping the interface responsive during scans.
* **Headless Mode for Automation:** Supports `--headless` for terminal-only workflows and CI scripts.
* **Safe Cleaning Controls:** `--clean` now requires `--yes` for destructive runs, with `--dry-run` to simulate cleanup without deleting anything.
* **Custom Scan Paths:** Add ad-hoc directories with `--scan-path` for focused scans and tests.
* **Permission-Aware:** Handles permission failures safely and reports cleanup errors per target.
* **Docker-Safe:** Uses Docker's supported prune command and never recursively deletes Docker's live storage directories.
* **Environment Variables:**
  - `ACARI_CONFIG_HOME`: override config directory (`$ACARI_CONFIG_HOME/acari/config.toml`)
   - `ACARI_DATA_HOME`: override data directory (`$ACARI_DATA_HOME/history.log`)
  - `XDG_CONFIG_HOME`: fallback config directory (Linux, if `ACARI_CONFIG_HOME` not set)
   - `ACARI_COMMAND_TIMEOUT_SECS`: timeout for command targets (default: 1800 seconds)

## 🍎 macOS "System Data"

macOS's **System Data** (formerly "Other" in older versions) is a catch-all category for files that don't fit into Apps, Photos, or Backups. The largest contributors are:

| Source | Typical size | Acarí target |
|---|---|---|
| **APFS Time Machine local snapshots** | 5–100 GB | `Time Machine Local Snapshots` |
| **Xcode DerivedData** | 1–20 GB | `Xcode DerivedData` |
| **Xcode Archives** | 1–10 GB | `maintain xcode-archive` |
| **iOS Simulator Runtimes** | 5–30 GB each | `acari maintain simulator-runtime <image-uuid>` |
| **iOS Device Backups** | 5–50 GB | `iOS Device Backups` |
| **iOS DeviceSupport** | 1–5 GB | `maintain xcode-device-support` |
| **User Caches + Logs** | 1–10 GB | `User Caches`, `User Logs` |
| **Trash** | 0.1–50 GB | `Trash` |
| **XDG/Homebrew caches** | 0.5–5 GB | `Homebrew Cache`, etc. |
| **Android Studio SDK + Caches** | 10–50 GB | `Google IDE Caches` (all versions) |

Run `acari` — all detected targets appear with their sizes. Select what you want and press Enter to clean. Command targets (like APFS snapshots) show a `[cmd]` badge and execute system commands instead of deleting files.

System cleanup requiring administrator privileges is report-only; Acarí does not request elevation.

### Headless cleanup and space checks

`acari clean --targets "Go Build Cache" "NPM Cache"` previews the targets in
order as a table: the logical size found, the logical size removed and the
measured change in free space, each named for what it measures. `--json`
prints the same run as one JSON document. Add `--apply` for actual cleanup. Per target, `failed_paths`
lists the first 20 affected paths in traversal order. Use `failed_paths_total`
for the full count; `failed_paths_truncated` indicates whether paths were
omitted. `failed_bytes` includes all measurable affected bytes.

`ensure` measures free space on the invoking user's home volume after each
target and stops when the goal is met. Example for a pre-build or pre-deploy hook:

```sh
acari ensure --free 20GiB --profile dev-workstation --apply \
  --lock "$HOME/.build.lock" --hold-lock --guard-cmd './may-clean' --json
```

`--lock` alone checks for an existing lock. `--hold-lock` creates the lock
exclusively and removes it on return; cooperating callers must respect it.
An interrupted process may leave a lock: verify its owner has stopped before
removing it. A nonzero guard result blocks removal. File cleanup in these
commands requires `lsof` to confirm inactivity. `--home` must match the home
of the invoking account. Exit codes: **0** success, **1** error, **2** free
space below goal (including previews), **3** lock or guard blocked cleanup.

Built-in profiles: `dev-workstation`, `macos-build-host`, `linux-build-host`.
Override by placing a TOML file in `~/.config/acari/profiles/` (or the XDG
configuration directory), for example `targets = ["Go Build Cache", "NPM Cache"]`.
The JSON field `schema_version` identifies the clean, ensure and guide format.
For age- or item-specific maintenance, use an inline table in the same ordered
list: `targets = ["Go Build Cache", { maintenance = "docker-builder", days = 30 }]`.
`item` accepts the same exact identifier or path as `acari maintain`.

### Docker cleanup semantics

Use `acari maintain docker-images` to preview dangling image cleanup. Docker preserves images referenced by containers, including stopped containers. Tagged images and volumes are never pruned.

Acarí never recursively deletes `/var/lib/docker`, `overlay2`, or another Docker data root.
Those directories are owned by the Docker daemon and direct deletion can corrupt containers
and images. Docker Desktop and rootless Docker may store data outside the default paths, so
their virtual-machine or data-root usage is not inferred from a host directory scan.

### Developer, Apple & App Caches

Beyond the classic caches, Acarí tracks modern toolchain and application caches
that can silently consume gigabytes:

| Category | Targets |
|---|---|
| JS/Python runtimes | `Bun Cache`, `Bun Install Cache`, `Deno Cache`, `pnpm Cache`, `Yarn Cache`, `pip Cache`, `NPM Cache` |
| Rust / Go / .NET | `Cargo Registry`, `Cargo Git Checkouts`, `Go Build Cache`, `Go Module Cache`, `NuGet Cache` |
| Apple toolchain | `CocoaPods Cache`, `SwiftPM Cache`, `macOS Diagnostic Reports` |
| Apps | `Spotify Cache`, `Slack Cache`, `Discord Cache`, `VS Code Cache`, `VS Code ShipIt Cache` |
| Mobile toolchains | `Android AVD Emulators` (dangerous), `Android SDK System Images`, `FVM Flutter SDKs`, `Dart Analysis Cache` |
| AI / tool managers | `Hugging Face Cache`, `Ollama Models`, `Mise Toolchains` (dangerous) |

## 🚀 Getting Started

### Platform support

| Platform | Release binary | Status |
|---|---|---|
| macOS (Apple silicon) | `aarch64-apple-darwin` | Supported |
| macOS (Intel) | `x86_64-apple-darwin` | Supported from 1.2.1 |
| Linux x86_64 / arm64 (glibc) | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | Supported |
| Windows x86_64 | `x86_64-pc-windows-msvc` | Experimental |

On Windows the scanner, TUI, desktop app, `guide` and `check` are built and
covered by the test suite. Reminders (`acari setup reminders`) need launchd or
systemd and are not available. `clean --apply` and `ensure --apply` refuse file targets, because
the inactivity check depends on `lsof`. Windows builds compile and run the test
suite, but they are not exercised on real disks before a release.

### Prerequisites
* [Rust toolchain](https://rustup.rs/) (1.96+)

### Installation

Quick install from GitHub Releases (curl | sh):

```bash
curl -fsSL https://raw.githubusercontent.com/lucaswilliameufrasio/acari/main/scripts/install.sh | \
  sh -s -- --repo lucaswilliameufrasio/acari
```

Install a specific version:

```bash
curl -fsSL https://raw.githubusercontent.com/lucaswilliameufrasio/acari/main/scripts/install.sh | \
  sh -s -- --repo lucaswilliameufrasio/acari --tag v0.1.0
```

Build from source:

```bash
git clone https://github.com/lucaswilliameufrasio/acari.git
cd acari
cargo run --release
```

Building on Linux also compiles the desktop app, which needs the font, XCB and
XKB development packages (`libfontconfig1-dev`, `libxcb1-dev`,
`libxkbcommon-dev` and `libxkbcommon-x11-dev` on Debian/Ubuntu). The built
`acari` command itself does not load them; only `acari-desktop` does.

### Upgrade

There is no built-in self-updater (`install-updater = false`). The custom
`scripts/install.sh` replaces binaries and does not maintain cargo-dist's
`acari-receipt.json`. If you installed with the generated cargo-dist installer,
upgrade with that installer to keep its receipt in sync. Check the executable
actually on `PATH` with `command -v acari` and `acari --version`.

Re-run the installer to overwrite the existing binary:

```bash
curl -fsSL https://raw.githubusercontent.com/lucaswilliameufrasio/acari/main/scripts/install.sh | \
  sh -s -- --repo lucaswilliameufrasio/acari
```

Or build from source:

```bash
cargo install --git https://github.com/lucaswilliameufrasio/acari
```

Verify:

```bash
acari --version
```

### Start here

```bash
acari guide     # where did my disk go? findings by category, with next steps
acari setup     # guided configuration; re-run any time (or: acari setup projects)
```

### Prevention and targeted maintenance

`acari guide --diff` compares complete home reports; `acari guide --free 20GB`
plans a recovery goal. Neither deletes files. `acari check <path>` checks the
volume containing that path. `acari doctor` inspects installation and integration
status. A `recurring` guide finding means the same build output has been cleaned
at least twice within seven days; its historical total is separate from its current size.

Install the bundled [disk-hygiene skill](skills/disk-hygiene/SKILL.md) for Claude
Code and compatible agents: `acari skill install --project` previews the files,
`acari skill install --project --apply` writes them; use `--global` for the home
directory. Set `[alerts] min_free_percent = 60` for a goal of ≤40% used.

`acari worktrees [repo]` classifies linked worktrees. Preview one removal with
`--remove <path>` and confirm it with `--apply`. DEV includes dirty, untracked
or unpublished work; clean recent unmerged work is ACTIVE. Git removal never uses force.

`acari maintain <target> [item]` previews; add `--apply` to execute that selection:

| Target | Selection / owner |
|---|---|
| `pnpm-store`, `docker-images` | `pnpm store path` / `pnpm store prune`; `docker system df` / unused images only, including when connected to OrbStack. No volume pruning. |
| `simulator-unavailable`, `simulator-device` | Unavailable devices or one shutdown device UDID. |
| `simulator-runtime`, `simulator-orphan` | One runtime image UUID or an unregistered device UUID; check device state and registry first. |
| `simulator-runtime-candidates` | Ask `simctl` for **dry-run** lists of unusable and outdated runtimes. For removal select one UUID; active, newest and recently used runtimes are protected. |
| `gradle-distribution`, `gradle-daemon` | One `gradle-VERSION-bin` / `-all` distribution or daemon version. Configure **all** project roots before pruning distributions. |
| `android-package` | One installed `ndk;VERSION`, `build-tools;VERSION` or `platforms;android-N` via sdkmanager. Quote the package name. |
| `agent-temp` | One idle temp directory under the agent's temp root, older than `--days N`. Requires `lsof`. |
| `docker-builder`, `docker-containers`, `podman-containers` | Filter unused Docker build cache by age, or containers by time since exit (`--days`). No volumes. |
| `podman-images` | Dangling images only, using the invoking user's Podman. |
| `tart-vm`, `lima-vm` | One exact local VM name confirmed stopped by the manager. |
| `vm-inventory` | Read-only status from Tart, Lima, Colima, OrbStack, UTM or Docker Desktop. OrbStack's delete command can stop a running machine, so Acarí does not invoke it. |
| `build-artifact`, `xcode-archive` | One old mobile package or `.xcarchive` under a configured project root or Xcode Archives; verify inactivity before removal. |
| `sqlite` | One existing offline database with free pages. Close the app first; VACUUM requires temporary disk space. |

The MCP exposes the same targets through `maintenance` (`dry_run: true` by
default). In `clean_targets`, `estimated_bytes` is the preview; `freed` counts
removed file lengths or a supported command's reclaimed-space report. An
unmeasured command returns `null`. `failed_bytes` covers measurable failures;
the size of an inaccessible directory is unknown. `volume_free_change_bytes`
is an independent before/after observation where available: open files,
snapshots, hardlinks and concurrent writes can make it differ from `freed`.

`delete_build_dir` distinguishes preview estimates from the measured change
in volume free space:

| Field | Mode | Meaning |
|---|---|---|
| `allocated_bytes` | both | Space the filesystem reports for the folder's files before deletion (allocated blocks, hard links once). Not a promise: on compressed Btrfs it is the **uncompressed** size, often several times the real gain; deduplication, reflinks, snapshots and open files make the gain smaller too. |
| `cow` | dry run | On Linux Btrfs, ZFS and bcachefs: `filesystem`, `mapped_bytes`, `shared_bytes`, `encoded_bytes`, and `note`. FIEMAP counts logical extent bytes; shared and encoded ranges may overlap. The object is `null` on other filesystems. Its byte fields are `null` if the map is unavailable or incomplete. |
| `expected_gain_upper_bound_bytes` | dry run | `allocated_bytes − cow.shared_bytes`, floored at zero, or `null` when unavailable. An estimated upper bound assuming shared references survive the deletion; if every reference is deleted together, it can underestimate the gain. Compression and open files can reduce the gain further. |
| `snapshots_detected` | dry run | `true` when the probe sees snapshots on the volume, `false` when none are seen in the checked locations, `null` when detection is unavailable or inconclusive. |
| `snapshots_hint` | dry run | Explains retention when snapshots are detected, or flags an incomplete check on a supported filesystem. Also returned by `disk_status` and `disk_guide` for their reported volume. |
| `removed_logical_bytes` | execution (`null` in dry run) | Sum of the removed files' lengths. On compressed or deduplicated filesystems it can be far larger than the space recovered. |
| `volume_free_change_bytes` | execution (`null` in dry run) | Free space of the volume holding the folder after minus before. Net of any concurrent disk activity (can be negative), and `null` (never `0`) when it could not be measured. |
| `volume_settled` | execution (`null` in dry run) | On Linux, pending writes of that filesystem are committed (`syncfs`, at most 10 s, only on Btrfs, ZFS and bcachefs, which release space at their next commit) before the second reading, so Btrfs shows the space it releases at its next commit. `false`: the commit timed out and the change can be understated. `null`: not applicable on this platform. The commit only writes data the kernel would flush within seconds anyway. |

On Btrfs with compression, `st_blocks` reports the uncompressed size: a
300 MB compressible file showed 300 MB allocated while the volume spent about
11 MB on it. FIEMAP can flag encoded extents, but it does not report their
compressed size; measuring it on Btrfs requires privileged extent accounting
(for example, `compsize`). The extent scan stops after two seconds between
filesystem calls or 50,000 entries and does not extrapolate partial results.
Snapshot detection checks visible Snapper and Timeshift layouts on Btrfs and
local Time Machine snapshots on APFS, without listing snapshot contents.
Hidden stores and other snapshot managers may escape detection.
Use `volume_free_change_bytes` for the observed free-space change.

The terminal, TUI, desktop and headless `clean` report the same way: per
target the logical size removed (`removed_logical_bytes` in `--json`, with
`freed` kept as a deprecated alias) and, for the run, `volume_free_changes`:
each touched volume measured once before and once after (with the same
bounded commit on Linux). History `Clean completed` lines write
`removed_logical_bytes=` and `volume_free_changes=[path:change]` instead of
`reclaimed=`.

All deprecated fields and their replacements are listed in
[docs/deprecations.md](docs/deprecations.md).

Migration from v1.0.1: `bytes` and `freed` are kept as deprecated aliases of
`allocated_bytes` and `removed_logical_bytes` (`freed` stays `0` in a dry run)
and will be removed in the next major version. History `path-cleanup` entries
now write `removed_logical_bytes` and `volume_free_change_bytes`; older
entries with `bytes` are still read. The MCP `Clean completed (mcp)` history
line writes `removed_logical_bytes=` instead of `reclaimed=`.

`acari guide` walks your home folder once (plus the temp dir when it shares
the disk) and explains everything it finds, not only the caches acari can
clean: game libraries, videos, downloads, Docker data, VMs and emulators,
old toolchains, project builds (with how long they have been idle), git
worktrees, bloated app databases and any other large folder. Each finding
says how risky it is (regenerates / remove via app / review first), shows
its biggest children and gives a copy-pastable command. Sizes are allocated
bytes, hard links count once and other filesystems are never crossed.

`guide`, MCP `disk_guide` and `largest_paths` skip cloud storage, File Provider,
simulator device data and macOS dataless placeholders. A directory listing is
limited to 32,768 entries and two seconds. Skipped or incomplete listings are
reported in `unmeasured_paths`; totals are lower bounds. MCP clients can cancel
a scan with `notifications/cancelled` and its `requestId`. A cancelled refresh
does not replace the saved report.

```bash
acari guide --category project-builds   # every item of one category
acari guide --min-size 500MB --all      # smaller findings, no truncation
acari guide /var /opt                   # explore other folders
acari guide --json                      # structured report for scripts/agents
```

`acari setup` walks through four steps and can be re-run to change anything
(or run a single step: `acari setup agents`):

| Step | What it configures |
|---|---|
| `projects` | folders where your code lives, for `acari project` |
| `agents` | the MCP server and a low-disk SessionStart hook in Claude Code, Codex and opencode (every change is shown first; agent files get a `.acari-bak`) |
| `reminders` | an hourly desktop notification when the disk is low and a weekly background report refresh (systemd user timers or launchd agents) |
| `alerts` | when the disk counts as low (`[alerts]` in config.toml) |

### Disk health, hooks and notifications

```bash
acari check           # instant: free space vs thresholds + last report highlights
acari check --hook    # agent hooks: prints context only when the disk is low
acari check --notify  # desktop notification when low (deduplicated, 12h)
acari check --json
```

`acari check` never scans: it reads the volume statistics and the report
saved by the last `acari guide` (or the weekly background refresh).

```toml
# ~/.config/acari/config.toml
[alerts]
min_free_percent = 15   # warn below 15% free (critical below half)
min_free_gb = 50        # ...or below 50 GB free
fast_fill_gb = 50       # ...or when 50 GB disappear within 24 hours (0 = off)
```

### MCP server for AI agents

`acari mcp` speaks the Model Context Protocol over stdio. `acari setup agents`
registers it for you; manually it is just `acari mcp` as a stdio server.

| Tool | |
|---|---|
| `disk_status` | instant health check (same as `acari check`) |
| `disk_guide` | the guide report (saved when recent; `refresh` rescans) |
| `largest_paths` | du-style drill-down into a folder |
| `list_targets` / `scan_targets` | acari's cleanup targets and their sizes |
| `clean_targets` | clean targets: **dry run by default**, dangerous targets need `allow_dangerous`, sudo targets are refused. `failed_paths` lists at most 20 paths per target, including in `likely_not_removable` previews; use `failed_paths_total` for the full count. |
| `delete_build_dir` | delete one build folder (`path`, e.g. `target/` next to `Cargo.toml`) or up to 50 (`paths`) inside home: **dry run by default**. With `paths`, invalid or overlapping folders go to `refused`, the rest proceed, and each volume is measured once for the whole batch (`volume_free_changes`). |
| `cleanup_history` | recent cleanups |

Resources (read without running a tool): `acari://history` holds the last 100
cleanup events and `acari://report` the last saved `disk_guide` report with
its age. Every tool declares an `outputSchema` for its structured result.

### Usage

Launch the TUI (interactive mode):

```bash
acari
```

Launch the GPUI desktop disk analyzer and cleanup UI:

```bash
acari --desktop
```

The desktop UI can inspect a mounted volume or selected folder in read-only
mode, with a treemap, bars, sunburst or paginated list. Switch between apparent
and allocated size, filter items, or configure opt-in project roots. Cleanup
previews report per-target scan progress and can be cancelled. A target
with an incomplete scan or unavailable command estimate cannot be selected;
zero valid estimates are shown separately from failed estimates. After any real
cleanup attempt, the preview expires and a new scan is required before another
cleanup. Batch selections with overlapping paths are rejected. Symlink cleanup
removes the link itself and never follows its destination.

The CLI (including headless mode), TUI and MCP server run without graphical
libraries. On Linux, running the `acari-desktop` binary requires
`libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0` (Debian/Ubuntu package names).

Navigate the interface using your keyboard:

* `<Space>`: Toggle selection of a junk category.
* `<Enter>`: Confirm and aggressively clean selected targets.
* `a`: Select / deselect all.
* `i`: Invert the current selection.
* `c`: Clear (deselect) all.
* `s`: Cycle the sort order (size desc/asc, name, file count).
* `/`: Start an interactive search/filter by name.
* `d`: Toggle dry-run mode.
* `q` or `<Esc>`: Exit the application gracefully.

#### Desktop app in the application menu

`acari desktop` and `acari --desktop` start `acari-desktop` (or
`acari-desktop.exe` on Windows) from the directory containing `acari`.
Keep the two binaries together when installing manually. To start the app
from the application menu, add a launcher (preview first, then `--apply`):

```bash
acari desktop install           # shows the files it would write
acari desktop install --apply   # adds "Acarí" to the menu
acari desktop uninstall --apply # removes only files acari created
```

| System | Where the launcher goes |
|---|---|
| macOS | `~/Applications/Acari.app` (Launchpad, Spotlight, Dock) |
| Linux | `~/.local/share/applications/acari.desktop` and the icon theme (`$XDG_DATA_HOME` when set) |
| Windows | Start Menu shortcut `Acarí` |

The launcher runs the installed `acari --desktop`; upgrade both binaries
together and reinstall the launcher if you move them. Files that
exist but were not written by acari are never replaced or removed.

Releases also publish desktop packages that need no terminal:

| System | Package |
|---|---|
| macOS | `acari-vX.Y.Z-<target>.dmg`: drag `Acari.app` to Applications. The app is not signed by Apple; on first launch, right-click it and choose **Open** (or run `xattr -dr com.apple.quarantine /Applications/Acari.app`). |
| Debian/Ubuntu | `acari_X.Y.Z_<arch>.deb`: `sudo apt install ./acari_X.Y.Z_amd64.deb` (puts both binaries in `/usr/bin` and the app in the menu) |
| Other Linux | `acari-vX.Y.Z-<target>.AppImage`: `chmod +x` and run it; without arguments it opens the desktop app, with arguments it is the CLI |
| Windows | `acari-x86_64-pc-windows-msvc.msi`: installs both executables side by side, adds their directory to `PATH` and creates a Start Menu shortcut for `acari.exe --desktop` |

Run headless scan:

```bash
acari --headless
```

Headless scan + safe dry-run cleanup:

```bash
acari --headless --clean --dry-run
```

Headless destructive cleanup (explicit confirmation required):

```bash
acari --headless --clean --yes
```

Scan only a custom path:

```bash
acari --headless --target target-that-does-not-exist --scan-path /tmp/my-cache
```

Count allocated on-disk blocks instead of apparent file size (`du`-style):

```bash
acari --headless --allocated-size
```

### CLI Reference

```bash
# Disk usage overview (fast, no full scan)
acari df

# Candidate estimates by source (runs a scan; not an exact partition of used space)
acari df --breakdown

# Show project-root setup guidance and existing-directory suggestions (no changes)
acari project setup
# Explicitly register existing project directories (no scan or cleanup)
acari project setup ~/projects ~/git-worktrees

# Largest directories under a path (du-style, ancestors aggregate children)
acari du                       # defaults to your home directory
acari du ~/projects --top 30 --min-size 500MB

# Show the cleanup history log
acari history

# Clear the cleanup history log
acari history --clear

# Structured JSON output for scripting (headless)
acari --headless --json
```

### Do not forget project roots

Without configured roots, projects are **not scanned** — this is not a measured
zero. `acari df --breakdown` and normal CLI scans explain this and point to
`acari project setup`. Suggestions never add directories automatically.

- **CLI:** `acari project setup <directory>...` or `acari project add-root <directory>`.
  `list-roots` lists them; `remove-root` only removes configuration, not files.
- **TUI:** after the normal scan, press **p** to open project configuration.
  In that manager, **p** opens an editable root field with an existing-directory
  suggestion when available; Enter validates and saves, Esc cancels.
- **Desktop:** open **Projetos / raízes**, choose/type a folder or explicitly add
  a suggestion. **Analisar pasta** opens that root in the read-only disk analyzer.
  Project artifact cleanup remains available through `acari project scan`.

New roots must be existing directories; canonical aliases are deduplicated, and
home/system-wide roots are rejected. Legacy roots remain visible/removable.
Review each project candidate: names such as `bin`, `vendor`, `build` and `dist`
can contain maintained files, so discovery flags them as dangerous. A `target`
directory without a sibling `Cargo.toml` also requires extra review.

The breakdown uses allocated blocks for directories and honors configured project
patterns/exclusions. Its per-source estimates are **not additive guaranteed
savings**: command estimates can overlap, shared blocks may not be released, and
roots can belong to different volumes. Use `acari du <path>` to investigate other
occupied space. Incomplete scans are reported. JSON preserves `bytes` (raw) and
`total_bytes` (path-deduplicated), adding per-target `counted_bytes`, `dangerous`,
`command_estimate`, `scan_errors`, plus top-level `scan_errors`, `discovery_errors`
and `estimate_only`. Project JSON also remains valid when no candidates are found;
discovery diagnostics go to stderr, not into the JSON stream.
Command estimates are not deduplicated against one another.

`acari df` shows the primary volume's total/used/free space plus the APFS
purgeable space (macOS). Use `acari --headless` to get the full reclaimable
estimate across all detected caches. `--json` is also available on
`acari project scan --headless --json` for integration with scripts, status
bars (Waybar, SwiftBar, Raycast) and CI.

### Project Junk Scanner

Find and clean build/cache directories across your projects (node_modules, target, build, .venv, __pycache__, etc.):

```bash
# Open the project management TUI (add/remove roots and patterns, launch scan)
acari project

# Direct scan one or more project roots
acari project scan ~/projects ~/work

# Scan with patterns and dry-run
acari project scan --no-default-patterns --pattern .terraform --headless

# Scan with excluded directories (also pruned during discovery)
acari project scan --exclude node_modules --exclude vendor ~/projects

# Emit JSON for scripting
acari project scan --headless --json ~/projects

# Manage project roots
acari project add-root ~/projects
acari project list-roots
acari project remove-root ~/projects

# Add custom junk directory patterns
acari project add-pattern .terraform
acari project list-patterns
acari project remove-pattern .terraform
```

The built-in patterns (30 total) include: `node_modules`, `target`, `build`, `.next`, `__pycache__`, `.venv`, `vendor`, `.gradle`, `.svelte-kit`, `.parcel-cache`, `.docusaurus`, `.angular`, `.serverless`, and more. Custom patterns can be added via CLI or the TUI.

### Verify Release Checksums

Each release asset includes:
- `acari` (TUI + headless mode),
- `headless_cleaner` (headless-only binary),
- a matching `.sha256` checksum file for the archive.

Linux/macOS:

```bash
sha256sum -c acari-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256
```

If `sha256sum` is unavailable on macOS:

```bash
shasum -a 256 -c acari-vX.Y.Z-aarch64-apple-darwin.tar.gz.sha256
```

Windows (PowerShell):

```powershell
$asset = "acari-vX.Y.Z-x86_64-pc-windows-msvc.zip"
$expected = (Get-Content "$asset.sha256").Split(" ")[0].Trim().ToLower()
$actual = (Get-FileHash -Algorithm SHA256 -Path $asset).Hash.ToLower()
if ($expected -eq $actual) { "OK" } else { "MISMATCH" }
```

### Release Process

- Changelog: [CHANGELOG.md](./CHANGELOG.md)
- Release guide: [docs/releasing.md](./docs/releasing.md)

## 🏗️ Architecture

Acarí uses a strictly layered architecture tailored for Text User Interfaces, ensuring the UI never blocks and the OS-specific quirks remain isolated.

* **UI (`src/ui`)**: the Ratatui TUI (`ui/app`), the GPUI desktop (`ui/gpui`),
  its toolkit-independent state and workflows (`ui/desktop_core`), and project-root screens.
* **Application (`src/application`)**: Orchestration modules (`scanner`, `cleaner`, `headless`, `commands`) and `mpsc` state management.
* **Domain (`src/domain`)**: Core data structures (`CleanTarget`, `ScanResult`) and target composition (`targets`, `custom_targets`).
* **Infrastructure (`src/infrastructure`)**: OS-specific file system operations, `jwalk` integration, and Docker socket queries.
