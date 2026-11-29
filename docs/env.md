# Environment Variables

The current implementation does not require custom environment variables for core behavior.

| Variable | Description | Default |
| :--- | :--- | :--- |
| `RUST_LOG` | Controls log verbosity if logging is enabled by runtime instrumentation. | unset |
| `ACARI_CONFIG_HOME` | Config parent; reads `acari/config.toml` beneath it. | `XDG_CONFIG_HOME`, then platform config directory |
| `ACARI_DATA_HOME` | Directory containing `history.log`, `report.json` and `disk-samples.json`. | Platform data directory plus `acari` |
| `ACARI_COMMAND_TIMEOUT_SECS` | Timeout for cleanup commands in seconds. | 1800 |

## Runtime Flags (Preferred Configuration Surface)

Use CLI flags instead of environment variables for behavior control:

- `--headless`: run without TUI.
- `--clean`: clean immediately after scan in headless mode.
- `--dry-run`: simulate cleanup without deleting files (requires `--clean`).
- `--yes`: confirm destructive cleanup (required with `--clean` when not using `--dry-run`).
- `--scan-path <PATH>`: append custom ad-hoc paths to scan.
- `--target <NAME>`: filter predefined targets by name.
