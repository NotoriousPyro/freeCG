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
because older versions leave no note. That does not hold for one with facts of a Lean build.

Nodes, links, file lists, counts and run-time names equal those of a full build, see
`tests/commits.rs`. Full-text scores of replaced symbols use the word statistics of the
baseline, so the order of nearly equal search results can differ, as after an edit.

### Lean builds

The Lean compiler writes an `.ilean` for each module, in a directory that Git ignores. So one
commit has several graphs: with no build, or with different ones. The inventory tells them
apart. The entry of a file that has fitting facts is its digest with a mark, `+` or `~` and
the hash of the `.ilean` that Lake recorded. Parsed files, views and baselines use the entry
as their key, and a baseline with facts also has a digest of all of them in its identity
(`IdentityKey.build`). Without a build all keys are the ones of before. Worktrees with
different builds share a cache and never each other's facts, and equal ones share a baseline.

A scan looks at the size and time of the `.trace` of each Lean file and reads only those that
changed. What they said is kept in `builds-*.json` next to the overlays, so a new process does
not read them all. The `.ilean` itself is read when its file is parsed, and must have the
recorded hash. A few new facts are a difference to the baseline, as an edit is. If more than
one in 20 files got others, the checkout is opened again with a new baseline, but not while
Lake still writes: only after a minute without a new trace. The view of a commit
(`committed`) uses no facts, so it is the same everywhere. In a built project it needs a
baseline of its own.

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

## After an edit

An open `Checkout` keeps the decoded files of its last view, so the next one
parses only what changed. All references are then resolved again, on several
threads. No link is carried over from an earlier view. A new declaration can
change links in files that never named it, so there is nothing to invalidate.

The new graph is compared with digests of the baseline: one per node, and one
sum per edge list. Lists have a total order, so equal sums mean equal lists.
Only what differs is written. The baseline is read once per process, at the
first edit. This and decoding all files make that edit slower than later ones.
The decoded files stay in memory. For VS Code (17,000 files) that is about
1.3 GB after the first edit, and nothing before it.

A second scan runs next to the work and must find the inventory of the first.
Content is only used if it has the digest of that inventory.

`tests/incremental.rs` applies random edits to a small repository and compares
every view with a fresh index. For real repositories run

```powershell
cargo build --release --manifest-path rust/Cargo.toml -p freecg-overlay --all-features --example differential
python baseline/differential.py rust/target/release/examples/differential.exe SCRATCH --steps 150 REPO...
```

It edits a checkout and a linked worktree with one cache, restarts, switches
commits and lets a second reader open the same checkout at the same time.

The native bootstrap uses schema.sql version 1 and zero timestamps for Git
objects. It supports graph reads and the schema's FTS triggers. It does
not populate prompt vocabulary or SCIP data and does not mark the index
as a completed v10 CI export. A malformed source returns Unsupported.
Callers still need to route unsupported input to the reference. Search
over combined overlays and native CLI cutover remain separate work.

## Keep links between edits

Only large Lean projects are linked in part after an edit. This is the design for
scripts. It is not built, because no step of it is both safe and small.

A later edit of VS Code took 4.0 s: scan 0.4 s, tables by name 0.2 s, link the
calls 2.4 s, links that follow from others 0.5 s, routes 0.3 s, compare 0.2 s.
The first edit also reads all files again, about 1 s.

- Imports do not limit what an edit reaches. In VS Code nearly every file
  imports nearly every other one through a few steps.
- Changed names alone are too coarse. Thousands of files call `get` or `dispose`.
- So each file has to keep what it asked: files by content, modules by path and
  names by query, each with a hash of the answer. After an edit only questions
  about changed files, paths and names are asked again. A file with the same
  answers keeps its links.
- Node ids contain lines. A new line at the top of a file changes the ids below
  it, so links need targets by name and order, or a step that renames them.
- Threads share types that the checker found from several files. Each such result
  must carry its own questions. If one is forgotten, the graph is wrong.
- Links that follow from others and routes read the links of all files. They need
  the same, or stay as they are.

The random edits above would have to run with at least two parts of scripts, and
with a mode that links everything too and compares.

## Verification

From the repository root with the reference built, run

```powershell
cargo build --release --locked --manifest-path rust/Cargo.toml -p freecg-overlay --features native --examples
python baseline/worktrees.py
cargo test --release --locked --manifest-path rust/Cargo.toml --workspace --all-features
```

The Windows fixture compares baseline and edited graphs to independent
TypeScript indexes. See ../../baseline/README.md for the test sequence.
