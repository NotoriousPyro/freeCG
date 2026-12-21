# Native local CLI pilot

Build from the repository root with Rust and a C/C++ toolchain. The executable needs Git on PATH. Use a trusted Git checkout with a commit and a private, existing cache directory outside the checkout and Git metadata. The cache holds source-derived data.

```sh
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-cli
mkdir ../freecg-cache
rust/target/release/freecg index --repo ../example --cache ../freecg-cache
rust/target/release/freecg search sum --repo ../example --cache ../freecg-cache
rust/target/release/freecg callers "<id from search>" --repo ../example --cache ../freecg-cache
```

On Windows the binary is `rust/target/release/freecg.exe`. Omit `--repo` to use the current checkout. Each invocation synchronises local changes, including queries. Linked worktrees can share a cache. The committed SQLite base is keyed by clone, commit and extraction settings. Each checkout gets a private overlay.

## JSON interface

| Command | Result |
| --- | --- |
| `index` or `status` | Node count, base and overlay parse counts, changed paths, volatility and reuse. Both may write to the cache. |
| `search TERM` | Ranked `nodes`. Use a returned ID verbatim in the other commands. |
| `node ID` | One `node` or null. |
| `callers ID` or `callees ID` | Incoming or outgoing call `edges` and corresponding `nodes`. Repeated calls remain separate. Unknown IDs return empty arrays. |

Search and call queries accept `--limit` from 1 to 1000, default 20. Node attributes and edge metadata are JSON strings. Errors go to stderr with nonzero exit status. A malformed native input can fail the entire command. There is no automatic Node fallback.

## Compatibility limits

- The npm CLI, MCP and existing databases are unchanged. This pilot provides no config migration, remote access, sync client commands or MCP transport.
- Search scans the catalog in batches of 256 using fixed weights. Ordering and matches can differ from SQLite BM25. Call queries load the full adjacency list before truncating.
- Native extraction and resolution still have [known differences](../../PROGRESS.md#goal-10-extraction). This pilot cannot replace the reference yet.

Run `cargo test --manifest-path rust/Cargo.toml --locked -p freecg-cli` for query tests and a temporary two-worktree replay with a Git-only PATH.
