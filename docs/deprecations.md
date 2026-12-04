# Deprecations

Fields kept for compatibility. They will be removed in the next major
version (2.0). Each replacement says which size it is: only the
`volume_free_change*` fields measure space that the volume got back.

| Surface | Deprecated | Replacement | Since |
|---|---|---|---|
| MCP `delete_build_dir` | `bytes` | `allocated_bytes` | 1.0.2 |
| MCP `delete_build_dir` | `freed` | `removed_logical_bytes` (`freed` stays `0` in a dry run) | 1.0.2 |
| MCP `clean_targets` result | `estimated_bytes`, `bytes` | `estimated_logical_bytes` | 1.0.2 |
| MCP `clean_targets` result | `freed` | `removed_logical_bytes` | 1.0.2 |
| MCP `clean_targets` | `total_bytes` | `total_estimated_logical_bytes` (dry run) / `total_removed_logical_bytes` | 1.0.2 |
| MCP `cleanup_history` | `entries` (raw lines) | `events` (parsed) | 1.0.2 |
| `acari clean --json` | `reclaimed_bytes` | `estimated_bytes` (dry run) / `removed_logical_bytes` | 1.0.2 |
| `acari clean --json` result | `freed` | `removed_logical_bytes` | 1.0.2 |
| `acari ensure --json` target | `freed` | `removed_logical_bytes` | 1.0.2 |
| History `path-cleanup` | `bytes` | `removed_logical_bytes` (old entries are still read) | 1.0.2 |
| History `Clean completed` | `reclaimed=` | `removed_logical_bytes=` and `volume_free_changes=[path:change]` (old lines are still read) | 1.0.2 |

Recovered space: `volume_free_change_bytes` (MCP, `ensure`),
`volume_free_changes` (runs). Both are net of concurrent disk activity and
`null` (or absent) when they could not be measured, never `0`.
