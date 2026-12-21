# Native CLI pilot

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

Local search and call queries accept `--limit` from 1 to 1000, default 20. Node attributes and edge metadata are JSON strings. Errors go to stderr with nonzero exit status. A malformed native input can fail the entire command. There is no automatic Node fallback.

## Server and offline use

Start the loopback service from the [server guide](../server/README.md), through a protected tunnel if it is remote. Put the token in `FREECG_TOKEN`. The CLI never takes it as an argument.

```sh
freecg list --port 7000
freecg search sum --port 7000 --repository NAME --generation 2
freecg fetch --cache ../freecg-cache --repository NAME --port 7000 --generation 2
freecg search sum --cache ../freecg-cache --repository NAME
freecg search sum --cache ../freecg-cache --repository NAME --repo ../example
freecg rollback --cache ../freecg-cache --repository NAME
```

- `list` returns the repositories and generations your token can see. Server queries need both values.
- `fetch` downloads a delta when the server has one, otherwise the whole graph. `refresh` forces a whole download.
- With `--repository` and no `--port`, queries read the fetched graph without a server or token. Adding `--repo` includes that checkout's private changes, which are never sent.
- `rollback` swaps the last two fetched graphs.
- Fetched data lives in `freecg-sync-v1` inside the cache directory, which must be outside any Git checkout. Dedicate a cache to one server and principal. See the [sync notes](../sync/README.md) for retention and revocation.

Server results omit node `attributes` and edge `metadata`. Server searches accept at most 256 bytes and a limit of 50. The server refuses a call query when the node has more than 256 edges of any kind in that direction, whatever the limit.

## Compatibility limits

- The npm CLI, MCP and existing databases are unchanged. This pilot provides no config migration or MCP transport.
- Local and offline search scans the catalog in batches of 256 using fixed weights. Ordering and matches can differ from SQLite BM25. Call queries load the full adjacency list before truncating.
- Native extraction and resolution still have [known differences](../../PROGRESS.md#goal-10-extraction). This pilot cannot replace the reference yet.

Run `cargo test --manifest-path rust/Cargo.toml --locked -p freecg-cli` for query tests and a temporary two-worktree replay with a Git-only PATH. The PostgreSQL replay in the [sync notes](../sync/README.md) covers server, fetch and offline commands on Windows.
