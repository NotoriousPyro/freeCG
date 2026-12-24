-- Copyright 2026 Google LLC
-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- FreeCG PostgreSQL schema, migration 001 (Goal 07).
--
-- Mirrors rust/sqlite/schema.sql (SQLite) and the v1 boundary in rust/contracts.
-- Mapping decisions:
--   * rust/contracts View{repository, generation} becomes the leading
--     (repository, generation) key of every content table. Two repositories
--     in one database share the tables but never a row: all reads filter on
--     both columns, and foreign keys are composite so cross-repository
--     references cannot be created.
--   * Generations are immutable. Content rows may only be written while their
--     generation is 'staged'; freecg_guard_generation() rejects any
--     INSERT/UPDATE/DELETE against a 'published' or 'rolled_back' generation.
--   * Publication is an atomic compare-and-swap on the single-row pointer in
--     publications: freecg_publish(repo, staged, expected) succeeds only when
--     the visible generation equals `expected` (NULL expected = first
--     publication). A failed CAS raises SQLSTATE 40001, which the Rust store
--     maps to contracts Error::Conflict.
--   * Duplicate edges are preserved. Unlike SQLite, there is deliberately NO
--     unique identity index on edges(source, target, kind, line, col): the v1
--     contracts require duplicate edges to survive (the SQLite
--     idx_edges_identity + INSERT OR IGNORE dedup is a local-store behavior,
--     not a contract). edges.id is a per-generation identity surrogate that
--     also preserves insertion order.
--   * FTS5 + sync triggers are replaced by a stored generated tsvector column
--     (to_tsvector with an explicit config is immutable) plus a GIN index.
--   * SQLite lower(name) expression index stays an expression index;
--     WITHOUT ROWID has no PostgreSQL equivalent and is dropped (the primary
--     key already enforces uniqueness).
--   * INTEGER 0/1 flags become BOOLEAN; INTEGER counters/timestamps stay
--     BIGINT epoch milliseconds via freecg_now_ms(), matching
--     strftime('%s','now')*1000 in schema.sql. JSON payload columns stay TEXT
--     so bytes round-trip identically with the SQLite/Spanner stores.
--   * AUTOINCREMENT ids become GENERATED ALWAYS AS IDENTITY.

BEGIN;

-- Epoch milliseconds, matching strftime('%s','now')*1000 in schema.sql.
-- Must exist before the tables that use it as a DEFAULT; VOLATILE because it
-- reads the wall clock.
CREATE OR REPLACE FUNCTION freecg_now_ms() RETURNS BIGINT
LANGUAGE sql VOLATILE AS $$ SELECT (extract(epoch from clock_timestamp()) * 1000)::BIGINT $$;

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at BIGINT NOT NULL,
    description TEXT
);

-- =============================================================================
-- Repositories, generations, publication pointer
-- =============================================================================

CREATE TABLE IF NOT EXISTS repositories (
    repository TEXT PRIMARY KEY,
    created_at BIGINT NOT NULL DEFAULT freecg_now_ms()
);

-- One row per generation. 'staged' rows accept writes; 'published' rows are
-- immutable; 'rolled_back' rows are retained as audit tombstones with their
-- content deleted.
CREATE TABLE IF NOT EXISTS generations (
    repository TEXT NOT NULL REFERENCES repositories(repository) ON DELETE CASCADE,
    generation BIGINT NOT NULL,
    state TEXT NOT NULL DEFAULT 'staged'
        CHECK (state IN ('staged', 'published', 'rolled_back')),
    staged_at BIGINT NOT NULL DEFAULT freecg_now_ms(),
    published_at BIGINT,
    PRIMARY KEY (repository, generation)
);

-- The atomic visibility pointer: exactly one row per repository.
-- visible_generation IS NULL means nothing published yet, so the first
-- publication is a compare-and-swap against NULL.
CREATE TABLE IF NOT EXISTS publications (
    repository TEXT PRIMARY KEY REFERENCES repositories(repository) ON DELETE CASCADE,
    visible_generation BIGINT,
    published_at BIGINT,
    CONSTRAINT publications_visible_fk FOREIGN KEY (repository, visible_generation)
        REFERENCES generations(repository, generation)
);

-- =============================================================================
-- Core content tables (all keyed by repository + generation)
-- =============================================================================

-- Nodes: code symbols (functions, classes, variables, etc.)
CREATE TABLE IF NOT EXISTS nodes (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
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
    ) STORED,
    PRIMARY KEY (repository, generation, id),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

-- Edges: relationships between nodes. NO uniqueness constraint on
-- (source, target, kind, line, col): duplicate edges are preserved per the v1
-- contracts. `id` is a per-generation insertion-order surrogate.
CREATE TABLE IF NOT EXISTS edges (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    id BIGINT GENERATED ALWAYS AS IDENTITY,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    kind TEXT NOT NULL,
    metadata TEXT, -- JSON object
    line BIGINT,
    col BIGINT,
    provenance TEXT DEFAULT NULL,
    PRIMARY KEY (repository, generation, id),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation),
    FOREIGN KEY (repository, generation, source)
        REFERENCES nodes(repository, generation, id) ON DELETE CASCADE,
    FOREIGN KEY (repository, generation, target)
        REFERENCES nodes(repository, generation, id) ON DELETE CASCADE
);

-- Files: tracked source files
CREATE TABLE IF NOT EXISTS files (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    language TEXT NOT NULL,
    size BIGINT NOT NULL,
    modified_at DOUBLE PRECISION NOT NULL, -- Node mtimeMs includes fractional milliseconds
    indexed_at BIGINT NOT NULL,
    node_count BIGINT DEFAULT 0,
    errors TEXT, -- JSON array
    scip_doc_hash TEXT,
    PRIMARY KEY (repository, generation, path),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

-- Unresolved references; status lifecycle matches schema.sql ('pending' ->
-- deleted on resolve or 'failed' on no match; rows cascade with from_node).
CREATE TABLE IF NOT EXISTS unresolved_refs (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    id BIGINT GENERATED ALWAYS AS IDENTITY,
    from_node_id TEXT NOT NULL,
    reference_name TEXT NOT NULL,
    reference_kind TEXT NOT NULL,
    line BIGINT NOT NULL,
    col BIGINT NOT NULL,
    candidates TEXT, -- JSON array
    file_path TEXT NOT NULL DEFAULT '',
    language TEXT NOT NULL DEFAULT 'unknown',
    status TEXT NOT NULL DEFAULT 'pending',
    name_tail TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (repository, generation, id),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation),
    FOREIGN KEY (repository, generation, from_node_id)
        REFERENCES nodes(repository, generation, id) ON DELETE CASCADE
);

-- Prose-word -> symbol-name lookup (see schema.sql for the rationale).
CREATE TABLE IF NOT EXISTS name_segment_vocab (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    segment TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (repository, generation, segment, name),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

-- Project metadata for version/provenance tracking
CREATE TABLE IF NOT EXISTS project_metadata (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (repository, generation, key),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

-- SCIP overlay persistence (see schema.sql)
CREATE TABLE IF NOT EXISTS scip_defs (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    file_path TEXT NOT NULL,
    symbol_full TEXT NOT NULL,
    node_id TEXT NOT NULL,
    kind TEXT,
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

CREATE TABLE IF NOT EXISTS scip_ext_refs (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    file_path TEXT NOT NULL,
    symbol_full TEXT NOT NULL,
    node_id TEXT NOT NULL,
    edge_kind TEXT NOT NULL,
    first_line BIGINT,
    occ_count BIGINT NOT NULL DEFAULT 1,
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);

-- =============================================================================
-- Indexes (mirror schema.sql; each is scoped by repository + generation)
-- =============================================================================

CREATE INDEX IF NOT EXISTS idx_nodes_kind ON nodes(repository, generation, kind);
CREATE INDEX IF NOT EXISTS idx_nodes_name ON nodes(repository, generation, name);
CREATE INDEX IF NOT EXISTS idx_nodes_qualified_name ON nodes(repository, generation, qualified_name);
CREATE INDEX IF NOT EXISTS idx_nodes_file_path ON nodes(repository, generation, file_path);
CREATE INDEX IF NOT EXISTS idx_nodes_language ON nodes(repository, generation, language);
CREATE INDEX IF NOT EXISTS idx_nodes_file_line ON nodes(repository, generation, file_path, start_line);
CREATE INDEX IF NOT EXISTS idx_nodes_lower_name ON nodes(repository, generation, lower(name));
-- Full-text search replacing FTS5 (self-maintaining, no triggers needed).
CREATE INDEX IF NOT EXISTS idx_nodes_search ON nodes USING GIN(search_vector);

CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(repository, generation, kind);
CREATE INDEX IF NOT EXISTS idx_edges_source_kind ON edges(repository, generation, source, kind);
CREATE INDEX IF NOT EXISTS idx_edges_target_kind ON edges(repository, generation, target, kind);
CREATE INDEX IF NOT EXISTS idx_edges_provenance ON edges(repository, generation, provenance);
-- Deliberately NO idx_edges_identity unique index: duplicate edges preserved.

CREATE INDEX IF NOT EXISTS idx_files_language ON files(repository, generation, language);
CREATE INDEX IF NOT EXISTS idx_files_modified_at ON files(repository, generation, modified_at);

CREATE INDEX IF NOT EXISTS idx_unresolved_from_node ON unresolved_refs(repository, generation, from_node_id);
CREATE INDEX IF NOT EXISTS idx_unresolved_name ON unresolved_refs(repository, generation, reference_name);
CREATE INDEX IF NOT EXISTS idx_unresolved_file_path ON unresolved_refs(repository, generation, file_path);
CREATE INDEX IF NOT EXISTS idx_unresolved_from_name ON unresolved_refs(repository, generation, from_node_id, reference_name);
CREATE INDEX IF NOT EXISTS idx_unresolved_status ON unresolved_refs(repository, generation, status);
CREATE INDEX IF NOT EXISTS idx_unresolved_failed_tail
    ON unresolved_refs(repository, generation, name_tail) WHERE status = 'failed';

CREATE INDEX IF NOT EXISTS idx_scip_defs_file ON scip_defs(repository, generation, file_path);
CREATE INDEX IF NOT EXISTS idx_scip_ext_refs_file ON scip_ext_refs(repository, generation, file_path);

-- =============================================================================
-- Helper functions
-- =============================================================================

-- Register a repository and create its NULL publication pointer in one step,
-- so the first freecg_publish() call is a uniform compare-and-swap against
-- NULL (contracts Store.publish with expected = None).
CREATE OR REPLACE FUNCTION freecg_register_repository(p_repository TEXT) RETURNS VOID
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO repositories(repository) VALUES (p_repository)
    ON CONFLICT (repository) DO NOTHING;
    INSERT INTO publications(repository, visible_generation, published_at)
    VALUES (p_repository, NULL, NULL)
    ON CONFLICT (repository) DO NOTHING;
END $$;

-- Stage a new immutable generation for a repository.
CREATE OR REPLACE FUNCTION freecg_stage_generation(p_repository TEXT, p_generation BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO generations(repository, generation, state)
    VALUES (p_repository, p_generation, 'staged');
END $$;

-- The visible generation for readers: readers always pin
-- WHERE repository = :repo AND generation = freecg_visible(:repo).
CREATE OR REPLACE FUNCTION freecg_visible(p_repository TEXT) RETURNS BIGINT
LANGUAGE sql STABLE AS $$
    SELECT visible_generation FROM publications WHERE repository = p_repository
$$;

-- =============================================================================
-- Generation immutability guard
-- =============================================================================

-- Content of non-staged generations is immutable. The administrative
-- functions below set freecg.allow_admin so their own bookkeeping rows are
-- exempt; application writes never set it.
CREATE OR REPLACE FUNCTION freecg_guard_generation() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
DECLARE
    v_row RECORD;
    v_state TEXT;
BEGIN
    IF TG_OP = 'UPDATE' AND (OLD.repository, OLD.generation)
       IS DISTINCT FROM (NEW.repository, NEW.generation) THEN
        RAISE EXCEPTION 'cannot move rows between generations' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'DELETE' THEN v_row := OLD; ELSE v_row := NEW; END IF;
    SELECT g.state INTO v_state
    FROM generations g
    WHERE g.repository = v_row.repository AND g.generation = v_row.generation FOR SHARE;
    IF v_state IS DISTINCT FROM 'staged' THEN
        RAISE EXCEPTION 'generation % of repository % is immutable (state=%)',
            v_row.generation, v_row.repository, v_state
            USING ERRCODE = '23514'; -- check_violation: contracts Error::Corrupt/Storage
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; ELSE RETURN NEW; END IF;
END $$;

CREATE TRIGGER guard_nodes BEFORE INSERT OR UPDATE OR DELETE ON nodes
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_edges BEFORE INSERT OR UPDATE OR DELETE ON edges
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_files BEFORE INSERT OR UPDATE OR DELETE ON files
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_unresolved_refs BEFORE INSERT OR UPDATE OR DELETE ON unresolved_refs
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_name_segment_vocab BEFORE INSERT OR UPDATE OR DELETE ON name_segment_vocab
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_project_metadata BEFORE INSERT OR UPDATE OR DELETE ON project_metadata
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_scip_defs BEFORE INSERT OR UPDATE OR DELETE ON scip_defs
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
CREATE TRIGGER guard_scip_ext_refs BEFORE INSERT OR UPDATE OR DELETE ON scip_ext_refs
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();

-- generations.state itself may only move staged -> published (freecg_publish)
-- or -> rolled_back (freecg_discard_staged / freecg_rollback_publication);
-- published is terminal except for the audited rollback transition.
CREATE OR REPLACE FUNCTION freecg_guard_generation_state() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('freecg.allow_admin', true) = 'on' THEN
        RETURN NEW;
    END IF;
    IF OLD.state = 'published' AND NEW.state <> 'rolled_back' THEN
        RAISE EXCEPTION 'published generation % is terminal', OLD.generation
            USING ERRCODE = '23514';
    END IF;
    IF OLD.state <> 'staged' AND NEW.state <> OLD.state THEN
        RAISE EXCEPTION 'illegal generation state transition % -> %', OLD.state, NEW.state
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER guard_generations_state BEFORE UPDATE ON generations
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation_state();

-- =============================================================================
-- Atomic compare-and-swap publication and rollback
-- =============================================================================

-- Store.publish(staged, expected): swap the visibility pointer only when the
-- currently visible generation equals p_expected (NULL = nothing published
-- yet). A failed CAS raises SQLSTATE 40001 -> contracts Error::Conflict.
-- On success the staged generation becomes immutable ('published').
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

-- Discard a staged (never published) generation: delete its content rows
-- (allowed while staged) and tombstone the generation. This is the rollback
-- path for a failed import before publication.
CREATE OR REPLACE FUNCTION freecg_discard_staged(p_repository TEXT, p_generation BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_state TEXT;
BEGIN
    SELECT state INTO v_state FROM generations
    WHERE repository = p_repository AND generation = p_generation FOR UPDATE;
    IF v_state IS DISTINCT FROM 'staged' THEN
        RAISE EXCEPTION 'generation % of repository % is not staged (state=%)',
            p_generation, p_repository, coalesce(v_state, 'absent')
            USING ERRCODE = '23514';
    END IF;
    DELETE FROM unresolved_refs WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM edges           WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM nodes           WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM files           WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM name_segment_vocab WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM project_metadata   WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM scip_defs          WHERE repository = p_repository AND generation = p_generation;
    DELETE FROM scip_ext_refs      WHERE repository = p_repository AND generation = p_generation;
    PERFORM set_config('freecg.allow_admin', 'on', true);
    UPDATE generations SET state = 'rolled_back'
    WHERE repository = p_repository AND generation = p_generation;
    PERFORM set_config('freecg.allow_admin', 'off', true);
END $$;

-- Publication rollback: atomically move the visibility pointer from the
-- currently visible generation (p_expected_visible) back to an earlier
-- published generation, and tombstone the abandoned one. Same CAS discipline
-- as freecg_publish: a stale caller fails with SQLSTATE 40001.
CREATE OR REPLACE FUNCTION freecg_rollback_publication(
    p_repository TEXT, p_expected_visible BIGINT, p_restore BIGINT) RETURNS VOID
LANGUAGE plpgsql AS $$
DECLARE
    v_restore_state TEXT;
BEGIN
    IF p_restore IS NOT DISTINCT FROM p_expected_visible THEN
        RAISE EXCEPTION 'cannot roll back to the current generation' USING ERRCODE = '40001';
    END IF;
    SELECT state INTO v_restore_state FROM generations
    WHERE repository = p_repository AND generation = p_restore FOR UPDATE;
    IF v_restore_state IS DISTINCT FROM 'published' THEN
        RAISE EXCEPTION 'restore target % of repository % is not a published generation (state=%)',
            p_restore, p_repository, coalesce(v_restore_state, 'absent')
            USING ERRCODE = '40001';
    END IF;
    PERFORM set_config('freecg.allow_admin', 'on', true);
    UPDATE publications
    SET visible_generation = p_restore, published_at = freecg_now_ms()
    WHERE repository = p_repository AND visible_generation = p_expected_visible;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'rollback conflict: visible generation of repository % is not %',
            p_repository, p_expected_visible
            USING ERRCODE = '40001';
    END IF;
    UPDATE generations SET state = 'rolled_back'
    WHERE repository = p_repository AND generation = p_expected_visible;
    PERFORM set_config('freecg.allow_admin', 'off', true);
END $$;

INSERT INTO schema_migrations (version, applied_at, description)
VALUES (1, freecg_now_ms(), 'Initial PostgreSQL schema: two-repository isolation, immutable generations, CAS publication');

COMMIT;
