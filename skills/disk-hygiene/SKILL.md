---
name: disk-hygiene
description: Prevent disk regrowth when creating Git worktrees, cloning repositories, running builds or dependency installs, or responding to a low-space alert. Use before a large build, especially on machines shared by several coding agents.
---

Call `disk_status` before a large build or install (CLI fallback: `acari check`).
Read the user's thresholds. `[alerts] min_free_percent = 60` corresponds to a
goal of at most 40% used; it is an alert threshold, not authorization to delete.
Below threshold, show a dry-run estimate and ask before applying cleanup.
If the same cache keeps returning, change the build arrangement before pruning again.
For automation, preview `acari ensure --free 20GiB --profile dev-workstation`.
Use `--guard-cmd` with the caller's idle check before an authorized `--apply`.
Run as the owning user, never with sudo.

| Stack | Before creating another copy |
|---|---|
| Rust | Use one `CARGO_TARGET_DIR` per trusted repository, e.g. `~/.cache/cargo-target/<repo>`, or use `sccache`. Concurrent builds in a shared target serialize on Cargo's lock. |
| Node | Prefer pnpm's global content store and hardlinks on the same filesystem instead of a complete npm/yarn install per worktree. Respect the committed lockfile; propose migrations separately. Periodically preview the store size, then confirm `pnpm store prune`. |
| PHP | Reuse Composer's default global download cache. Keep `vendor` out of version control. |
| Go | Modules are already global. `GOFLAGS=-modcacherw` makes newly created module cache directories writable; preserve other GOFLAGS. |
| Flutter/Dart | Share an FVM SDK version. Close the worktree and release its `.dart_tool` and `build` outputs when the card is finished. |
| Gradle/Android | Enable `org.gradle.caching=true`; standardize on a compatible JDK and wrapper. Keep one or two required AVDs in `ANDROID_AVD_HOME`. |
| Xcode | Share DerivedData where compatible; keep one simulator runtime per required major version. Preserve booted devices and their runtimes. |
| Docker/OrbStack | Review `docker system df` and consider `docker builder prune` weekly. Never prune volumes without separate explicit confirmation. |

Prefer reusing a clean `dev-test` worktree to creating one per card. Keep agent
worktrees outside `/tmp`: automatic removal there leaves stale Git registrations.
At merge or handoff to HML, check `acari worktrees`: tracked edits, untracked files,
and commits outside remote refs mean DEV. Return those worktrees and card IDs to
the developer. After confirming the selected worktree is no longer needed, use
`git worktree remove` without force, then `git worktree prune`. If Git refuses,
keep the worktree and explain why.
