// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The columns of a node in the reference schema.
use super::{complete, coordinate, json_text, NativeGraph, Number, Numbering};
use freecg_contracts::Result;
use freecg_extraction::value::Value;
use rusqlite::{
    types::{ToSqlOutput, ValueRef},
    ToSql,
};
use std::{borrow::Cow, fmt::Write};

/// All columns but `updated_at`. From the seventh on they form the attributes
/// of a `Node`, in this order.
pub(crate) const COLUMNS: [&str; 20] = [
    "id",
    "kind",
    "name",
    "file_path",
    "start_line",
    "start_column",
    "qualified_name",
    "language",
    "end_line",
    "end_column",
    "docstring",
    "signature",
    "visibility",
    "is_exported",
    "is_async",
    "is_static",
    "is_abstract",
    "decorators",
    "type_parameters",
    "return_type",
];
const ATTRIBUTES: usize = 6;

pub(crate) enum Cell<'a> {
    Null,
    Int(u32),
    Text(Cow<'a, str>),
}

impl<'a> From<Option<&'a str>> for Cell<'a> {
    fn from(text: Option<&'a str>) -> Self {
        text.map_or(Cell::Null, |text| Cell::Text(text.into()))
    }
}

impl ToSql for Cell<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(self.into()))
    }
}

impl<'c> From<&'c Cell<'_>> for ValueRef<'c> {
    fn from(cell: &'c Cell<'_>) -> Self {
        match cell {
            Cell::Null => ValueRef::Null,
            Cell::Int(n) => ValueRef::Integer((*n).into()),
            Cell::Text(text) => ValueRef::Text(text.as_bytes()),
        }
    }
}

/// The text that `json_object` of SQLite makes, which readers return.
pub(crate) fn attributes(cells: &[Cell<'_>; 20]) -> String {
    let mut out = String::from("{");
    for (name, cell) in COLUMNS.iter().zip(cells).skip(ATTRIBUTES) {
        if out.len() > 1 {
            out.push(',');
        }
        let _ = write!(out, "\"{name}\":");
        let _ = match cell {
            Cell::Null => write!(out, "null"),
            Cell::Int(n) => write!(out, "{n}"),
            Cell::Text(text) => write!(out, "{}", serde_json::Value::from(&**text)),
        };
    }
    out.push('}');
    out
}

impl NativeGraph<'_> {
    /// `None` for a number without a node.
    pub(crate) fn cells(&self, number: Number) -> Result<Option<[Cell<'_>; 20]>> {
        let mut cells = self.own.cells(number)?;
        if let Some((cells, name)) = cells.as_mut().zip(self.names.get(&number)) {
            cells[2] = Cell::Text(name.into());
        }
        Ok(cells)
    }
}

impl Numbering<'_> {
    /// `None` for a number without a node.
    pub(crate) fn cells(&self, number: Number) -> Result<Option<[Cell<'_>; 20]>> {
        self.nodes[number as usize].map(cells).transpose()
    }
}

/// The columns of an extracted node.
pub(crate) fn cells(raw: &Value) -> Result<[Cell<'_>; 20]> {
    let text = |key: &str| Cell::from(raw[key].as_str());
    let count = |key: &str| Ok(Cell::Int(coordinate(&raw[key])?.unwrap_or_default()));
    let flag = |key: &str| Cell::Int(raw[key].as_bool().unwrap_or(false).into());
    let list = |key: &str| json_text(&raw[key]).map_or(Cell::Null, |t| Cell::Text(t.into()));
    Ok([
        Cell::from(complete(raw)),
        text("kind"),
        text("name"),
        text("filePath"),
        count("startLine")?,
        count("startColumn")?,
        Cell::from(raw["qualifiedName"].as_str().or(raw["name"].as_str())),
        text("language"),
        count("endLine")?,
        count("endColumn")?,
        text("docstring"),
        text("signature"),
        text("visibility"),
        flag("isExported"),
        flag("isAsync"),
        flag("isStatic"),
        flag("isAbstract"),
        list("decorators"),
        list("typeParameters"),
        text("returnType"),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params_from_iter, Connection};

    #[test]
    fn attributes_are_those_of_sqlite() {
        let all: String = (0..0x3000)
            .chain(0xE000..0x1_0100)
            .filter_map(char::from_u32)
            .collect();
        let mut cells = [const { Cell::Null }; 20];
        cells[6] = Cell::Text(all.into());
        cells[7] = Cell::Text("".into());
        cells[8] = Cell::Int(u32::MAX);
        cells[17] = Cell::Text(r#"["a\"b","\\"]"#.into());
        let names = COLUMNS[ATTRIBUTES..].iter();
        let fields: Vec<_> = names.map(|name| format!("'{name}',?")).collect();
        let sql = format!("SELECT json_object({})", fields.join(","));
        let db = Connection::open_in_memory().unwrap();
        let text: String = db
            .query_row(&sql, params_from_iter(&cells[ATTRIBUTES..]), |r| r.get(0))
            .unwrap();
        assert_eq!(attributes(&cells), text);
    }
}
