-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- A generation used to be a full copy. Now a row carries the first generation
-- that has it (since) and the first that no longer does (until), and one row
-- serves every generation between them:
--
--   generation g has the rows with since <= g AND until > g
--
-- An open row has the largest BIGINT as until. The open rows are always those
-- of the highest generation that still has rows, called the tip. That can be a
-- generation that was rolled back. The next publication compares its graph
-- with the tip, not with the visible generation, so a row that ended in an
-- abandoned generation comes back as a new row.
--
-- Two things follow. Numbers of generations only go up, and a repository has
-- at most one staged generation at a time.
--
-- The columns have new names on purpose: a program that still asks for
-- "generation = 2" gets an error and not half of a graph.
--
-- Readers keep working while the new tables are built. Existing generations
-- keep all of their rows. A staged generation, which nobody could see, is
-- dropped.
BEGIN;
-- First, so that applying this twice fails before it does anything.
INSERT INTO schema_migrations(version, applied_at, description)
VALUES (5, freecg_now_ms(), 'Store only the rows that a generation changes');
DO $$ BEGIN
    IF NOT EXISTS (SELECT 1 FROM schema_migrations WHERE version = 4) THEN
        RAISE EXCEPTION 'apply migration 4 first';
    END IF;
END $$;
-- Publishers wait. Readers do not.
LOCK TABLE publications, generations, publication_receipts IN SHARE ROW EXCLUSIVE MODE;
SET LOCAL maintenance_work_mem = '256MB';

CREATE TEMP TABLE kept ON COMMIT DROP AS
    SELECT g.repository, g.generation,
           lead(g.generation, 1, 9223372036854775807)
               OVER (PARTITION BY g.repository ORDER BY g.generation) AS until
    FROM generations g
    WHERE g.state = 'published' OR g.state = 'rolled_back' AND (
        EXISTS (SELECT 1 FROM files f WHERE f.repository = g.repository AND f.generation = g.generation)
        OR EXISTS (SELECT 1 FROM nodes n WHERE n.repository = g.repository AND n.generation = g.generation));
ANALYZE kept;

-- since and until come first, where a scan reads them fastest. Migration 001
-- explains the other columns. Duplicate links are separate rows, as before.
-- Links and references had a number that nothing used.
CREATE TABLE new_nodes (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    file_path TEXT NOT NULL,
    language TEXT NOT NULL,
    start_line BIGINT NOT NULL,
    end_line BIGINT NOT NULL,
    start_column BIGINT NOT NULL,
    end_column BIGINT NOT NULL,
    docstring TEXT,
    signature TEXT,
    visibility TEXT,
    is_exported BOOLEAN DEFAULT FALSE,
    is_async BOOLEAN DEFAULT FALSE,
    is_static BOOLEAN DEFAULT FALSE,
    is_abstract BOOLEAN DEFAULT FALSE,
    decorators TEXT, -- JSON array
    type_parameters TEXT, -- JSON array
    return_type TEXT,
    updated_at BIGINT NOT NULL,
    search_vector TSVECTOR GENERATED ALWAYS AS (
        to_tsvector('simple', translate(name || ' ' || qualified_name, './:_-', '     ') || ' ' ||
                                 coalesce(docstring, '') || ' ' || coalesce(signature, ''))
    ) STORED
);
CREATE TABLE new_edges (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    kind TEXT NOT NULL,
    metadata TEXT, -- JSON object
    line BIGINT,
    col BIGINT,
    provenance TEXT
);
CREATE TABLE new_files (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    language TEXT NOT NULL,
    size BIGINT NOT NULL,
    modified_at DOUBLE PRECISION NOT NULL,
    indexed_at BIGINT NOT NULL,
    node_count BIGINT DEFAULT 0,
    errors TEXT, -- JSON array
    scip_doc_hash TEXT
);
CREATE TABLE new_unresolved_refs (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    from_node_id TEXT NOT NULL,
    reference_name TEXT NOT NULL,
    reference_kind TEXT NOT NULL,
    line BIGINT NOT NULL,
    col BIGINT NOT NULL,
    candidates TEXT, -- JSON array
    file_path TEXT NOT NULL DEFAULT '',
    language TEXT NOT NULL DEFAULT 'unknown',
    status TEXT NOT NULL DEFAULT 'pending',
    name_tail TEXT NOT NULL DEFAULT ''
);
CREATE TABLE new_name_segment_vocab (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    segment TEXT NOT NULL,
    name TEXT NOT NULL
);
CREATE TABLE new_project_metadata (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE TABLE new_scip_defs (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    file_path TEXT NOT NULL,
    symbol_full TEXT NOT NULL,
    node_id TEXT NOT NULL,
    kind TEXT
);
CREATE TABLE new_scip_ext_refs (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    file_path TEXT NOT NULL,
    symbol_full TEXT NOT NULL,
    node_id TEXT NOT NULL,
    edge_kind TEXT NOT NULL,
    first_line BIGINT,
    occ_count BIGINT NOT NULL DEFAULT 1
);
DO $$
DECLARE
    v_table TEXT;
    v_columns TEXT;
BEGIN
    FOREACH v_table IN ARRAY ARRAY['nodes', 'edges', 'files', 'unresolved_refs',
        'name_segment_vocab', 'project_metadata', 'scip_defs', 'scip_ext_refs'] LOOP
        SELECT string_agg(quote_ident(attname), ',' ORDER BY attnum) INTO v_columns
        FROM pg_attribute
        WHERE attrelid = v_table::regclass AND attnum > 0 AND NOT attisdropped
          AND attgenerated = '' AND attidentity = '' AND attname NOT IN ('repository', 'generation');
        EXECUTE format('INSERT INTO %I(repository, since, until, %s)
            SELECT repository, generation, k.until, %s FROM %I JOIN kept k USING (repository, generation)',
            'new_' || v_table, v_columns, v_columns, v_table);
    END LOOP;
END $$;

-- What was published of each file, so that a publisher finds the changed ones.
-- This was one large document per generation in publication_receipts.
CREATE TABLE publication_files (
    since BIGINT NOT NULL,
    until BIGINT NOT NULL DEFAULT 9223372036854775807,
    repository TEXT NOT NULL,
    path TEXT NOT NULL,
    fingerprint TEXT,           -- of the source, NULL without a row in files
    dependencies TEXT NOT NULL, -- JSON array of paths
    graph TEXT                  -- hash of the rows of the file
);
INSERT INTO publication_files(repository, since, until, path, fingerprint, dependencies, graph)
SELECT k.repository, k.generation, k.until, f.path, f.fingerprint, coalesce(f.dependencies, '[]'), f.graph
FROM publication_receipts r
JOIN kept k USING (repository, generation)
CROSS JOIN LATERAL (
    SELECT path, m.fingerprint, m.dependencies, g.graph
    FROM (SELECT x->>'path' AS path, x->>'fingerprint' AS fingerprint, (x->'dependencies')::text AS dependencies
          FROM jsonb_array_elements(r.receipt::jsonb->'manifest'->'files') x) m
    FULL JOIN (SELECT key AS path, value AS graph FROM jsonb_each_text(r.receipt::jsonb->'graph')) g USING (path)
) f;

-- The last column is until, so a read of the visible generation finds one
-- version of a symbol and skips the closed ones. No index starts with
-- (repository, since): for a repository without statistics it would look as
-- good as the selective ones. See migration 003.
ALTER TABLE new_nodes ADD CONSTRAINT nodes_versions PRIMARY KEY (repository, id, until);
-- With since, a search for misspelled names reads all names from the index alone.
CREATE INDEX nodes_by_name ON new_nodes(name, repository, until) INCLUDE (since);
CREATE INDEX nodes_by_file ON new_nodes(file_path, repository, until);
CREATE INDEX nodes_by_words ON new_nodes USING GIN(search_vector);
CREATE INDEX edges_by_source ON new_edges(source, repository, until);
CREATE INDEX edges_by_target ON new_edges(target, repository, until);
CREATE INDEX unresolved_refs_by_node ON new_unresolved_refs(from_node_id, repository, until);
CREATE INDEX scip_defs_by_file ON new_scip_defs(file_path, repository, until);
CREATE INDEX scip_ext_refs_by_file ON new_scip_ext_refs(file_path, repository, until);
ALTER TABLE new_files ADD CONSTRAINT files_versions PRIMARY KEY (repository, path, until);
ALTER TABLE new_name_segment_vocab ADD CONSTRAINT name_segment_vocab_versions
    PRIMARY KEY (repository, segment, name, until);
ALTER TABLE new_project_metadata ADD CONSTRAINT project_metadata_versions PRIMARY KEY (repository, key, until);
ALTER TABLE publication_files ADD CONSTRAINT publication_files_versions PRIMARY KEY (repository, path, until);
ANALYZE new_nodes, new_edges, new_files;

-- From here on readers wait until the end of the transaction. The rights that
-- were granted on the old tables go over to the new ones.
DO $$
DECLARE
    v_table TEXT;
    v_right RECORD;
BEGIN
    FOREACH v_table IN ARRAY ARRAY['edges', 'unresolved_refs', 'nodes', 'files',
        'name_segment_vocab', 'project_metadata', 'scip_defs', 'scip_ext_refs'] LOOP
        FOR v_right IN
            SELECT a.privilege_type AS action, NULL AS col, a.grantee
            FROM pg_class c, aclexplode(c.relacl) a
            WHERE c.oid = v_table::regclass AND a.grantee NOT IN (0, c.relowner)
            UNION ALL
            SELECT a.privilege_type, CASE t.attname WHEN 'generation' THEN 'since, until'
                ELSE quote_ident(t.attname) END, a.grantee
            FROM pg_attribute t, aclexplode(t.attacl) a
            WHERE t.attrelid = v_table::regclass AND a.grantee <> 0
        LOOP
            EXECUTE format('GRANT %s %s ON %I TO %s', v_right.action,
                coalesce('(' || v_right.col || ')', ''), 'new_' || v_table, v_right.grantee::regrole);
        END LOOP;
        EXECUTE format('DROP TABLE %I', v_table);
        EXECUTE format('ALTER TABLE %I RENAME TO %I', 'new_' || v_table, v_table);
        -- Only closed rows. Deleting a generation looks here.
        EXECUTE format('CREATE INDEX %I ON %I(repository, until) WHERE until < 9223372036854775807',
            v_table || '_closed', v_table);
    END LOOP;
    CREATE INDEX publication_files_closed ON publication_files(repository, until)
        WHERE until < 9223372036854775807;
END $$;

-- =============================================================================
-- States of a generation
-- =============================================================================

ALTER TABLE generations DROP CONSTRAINT generations_state_check;
ALTER TABLE generations ADD CONSTRAINT generations_state_check
    CHECK (state IN ('staged', 'published', 'rolled_back', 'deleted'));
SELECT set_config('freecg.allow_admin', 'on', true);
UPDATE generations g SET state = 'deleted'
WHERE NOT EXISTS (SELECT 1 FROM kept k WHERE k.repository = g.repository AND k.generation = g.generation);
SELECT set_config('freecg.allow_admin', 'off', true);
ALTER TABLE publication_receipts DISABLE TRIGGER guard_publication_receipts;
DELETE FROM publication_receipts r
WHERE NOT EXISTS (SELECT 1 FROM kept k WHERE k.repository = r.repository AND k.generation = r.generation);
UPDATE publication_receipts SET receipt = jsonb_build_object(
    'expected', receipt::jsonb->'manifest'->'expected_revision',
    'extractor', receipt::jsonb->'extractor', 'digest', receipt::jsonb->'digest')::text;
ALTER TABLE publication_receipts ENABLE TRIGGER guard_publication_receipts;

CREATE UNIQUE INDEX generations_one_staged ON generations(repository) WHERE state = 'staged';

CREATE FUNCTION freecg_guard_new_generation() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    -- Wait for a publication that runs.
    PERFORM 1 FROM publications WHERE repository = NEW.repository FOR UPDATE;
    IF NEW.state <> 'staged' OR EXISTS (SELECT 1 FROM generations g WHERE g.repository = NEW.repository
        AND (g.generation >= NEW.generation OR g.state = 'staged')) THEN
        RAISE EXCEPTION 'generation % of repository % is not higher than all before it, or another one is staged',
            NEW.generation, NEW.repository USING ERRCODE = '40001'; -- contracts Error::Conflict
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER guard_generations_new BEFORE INSERT ON generations
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_new_generation();

-- The content tables had a foreign key for this.
CREATE FUNCTION freecg_guard_removed_generation() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state <> 'deleted' THEN
        RAISE EXCEPTION 'generation % of repository % still has rows', OLD.generation, OLD.repository
            USING ERRCODE = '23503';
    END IF;
    RETURN OLD;
END $$;
CREATE TRIGGER guard_generations_removed BEFORE DELETE ON generations
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_removed_generation();

-- =============================================================================
-- Guards of the content
-- =============================================================================

-- Only the functions below that delete a generation set freecg.allow_admin
-- for this, and it counts for the owner of the table alone.
CREATE FUNCTION freecg_may_rewrite(p_table OID) RETURNS BOOLEAN
LANGUAGE sql STABLE AS $$
    SELECT coalesce(current_setting('freecg.allow_admin', true), 'off') = 'on'
       AND pg_has_role(current_user, relowner, 'MEMBER') FROM pg_class WHERE oid = p_table
$$;

-- New rows belong to a staged generation and are open. Links and references
-- start and end at symbols of the same generation. This checks a whole
-- statement at once, where a foreign key looks up every link by itself.
CREATE FUNCTION freecg_guard_added() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
DECLARE
    v_row RECORD;
    v_missing BOOLEAN := FALSE;
BEGIN
    FOR v_row IN SELECT DISTINCT repository, since, until FROM added LOOP
        PERFORM 1 FROM generations g
        WHERE g.repository = v_row.repository AND g.generation = v_row.since AND g.state = 'staged' FOR SHARE;
        IF NOT FOUND OR v_row.until <> 9223372036854775807 THEN
            RAISE EXCEPTION 'generation % of repository % is immutable', v_row.since, v_row.repository
                USING ERRCODE = '23514';
        END IF;
    END LOOP;
    IF TG_TABLE_NAME = 'edges' THEN
        v_missing := EXISTS (SELECT 1 FROM added a WHERE NOT EXISTS (SELECT 1 FROM nodes n
                WHERE n.repository = a.repository AND n.id = a.source AND n.until = 9223372036854775807))
            OR EXISTS (SELECT 1 FROM added a WHERE NOT EXISTS (SELECT 1 FROM nodes n
                WHERE n.repository = a.repository AND n.id = a.target AND n.until = 9223372036854775807));
    ELSIF TG_TABLE_NAME = 'unresolved_refs' THEN
        v_missing := EXISTS (SELECT 1 FROM added a WHERE NOT EXISTS (SELECT 1 FROM nodes n
                WHERE n.repository = a.repository AND n.id = a.from_node_id AND n.until = 9223372036854775807));
    END IF;
    IF v_missing THEN
        RAISE EXCEPTION 'a row of % names a symbol that the generation does not have', TG_TABLE_NAME
            USING ERRCODE = '23503';
    END IF;
    RETURN NULL;
END $$;

-- The only change to a row is to close it, once.
CREATE FUNCTION freecg_guard_changed() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
DECLARE
    v_same RECORD;
BEGIN
    v_same := NEW;
    v_same.until := OLD.until;
    IF TG_TABLE_NAME = 'nodes' THEN
        v_same.search_vector := OLD.search_vector; -- Not computed yet.
    END IF;
    IF OLD.until = 9223372036854775807 AND NEW.until > OLD.since AND NEW.until < OLD.until
       AND v_same IS NOT DISTINCT FROM OLD OR freecg_may_rewrite(TG_RELID) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'rows of generation % of repository % are immutable', OLD.since, OLD.repository
        USING ERRCODE = '23514';
END $$;

-- And only a staged generation closes rows.
CREATE FUNCTION freecg_guard_closed() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
DECLARE
    v_row RECORD;
BEGIN
    IF freecg_may_rewrite(TG_RELID) THEN
        RETURN NULL;
    END IF;
    FOR v_row IN SELECT DISTINCT repository, until FROM changed LOOP
        PERFORM 1 FROM generations g
        WHERE g.repository = v_row.repository AND g.generation = v_row.until AND g.state = 'staged' FOR SHARE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'generation % of repository % is not staged', v_row.until, v_row.repository
                USING ERRCODE = '23514';
        END IF;
    END LOOP;
    RETURN NULL;
END $$;

CREATE FUNCTION freecg_guard_deleted() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF NOT freecg_may_rewrite(TG_RELID) THEN
        RAISE EXCEPTION 'rows of % are immutable, use freecg_delete_generation', TG_TABLE_NAME
            USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END $$;

DO $$
DECLARE
    v_table TEXT;
BEGIN
    FOREACH v_table IN ARRAY ARRAY['nodes', 'edges', 'files', 'unresolved_refs', 'name_segment_vocab',
        'project_metadata', 'scip_defs', 'scip_ext_refs', 'publication_files'] LOOP
        EXECUTE format('CREATE TRIGGER guard_added AFTER INSERT ON %I REFERENCING NEW TABLE AS added
            FOR EACH STATEMENT EXECUTE FUNCTION freecg_guard_added()', v_table);
        EXECUTE format('CREATE TRIGGER guard_changed BEFORE UPDATE ON %I
            FOR EACH ROW EXECUTE FUNCTION freecg_guard_changed()', v_table);
        EXECUTE format('CREATE TRIGGER guard_closed AFTER UPDATE ON %I REFERENCING NEW TABLE AS changed
            FOR EACH STATEMENT EXECUTE FUNCTION freecg_guard_closed()', v_table);
        EXECUTE format('CREATE TRIGGER guard_deleted BEFORE DELETE ON %I
            FOR EACH STATEMENT EXECUTE FUNCTION freecg_guard_deleted()', v_table);
    END LOOP;
END $$;

-- Receipts still belong to one generation. They go with it.
CREATE OR REPLACE FUNCTION freecg_guard_generation() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
BEGIN
    IF TG_OP = 'DELETE' AND freecg_may_rewrite(TG_RELID) THEN
        RETURN OLD;
    END IF;
    IF TG_OP = 'INSERT' THEN
        SELECT g.state INTO v_state FROM generations g
        WHERE g.repository = NEW.repository AND g.generation = NEW.generation FOR SHARE;
        IF v_state = 'staged' THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION '% of a receipt: generations are immutable', TG_OP USING ERRCODE = '23514';
END $$;

-- =============================================================================
-- Publish and delete
-- =============================================================================

-- As in migration 001, and a symbol that ended must not leave links behind.
CREATE OR REPLACE FUNCTION freecg_publish(p_repository TEXT, p_staged BIGINT, p_expected BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
BEGIN
    PERFORM freecg_register_repository(p_repository);
    SELECT state INTO v_state FROM generations
    WHERE repository = p_repository AND generation = p_staged FOR UPDATE;
    IF v_state IS DISTINCT FROM 'staged' THEN
        RAISE EXCEPTION 'staged generation % of repository % not found or not staged (state=%)',
            p_staged, p_repository, coalesce(v_state, 'absent')
            USING ERRCODE = '40001';
    END IF;
    PERFORM 1 FROM nodes n
    WHERE n.repository = p_repository AND n.until = p_staged AND n.until < 9223372036854775807
      AND NOT EXISTS (SELECT 1 FROM nodes o
        WHERE o.repository = n.repository AND o.id = n.id AND o.until = 9223372036854775807)
      AND (EXISTS (SELECT 1 FROM edges e
            WHERE e.source = n.id AND e.repository = n.repository AND e.until = 9223372036854775807)
        OR EXISTS (SELECT 1 FROM edges e
            WHERE e.target = n.id AND e.repository = n.repository AND e.until = 9223372036854775807)
        OR EXISTS (SELECT 1 FROM unresolved_refs u
            WHERE u.from_node_id = n.id AND u.repository = n.repository AND u.until = 9223372036854775807));
    IF FOUND THEN
        RAISE EXCEPTION 'generation % of repository % has links of symbols that it does not have',
            p_staged, p_repository USING ERRCODE = '23503';
    END IF;
    PERFORM set_config('freecg.allow_admin', 'on', true);
    UPDATE publications
    SET visible_generation = p_staged, published_at = freecg_now_ms()
    WHERE repository = p_repository
      AND (visible_generation IS NULL AND p_expected IS NULL
           OR visible_generation = p_expected);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'publication conflict: expected visible generation %, repository %',
            p_expected, p_repository
            USING ERRCODE = '40001'; -- contracts Error::Conflict
    END IF;
    UPDATE generations SET state = 'published', published_at = freecg_now_ms()
    WHERE repository = p_repository AND generation = p_staged;
    PERFORM set_config('freecg.allow_admin', 'off', true);
END $$;

-- Delete the rows that only this generation has and mark it. The caller has
-- locked the publication and checked the state.
CREATE FUNCTION freecg_drop_rows(p_repository TEXT, p_generation BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_table TEXT;
    v_before BIGINT;
    v_after BIGINT;
BEGIN
    SELECT coalesce(max(generation) FILTER (WHERE generation < p_generation), -9223372036854775808),
           min(generation) FILTER (WHERE generation > p_generation)
    INTO v_before, v_after
    FROM generations WHERE repository = p_repository AND state <> 'deleted';
    PERFORM set_config('freecg.allow_admin', 'on', true);
    FOREACH v_table IN ARRAY ARRAY['unresolved_refs', 'edges', 'nodes', 'files', 'name_segment_vocab',
        'project_metadata', 'scip_defs', 'scip_ext_refs', 'publication_files'] LOOP
        IF v_after IS NOT NULL THEN
            EXECUTE format('DELETE FROM %I WHERE repository = $1 AND since > $2 AND until > $3 AND until <= $4
                AND until < 9223372036854775807', v_table)
                USING p_repository, v_before, p_generation, v_after;
        ELSE
            -- This was the tip. The generation before it is the tip again, so
            -- the rows that ended here are open again.
            EXECUTE format('DELETE FROM %I WHERE repository = $1 AND since > $2', v_table)
                USING p_repository, v_before;
            EXECUTE format('UPDATE %I SET until = 9223372036854775807 WHERE repository = $1 AND until > $2
                AND until < 9223372036854775807', v_table)
                USING p_repository, v_before;
        END IF;
    END LOOP;
    DELETE FROM publication_receipts WHERE repository = p_repository AND generation = p_generation;
    UPDATE generations SET state = 'deleted' WHERE repository = p_repository AND generation = p_generation;
    PERFORM set_config('freecg.allow_admin', 'off', true);
END $$;

CREATE OR REPLACE FUNCTION freecg_discard_staged(p_repository TEXT, p_generation BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
BEGIN
    PERFORM 1 FROM publications WHERE repository = p_repository FOR UPDATE;
    SELECT state INTO v_state FROM generations
    WHERE repository = p_repository AND generation = p_generation FOR UPDATE;
    IF v_state IS DISTINCT FROM 'staged' THEN
        RAISE EXCEPTION 'generation % of repository % is not staged (state=%)',
            p_generation, p_repository, coalesce(v_state, 'absent')
            USING ERRCODE = '23514';
    END IF;
    PERFORM freecg_drop_rows(p_repository, p_generation);
END $$;

CREATE OR REPLACE FUNCTION freecg_delete_generation(p_repository TEXT, p_generation BIGINT) RETURNS VOID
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
    PERFORM freecg_drop_rows(p_repository, p_generation);
END $$;

-- Keep the visible generation and the p_keep - 1 published before it.
-- Returns the generations that were deleted.
CREATE OR REPLACE FUNCTION freecg_prune(p_repository TEXT, p_keep INT) RETURNS SETOF BIGINT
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
REVOKE ALL ON FUNCTION freecg_drop_rows(TEXT, BIGINT) FROM PUBLIC;
COMMIT;
