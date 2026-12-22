-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Goal 07 test: atomic compare-and-swap publication and publication rollback.
-- Run with:
--   psql -v ON_ERROR_STOP=1 -f 001_initial_schema.sql \
--        -f tests/test_03_publication_cas_and_rollback.sql

BEGIN;
\ir harness.sql

SELECT freecg_register_repository('repo');
SELECT freecg_stage_generation('repo', 1);
SELECT freecg_stage_generation('repo', 2);
SELECT freecg_stage_generation('repo', 3);

-- First publication swaps NULL -> 1.
SELECT freecg_publish('repo', 1, NULL);
SELECT test_assert(freecg_visible('repo') = 1, 'first publish with expected NULL succeeds');

-- A stale first-publish attempt (expected NULL again) must conflict.
SELECT test_assert_sqlstate(
    $$SELECT freecg_publish('repo', 2, NULL)$$,
    '40001', 'first-publish CAS fails once something is visible');

-- A stale expected generation must conflict and leave the pointer unchanged.
SELECT test_assert_sqlstate(
    $$SELECT freecg_publish('repo', 3, 2)$$,
    '40001', 'stale expected generation conflicts (Error::Conflict)');
SELECT test_assert(freecg_visible('repo') = 1, 'pointer unchanged after failed CAS');
SELECT test_assert(
    (SELECT state FROM generations WHERE repository = 'repo' AND generation = 3) = 'staged',
    'conflicting staged generation 3 remains staged');

-- The correct expected value succeeds atomically.
SELECT freecg_publish('repo', 2, 1);
SELECT test_assert(freecg_visible('repo') = 2, 'publish 2 with expected 1 succeeds');
SELECT test_assert(
    (SELECT state FROM generations WHERE repository = 'repo' AND generation = 2) = 'published',
    'generation 2 is now immutable');

-- Publishing an already published or unknown generation conflicts.
SELECT test_assert_sqlstate(
    $$SELECT freecg_publish('repo', 2, 2)$$,
    '40001', 're-publishing a published generation conflicts');
SELECT test_assert_sqlstate(
    $$SELECT freecg_publish('repo', 99, 2)$$,
    '40001', 'publishing an unknown generation conflicts');

-- Publication rollback: CAS the pointer from 2 back to 1, tombstoning 2.
SELECT freecg_rollback_publication('repo', 2, 1);
SELECT test_assert(freecg_visible('repo') = 1, 'rollback restores generation 1 as visible');
SELECT test_assert(
    (SELECT state FROM generations WHERE repository = 'repo' AND generation = 2) = 'rolled_back',
    'abandoned generation 2 tombstoned');
SELECT test_assert(
    (SELECT state FROM generations WHERE repository = 'repo' AND generation = 1) = 'published',
    'restored generation 1 still published and immutable');

-- A stale rollback (wrong expected visible) conflicts.
SELECT test_assert_sqlstate(
    $$SELECT freecg_rollback_publication('repo', 2, 1)$$,
    '40001', 'stale rollback conflicts');
SELECT test_assert(freecg_visible('repo') = 1, 'pointer unchanged after failed rollback');

-- Rolling back to a non-published generation is rejected.
SELECT test_assert_sqlstate(
    $$SELECT freecg_rollback_publication('repo', 1, 3)$$,
    '40001', 'cannot roll back to a staged generation');

-- Discarding a staged generation removes its content and tombstones it.
INSERT INTO nodes (repository, generation, id, kind, name, qualified_name,
                   file_path, language, start_line, end_line, start_column,
                   end_column, updated_at)
VALUES ('repo', 3, 'x', 'function', 'x', 'r.x', 'f.ts', 'typescript', 1, 1, 0, 1, 3);
SELECT freecg_discard_staged('repo', 3);
SELECT test_assert_count('nodes', 'repository = ''repo'' AND generation = 3', 0,
    'discarded staged generation has no content rows');
SELECT test_assert(
    (SELECT state FROM generations WHERE repository = 'repo' AND generation = 3) = 'rolled_back',
    'discarded generation tombstoned');

-- Discarding a published generation is rejected.
SELECT test_assert_sqlstate(
    $$SELECT freecg_discard_staged('repo', 1)$$,
    '23514', 'published generation cannot be discarded');

ROLLBACK;
