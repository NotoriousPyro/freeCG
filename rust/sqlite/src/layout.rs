// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The compact layout of freeCG's own databases. It is the reference schema with
//! other tables for links and unresolved references. They name a node by its
//! rowid and share repeated text. Views with the names and columns of the
//! reference tables serve every other query.
//!
//! The rowids of `nodes` are not declared, so `VACUUM` could change them. Never
//! run it on such a database. The full-text index depends on them as well.
use rusqlite::{params, Connection, OptionalExtension, Result, Statement};
use std::{collections::HashMap, fmt::Write};

/// Links are clustered by source, which answers callees. `links_target` holds
/// every column, so that callers do not visit the table for each link.
/// `labels` holds each combination of kind, metadata and provenance once.
///
/// The outer joins of the views let SQLite skip a table whose columns a query
/// does not use. It never does so for `count(*)`. See [`SqliteReader::tables`].
///
/// [`SqliteReader::tables`]: crate::SqliteReader::tables
const COMPACT: &str = "
DROP TABLE edges;
DROP TABLE unresolved_refs;
DROP INDEX idx_nodes_qualified_name;
DROP INDEX idx_nodes_file_path;
CREATE UNIQUE INDEX nodes_id ON nodes(id);
CREATE TABLE labels(
    number INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    metadata TEXT,
    provenance TEXT
);
CREATE TABLE links(
    source INTEGER NOT NULL,
    place INTEGER NOT NULL,
    target INTEGER NOT NULL,
    label INTEGER NOT NULL,
    line INTEGER,
    col INTEGER,
    PRIMARY KEY(source, place)
) WITHOUT ROWID;
CREATE INDEX links_target ON links(target, source, place, label, line, col);
CREATE VIEW edges AS
    SELECT s.id AS source, t.id AS target, k.kind AS kind, k.metadata AS metadata,
        l.line AS line, l.col AS col, k.provenance AS provenance
    FROM links l
    LEFT JOIN nodes s ON s.rowid = l.source
    LEFT JOIN nodes t ON t.rowid = l.target
    LEFT JOIN labels k ON k.number = l.label;
CREATE TABLE names(
    number INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    tail TEXT
);
CREATE TABLE refs(
    node INTEGER NOT NULL,
    name INTEGER NOT NULL,
    line INTEGER NOT NULL,
    col INTEGER NOT NULL,
    file INTEGER NOT NULL,
    candidates TEXT
);
CREATE INDEX refs_candidates ON refs(name) WHERE candidates IS NOT NULL;
CREATE VIEW unresolved_refs AS
    SELECT r.rowid AS id, n.id AS from_node_id, w.name AS reference_name,
        w.kind AS reference_kind, r.line AS line, r.col AS col, r.candidates AS candidates,
        f.path AS file_path, f.language AS language, 'failed' AS status,
        coalesce(w.tail, w.name) AS name_tail
    FROM refs r
    LEFT JOIN nodes n ON n.rowid = r.node
    LEFT JOIN names w ON w.number = r.name
    LEFT JOIN files f ON f.rowid = r.file;
";

/// The key of `nodes` in the reference. As an index of its own it can be made after the
/// rows, which takes half the time. Queries see no difference.
const KEY: [&str; 2] = ["id TEXT PRIMARY KEY,", "id TEXT NOT NULL,"];

/// Create the tables of a new database.
pub fn create(db: &Connection) -> Result<()> {
    db.execute_batch(&include_str!("../schema.sql").replacen(KEY[0], KEY[1], 1))?;
    db.execute_batch(COMPACT)?;
    db.execute(
        "INSERT INTO schema_versions VALUES(?,0,'freeCG compact links')",
        [freecg_contracts::LAYOUT],
    )?;
    Ok(())
}

/// Numbers for texts that repeat.
#[derive(Default)]
struct Texts {
    known: HashMap<String, i64>,
    key: String,
}

impl Texts {
    /// The number of these texts, and whether it is new.
    fn number(&mut self, texts: [Option<&str>; 3]) -> (i64, bool) {
        self.key.clear();
        for text in texts {
            // The length keeps neighbouring texts apart.
            let _ = match text {
                Some(text) => write!(self.key, "{}:{text}", text.len()),
                None => write!(self.key, "-"),
            };
        }
        if let Some(number) = self.known.get(&self.key) {
            return (*number, false);
        }
        let number = self.known.len() as i64 + 1;
        self.known.insert(self.key.clone(), number);
        (number, true)
    }
}

pub struct Link<'a> {
    /// Rowids in `nodes`.
    pub source: i64,
    pub target: i64,
    pub kind: &'a str,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub metadata: Option<&'a str>,
    pub provenance: Option<&'a str>,
}

/// Writes the links of a database. Those of one source should come together.
pub struct Links<'c> {
    db: &'c Connection,
    labels: Texts,
    insert: Statement<'c>,
    /// The last source and its number of links.
    last: (i64, i64),
    /// No source above this one has links yet.
    highest: i64,
}

impl<'c> Links<'c> {
    /// Also continues in a database that already has links.
    pub fn new(db: &'c Connection) -> Result<Self> {
        let mut labels = Texts::default();
        let mut stmt = db.prepare("SELECT kind,metadata,provenance FROM labels ORDER BY number")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let text = |i| r.get_ref(i)?.as_str_or_null().map_err(Into::into);
            let text = |i| -> Result<Option<&str>> { text(i) };
            labels.number([text(0)?, text(1)?, text(2)?]);
        }
        Ok(Self {
            db,
            labels,
            insert: db.prepare(
                "INSERT INTO links(source,place,target,label,line,col) VALUES(?,?,?,?,?,?)",
            )?,
            last: (0, 0),
            highest: db.query_row("SELECT coalesce(max(source),0) FROM links", [], |r| {
                r.get(0)
            })?,
        })
    }

    pub fn add(&mut self, link: &Link<'_>) -> Result<()> {
        if self.last.0 != link.source {
            let mut place = 0;
            if link.source > self.highest {
                self.highest = link.source;
            } else {
                let next = "SELECT coalesce(max(place)+1,0) FROM links WHERE source=?";
                let mut next = self.db.prepare_cached(next)?;
                place = next.query_row([link.source], |r| r.get(0))?;
            }
            self.last = (link.source, place);
        }
        let texts = [Some(link.kind), link.metadata, link.provenance];
        let (label, new) = self.labels.number(texts);
        if new {
            self.db
                .prepare_cached("INSERT INTO labels VALUES(?,?,?,?)")?
                .execute(params![label, link.kind, link.metadata, link.provenance])?;
        }
        self.insert.execute(params![
            link.source,
            self.last.1,
            link.target,
            label,
            link.line,
            link.column
        ])?;
        self.last.1 += 1;
        Ok(())
    }

    /// As `INSERT OR IGNORE` in the reference, where source, target, kind, line
    /// and column identify an edge.
    pub fn add_new(&mut self, link: &Link<'_>) -> Result<()> {
        let known = self
            .db
            .prepare_cached(
                "SELECT 1 FROM links l JOIN labels k ON k.number=l.label
                WHERE l.source=? AND l.target=? AND k.kind=? AND l.line IS ? AND l.col IS ?",
            )?
            .exists(params![
                link.source,
                link.target,
                link.kind,
                link.line,
                link.column
            ])?;
        if known {
            return Ok(());
        }
        self.add(link)
    }
}

pub struct Reference<'a> {
    /// Rowids in `nodes` and `files`.
    pub node: i64,
    pub file: i64,
    pub name: &'a str,
    pub kind: &'a str,
    pub line: u32,
    pub column: u32,
    pub candidates: Option<&'a str>,
}

/// Writes the unresolved references of a new database.
pub struct References<'c> {
    db: &'c Connection,
    names: Texts,
    insert: Statement<'c>,
}

impl<'c> References<'c> {
    pub fn new(db: &'c Connection) -> Result<Self> {
        Ok(Self {
            db,
            names: Texts::default(),
            insert: db.prepare("INSERT INTO refs VALUES(?,?,?,?,?,?)")?,
        })
    }

    pub fn add(&mut self, site: &Reference<'_>) -> Result<()> {
        let (name, new) = self.names.number([Some(site.name), Some(site.kind), None]);
        if new {
            let tail = site.name.rsplit_once('.').map(|(_, tail)| tail);
            self.db
                .prepare_cached("INSERT INTO names VALUES(?,?,?,?)")?
                .execute(params![name, site.name, site.kind, tail])?;
        }
        self.insert.execute(params![
            site.node,
            name,
            site.line,
            site.column,
            site.file,
            site.candidates
        ])?;
        Ok(())
    }
}

/// The rowid of a node.
pub fn node(db: &Connection, id: &str) -> Result<Option<i64>> {
    db.prepare_cached("SELECT rowid FROM nodes WHERE id=?")?
        .query_row([id], |r| r.get(0))
        .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(db: &Connection, sql: &str) -> String {
        let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let count = stmt.parameter_count();
        let rows = stmt.query_map(rusqlite::params_from_iter(vec!["x"; count]), |r| {
            r.get::<_, String>(3)
        });
        let rows: Result<Vec<_>> = rows.unwrap().collect();
        rows.unwrap().join("\n")
    }

    /// Text IDs reach the links through the index of `nodes`, and no query
    /// visits all links or looks up what it does not need.
    #[test]
    fn views_use_the_indexes() {
        let db = Connection::open_in_memory().unwrap();
        create(&db).unwrap();
        for (sql, wanted) in [
            (
                "SELECT target,kind FROM edges WHERE source=?",
                "l USING PRIMARY KEY (source=?)",
            ),
            (
                "SELECT source,kind FROM edges WHERE target=?",
                "l USING COVERING INDEX links_target (target=?)",
            ),
            (
                "SELECT file_path FROM unresolved_refs WHERE reference_name=? AND candidates IS NOT NULL",
                "INDEX refs_candidates",
            ),
            (
                "SELECT rowid FROM nodes WHERE id=?",
                "nodes USING COVERING INDEX nodes_id (id=?)",
            ),
        ] {
            let plan = plan(&db, sql);
            assert!(plan.contains(wanted), "{sql}\n{plan}");
            assert!(!plan.contains("SCAN l"), "{sql}\n{plan}");
        }
        let plan = plan(&db, "SELECT source,target FROM edges");
        assert!(!plan.contains(" k "), "{plan}");
    }

    #[test]
    fn numbers_keep_texts_apart() {
        let mut texts = Texts::default();
        let mut number = |a, b, c| texts.number([a, b, c]).0;
        assert_eq!(number(Some("a"), Some("b"), None), 1);
        assert_eq!(number(Some("a"), None, Some("b")), 2);
        assert_eq!(number(Some("ab"), Some(""), None), 3);
        assert_eq!(number(Some("a"), Some("b"), None), 1);
        assert_eq!(number(Some(""), Some("ab"), None), 4);
    }
}
