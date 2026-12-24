# Goal 07: PostgreSQL schema (rust/postgres/schema)

PostgreSQL migration and tests for the freeCG graph store, matching the v1
boundary in `rust/contracts` and the SQLite reference schema in
`rust/sqlite/schema.sql`. This directory contains SQL and tests only; no code here
connects to a database, and no database was contacted while writing it.

## Files

- `001_initial_schema.sql` - migration 001: full schema plus the repository /
  generation / publication model.
- `002` to `005` - later migrations, applied in order. Since 005 a generation
  stores only the rows that it changes. The head of that file explains how.
- `tests/harness.sql` - assertion helpers (`test_assert`, `test_assert_count`,
  `test_assert_sqlstate`).
- `tests/test_01_two_repository_isolation.sql` - two repositories in one
  database never share rows; cross-repository foreign keys are rejected.
- `tests/test_02_duplicates_and_immutable_generations.sql` - duplicate edges
  preserved; published generations reject all writes.
- `tests/test_03_publication_cas_and_rollback.sql` - atomic compare-and-swap
  publication, conflict on stale expected generation, publication rollback,
  staged-generation discard.
- `tests/test_05_changed_rows.sql` - what may be added, closed and deleted
  since migration 005. Tests 01 to 03 are for migration 001 alone.

## Applying the migration

```sh
psql -v ON_ERROR_STOP=1 -d <scratch_db> -f rust/postgres/schema/001_initial_schema.sql
```

The migration is a single transaction (`BEGIN` ... `COMMIT`), so a failure
leaves no partial schema. Applied versions are recorded in
`schema_migrations`.

## Running the tests

Each test runs in a transaction that is rolled back at the end, so the suite
is non-destructive and can run against a shared scratch database:

```sh
psql -v ON_ERROR_STOP=1 -d <scratch_db> -f rust/postgres/schema/001_initial_schema.sql
for t in rust/postgres/schema/tests/test_0[123]_*.sql; do
  psql -v ON_ERROR_STOP=1 -d <scratch_db> -f "$t" || exit 1
done
```

Any assertion failure aborts with `ON_ERROR_STOP` and a non-zero exit code.
Astra runs these shared tests against a real PostgreSQL; they have not been
executed locally in this worktree (no database connection was made).

## Mapping to rust/contracts and rust/sqlite/schema.sql

This describes migration 001. Migration 005 replaced the `generation` column of
the content tables with `since` and `until`, and the foreign keys to `nodes`
with checks of a whole statement in `freecg_guard_added()` and `freecg_publish()`.

- `View{repository, generation}` becomes the leading `(repository,
  generation)` key of every content table. Readers pin both columns:
  `WHERE repository = :repo AND generation = freecg_visible(:repo)`.
- Generations are immutable: content writes are only allowed while the
  generation is `staged`; `freecg_guard_generation()` raises `23514` on any
  write to a `published` or `rolled_back` generation.
- `Store.publish(staged, expected)` is `freecg_publish(repo, staged,
  expected)`: a single-statement compare-and-swap on the one-row-per-repo
  `publications` pointer. `expected = NULL` means "nothing published yet".
  A failed swap raises SQLSTATE `40001`, which the Rust store maps to
  `Error::Conflict`.
- Duplicate edges are preserved: unlike SQLite's `idx_edges_identity` +
  `INSERT OR IGNORE`, there is intentionally no unique constraint on
  `(source, target, kind, line, col)`. `edges.id` is a per-generation
  identity surrogate preserving insertion order.
- Rollback: `freecg_rollback_publication(repo, expected_visible, restore)`
  CAS-swaps the pointer back to an earlier published generation and
  tombstones the abandoned one; `freecg_discard_staged(repo, gen)` deletes the
  content of a never-published staged generation. Content is never edited
  in place - rollback only moves visibility. `freecg_prune(repo, keep)` deletes
  the rows of old generations and never those of the visible one.
- Dialect mapping: FTS5 + triggers become a stored generated `tsvector`
  column plus a GIN index; `lower(name)` stays an expression index;
  `WITHOUT ROWID` is dropped; `INTEGER` flags become `BOOLEAN`; timestamps
  stay `BIGINT` epoch milliseconds via `freecg_now_ms()`; JSON payloads stay
  `TEXT` for byte parity with the SQLite/Spanner stores; `AUTOINCREMENT`
  becomes `GENERATED ALWAYS AS IDENTITY`.

## Limitations

- Tests are written but were not executed here (no database available or
  contacted); syntax and semantics need a real PostgreSQL run by Astra.
- `freecg_now_ms()` uses wall-clock milliseconds; it is not monotonic.
- The `freecg.allow_admin` session-local switch exempts the administrative
  functions from the immutability guards; it is not a security boundary -
  protect it with ordinary database privileges.
