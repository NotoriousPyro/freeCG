# Saved answers of SpannerCG

freeCG started from SpannerCG, a program in TypeScript. It was the reference to compare with, and left the repository for 2.0. These files have its answers about the test projects, so the checks compare freeCG with the same rows as before.

- **Program:** SpannerCG 0.1.19, with `src/` as in b4f30132ff1c80596efc96154861bfd3c344b17d. It read the files with its WebAssembly parsers.
- **Last commit of `main` that has it:** [81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c). All older comparisons, also those whose figures are in the documents, can be run there.
- **Rows** are complete and sorted, one line each. Only times and the row numbers of links are left out.
- **Each answer has a hash of its input.** If a fixture changes, the check says that the files changed and does not compare. `.gitattributes` keeps the line endings, which are part of the input.

| Files | Compared by | Rows |
| --- | --- | --- |
| `polyglot/` | `polyglot.py` | Symbols and links of 20 small projects, at the start, after an edit and after going back |
| `server-frameworks/`, `web-frameworks/` | `server_frameworks.py`, `web_frameworks.py` | Symbols and links of 25 projects, at the start and after an edit |
| `synthesizers/` | `synthesizers.py` | Links that exist only at run time, in 19 projects |
| `recovery.json.gz`, `recovery-js.json.gz` | `recovery.py`, `recovery.py --js` | Symbols and links of two projects, in 19 and 10 states |
| `scip.json`, `scip-multi.json` | `scip.py`, `scip_multi.py` | All tables, with links from compiler indexes |
| `worktrees.json` | `worktrees.py` | Symbols and links of two worktrees with edits |
| `extraction.json` | `decode.cjs`, `replay.py`, `rust/sync/test.cjs` | What is in a single file, for samples of every language |
| `grammars.json.gz` | `decode.cjs` | The tables of 12 parsers |
| `source-parity.json.gz`, `source-graph.json.gz` | `source-parity.cjs`, `source_graph.py` | The 218 TypeScript files of SpannerCG itself, taken from the history of this repository |
| `publication.json` | `rust/server/ingest.cjs`, `rust/sync/test.cjs` | All tables of two published commits |
| `databases.json` | `databases.py` | The tables that `../evidence` and `../language` leave out |

[`../evidence`](../evidence) and [`../language`](../language) are older answers of the same kind, about the projects of `replay.py`. `../search.json` has the results of 14 searches.

## Ask again

Needed only after a change to a fixture. It takes Node 24 and npm, no account and no server.

```sh
git worktree add -b spannercg ../reference 81d52de1b65946a29bb6f006cddd33e96178d35c
(cd ../reference && npm ci && npm run build)
export FREECG_REFERENCE=$PWD/../reference/dist/bin/codegraph.js
python -B baseline/polyglot.py --nix
```

With `FREECG_REFERENCE` the check asks the program, writes the file and then compares as usual. All files here were made this way, each with the script in the table. `decode.cjs` and `source-parity.cjs` need `node --liftoff-only`. Look at the difference before you commit it.
