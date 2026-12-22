-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Every index used to start with (repository, generation). A generation being
-- published has no statistics yet, so all of them looked equally good for the
-- foreign key check of an edge, and a poor choice read the whole generation
-- once per edge. Leading with the distinctive column leaves only the primary
-- key for that check. Indexes that no query uses are gone.
BEGIN;
DROP INDEX IF EXISTS idx_nodes_kind, idx_nodes_name, idx_nodes_qualified_name,
    idx_nodes_file_path, idx_nodes_language, idx_nodes_file_line, idx_nodes_lower_name,
    idx_edges_kind, idx_edges_source_kind, idx_edges_target_kind, idx_edges_provenance;
CREATE INDEX idx_nodes_name ON nodes(name, repository, generation);
CREATE INDEX idx_nodes_file_path ON nodes(file_path, repository, generation);
CREATE INDEX idx_edges_source_kind ON edges(source, repository, generation, kind);
CREATE INDEX idx_edges_target_kind ON edges(target, repository, generation, kind);

-- Lets the publisher, which does not own the tables, refresh their statistics.
CREATE FUNCTION freecg_analyze() RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    ANALYZE nodes, edges, files;
END $$;
REVOKE ALL ON FUNCTION freecg_analyze() FROM PUBLIC;
INSERT INTO schema_migrations(version, applied_at, description)
VALUES (3, freecg_now_ms(), 'Indexes that stay selective for a new generation');
COMMIT;
