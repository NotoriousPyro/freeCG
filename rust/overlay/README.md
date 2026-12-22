# Shared local graph

Enable the native feature on freecg-overlay. The checkout module is
experimental. See ../extraction/README.md for the language inventory and fixture coverage. The kernel
and resolver support a subset of their semantics. Keep the TypeScript
reference available for inputs outside verified coverage.

## Lifecycle

1. Supply an existing private local cache directory outside all checkouts,
   an unused private backup path outside that directory and the repository,
   and a configuration identifying the extractor and resolution version.
   Change the configuration when those semantics change.
2. Call checkout::bootstrap for the chosen baseline checkout. The first
   writer reads the exact HEAD tree using Git plumbing, hashes the raw
   committed blobs, extracts and resolves the slice, and writes the existing
   SQLite schema. It validates the backup before immutable publication.
   The caller owns the separate backup. Subsequent hits use the published
   copy. Local edits and untracked files never enter the committed baseline.
3. Call Checkout::open with the desired checkout and the baseline checkout.
   A matching HEAD gets its own cached baseline if available. Otherwise
   the fallback must be from the same clone. Differences are computed from
   actual bytes, so checkout filters and line endings may cause extra work.
4. Call sync and retain the returned Snapshot for the full query. Use its
   reader and IDs together. The entire View identifies a generation. Its
   numeric component alone cannot identify a private checkout. Rediscover
   on WrongView and retry after concurrent edits on Conflict.

## Recovery and scope

A clean checkout reads the baseline directly. Dirty views use a separate
WAL database per checkout. Each transaction writes replacement nodes,
tombstones, both adjacency directions and a checksum. Older readers keep
their SQLite read transactions. A matching view reopens after a process
restart. A mismatched checksum rebuilds the delta. A private database
that cannot be opened for writing can fall back to memory. Check the
volatile flag. Unsafe paths and unverifiable baselines fail closed.
The system assumes a trusted cache directory and cooperating writers.
There is no automatic eviction of old extraction records.

## Commits and branches

A baseline is a whole database, so `Checkout::attach` writes one only if it has to.
It takes the baseline of HEAD, else the nearest one of the same clone and extraction
settings, compared by Git blob IDs. The files that differ become part of the private
delta, as uncommitted edits do. `Checkout::follow` does the same in a running process
and keeps the open baseline. A new baseline is built if there is none, if the settings
or the extractor changed, or if more than 5% of the files (and more than 20) differ.
A new database is moved into the cache, not copied.

The delta is keyed by content, not by commit: a commit of the edits in view writes
nothing. Another view rewrites only the rows that differ.

Each worktree notes its baseline (`worktree-*.uses`). Opening a checkout removes the
baselines of the clone that no existing worktree uses. Every reader holds a shared lock
(`.use`), and a locked baseline stays. A baseline of a live worktree's HEAD also stays,
because older versions leave no note.

Nodes, links, file lists, counts and run-time names equal those of a full build, see
`tests/commits.rs`. Full-text scores of replaced symbols use the word statistics of the
baseline, so the order of nearly equal search results can differ, as after an edit.

| TypeORM, 3,660 files | Before | After |
|---|---:|---:|
| First index | 392 MB written | 277 MB |
| Commit of one file | 231 MB | 0.1 MB |
| Commit of ten files | 231 MB | 0.6 MB |
| Commit of the edits in view | 231 MB | 0 MB |
| 14 real commits in a row, average | 231 MB | 2.4 MB |

The extraction cache is keyed by clone, configuration, path and bytes.
A rename may require fresh extraction because paths enter symbol IDs.
Git enumeration and source hashing still scan the selected inventory.
A changed snapshot rebuilds resolution across the decoded files, then
compares the full graph. No incremental latency or memory advantage is
established. This implementation materializes both adjacency directions.

The native bootstrap uses schema.sql version 1 and zero timestamps for Git
objects. It supports graph reads and the schema's FTS triggers. It does
not populate prompt vocabulary or SCIP data and does not mark the index
as a completed v10 CI export. A malformed source returns Unsupported.
Callers still need to route unsupported input to the reference. Search
over combined overlays and native CLI cutover remain separate work.

## Verification

From the repository root with the reference built, run

```powershell
cargo build --release --locked --manifest-path rust/Cargo.toml -p freecg-overlay --features native --examples
python baseline/worktrees.py
cargo test --release --locked --manifest-path rust/Cargo.toml --workspace --all-features
```

The Windows fixture compares baseline and edited graphs to independent
TypeScript indexes. See ../../baseline/README.md for the test sequence.
