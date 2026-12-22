# freeCG

[![Reference checks](https://github.com/NotoriousPyro/freeCG/actions/workflows/freecg.yml/badge.svg)](https://github.com/NotoriousPyro/freeCG/actions/workflows/freecg.yml)

freeCG is a local-first code intelligence engine for exploring definitions,
callers and dependencies across a codebase. The project is migrating to
Rust in stages. The executable TypeScript reference is available today.

The native Rust [command line and MCP server](rust/cli/README.md) is in beta. It indexes and answers queries without Node. The [agent plugin](plugin/README.md) connects it to Claude Code, Codex, Gemini CLI and Antigravity. The TypeScript CLI below remains available as the reference.

## Try it locally

Use Git, Node.js 26 and npm. Build from the freeCG checkout, then point
the CLI at a local repository. The index is written under `.spannercg` in
the target checkout. A new local setup needs no cloud credentials.

```powershell
npm ci
npm run build
$cli = (Resolve-Path ./dist/bin/codegraph.js).Path
node $cli index -q
node $cli query "extractFromSource" -j
node $cli callers "extractFromSource" -j
```

This example indexes freeCG itself. To explore a different checkout,
change to its directory after setting `$cli`. Run `node $cli sync` after edits.
This TypeScript reference keeps its original `spannercg` identifiers, so results
can be compared and old checkouts migrated. The native programs use `freecg`.

## Rust migration

See [the progress tracker](PROGRESS.md), [measurement notes](baseline/migration.md)
and [extraction checks](rust/extraction/README.md). To run the workspace tests
with stable Rust, Git and a C/C++ toolchain, use the following command.

```sh
cargo test --manifest-path rust/Cargo.toml --locked --workspace --all-features
```


| Area | Design |
| --- | --- |
| Local use | Standalone SQLite with no server requirement |
| Team use | Optional self-hosted PostgreSQL service |
| Git worktrees | Share unchanged indexing work and isolate uncommitted edits |
| Graph and cache | Interchangeable implementations measured against direct SQLite |

The [behavioural baseline](baseline/README.md) records graph contents, CLI
and MCP results, memory use and timings. GitHub Actions replays the same
edits from clean repositories and checks the normalized graph hashes.
A faster traversal alone cannot establish a faster indexing or query workflow.

## Contributing

Open a [freeCG issue](https://github.com/NotoriousPyro/freeCG/issues) or
see [the contribution guide](CONTRIBUTING.md). Include a minimal repository
or fixture when reporting an incorrect caller or missing definition.

## Origins and licence

freeCG is independently maintained. It derives from Google's
[SpannerCG](https://github.com/cloudspannerecosystem/spannercg) and
[CodeGraph](https://github.com/colbymchenry/codegraph) by Colby Mchenry.
The [MIT licence](LICENSE) retains both copyright notices.
The [upstream deployment guide](REFERENCE.md) documents the original
Cloud Spanner and Omni workflows.
