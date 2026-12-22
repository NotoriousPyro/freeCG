# PostgreSQL integration tests

From the root after npm ci, install the test-only Windows binaries and driver.

```powershell
npm.cmd install --prefix node_modules/.pgtest --ignore-scripts --no-audit --no-fund @embedded-postgres/windows-x64@17.12.0-beta.19 pg@8.23.1
node rust/postgres/test.cjs
```

The runner creates a disposable PostgreSQL 17.12 cluster, with a random
password and port on IPv4 loopback. It runs the schema tests on version 001,
applies 002 to 004 and imports the checked-in normalized exports for both
fixtures as full copies. Migration 005 must then keep every generation. The importer supplies zero for omitted volatile timestamps.
The SQL assertions cover scope, foreign keys, duplicate sites, state
transitions and rollback. The Node driver is a test fixture only. Use
the schema's publication functions with a trusted writer. Access controls
and a supported Rust server are separate goals.

For Rust integration after generating the SQLite backups under baseline/evidence
and baseline/language, run the following commands. Use separate new output
directories for routine replays. The checked-in exports can also be used alone
by omitting --rust.

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-postgres --example check
node baseline/search.cjs baseline/evidence/0-sync.db baseline/search.json
node rust/postgres/test.cjs --restart --rust
```

The Rust path uses binary COPY for eight tables from a pinned SQLite v10
backup. It checks counts and publishes in one transaction. File modification
times can be fractional despite the SQLite INTEGER declaration. All 57
values survived the DOUBLE PRECISION round trip. A separate disposable edit
checks nonempty SCIP definitions, external references and a failed reference.

The Windows 17.12 run loaded 5,167 nodes and 15,116 edges in the edited graph.
The test checks stale publication, overlapping IDs in separate repositories,
old readers, immediate server stop and restart, rollback, and scoped discovery.
It compares all node slots and both edge directions including duplicates and
absent IDs. EXPLAIN ANALYZE for file:target.ts used nodes_pkey,
idx_edges_target_kind and idx_edges_source_kind. Larger batches may plan
differently. Direct reads only. No production authentication or TLS tested.

## Ordered search

The reference is baseline/search.json. Each query requests ten results.
SQLite matched 12 of 14 ordered ID lists and PostgreSQL matched 9.
The comparison covers IDs and order, not equality of native text scores.

* hub and isolated hit the limit with ties. Both Rust readers use the ID
  tie-break and agree with each other. The reference selects different IDs.
* cafe and café return the intended declaration in PostgreSQL. SQLite FTS5
  also matches g3_10 through its internal ID beginning function:cafe.
  The PostgreSQL vector excludes internal IDs.
* target caller returns the same four IDs. Native PostgreSQL ranking puts
  the import before caller.ts. SQLite puts caller.ts first.
* Both backends now include target.ts for target and correctly restrict
  target.ts to the file. The substring, typo and qualified identifier
  examples also pass. Fuzzy fallback can scan distinct names on misses.

## Incremental publication and recovery

Apply schema/002_publication_receipts.sql and then
schema/003_generation_indexes.sql, schema/004_delete_generations.sql and
schema/005_changed_rows.sql once after migration 001. Use
publish_incremental from the first publication of a repository. The writer
requires a complete resolved SQLite v10 input, a repository ID, an expected
revision (zero for a new repository), a fresh higher revision and an extractor
version. A legacy full import has no receipt and cannot be resumed by guessing
the previous state. Keep using the full importer for that repository until a
verified migration is available.

A row carries the first generation that has it (`since`) and the first that no
longer does (`until`). The transaction locks the publication pointer, checks
the visible receipt and compares the files whose hash differs from the newest
generation. It closes the rows that went away and uploads the new ones. Equal
links are counted, so duplicates survive. The newest generation can be one that
was rolled back. Rows that it ended then come back as new rows. Fingerprints cover content, extractor version and SCIP.
Per-file checks also cover actual graph rows, including unresolved references.
Receipt and publication commit together. If a connection drops, retry with
the original backup and identical parameters. A fresh rebuild can change
timestamps and is a different payload. A stale revision or a conflicting
payload fails. Inspect freecg_visible before choosing a new revision.

To restore a prior published generation, use freecg_rollback_publication
with the repository, current visible ID and prior ID. Abandoned IDs stay
reserved. Pin a new reader to the restored ID. Existing readers retain
their pinned data. Keep the old backup and receipt available for retries.

The Windows integration test injected a failure at the pointer update and
verified that neither staged rows nor a receipt survived. After retry, the
writer reused 5,161 of 5,167 nodes and 15,110 of 15,116 edges. It identified
three changed paths, two deletions and one unchanged caller for resolution.
The graph matched both edited and independently rebuilt SQLite databases
after an immediate PostgreSQL restart. A one-edge mutation with identical
source fingerprints was rejected as a conflicting replay.

The writer still reads the whole resolved index, and the open rows of the three
tables without a file column. It writes only what changed.

## Random generations

`check --generations` makes random edits, publications, repeated jobs,
rollbacks, deletions and prunes in three repositories of one database. It
publishes every graph a second time as the only generation of a repository of
its own. After each step all kept generations must equal those full copies in
every table and in every answer of the reader, with readers that were pinned
before and that keep asking during a publication. test.cjs runs it with --rust.
FREECG_SEED and FREECG_STEPS repeat a run or make it longer.
