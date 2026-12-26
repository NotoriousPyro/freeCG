// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Symbol lookup over one snapshot: the shared baseline's own indexes plus an
//! in-memory index of the checkout's private nodes. Ranking follows
//! `searchNodes` in SpannerCG's src/db/queries.ts. With no private changes the results
//! come from one full-text index, as in the reference. Otherwise private rows
//! are scored with the baseline's corpus statistics.
use crate::{check, checkout::Snapshot, node_of, storage, OverlayReader};
use freecg_contracts::{phase, Edge, Error, Node, Reader, Result};
use freecg_worktrees::inventory::Aside;
use rusqlite::{params_from_iter, types::Value as Sql, Connection, Row};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    ops::RangeInclusive,
    path::Path,
    sync::{atomic::AtomicBool, Mutex, OnceLock},
};

pub(crate) mod bodies;
mod explore;
mod history;
pub mod rank;
pub mod words;
pub use explore::Infix;
pub use history::History;
use rank::units;
pub use words::Topic;

/// A node with its v1 attributes decoded.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub detail: Detail,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Detail {
    pub qualified_name: String,
    pub language: String,
    pub end_line: u32,
    pub docstring: Option<String>,
    pub signature: Option<String>,
    #[serde(default)]
    pub is_exported: u8,
}

impl Symbol {
    /// The kind to show: a theorem of Lean is a function in the graph.
    pub fn shown_kind(&self) -> &str {
        let word = (self.kind == "function" && self.detail.language == "lean")
            .then(|| self.detail.signature.as_deref()?.split_whitespace().next())
            .flatten();
        word.filter(|word| LEAN.contains(word))
            .unwrap_or(&self.kind)
    }

    /// Whether an attribute of Lean makes a declaration of this name from this one, as
    /// `@[to_additive]` makes `sum_x` from `prod_x`.
    pub fn makes(&self, name: &str) -> bool {
        self.detail.language == "lean"
            && (self.detail.docstring.as_deref())
                .is_some_and(|doc| doc.contains(&format!("Also makes `{name}` (`@[")))
    }

    /// The qualified name as the language writes it.
    pub fn shown_name(&self) -> Cow<'_, str> {
        let name = &self.detail.qualified_name;
        match self.detail.language.as_str() {
            "lean" => name.replace("::", ".").into(),
            _ => name.into(),
        }
    }
}

/// Words that declare something in Lean which is no plain function.
const LEAN: [&str; 6] = ["theorem", "lemma", "axiom", "instance", "abbrev", "opaque"];

impl TryFrom<Node> for Symbol {
    type Error = Error;
    fn try_from(n: Node) -> Result<Self> {
        Ok(Self {
            detail: serde_json::from_str(&n.attributes).map_err(|_| Error::Corrupt)?,
            id: n.id,
            kind: n.kind,
            name: n.name,
            file: n.file,
            line: n.line,
            column: n.column,
        })
    }
}

#[derive(Clone, Debug)]
pub struct FileInfo {
    pub path: String,
    pub language: String,
    pub nodes: usize,
}

#[derive(Debug, Default)]
pub struct Totals {
    pub nodes: usize,
    pub edges: usize,
    pub kinds: BTreeMap<String, usize>,
}

const COLUMNS: &str = "n.id,n.kind,n.name,n.file_path,n.start_line,n.start_column,
    n.qualified_name,n.language,n.end_line,n.docstring,n.signature,n.is_exported";

fn symbol(r: &Row<'_>) -> rusqlite::Result<Symbol> {
    Ok(Symbol {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        file: r.get(3)?,
        line: r.get(4)?,
        column: r.get(5)?,
        detail: Detail {
            qualified_name: r.get(6)?,
            language: r.get(7)?,
            end_line: r.get(8)?,
            docstring: r.get(9)?,
            signature: r.get(10)?,
            is_exported: r.get(11)?,
        },
    })
}

/// Order in the source, whether a row comes from the baseline or the delta.
fn placed(n: &Symbol) -> impl Ord + '_ {
    (&n.file, n.line, n.kind != "file", n.column, &n.id)
}

/// Insert one v1 node into a reference schema database.
pub(crate) fn insert(db: &Connection, n: &Node) -> rusqlite::Result<usize> {
    db.prepare_cached(
        "INSERT INTO nodes(id,kind,name,file_path,start_line,start_column,
            qualified_name,language,end_line,end_column,docstring,signature,visibility,is_exported,
            is_async,is_static,is_abstract,decorators,type_parameters,return_type,updated_at)
            VALUES (?1,?2,?3,?4,?5,?6,
            ?7->>'qualified_name',?7->>'language',?7->>'end_line',?7->>'end_column',
            ?7->>'docstring',?7->>'signature',?7->>'visibility',coalesce(?7->>'is_exported',0),
            ?7->>'is_async',?7->>'is_static',?7->>'is_abstract',?7->>'decorators',
            ?7->>'type_parameters',?7->>'return_type',0)",
    )?
    .execute(rusqlite::params![
        n.id,
        n.kind,
        n.name,
        n.file,
        n.line,
        n.column,
        n.attributes
    ])
}

#[derive(Default, Clone)]
pub struct Filter {
    pub kinds: Vec<String>,
    pub languages: Vec<String>,
}

/// SQL after `WHERE`, its parameters, and an ordering applied to each side.
struct Query<'a> {
    score: &'a str,
    condition: &'a str,
    order: &'a str,
    params: Vec<Sql>,
    limit: usize,
}

struct Private {
    db: Mutex<Connection>,
    /// JSON list of baseline node IDs that this checkout replaces or removes.
    masked: String,
    count: usize,
}

pub struct Catalog {
    snapshot: Snapshot,
    private: Option<Private>,
    projects: HashSet<String>,
    files: Vec<FileInfo>,
    /// Every name with its lowercase UTF-16 units. Read on the first typo.
    names: OnceLock<Vec<(String, Vec<u16>)>>,
    busiest: OnceLock<Vec<(String, usize)>>,
    /// Words of the changed files.
    own_words: OnceLock<words::Words>,
    aside: Aside,
}

impl Catalog {
    pub fn new(snapshot: Snapshot, root: &Path, cancel: &AtomicBool) -> Result<Self> {
        phase("catalog: changed nodes");
        let private = match &snapshot.overlay {
            None => None,
            Some(overlay) => Some(private(&snapshot, overlay, cancel)?),
        };
        let mut catalog = Self {
            projects: rank::project_names(root),
            snapshot,
            private,
            files: Vec::new(),
            names: OnceLock::new(),
            busiest: OnceLock::new(),
            own_words: OnceLock::new(),
            aside: Aside::default(),
        };
        phase("catalog: files");
        catalog.files = catalog.list_files()?;
        Ok(catalog)
    }

    /// Name the files that answers show last.
    pub fn with_aside(mut self, aside: Aside) -> Self {
        self.aside = aside;
        self
    }

    pub fn aside(&self) -> &Aside {
        &self.aside
    }

    /// Whether a query names a file or folder set aside.
    pub fn asks_for_aside(&self, query: &str) -> bool {
        let files = self.files.iter().map(|f| f.path.as_str());
        self.aside.named_in(query, files)
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn reader(&self) -> &dyn Reader {
        self.snapshot.reader()
    }

    /// Every indexed file by path.
    pub fn files(&self) -> &[FileInfo] {
        &self.files
    }

    fn list_files(&self) -> Result<Vec<FileInfo>> {
        let read = |db: &Connection, sql: &str| -> rusqlite::Result<Vec<FileInfo>> {
            db.prepare(sql)?
                .query_map([], |r| {
                    Ok(FileInfo {
                        path: r.get(0)?,
                        language: r.get(1)?,
                        nodes: r.get(2)?,
                    })
                })?
                .collect()
        };
        let mut files: BTreeMap<String, FileInfo> = self
            .snapshot
            .base
            .query(|db| read(db, "SELECT path,language,node_count FROM files"))?
            .into_iter()
            .map(|f| (f.path.clone(), f))
            .collect();
        let mut own = self.replaced_files()?;
        for path in &self.snapshot.replaced {
            files.remove(path);
            if self.snapshot.files.contains_key(path) {
                let (nodes, language) = own.remove(path).unwrap_or_default();
                let language = language
                    .or_else(|| freecg_worktrees::inventory::language(path).map(str::to_owned))
                    .unwrap_or_else(|| "unknown".into());
                files.insert(
                    path.clone(),
                    FileInfo {
                        path: path.clone(),
                        language,
                        nodes,
                    },
                );
            }
        }
        Ok(files.into_values().collect())
    }

    /// Nodes and language of the files that differ from the baseline. One query per
    /// side, as a checkout can have tens of thousands of them.
    fn replaced_files(&self) -> Result<HashMap<String, (usize, Option<String>)>> {
        let mut found = HashMap::new();
        let Some(private) = &self.private else {
            return Ok(found);
        };
        let mut add = |rows: Vec<(String, usize, Option<String>)>| {
            for (path, count, language) in rows {
                let (nodes, known) = found.entry(path).or_insert((0, None));
                *nodes += count;
                *known = known.take().or(language);
            }
        };
        const FIELDS: &str =
            "SELECT file_path,count(*),max(CASE WHEN kind='file' THEN language END) FROM nodes";
        let read = |db: &Connection, rest: &str, params: &[&str]| {
            db.prepare(&format!("{FIELDS} {rest} GROUP BY file_path"))?
                .query_map(params_from_iter(params), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        };
        let paths = serde_json::to_string(&self.snapshot.replaced).map_err(storage)?;
        add(self.snapshot.base.query(|db| {
            let rest = "WHERE file_path IN (SELECT value FROM json_each(?1))
                AND id NOT IN (SELECT value FROM json_each(?2))";
            read(db, rest, &[&paths, &private.masked])
        })?);
        add(read(&*private.db.lock().map_err(storage)?, "", &[]).map_err(storage)?);
        Ok(found)
    }

    /// Uses that lead to no symbol of this repository. Most of them belong to
    /// libraries or the language itself.
    pub fn unlinked(&self) -> Result<usize> {
        if let Some(count) = self.snapshot.unlinked {
            return Ok(count);
        }
        let [_, table] = self.snapshot.base.tables();
        self.snapshot.base.query(|db| {
            db.query_row(
                &format!(
                    "SELECT (SELECT count(*) FROM {table})
                        - (SELECT count(*) FROM unresolved_refs
                            WHERE reference_name=? AND candidates IS NOT NULL)"
                ),
                [freecg_extraction::resolve::RUN_TIME_NAME],
                |r| r.get(0),
            )
        })
    }

    pub fn totals(&self) -> Result<Totals> {
        let mask = self.private.as_ref().map_or("[]", |p| p.masked.as_str());
        // The index by kind has the answer. Only few nodes are left out.
        let all = "SELECT kind,count(*) FROM nodes GROUP BY kind";
        let kinds = |db: &Connection| -> rusqlite::Result<Vec<(String, usize)>> {
            db.prepare(all)?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        };
        let hidden = |db: &Connection| -> rusqlite::Result<HashMap<String, usize>> {
            db.prepare(
                "SELECT kind,count(*) FROM nodes
                WHERE id IN (SELECT value FROM json_each(?)) GROUP BY +kind",
            )?
            .query_map([mask], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        };
        let mut totals = Totals::default();
        let mut rows = self.snapshot.base.query(kinds)?;
        let hidden = self.snapshot.base.query(hidden)?;
        for (kind, count) in &mut rows {
            *count -= hidden.get(kind).copied().unwrap_or(0);
        }
        rows.retain(|(_, count)| *count > 0);
        let [table, _] = self.snapshot.base.tables();
        let mut edges: usize = self
            .snapshot
            .base
            .query(|db| db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)))?;
        if let Some(p) = &self.private {
            rows.extend(kinds(&*p.db.lock().map_err(storage)?).map_err(storage)?);
        }
        if let Some(overlay) = &self.snapshot.overlay {
            // Outgoing lists replace the baseline's as a whole.
            let db = overlay.db.lock().map_err(storage)?;
            let (added, ids): (usize, String) = db
                .query_row(
                    "SELECT coalesce(sum(json_array_length(value)),0),json_group_array(id)
                    FROM delta WHERE slot=2",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(storage)?;
            let removed = self.snapshot.base.count_outgoing(&ids)?;
            edges = edges + added - removed;
        }
        for (kind, count) in rows {
            totals.nodes += count;
            *totals.kinds.entry(kind).or_default() += count;
        }
        totals.edges = edges;
        Ok(totals)
    }

    /// Rows of both sides, baseline first. The caller restores a total order.
    fn rows(&self, q: &Query<'_>, filter: &Filter) -> Result<Vec<(Symbol, f64)>> {
        self.rows_by(q, filter, false)
    }

    /// `rows` for a condition that no index serves: read the nodes in parts. Equal
    /// rows keep the order that they have without parts.
    fn rows_by(
        &self,
        q: &Query<'_>,
        filter: &Filter,
        in_parts: bool,
    ) -> Result<Vec<(Symbol, f64)>> {
        // An index lists the rows of one kind after the other.
        let by_kind = !filter.kinds.is_empty();
        let read = |db: &Connection,
                    mask: Option<&str>,
                    part: Option<RangeInclusive<i64>>|
         -> rusqlite::Result<Vec<(Symbol, f64)>> {
            let mut params = q.params.clone();
            let mut clauses = String::new();
            for (column, values) in [("kind", &filter.kinds), ("language", &filter.languages)] {
                if !values.is_empty() {
                    params.push(Sql::Text(serde_json::json!(values).to_string()));
                    clauses += &format!(
                        " AND n.{column} IN (SELECT value FROM json_each(?{}))",
                        params.len()
                    );
                }
            }
            if let Some(mask) = mask {
                params.push(Sql::Text(mask.into()));
                clauses += &format!(
                    " AND n.id NOT IN (SELECT value FROM json_each(?{}))",
                    params.len()
                );
            }
            let mut index = "";
            if let Some(part) = part {
                clauses += &format!(" AND n.rowid BETWEEN {} AND {}", part.start(), part.end());
                index = match by_kind {
                    true => " INDEXED BY idx_nodes_kind",
                    false => " NOT INDEXED",
                };
            }
            let sql = format!(
                "SELECT {COLUMNS},{} AS score FROM nodes n{index} WHERE ({}){clauses} ORDER BY {} LIMIT {}",
                q.score, q.condition, q.order, q.limit
            );
            db.prepare_cached(&sql)?
                .query_map(params_from_iter(params), |r| Ok((symbol(r)?, r.get(12)?)))?
                .collect()
        };
        let mask = self.private.as_ref().map(|p| p.masked.as_str());
        let base = &self.snapshot.base;
        let mut rows = if in_parts && filter.languages.is_empty() {
            let parts = base.scan(|db, part| read(db, mask, Some(part)))?;
            let mut rows = parts.concat();
            if by_kind {
                rows.sort_by(|a, b| a.0.kind.cmp(&b.0.kind));
            }
            rows
        } else {
            base.query(|db| read(db, mask, None))?
        };
        if let Some(p) = &self.private {
            let own = read(&*p.db.lock().map_err(storage)?, None, None);
            rows.extend(own.map_err(storage)?);
        }
        Ok(rows)
    }

    fn select(&self, condition: &str, order: &str, param: &str) -> Result<Vec<Symbol>> {
        let rows = self.rows(
            &Query {
                score: "0.0",
                condition,
                order,
                params: vec![Sql::Text(param.into())],
                limit: i32::MAX as usize,
            },
            &Filter::default(),
        )?;
        Ok(rows.into_iter().map(|(n, _)| n).collect())
    }

    /// Exact name, by path, line, kind and ID.
    pub fn named(&self, name: &str) -> Result<Vec<Symbol>> {
        let mut rows = self.select("n.name=?1", "n.rowid", name)?;
        if rows.is_empty() && self.files.iter().any(|f| f.language == "lean") {
            let phrase = format!("docstring : \"{}\"", name.replace('"', ""));
            let made = "n.rowid IN (SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ?1)";
            rows = self.select(made, "n.rowid", &phrase)?;
            rows.retain(|n| n.makes(name));
        }
        rows.sort_by(|a, b| {
            (&a.file, a.line, &a.kind, &a.id).cmp(&(&b.file, b.line, &b.kind, &b.id))
        });
        Ok(rows)
    }

    pub fn prefixed(&self, prefix: &str, limit: usize) -> Result<Vec<Symbol>> {
        let mut rows = self.select(
            "n.name>=?1 AND n.name<?1||char(65535)",
            "n.name,n.rowid",
            prefix,
        )?;
        rows.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| placed(a).cmp(&placed(b))));
        rows.truncate(limit);
        Ok(rows)
    }

    pub fn in_file(&self, path: &str) -> Result<Vec<Symbol>> {
        let mut rows = self.select("n.file_path=?1", "n.start_line,n.rowid", path)?;
        rows.sort_by(|a, b| placed(a).cmp(&placed(b)));
        Ok(rows)
    }

    pub fn get(&self, ids: &[String], cancel: &AtomicBool) -> Result<HashMap<String, Symbol>> {
        let mut found = HashMap::with_capacity(ids.len());
        for batch in ids.chunks(512) {
            for node in self.reader().nodes(batch, cancel)?.into_iter().flatten() {
                found.insert(node.id.clone(), node.try_into()?);
            }
        }
        Ok(found)
    }

    /// Paths of other files with a resolved, non-containment edge into `path`.
    pub fn dependents(&self, path: &str, cancel: &AtomicBool) -> Result<Vec<String>> {
        use freecg_contracts::Direction::Incoming;
        let ids: Vec<_> = self.in_file(path)?.into_iter().map(|n| n.id).collect();
        let mut sources = HashSet::new();
        for batch in ids.chunks(512) {
            for Edge { source, kind, .. } in self
                .reader()
                .edges(batch, Incoming, cancel)?
                .into_iter()
                .flatten()
            {
                if kind != "contains" {
                    sources.insert(source);
                }
            }
        }
        let sources: Vec<_> = sources.into_iter().collect();
        let mut files: Vec<_> = self
            .get(&sources, cancel)?
            .into_values()
            .map(|n| n.file)
            .collect();
        files.retain(|f| f != path);
        files.sort();
        files.dedup();
        Ok(files)
    }

    pub fn search(&self, query: &str, limit: usize, filter: &Filter) -> Result<Vec<(Symbol, f64)>> {
        self.search_with(query, limit, filter, true)
    }

    /// `broad` allows the substring and typo scans when no word matches.
    fn search_with(
        &self,
        query: &str,
        limit: usize,
        filter: &Filter,
        broad: bool,
    ) -> Result<Vec<(Symbol, f64)>> {
        let parsed = rank::parse(query);
        let mut filter = filter.clone();
        filter.kinds.extend(parsed.kinds.iter().cloned());
        filter.languages.extend(parsed.languages.iter().cloned());
        let text = parsed.text.as_str();
        let mut rows = if text.is_empty() {
            let mut all = self.rows(
                &Query {
                    score: "1.0",
                    condition: "1",
                    order: "n.name",
                    params: vec![],
                    limit: limit * 5,
                },
                &filter,
            )?;
            all.sort_by(|a, b| a.0.name.cmp(&b.0.name));
            all.truncate(limit * 5);
            all
        } else {
            self.full_text(text, (limit * 5).max(100), &filter)?
        };
        if rows.is_empty() && !broad && !words(text).is_empty() && !operator(text) {
            return Ok(rows);
        }
        if rows.is_empty() && units(text) >= 2 {
            rows = self.rows_by(
                &Query {
                    score: "CASE WHEN n.name=?1 THEN 1.0 WHEN n.name LIKE ?1||'%' THEN 0.9
                        WHEN n.name LIKE '%'||?1||'%' THEN 0.8 ELSE 0.7 END",
                    condition: "n.name LIKE '%'||?1||'%' OR n.qualified_name LIKE '%'||?1||'%'",
                    order: "score DESC,length(n.name)",
                    params: vec![Sql::Text(text.into())],
                    limit,
                },
                &filter,
                true,
            )?;
            rows.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| a.0.name.chars().count().cmp(&b.0.name.chars().count()))
            });
            rows.truncate(limit);
        }
        if rows.is_empty() && units(text) >= 3 {
            rows = self.fuzzy(text, limit, &filter)?;
        }
        if rows.is_empty() {
            return Ok(rows);
        }
        // Common compound names can push a short exact match out of the fetch.
        let best = rows.iter().map(|r| r.1).fold(f64::MIN, f64::max);
        let mut seen: HashSet<String> = rows.iter().map(|r| r.0.id.clone()).collect();
        for term in query.split_whitespace().filter(|t| units(t) >= 2) {
            let exact = self.rows(
                &Query {
                    score: "0.0",
                    // The index on lower(name) serves the first comparison.
                    condition: "lower(n.name)=lower(?1) AND n.name=?1 COLLATE NOCASE",
                    order: "n.rowid",
                    params: vec![Sql::Text(term.into())],
                    limit: 20,
                },
                &filter,
            )?;
            for (n, _) in exact.into_iter().take(20) {
                if seen.insert(n.id.clone()) {
                    rows.push((n, best));
                }
            }
        }
        let scoring = if text.is_empty() { query } else { text };
        let paths = rank::Paths::new(scoring, &self.projects);
        for (n, score) in &mut rows {
            *score += rank::kind_bonus(&n.kind)
                + paths.score(&n.file)
                + rank::name_bonus(&n.name, scoring);
        }
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        rows.truncate(limit);
        rows.retain(|(n, _)| {
            let (path, name) = (n.file.to_lowercase(), n.name.to_lowercase());
            (parsed.paths.is_empty() || parsed.paths.iter().any(|p| path.contains(p)))
                && (parsed.names.is_empty() || parsed.names.iter().any(|p| name.contains(p)))
        });
        Ok(rows)
    }

    fn full_text(&self, text: &str, limit: usize, filter: &Filter) -> Result<Vec<(Symbol, f64)>> {
        let terms: Vec<String> = text
            .replace("::", " ")
            .replace(['\'', '"', '*', '(', ')', ':', '^'], "")
            .split_whitespace()
            .filter(|t| !operator(t))
            .map(str::to_owned)
            .collect();
        if terms.is_empty() {
            return Ok(vec![]);
        }
        let expression = terms
            .iter()
            .map(|t| format!("\"{t}\"*"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let read = |db: &Connection, mask: Option<&str>, limit: usize| -> rusqlite::Result<_> {
            let mut params = vec![Sql::Text(expression.clone())];
            let mut clauses = String::new();
            for (column, values) in [("kind", &filter.kinds), ("language", &filter.languages)] {
                if !values.is_empty() {
                    params.push(Sql::Text(serde_json::json!(values).to_string()));
                    clauses += &format!(
                        " AND n.{column} IN (SELECT value FROM json_each(?{}))",
                        params.len()
                    );
                }
            }
            if let Some(mask) = mask {
                params.push(Sql::Text(mask.into()));
                clauses += &format!(
                    " AND n.id NOT IN (SELECT value FROM json_each(?{}))",
                    params.len()
                );
            }
            let sql = format!(
                "SELECT {COLUMNS},abs(bm25(nodes_fts,0,20,5,1,2)) AS score
                FROM nodes_fts JOIN nodes n ON n.rowid=nodes_fts.rowid
                WHERE nodes_fts MATCH ?1{clauses}
                ORDER BY bm25(nodes_fts,0,20,5,1,2) LIMIT {limit}"
            );
            let rows: rusqlite::Result<Vec<(Symbol, f64)>> = db
                .prepare_cached(&sql)?
                .query_map(params_from_iter(params), |r| Ok((symbol(r)?, r.get(12)?)))?
                .collect();
            rows
        };
        let mask = self.private.as_ref().map(|p| p.masked.as_str());
        let mut rows = self.snapshot.base.query(|db| read(db, mask, limit))?;
        let Some(p) = &self.private else {
            return Ok(rows);
        };
        let own = read(&*p.db.lock().map_err(storage)?, None, p.count.max(1)).map_err(storage)?;
        if own.is_empty() {
            return Ok(rows);
        }
        let corpus = self.snapshot.base.query(|db| Corpus::read(db, &terms))?;
        rows.extend(own.into_iter().map(|(n, _)| {
            let score = corpus.score(&n);
            (n, score)
        }));
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        rows.truncate(limit);
        Ok(rows)
    }

    fn all_names(&self) -> Result<&[(String, Vec<u16>)]> {
        if let Some(names) = self.names.get() {
            return Ok(names);
        }
        let mut names: Vec<String> = self.each(|db, _| {
            db.prepare("SELECT DISTINCT name FROM nodes")?
                .query_map([], |r| r.get(0))?
                .collect()
        })?;
        names.sort();
        names.dedup();
        Ok(self.names.get_or_init(|| {
            names
                .into_iter()
                .map(|n| {
                    let lower = n.to_lowercase().encode_utf16().collect();
                    (n, lower)
                })
                .collect()
        }))
    }

    fn fuzzy(&self, text: &str, limit: usize, filter: &Filter) -> Result<Vec<(Symbol, f64)>> {
        let wanted: Vec<u16> = text.to_lowercase().encode_utf16().collect();
        let max = if wanted.len() <= 4 { 1 } else { 2 };
        let mut near: Vec<(usize, &str)> = self
            .all_names()?
            .iter()
            .filter_map(|(name, lower)| {
                rank::distance(lower, &wanted, max).map(|d| (d, name.as_str()))
            })
            .collect();
        near.sort_by_key(|(d, _)| *d);
        let mut out = Vec::new();
        for (d, name) in near.into_iter().take((limit * 2).max(50)) {
            if out.len() >= limit {
                break;
            }
            let rows = self.rows(
                &Query {
                    score: "0.0",
                    condition: "n.name=?1",
                    order: "n.rowid",
                    params: vec![Sql::Text(name.into())],
                    limit: 5,
                },
                filter,
            )?;
            out.extend(
                rows.into_iter()
                    .take(5)
                    .map(|(n, _)| (n, 1.0 / (1 + d) as f64)),
            );
        }
        out.truncate(limit);
        Ok(out)
    }
}

/// Words that FTS5 reads as operators.
fn operator(word: &str) -> bool {
    ["AND", "OR", "NOT", "NEAR"]
        .iter()
        .any(|o| word.eq_ignore_ascii_case(o))
}

fn private(
    snapshot: &Snapshot,
    overlay: &OverlayReader<'_>,
    cancel: &AtomicBool,
) -> Result<Private> {
    let mut ids: Vec<String> = Vec::new();
    let mut nodes = Vec::new();
    {
        let db = overlay.db.lock().map_err(storage)?;
        let mut stmt = db
            .prepare("SELECT id,value FROM delta WHERE slot=0 ORDER BY id")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let id: String = row.get(0).map_err(storage)?;
            let text = row.get_ref(1).map_err(storage)?.as_str().map_err(storage)?;
            nodes.extend(node_of(&id, text)?);
            ids.push(id);
        }
    }
    let place = |n: &Node| (n.file.clone(), n.line, n.kind != "file", n.column);
    nodes.sort_by_cached_key(place);
    let mut db = Connection::open_in_memory().map_err(storage)?;
    let tx = db.transaction().map_err(storage)?;
    tx.execute_batch(include_str!("../../../sqlite/schema.sql"))
        .map_err(storage)?;
    // With many nodes, the indexes are much faster to build at the end.
    let indexes: Vec<(String, String, String)> = tx
        .prepare(
            "SELECT type,name,sql FROM sqlite_master
            WHERE tbl_name='nodes' AND type IN ('index','trigger') AND sql IS NOT NULL",
        )
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect()
        })
        .map_err(storage)?;
    for (kind, name, _) in &indexes {
        tx.execute_batch(&format!("DROP {kind} {name}"))
            .map_err(storage)?;
    }
    for node in &nodes {
        check(cancel)?;
        insert(&tx, node).map_err(storage)?;
    }
    for (.., sql) in &indexes {
        check(cancel)?;
        tx.execute_batch(sql).map_err(storage)?;
    }
    tx.execute_batch("INSERT INTO nodes_fts(nodes_fts) VALUES('rebuild')")
        .map_err(storage)?;
    tx.commit().map_err(storage)?;
    // New nodes hide nothing. Every query carries this list, so it has to be short.
    let ids = serde_json::to_string(&ids).map_err(storage)?;
    let masked = snapshot.base.query(|db| {
        let known = "SELECT json_group_array(id) FROM nodes
            WHERE id IN (SELECT value FROM json_each(?))";
        db.query_row(known, [&ids], |r| r.get(0))
    })?;
    Ok(Private {
        db: Mutex::new(db),
        masked,
        count: nodes.len(),
    })
}

/// Baseline statistics for FTS5's bm25() with the reference's column weights.
struct Corpus {
    average: f64,
    /// Words of each phrase and its inverse document frequency.
    phrases: Vec<(Vec<String>, f64)>,
}

/// Approximates FTS5's unicode61 tokenizer. It does not fold diacritics.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl Corpus {
    fn read(db: &Connection, terms: &[String]) -> rusqlite::Result<Self> {
        // Record 1 holds the row count, then the token count of each column.
        let block: Vec<u8> =
            db.query_row("SELECT block FROM nodes_fts_data WHERE id=1", [], |r| {
                r.get(0)
            })?;
        let mut numbers = Vec::new();
        let mut value = 0u64;
        for byte in block {
            value = value << 7 | u64::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                numbers.push(value);
                value = 0;
            }
        }
        let rows = numbers.first().copied().unwrap_or_default().max(1) as f64;
        let tokens: u64 = numbers.iter().skip(1).take(5).sum();
        let mut phrases = Vec::new();
        for term in terms {
            let hits: f64 = db
                .prepare_cached("SELECT count(*) FROM nodes_fts WHERE nodes_fts MATCH ?")?
                .query_row([format!("\"{term}\"*")], |r| r.get(0))?;
            let idf = ((rows - hits + 0.5) / (hits + 0.5)).ln();
            phrases.push((words(term), if idf <= 0.0 { 1e-6 } else { idf }));
        }
        Ok(Self {
            average: (tokens as f64 / rows).max(1.0),
            phrases,
        })
    }

    fn score(&self, n: &Symbol) -> f64 {
        let columns = [
            (0.0, words(&n.id)),
            (20.0, words(&n.name)),
            (5.0, words(&n.detail.qualified_name)),
            (1.0, words(n.detail.docstring.as_deref().unwrap_or(""))),
            (2.0, words(n.detail.signature.as_deref().unwrap_or(""))),
        ];
        let length = columns.iter().map(|(_, w)| w.len()).sum::<usize>() as f64;
        let norm = 1.2 * (1.0 - 0.75 + 0.75 * length / self.average);
        self.phrases
            .iter()
            .filter(|(phrase, _)| !phrase.is_empty())
            .map(|(phrase, idf)| {
                let frequency: f64 = columns
                    .iter()
                    .map(|(weight, text)| {
                        let hits = text
                            .windows(phrase.len())
                            .filter(|w| {
                                let last = phrase.len() - 1;
                                w[..last] == phrase[..last]
                                    && w[last].starts_with(phrase[last].as_str())
                            })
                            .count();
                        weight * hits as f64
                    })
                    .sum();
                idf * (frequency * 2.2) / (frequency + norm)
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_give_the_rows_of_one_scan() {
        let name = format!("freecg-parts-{}.sqlite", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA synchronous=OFF; BEGIN").unwrap();
        db.execute_batch(include_str!("../../../sqlite/schema.sql"))
            .unwrap();
        // Enough for threads. Many names are equally good.
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<70000)
            INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,end_line,
                start_column,end_column,updated_at)
            SELECT 'n'||i,CASE i%3 WHEN 0 THEN 'function' WHEN 1 THEN 'class' ELSE 'method' END,
                'x'||(i%700)||'Some','q'||i,'f'||(i/50)||'.ts','typescript',i,i,0,0,0 FROM n;
            INSERT INTO edges(source,target,kind)
            SELECT id,'n'||(rowid+1),'calls' FROM nodes WHERE rowid%7=1;
            COMMIT",
        )
        .unwrap();
        db.close().unwrap();
        let catalog = Catalog::over(&path, Path::new("x")).unwrap();
        for kinds in [vec![], vec!["class"], vec!["method", "function"]] {
            for (word, limit) in [("Some", 40), ("some", 3000), ("99", 30), ("nothing", 5)] {
                let filter = Filter {
                    kinds: kinds.iter().map(|k| k.to_string()).collect(),
                    languages: vec![],
                };
                let query = Query {
                    score: "CASE WHEN n.name LIKE '%'||?1||'%' THEN 0.8 ELSE 0.7 END",
                    condition: "n.name LIKE '%'||?1||'%' OR n.qualified_name LIKE '%'||?1||'%'",
                    order: "score DESC,length(n.name)",
                    params: vec![Sql::Text(word.into())],
                    limit,
                };
                let ids = |in_parts| {
                    let mut rows = catalog.rows_by(&query, &filter, in_parts).unwrap();
                    rows.sort_by(|a, b| {
                        (b.1.total_cmp(&a.1)).then_with(|| a.0.name.len().cmp(&b.0.name.len()))
                    });
                    rows.truncate(limit);
                    rows.into_iter().map(|(n, _)| n.id).collect::<Vec<_>>()
                };
                assert_eq!(ids(true), ids(false), "{kinds:?} {word}");
            }
        }
        let run = AtomicBool::new(false);
        let inside = |file: &str| {
            let sql = "SELECT count(*) FROM edges e JOIN nodes s ON s.id=e.source
                JOIN nodes t ON t.id=e.target AND t.file_path=s.file_path WHERE s.file_path=?";
            let base = &catalog.snapshot.base;
            base.query(|db| db.query_row(sql, [file], |r| r.get::<_, usize>(0)))
        };
        let busiest = catalog.busiest(&run).unwrap();
        assert_eq!(busiest.len(), 20);
        for (file, count) in busiest {
            assert_eq!(inside(file).unwrap(), *count, "{file}");
        }
        drop(catalog);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn private_scores_match_fts5() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../../sqlite/schema.sql"))
            .unwrap();
        for (i, (name, docs)) in [
            ("target", "runs the target again"),
            ("target_two", ""),
            ("other", "mentions targets and foo.bar"),
            (
                "fooBar",
                "a longer text that has many words but no match at all",
            ),
            ("bar", ""),
            ("unrelated", ""),
            ("nothing", ""),
            ("here", ""),
        ]
        .iter()
        .enumerate()
        {
            let attributes = serde_json::json!({"qualified_name":format!("m::{name}"),
                "language":"rust","end_line":2,"end_column":0,"docstring":docs,"signature":"(x: i32)"});
            let node = Node {
                id: format!("function:{i}"),
                kind: "function".into(),
                name: name.to_string(),
                file: "a.rs".into(),
                line: 1,
                column: 0,
                attributes: attributes.to_string(),
            };
            insert(&db, &node).unwrap();
        }
        for terms in [vec!["target"], vec!["foo.bar", "target"], vec!["x"]] {
            let terms: Vec<String> = terms.into_iter().map(str::to_owned).collect();
            let corpus = Corpus::read(&db, &terms).unwrap();
            let expression = terms
                .iter()
                .map(|t| format!("\"{t}\"*"))
                .collect::<Vec<_>>()
                .join(" OR ");
            let mut stmt = db
                .prepare(&format!(
                    "SELECT {COLUMNS},abs(bm25(nodes_fts,0,20,5,1,2)) FROM nodes_fts
                    JOIN nodes n ON n.rowid=nodes_fts.rowid WHERE nodes_fts MATCH ?"
                ))
                .unwrap();
            let rows: Vec<(Symbol, f64)> = stmt
                .query_map([expression], |r| Ok((symbol(r)?, r.get(12)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(!rows.is_empty());
            for (n, expected) in rows {
                let score = corpus.score(&n);
                assert!(
                    (score - expected).abs() < 1e-9,
                    "{} {terms:?}: {score} {expected}",
                    n.name
                );
            }
        }
    }
}
