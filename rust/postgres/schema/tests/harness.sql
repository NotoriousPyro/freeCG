-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Shared assertion helpers for the Goal 07 SQL tests. Loaded by each test
-- script before its assertions. Tests are expected to run inside a
-- transaction that is rolled back at the end, so they leave no data behind.

CREATE OR REPLACE FUNCTION test_assert(p_cond BOOLEAN, p_msg TEXT) RETURNS VOID
LANGUAGE plpgsql AS $$
BEGIN
    IF p_cond IS NOT TRUE THEN
        RAISE EXCEPTION 'ASSERTION FAILED: %', p_msg USING ERRCODE = 'P0001';
    END IF;
END $$;

CREATE OR REPLACE FUNCTION test_assert_count(
    p_table TEXT, p_where TEXT, p_expected BIGINT, p_msg TEXT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_actual BIGINT;
BEGIN
    EXECUTE format('SELECT count(*) FROM %I WHERE %s', p_table, p_where) INTO v_actual;
    IF v_actual <> p_expected THEN
        RAISE EXCEPTION 'ASSERTION FAILED: % (expected %, got % in %I WHERE %s)',
            p_msg, p_expected, v_actual, p_table, p_where USING ERRCODE = 'P0001';
    END IF;
END $$;

-- Expect the statement to fail with the given SQLSTATE.
CREATE OR REPLACE FUNCTION test_assert_sqlstate(
    p_stmt TEXT, p_sqlstate TEXT, p_msg TEXT) RETURNS VOID
LANGUAGE plpgsql AS $$
BEGIN
    BEGIN
        EXECUTE p_stmt;
        RAISE EXCEPTION 'ASSERTION FAILED: % (statement succeeded but % was expected)',
            p_msg, p_sqlstate USING ERRCODE = 'P0001';
    EXCEPTION WHEN OTHERS THEN
        IF SQLSTATE <> p_sqlstate THEN
            RAISE EXCEPTION 'ASSERTION FAILED: % (expected SQLSTATE %, got %: %)',
                p_msg, p_sqlstate, SQLSTATE, SQLERRM USING ERRCODE = 'P0001';
        END IF;
    END;
END $$;
