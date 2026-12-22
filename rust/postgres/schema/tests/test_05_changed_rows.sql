-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Rules of migration 005. Needs migrations 001 to 005 and runs in a
-- transaction that is rolled back.

BEGIN;
\ir harness.sql

CREATE FUNCTION test_node(p_generation BIGINT, p_id TEXT, p_name TEXT) RETURNS VOID LANGUAGE sql AS $$
    INSERT INTO nodes(repository, since, id, kind, name, qualified_name, file_path, language,
                      start_line, end_line, start_column, end_column, updated_at)
    VALUES ('t', p_generation, p_id, 'function', p_name, p_name, 'f.ts', 'typescript', 1, 1, 0, 1, 0)
$$;
CREATE FUNCTION test_names(p_generation BIGINT) RETURNS TEXT LANGUAGE sql AS $$
    SELECT coalesce(string_agg(name, ' ' ORDER BY name), '') FROM nodes
    WHERE repository = 't' AND since <= p_generation AND until > p_generation
$$;

SELECT freecg_register_repository('t');
SELECT freecg_stage_generation('t', 1);
SELECT test_node(1, 'a', 'a1'), test_node(1, 'b', 'b1');
INSERT INTO edges(repository, since, source, target, kind) VALUES ('t', 1, 'a', 'b', 'calls'), ('t', 1, 'a', 'b', 'calls');
SELECT test_assert_count('edges', 'repository = ''t''', 2, 'equal links are two rows');

-- What a generation may contain.
SELECT test_assert_sqlstate($$INSERT INTO edges(repository, since, source, target, kind) VALUES ('t', 1, 'a', 'x', 'calls')$$,
    '23503', 'a link needs its target');
SELECT test_assert_sqlstate($$INSERT INTO edges(repository, since, source, target, kind) VALUES ('t', 1, 'x', 'a', 'calls')$$,
    '23503', 'a link needs its source');
SELECT test_assert_sqlstate($$INSERT INTO unresolved_refs(repository, since, from_node_id, reference_name, reference_kind, line, col)
    VALUES ('t', 1, 'x', 'n', 'calls', 1, 0)$$, '23503', 'a reference needs its symbol');
SELECT test_assert_sqlstate($$SELECT test_node(1, 'a', 'again')$$, '23505', 'a symbol has one open version');
SELECT test_assert_sqlstate($$INSERT INTO name_segment_vocab(repository, since, until, segment, name) VALUES ('t', 1, 2, 's', 'n')$$,
    '23514', 'a new row is open');

-- One staged generation at a time, and numbers go up.
SELECT test_assert_sqlstate($$SELECT freecg_stage_generation('t', 2)$$, '40001', 'one staged generation');
SELECT freecg_publish('t', 1, NULL);
SELECT test_assert_sqlstate($$SELECT freecg_stage_generation('t', 1)$$, '40001', 'a number is used once');
SELECT test_assert_sqlstate($$SELECT freecg_stage_generation('t', 0)$$, '40001', 'numbers go up');

-- Published rows change in one way only: a staged generation closes them.
SELECT test_assert_sqlstate($$SELECT test_node(1, 'c', 'c1')$$, '23514', 'no new rows');
SELECT test_assert_sqlstate($$UPDATE nodes SET until = 2 WHERE repository = 't'$$, '23514', 'nothing is staged');
SELECT test_assert_sqlstate($$DELETE FROM nodes WHERE repository = 't'$$, '23514', 'no deletion');
SELECT freecg_stage_generation('t', 2);
SELECT test_assert_sqlstate($$UPDATE nodes SET name = 'x' WHERE repository = 't'$$, '23514', 'no other change');
SELECT test_assert_sqlstate($$UPDATE nodes SET until = 2, name = 'x' WHERE repository = 't'$$, '23514', 'nor along with it');
SELECT test_assert_sqlstate($$UPDATE nodes SET until = 3 WHERE repository = 't'$$, '23514', 'another generation');
SELECT test_assert_sqlstate($$UPDATE nodes SET until = 1 WHERE repository = 't'$$, '23514', 'before it began');
UPDATE nodes SET until = 2 WHERE repository = 't' AND id = 'b';
SELECT test_assert_sqlstate($$UPDATE nodes SET until = 9223372036854775807 WHERE repository = 't' AND id = 'b'$$,
    '23514', 'a closed row stays closed');
SELECT test_assert_sqlstate($$SELECT freecg_publish('t', 2, 1)$$, '23503', 'links to a symbol that ended');
SELECT test_node(2, 'b', 'b2');
SELECT freecg_publish('t', 2, 1);
SELECT test_assert(test_names(1) = 'a1 b1' AND test_names(2) = 'a1 b2', 'each generation has its rows');

-- A rolled back generation is the tip until it is deleted. Then the rows that
-- it ended are open again.
SELECT freecg_rollback_publication('t', 2, 1);
SELECT test_assert(test_names(1) = 'a1 b1' AND test_names(2) = 'a1 b2', 'a rollback changes no rows');
SELECT test_assert_sqlstate($$DELETE FROM generations WHERE repository = 't'$$, '23503', 'a generation with rows stays');
SELECT freecg_delete_generation('t', 2);
SELECT test_assert(test_names(1) = 'a1 b1', 'the first generation is intact');
SELECT test_assert_count('nodes', 'repository = ''t'' AND until = 9223372036854775807', 2, 'and open');
SELECT test_assert_count('nodes', 'repository = ''t''', 2, 'and alone');
SELECT test_assert_sqlstate($$SELECT freecg_stage_generation('t', 2)$$, '40001', 'a deleted number is spent');

-- So does a staged one that is discarded.
SELECT freecg_stage_generation('t', 5);
UPDATE edges SET until = 5 WHERE repository = 't';
UPDATE nodes SET until = 5 WHERE repository = 't' AND id = 'b';
SELECT freecg_discard_staged('t', 5);
SELECT test_assert_count('edges', 'repository = ''t'' AND until = 9223372036854775807', 2, 'discarded');
SELECT test_assert(test_names(1) = 'a1 b1', 'nothing is lost');

-- A generation in the middle takes only the rows that no other one has.
SELECT freecg_stage_generation('t', 6);
UPDATE nodes SET until = 6 WHERE repository = 't' AND id = 'b';
SELECT test_node(6, 'b', 'b6'), test_node(6, 'c', 'c6');
SELECT freecg_publish('t', 6, 1);
SELECT freecg_stage_generation('t', 7);
UPDATE nodes SET until = 7 WHERE repository = 't' AND name = 'b6';
SELECT test_node(7, 'b', 'b7');
SELECT freecg_publish('t', 7, 6);
SELECT freecg_delete_generation('t', 6);
SELECT test_assert(test_names(1) = 'a1 b1' AND test_names(7) = 'a1 b7 c6', 'the neighbours are intact');
SELECT test_assert_count('nodes', 'repository = ''t'' AND name = ''b6''', 0, 'its own row is gone');
SELECT test_assert(ARRAY(SELECT freecg_prune('t', 1)) = ARRAY[1::BIGINT], 'prune');
SELECT test_assert_count('nodes', 'repository = ''t''', 3, 'only the visible rows are left');

-- A search for misspelled names needs nothing but the index.
SET LOCAL enable_seqscan = off;
SET LOCAL enable_bitmapscan = off;
SET LOCAL enable_indexscan = off;
DO $$
DECLARE plan JSON;
BEGIN
    EXECUTE 'EXPLAIN (FORMAT JSON) SELECT DISTINCT name FROM nodes
        WHERE repository = ''t'' AND since <= 7 AND until > 7' INTO plan;
    PERFORM test_assert(plan::text LIKE '%Index Only Scan%nodes_by_name%', 'names come from the index');
END $$;

ROLLBACK;
