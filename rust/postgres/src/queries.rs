// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

/// The rows of generation $2 of repository $1 in a table with this alias. Since
/// migration 5 a row is in every generation from `since` until `until`.
pub(crate) fn pinned(alias: &str, ranges: bool) -> String {
    if ranges {
        format!("{alias}.repository = $1 AND {alias}.since <= $2 AND {alias}.until > $2")
    } else {
        format!("{alias}.repository = $1 AND {alias}.generation = $2")
    }
}

// row_to_json preserves projection order and compact formatting. The SQLite
// reader exposes nullable integer flags and leaves JSON-bearing TEXT quoted.
pub(crate) fn nodes(ranges: bool) -> String {
    let pinned = pinned("n", ranges);
    format!(
        "
    SELECT i.slot, n.id, n.kind, n.name, n.file_path, n.start_line, n.start_column,
           row_to_json(attrs)::text
    FROM unnest($3::text[]) WITH ORDINALITY AS i(id, slot)
    JOIN nodes n ON n.id = i.id AND {pinned}
    CROSS JOIN LATERAL (
        SELECT n.qualified_name, n.language, n.end_line, n.end_column,
               n.docstring, n.signature, n.visibility,
               n.is_exported::int AS is_exported, n.is_async::int AS is_async,
               n.is_static::int AS is_static, n.is_abstract::int AS is_abstract,
               n.decorators, n.type_parameters, n.return_type
    ) AS attrs"
    )
}

/// Links whose `end`, source or target, is one of the symbols in $3.
pub(crate) fn edges(end: &str, ranges: bool) -> String {
    let pinned = pinned("e", ranges);
    format!(
        "
    SELECT i.slot, e.source, e.target, e.kind, e.line, e.col, e.metadata, e.provenance
    FROM unnest($3::text[]) WITH ORDINALITY AS i(id, slot)
    JOIN edges e ON e.{end} = i.id AND {pinned}"
    )
}
