# Goal 04 - positive CSR traversal results, SQLite remains the default

CSR matched the reference and reduced median warm traversal time across
all five synthetic cases by a factor of about 4.5 to 5.4 relative to Rust
SQLite. The benefit is workload dependent. Building and saving the snapshot
takes about 43 to 49 ms. Repeated deep walks recover that cost quickly.
Routine single-symbol lookups may never recover it between revisions.

Keep the prototype for repeated traversal. Measure actual query mixes,
rebuild rates, and incremental memory overhead before enabling it by default.
The Windows generation-pointer experiment below succeeded three times.
Replacing an actively mapped file in place failed three times. The Rust
prototype loads owned data and does not traverse a memory-mapped layout.
Recovery must always work without the snapshot.

## Reproduce on Windows

This needs the TypeScript reference, `walk.py` and `walk.cjs`. Commit
[bddd941](https://github.com/getfreecg/freeCG/tree/bddd9414d7b93a1f719efb6af4b762c0bcd5d1ca) is the last one that has them.

After the Goal 01 replay, with its dependencies and Node on PATH, run

```powershell
cargo build --release --locked --offline --manifest-path rust/Cargo.toml -p freecg-csr --example walk
python baseline/walk.py baseline/run-new baseline/run-new/walk.json
```

The checked-in walk.json uses nanoseconds. Each of four independent processes
builds the snapshot, saves it to staging, reloads and validates it against
every SQLite node and both adjacency lists. Initial and edited graphs alternate,
so a refresh is a complete rebuild. Each walk runs 101 times, alternating Rust
order. Discard the first timing. The pinned TypeScript GraphTraverser runs
separately against a disposable copy with identical IDs, directions and limits.
Cross-language signatures cover ordered node IDs, edge kinds, lines and columns
on the first iteration. Full Rust results are compared every iteration.

## Measured results

400 warm timings per cell. Median / nearest-rank p95 in microseconds.
Break-even rounds up mean build plus save divided by mean direct Rust query
time saved. It assumes the built reader remains resident. A restart also
costs a load. Nonpositive savings have no break-even.

| Query and depth | TypeScript | Rust SQLite | Rust CSR | Queries per rebuild |
|---|---:|---:|---:|---:|
| target callers 1 | 32.95 / 71.7 | 5.8 / 9.4 | 1.3 / 2.1 | 8864 |
| hub callers 1 | 136.45 / 268 | 177.5 / 265.6 | 37.2 / 60.5 | 311 |
| cycle callees 12 | 367.9 / 715 | 45.2 / 49.5 | 8.5 / 9.3 | 1239 |
| cycle callees 110 | 2941.05 / 5724.4 | 370 / 437.3 | 69.2 / 88.7 | 150 |
| isolated callees 1 | 22.5 / 42.3 | 0.9 / 1.0 | 0.2 / 0.3 | 65763 |

Building took 37.1 to 42.0 ms, saving 6.3 to 6.9 ms and loading 14.7 to
15.1 ms. Snapshots occupied about 3.15 MB. The combined Rust benchmark
peaked at 22.6 MB working set and sampled up to 15.1 MB private after the
walks. It holds SQLite and CSR together, so those figures cannot isolate CSR.

The 100-caller hub favored TypeScript over direct Rust by median latency.
An independent six-process-pair replay alternating order reproduced it
in all six pairs (independent/r04.json). Pooled medians were 129.60, 176.15
and 36.40 microseconds respectively. Investigate full node hydration and
the JSON attributes projection before deciding on another index. No causal
attribution yet. These are local warm walks on a synthetic graph.

## Scheduled for Goal 12 - paired CSR on and off

After the native CLI, MCP and sync paths are integrated, run the same
release build with traversal forced to direct reads and then forced to CSR.
Repeat separately for SQLite and PostgreSQL. Keep the storage, cache,
repository revision, query trace, traversal limits and edit sequence fixed
within each pair. Include the synthetic reference, freeCG itself and a
larger permitted repository. Alternate mode order across fresh processes.

Verify identical responses, site metadata, ordering and worktree isolation
before comparing timings. Record actual backend selection and count any
fallbacks. Include an existing snapshot, first use with no snapshot,
a one-file edit, simultaneous dirty worktrees and rebuild during queries.
Track snapshot build, save, load and refresh separately. Compare whole
sessions including startup and edits as well as warm per-query latency.

Report raw samples, p50, p95, throughput, errors, process private memory,
peak resident memory, mapped bytes and disk footprint. Separate server
and client costs. Distinguish fresh processes from cold OS caches. Compute
break-even using the measured mix and observed query counts per generation.
Keep direct reads when they win. Decide on opt-in, automatic selection or
default activation only after this replay. No such replay has run yet.

## PostgreSQL import diagnostic

Run node rust/postgres/test.cjs --skip-analyze then node rust/postgres/test.cjs
as described in rust/postgres/README.md. In separate sequential clusters the
four 15,116-edge loads took 12387, 12782, 26560 and 12246 ms before adding
ANALYZE nodes and 472, 510, 409 and 466 ms after. Node timing includes ANALYZE
in the second treatment. Both passed identical parity checks. See pg-before.txt
and pg-after.txt. These are transaction phases including a rollback and retry,
not independent benchmark samples or a server comparison.

## Windows publication follow-up

The limitation applies to replacement of the mapped file itself. A separate
experiment kept the old file mapped in Python while Rust built, validated
and renamed a new generation, then replaced a small current pointer. Three
consecutive updates succeeded. Another Rust process loaded the selected
generation and checked old.ts and added.ts. Old bytes remained unchanged.
This single-writer experiment does not establish durability across power
loss, multiple publishers, or safe reclamation while readers are starting.

```powershell
cargo build --release --offline --locked --manifest-path rust/Cargo.toml -p freecg-csr --example publish
python baseline/publish.py baseline/run-new
```

## Goal 06 decision - retain SQLite

Run python -m pip install --target node_modules/.baseline lmdb==1.7.5 then
python baseline/mutable.py baseline/run-mutable.json. The checked-in
mutable.json records four fresh processes per store in ABBA order twice.
The benchmark uses Python bindings, SQLite WAL with synchronous FULL and
LMDB with sync and metasync. Traversal is excluded from both. It loads
5,224 node and file-hash records from the initial export. Each process
checks 10,000 seeded hash reads then alternates 100 forward and reverse
16-key changes with two readers holding their initial views. Readers check
values, the writer verifies the final state, then writes 100 more batches
after the readers close. Both stores rejected the uncommitted batch after
a writer exited mid-transaction. LMDB also recovered from a full 1 MiB map
after explicit growth and retry.

| Observation | SQLite | LMDB |
|---|---:|---:|
| 10,000 hash reads, run range (ms) | 11.66 to 11.91 | 2.08 to 2.17 |
| Commit median / p95 (ms), 400 samples | 1.81 / 2.93 | 2.72 / 4.01 |
| Max sampled process private (MB) | 27.5 | 32.5 |
| First run logical bytes after close | 3,141,632 | 33,562,624 |

Logical LMDB length includes reserved map space. The files may be sparse.
Neither process memory nor logical length measures resident mapped pages.
Reader throughput varies with scheduling and the Python runtime. This is
evidence about the trace only. A Rust adapter, power loss and end-to-end
sync gains remain untested. No product dependency or default change.
