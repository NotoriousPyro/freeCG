# Working on freeCG

freeCG is a code graph for coding agents, written in Rust in `rust/`. It started as a port of SpannerCG, a TypeScript program. Its answers are saved in [baseline/saved](baseline/saved/README.md) and called the reference. [PROGRESS.md](PROGRESS.md) has the current state.

## Use freeCG to work on freeCG

- To find or read code, call `freecg_explore` first, with the names you know or a question. Use it before `grep`, `cat` or Read. Name everything you want to see in one call.
- Before you change a symbol, ask `freecg_callers` or `freecg_impact`.
- Use text search for logs, data, comments and anything that is not code.
- If the tools are listed by name only, load them with your tool search. If they are missing, run `freecg mcp` as an MCP server. The [CLI guide](rust/cli/README.md) explains how.

**Its mistakes are our bugs.** If an answer is wrong, misses something or sends you back to `grep`, finish your task first. Then report it:

1. Check that it is real. Compare with the source.
2. Look for the same problem: `gh issue list --repo getfreecg/freeCG --label dogfood --search "WORDS"`.
3. If it is new, open an issue with the label `dogfood`: the exact query, what came back, what should have, the commit, and the smallest code that shows it.

Issues are public. Use code from this repository or an invented example, never private code, paths, names or tokens. Do not fix the problem in the same change unless that is your task.

## Build and test

```sh
cargo test --manifest-path rust/Cargo.toml --locked --workspace --all-features
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-features --all-targets -- -D warnings
```

- Format with `cargo fmt -p CRATE`, never `--all`.
- A change to the graph needs a test with the source and the expected links, and a new version in `NATIVE_SCOPE` and `RECOVERY_SCOPE`.
- Leave a link out rather than guess. `python baseline/accuracy/score.py` compares links with a compiler.
- New files carry the 2026 NotoriousPyro header. Ported files keep Google's notice as well.
- Report measurements with the command that made them, also when they got worse.
