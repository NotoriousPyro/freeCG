// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// row_to_json preserves projection order and compact formatting. The SQLite
// reader exposes nullable integer flags and leaves JSON-bearing TEXT quoted.
pub(crate) const NODES: &str = "
    SELECT i.slot, n.id, n.kind, n.name, n.file_path, n.start_line, n.start_column,
           row_to_json(attrs)::text
    FROM unnest($3::text[]) WITH ORDINALITY AS i(id, slot)
    JOIN nodes n ON n.id = i.id AND n.repository = $1 AND n.generation = $2
    CROSS JOIN LATERAL (
        SELECT n.qualified_name, n.language, n.end_line, n.end_column,
               n.docstring, n.signature, n.visibility,
               n.is_exported::int AS is_exported, n.is_async::int AS is_async,
               n.is_static::int AS is_static, n.is_abstract::int AS is_abstract,
               n.decorators, n.type_parameters, n.return_type
    ) AS attrs";

pub(crate) const INCOMING: &str = "
    SELECT i.slot, e.source, e.target, e.kind, e.line, e.col, e.metadata, e.provenance
    FROM unnest($3::text[]) WITH ORDINALITY AS i(id, slot)
    JOIN edges e ON e.target = i.id AND e.repository = $1 AND e.generation = $2";

pub(crate) const OUTGOING: &str = "
    SELECT i.slot, e.source, e.target, e.kind, e.line, e.col, e.metadata, e.provenance
    FROM unnest($3::text[]) WITH ORDINALITY AS i(id, slot)
    JOIN edges e ON e.source = i.id AND e.repository = $1 AND e.generation = $2";
