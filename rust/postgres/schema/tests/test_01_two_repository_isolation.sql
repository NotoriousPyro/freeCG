-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Goal 07 test: two-repository isolation. Two repositories in one database
-- must never see each other's rows, and a cross-repository foreign key must
-- be impossible. Run with:
--   psql -v ON_ERROR_STOP=1 -f 001_initial_schema.sql \
--        -f tests/test_01_two_repository_isolation.sql

BEGIN;
\ir harness.sql

SELECT freecg_register_repository('repo-a');
SELECT freecg_register_repository('repo-b');
SELECT freecg_stage_generation('repo-a', 1);
SELECT freecg_stage_generation('repo-b', 1);

-- Same node id in both repositories: both rows must coexist.
INSERT INTO nodes (repository, generation, id, kind, name, qualified_name,
                   file_path, language, start_line, end_line, start_column,
                   end_column, updated_at)
VALUES ('repo-a', 1, 'n1', 'function', 'alpha', 'a.alpha', 'a.ts', 'typescript', 1, 1, 0, 1, 1),
       ('repo-b', 1, 'n1', 'function', 'beta',  'b.beta',  'b.ts', 'typescript', 5, 5, 0, 1, 1),
       ('repo-b', 1, 'only-b', 'function', 'gamma', 'b.gamma', 'b.ts', 'typescript', 9, 9, 0, 1, 1);

SELECT test_assert_count('nodes', 'repository = ''repo-a''', 1, 'repo-a sees exactly its own node');
SELECT test_assert_count('nodes', 'repository = ''repo-b''', 2, 'repo-b sees exactly its own nodes');
SELECT test_assert(
    (SELECT name FROM nodes WHERE repository = 'repo-a' AND generation = 1 AND id = 'n1') = 'alpha',
    'repo-a row is alpha, not leaked from repo-b');
SELECT test_assert(
    (SELECT name FROM nodes WHERE repository = 'repo-b' AND generation = 1 AND id = 'n1') = 'beta',
    'repo-b row is beta, not leaked from repo-a');

-- Edges are isolated the same way, including the shared id namespace.
INSERT INTO edges (repository, generation, source, target, kind, line, col)
VALUES ('repo-a', 1, 'n1', 'n1', 'calls', 1, 0),
       ('repo-b', 1, 'n1', 'n1', 'calls', 9, 9);
SELECT test_assert_count('edges', 'repository = ''repo-a''', 1, 'repo-a edge count isolated');
SELECT test_assert_count('edges', 'repository = ''repo-b''', 1, 'repo-b edge count isolated');
SELECT test_assert(
    (SELECT line FROM edges WHERE repository = 'repo-b' AND generation = 1) = 9,
    'repo-b edge row intact, not clobbered by repo-a');

-- A cross-repository edge must fail the composite foreign key: 'only-b'
-- exists only in repo-b, so repo-a cannot reference it.
SELECT test_assert_sqlstate(
    $$INSERT INTO edges (repository, generation, source, target, kind)
       VALUES ('repo-a', 1, 'n1', 'only-b', 'calls')$$,
    '23503', 'cross-repository edge target rejected by composite FK');

-- Generation numbers are per repository: both repos may use generation 1.
SELECT test_assert(
    (SELECT count(*) FROM generations) = 2,
    'same generation number allowed in two repositories');

ROLLBACK;
