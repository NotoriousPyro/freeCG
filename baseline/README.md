# Checks and measurements

The scripts here compare freeCG with compilers, with other tools and with SpannerCG, the TypeScript program that it started from.

- **Accuracy** against compilers: [accuracy](accuracy/README.md).
- **SpannerCG** is no longer in this repository. [saved](saved/README.md) has its answers and says how to ask it again.
- **Measurements** with a date or a commit in a document or a JSON file are not repeated by CI.

## Compare with the saved answers

From the root of the repository. CI runs the same on Windows ([workflow](../.github/workflows/freecg.yml)).

```sh
cargo build --manifest-path rust/Cargo.toml --release --locked --workspace --all-features --bins --examples
npm ci --prefix baseline --ignore-scripts
python baseline/databases.py
python -B baseline/replay.py
node baseline/decode.cjs --fallback
node baseline/source-parity.cjs
python -B baseline/source_graph.py --check-evidence
python -B baseline/polyglot.py --nix
python -B baseline/server_frameworks.py
python -B baseline/web_frameworks.py
python -B baseline/synthesizers.py
```

npm installs only the TypeScript compiler, which judges links between the pinned sources of SpannerCG.

## The two replays

`replay.py` makes two projects and lets freeCG index them, an uncommitted edit, and the result as a new project. Every row must be that of SpannerCG in [evidence](evidence) and [language](language).

- **evidence:** 50 cycles of 100 functions each, with one hub and one unused function per file. Seven more files cover Unicode, overloads, two calls in one line, Luau `require`, added, deleted and renamed files, and a definition that moves while its caller stays.
- **language:** `rust/extraction/fixtures/initial` and its edits, with syntax errors. For files that the native parser rejects, the saved extraction is used.
- Luau has a resolver of its own now. It must have every link of SpannerCG but the few that `replay.py` names, and can have more.

`databases.py` makes SQLite files from the same rows, for the tests of the reader, PostgreSQL and the search. `check-reader.py` compares each with what the Rust reader returns.

`evidence/raw.json` has the arguments, output, times and memory of the original runs, two for each project, and `report.json` the machine. SpannerCG ran from b4f30132ff1c80596efc96154861bfd3c344b17d with Node 26.14.0 and without its native kernel. Memory was sampled about every 10 ms, counts shared pages twice and can miss a short peak. The file cache of the system was not controlled. `verify.py` checks these results against each other.

## Large projects

`python baseline/large_project.py` makes a project of any size from invented Lean or TypeScript code, measures the time, peak memory and disk use of its index, also by phase, and compares two indexes row by row. Its first lines say how.
