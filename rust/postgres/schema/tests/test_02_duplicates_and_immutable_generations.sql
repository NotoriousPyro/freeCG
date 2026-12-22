-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Goal 07 test: duplicate edges are preserved (unlike the SQLite
-- idx_edges_identity dedup, the v1 contracts require duplicates), and
-- published generations are immutable. Run with:
--   psql -v ON_ERROR_STOP=1 -f 001_initial_schema.sql \
--        -f tests/test_02_duplicates_and_immutable_generations.sql

BEGIN;
\ir harness.sql

SELECT freecg_register_repository('repo');
SELECT freecg_stage_generation('repo', 1);

INSERT INTO nodes (repository, generation, id, kind, name, qualified_name,
                   file_path, language, start_line, end_line, start_column,
                   end_column, updated_at)
VALUES ('repo', 1, 'a', 'function', 'a', 'r.a', 'f.ts', 'typescript', 1, 1, 0, 1, 1),
       ('repo', 1, 'b', 'function', 'b', 'r.b', 'f.ts', 'typescript', 2, 2, 0, 1, 1);

-- The exact same edge emitted twice must produce two rows: the contracts
-- preserve duplicate edges, so there is no unique identity constraint.
INSERT INTO edges (repository, generation, source, target, kind, line, col)
VALUES ('repo', 1, 'a', 'b', 'calls', 1, 0),
       ('repo', 1, 'a', 'b', 'calls', 1, 0),
       ('repo', 1, 'a', 'b', 'calls', NULL, NULL);
SELECT test_assert_count('edges', 'repository = ''repo'' AND generation = 1', 3,
    'duplicate edges preserved, including coordinate-less duplicates');
SELECT test_assert_count(
    'edges',
    'repository = ''repo'' AND generation = 1 AND source = ''a'' AND target = ''b'' AND kind = ''calls'' AND line IS NULL',
    1, 'coordinate-less duplicate counted separately from line/col duplicates');

INSERT INTO nodes (repository,generation,id,kind,name,qualified_name,file_path,language,
                   start_line,end_line,start_column,end_column,updated_at)
VALUES ('repo',1,'isolated','function','isolated','r.isolated','f.ts','typescript',3,3,0,1,1);

-- Publish generation 1 (first publication: expected NULL).
SELECT freecg_publish('repo', 1, NULL);
SELECT test_assert(freecg_visible('repo') = 1, 'generation 1 visible after publish');

-- A published generation is immutable: no inserts, updates or deletes.
SELECT test_assert_sqlstate(
    $$INSERT INTO nodes (repository, generation, id, kind, name, qualified_name,
        file_path, language, start_line, end_line, start_column, end_column, updated_at)
      VALUES ('repo', 1, 'c', 'function', 'c', 'r.c', 'f.ts', 'typescript', 3, 3, 0, 1, 1)$$,
    '23514', 'insert into published generation rejected');
SELECT test_assert_sqlstate(
    $$UPDATE nodes SET name = 'x' WHERE repository = 'repo' AND generation = 1 AND id = 'a'$$,
    '23514', 'update of published generation rejected');
SELECT test_assert_sqlstate(
    $$DELETE FROM edges WHERE repository = 'repo' AND generation = 1$$,
    '23514', 'delete from published generation rejected');

-- The generation state itself is terminal: published cannot be re-staged.
SELECT test_assert_sqlstate(
    $$UPDATE generations SET state = 'staged' WHERE repository = 'repo' AND generation = 1$$,
    '23514', 'published generation cannot be re-staged');

-- A staged generation 2 may still be written while 1 is published.
SELECT freecg_stage_generation('repo', 2);
INSERT INTO nodes (repository, generation, id, kind, name, qualified_name,
                   file_path, language, start_line, end_line, start_column,
                   end_column, updated_at)
VALUES ('repo', 2, 'a', 'function', 'a2', 'r.a2', 'f.ts', 'typescript', 1, 1, 0, 1, 2);
SELECT test_assert_count('nodes', 'repository = ''repo'' AND generation = 2', 1,
    'staged generation 2 accepts writes while generation 1 is published');

SELECT test_assert_sqlstate(
    $$UPDATE nodes SET generation=2, id='moved' WHERE repository='repo' AND generation=1 AND id='isolated'$$,
    '23514', 'rows cannot be moved out of a published generation');
SELECT test_assert_sqlstate(
    $$SELECT freecg_rollback_publication('repo',1,1)$$,
    '40001', 'cannot tombstone the current generation while retaining its pointer');
ROLLBACK;
