-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Every generation is a full copy, and nothing could delete one. These
-- functions run with the rights of the caller, so only the owner of the
-- tables can use them. The row in generations stays: its number is spent.
BEGIN;
CREATE FUNCTION freecg_delete_generation(p_repository TEXT, p_generation BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_visible BIGINT;
    v_state TEXT;
BEGIN
    -- The same lock as a publication or rollback, so neither can bring the
    -- generation back while its rows go.
    SELECT visible_generation INTO v_visible FROM publications
    WHERE repository = p_repository FOR UPDATE;
    IF v_visible = p_generation THEN
        RAISE EXCEPTION 'generation % of repository % is visible', p_generation, p_repository
            USING ERRCODE = '23514';
    END IF;
    SELECT state INTO v_state FROM generations
    WHERE repository = p_repository AND generation = p_generation FOR UPDATE;
    IF v_state IS NULL OR v_state NOT IN ('published', 'rolled_back') THEN
        RAISE EXCEPTION 'generation % of repository % cannot be deleted (state=%)',
            p_generation, p_repository, coalesce(v_state, 'absent')
            USING ERRCODE = '23514';
    END IF;
    -- Only rows of a staged generation may be deleted. No one else sees this
    -- state, because it is gone again when the transaction ends.
    PERFORM set_config('freecg.allow_admin', 'on', true);
    UPDATE generations SET state = 'staged'
    WHERE repository = p_repository AND generation = p_generation;
    PERFORM set_config('freecg.allow_admin', 'off', true);
    DELETE FROM publication_receipts WHERE repository = p_repository AND generation = p_generation;
    PERFORM freecg_discard_staged(p_repository, p_generation);
END $$;

-- Keep the visible generation and the p_keep - 1 published before it.
-- Returns the generations whose rows were deleted.
CREATE FUNCTION freecg_prune(p_repository TEXT, p_keep INT) RETURNS SETOF BIGINT
LANGUAGE plpgsql AS $$
DECLARE
    v_visible BIGINT;
    v_generation BIGINT;
BEGIN
    IF p_keep IS NULL OR p_keep < 1 THEN
        RAISE EXCEPTION 'keep at least one generation' USING ERRCODE = '22023';
    END IF;
    SELECT visible_generation INTO v_visible FROM publications
    WHERE repository = p_repository FOR UPDATE;
    IF v_visible IS NULL THEN
        RETURN;
    END IF;
    FOR v_generation IN
        SELECT g.generation FROM generations g
        WHERE g.repository = p_repository AND g.state IN ('published', 'rolled_back')
          AND EXISTS (SELECT 1 FROM files f WHERE f.repository = g.repository AND f.generation = g.generation)
          AND g.generation NOT IN (
            SELECT k.generation FROM generations k
            WHERE k.repository = p_repository AND k.state = 'published' AND k.generation <= v_visible
            ORDER BY k.generation DESC LIMIT p_keep)
        ORDER BY g.generation
    LOOP
        PERFORM freecg_delete_generation(p_repository, v_generation);
        RETURN NEXT v_generation;
    END LOOP;
END $$;
REVOKE ALL ON FUNCTION freecg_delete_generation(TEXT, BIGINT), freecg_prune(TEXT, INT) FROM PUBLIC;

INSERT INTO schema_migrations(version, applied_at, description)
VALUES (4, freecg_now_ms(), 'Delete the rows of old generations');
COMMIT;
