# Migration record

This is a record of the first steps. Commands that need the TypeScript
reference, `scripts/kernel-parity.mjs` or `baseline/search.cjs` run at commit
[81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c), the last one that has them.
[baseline/README.md](README.md) has the present commands.

## Additional checks

After replay, use the local SQLite backups for the isolated Rust comparison.
Run the following from the worktree root on Windows.

```powershell
cargo test --release --locked --offline --manifest-path rust/Cargo.toml
python baseline/check-reader.py baseline/run-new
python baseline/probe.py baseline/run-new baseline/run-new/probe.json
python baseline/replay.py baseline/run-language --language
python baseline/check-reader.py baseline/run-language --language
```

Fetch the locked crates before using offline mode on a new machine. The ignored
parity test is invoked explicitly by check-reader.py. It compares Rust node
fields and complete adjacency in both directions to the Python export. Python
separately verifies the file and unresolved tables. Tests cover four parallel
readers and a cycle of length 100. The recorded sqlite.json probe holds one
reader per process, verifies both returned caller names, and measures open,
first call and 100 warm calls across ten starts. Private bytes are sampled
after queries with the connection alive. Peak working set comes from Windows.
Opening a copied database does not evict OS pages. No CLI ranking, name lookup
or output formatting is included. These measurements cannot demonstrate an
end-to-end speedup.

The language variant consumes rust/extraction/fixtures, checks each replay
against its semantic expectations and compares sync to fresh. The recorded
language/ exports include three unresolved references in each state.

## Worktree and kernel checks

```powershell
cargo test --workspace --locked --release --manifest-path rust/Cargo.toml
cargo build --release --locked --manifest-path rust/Cargo.toml -p freecg-overlay --features native --examples
python baseline/worktrees.py
cargo test --manifest-path codegraph-kernel/Cargo.toml --no-default-features --locked --lib
cargo build --manifest-path codegraph-kernel/Cargo.toml --locked
Copy-Item codegraph-kernel/target/debug/codegraph_kernel.dll codegraph-kernel/target/debug/test.node
$env:SPANNERCG_KERNEL_PATH = "$PWD\codegraph-kernel\target\debug\test.node"
node scripts/kernel-parity.mjs rust/extraction/fixtures/initial rust/extraction/fixtures/edits
```

The last command intentionally reports the upstream deferral threshold
failure on this adversarial sample. Two of 14 inputs contain deliberate syntax
errors. Only broken.ts and broken.luau deferred. All 12 remaining files
matched. A diagnostic rerun with --max-deferral 0.143 passed. The original
10% threshold is unchanged. Upstream compilation required qualifying 14
environment lookups as std::env::var. The upstream Windows parity runner also
needed file URLs for dynamic imports. 

## Worktree recovery

The harness creates a disposable repository and two linked worktrees. It
builds a native SQLite baseline from the four committed TypeScript files
while an extra source is present on disk. The independent TypeScript clean
index supplies expected nodes and edges. The native test runs before the
harness places any TypeScript database in the linked worktrees.

The native process parses four files once. Clean linked checkouts parse
zero. Concurrent edits to target.ts plus deletion on the left and rename
on the right parse one and two files respectively. Both views match
independent fresh indexes for every node, attribute and incoming and outgoing
edge including site metadata. A second process opens each with zero parses.
The harness tests an untracked file while holding a pinned reader, a malformed
file, a committed branch change, a branch switch, dirty reset and more than
64 KiB of Git path output. A changed delta record triggers a rebuild. A bad
SQLite header triggers an in-memory rebuild without replacing the file.

The separate conflicts example still checks the narrower invalidation
algorithm against the TypeScript sync oracle. Given complete changed paths
it compares six of nine base nodes and matches the full delta. Its 12,288
and 20,480 byte delta sizes exclude the base and oracle copies. The native
checkout path uses full graph comparison until resolver impact is complete.
See ../rust/overlay/README.md for limitations.

## Native extraction and ranked search

After building the reference and generating the fixture databases above, run

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-extraction --examples
node baseline/decode.cjs
node baseline/search.cjs baseline/evidence/0-sync.db baseline/search.json
```

The v16 decoder matched 103 samples across the smoke cases and edit fixtures.
Twelve languages and two malformed inputs deferred to the reference. The resolver test
uses WASM fallback for malformed files. The initial graph had 29 nodes, 26
edges and three unresolved references. After edits both incremental and fresh
graphs had 29 nodes, 25 edges and three unresolved references. The test
compares symbol IDs, edge sites and unresolved references beyond these counts.
Resolution still runs across the fixture map. For ranked results and server
replay see ../rust/postgres/README.md.
