-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- Apply after migrations 001 to 005 with a dedicated freecg_reader login.
GRANT USAGE ON SCHEMA public TO freecg_reader;
GRANT SELECT ON schema_migrations, publications, generations, nodes, edges TO freecg_reader;
GRANT EXECUTE ON FUNCTION freecg_visible(text) TO freecg_reader;
GRANT SELECT(repository, since, until, path, content_hash, language, size, scip_doc_hash) ON files TO freecg_reader;
