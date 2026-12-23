// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lookups for the explore tool. Each reads both sides of a view.
use super::{rank, storage, symbol, Catalog, Filter, Private, Query, Symbol, COLUMNS};
use crate::{check, checkout::Snapshot};
use freecg_contracts::{Direction, Error, Result, View};
use freecg_extraction::files::FastMap;
use freecg_sqlite::SqliteReader;
use rusqlite::{params, types::Value as Sql, Connection};
use std::{
    collections::{BinaryHeap, HashMap, HashSet},
    ops::RangeInclusive,
    path::Path,
    sync::atomic::AtomicBool,
};

/// Nodes whose name contains a term, shortest names first. Kinds of a group
/// compete for its limit, and groups follow each other.
#[derive(Default, Debug)]
pub struct Infix {
    pub anywhere: Vec<Symbol>,
    /// Without names that start with the term.
    pub inside: Vec<Symbol>,
}

/// Name length, kind and row of a match: the order of the reference's scan.
type Match = (usize, usize, bool, i64);

#[derive(Default)]
struct Shortest(BinaryHeap<Match>);

impl Shortest {
    fn add(&mut self, m: Match, limit: usize) {
        if self.0.len() < limit {
            self.0.push(m);
        } else if self.0.peek().is_some_and(|last| m < *last) {
            self.0.pop();
            self.0.push(m);
        }
    }
}

/// SQL LIKE for terms without `%`: ASCII case is ignored and `_` is any char.
struct Pattern {
    lower: String,
    wild: Option<Vec<char>>,
}

impl Pattern {
    fn new(term: &str) -> Self {
        let lower = term.to_ascii_lowercase();
        let wild = lower.contains('_').then(|| lower.chars().collect());
        Self { lower, wild }
    }

    /// Whether the term is in a lowercase name, and whether it starts it.
    fn find(&self, name: &str) -> (bool, bool) {
        let Some(wild) = &self.wild else {
            return (name.contains(&self.lower), name.starts_with(&self.lower));
        };
        let name: Vec<char> = name.chars().collect();
        let mut hits = name
            .windows(wild.len())
            .map(|w| w.iter().zip(wild).all(|(c, p)| *p == '_' || c == p));
        let first = hits.next().unwrap_or(false);
        (first || hits.any(|h| h), first)
    }
}

impl Catalog {
    /// A view of an existing reference database, without private changes. Only
    /// for comparing tools on one graph.
    #[doc(hidden)]
    pub fn over(database: &Path, root: &Path) -> Result<Self> {
        let view = View {
            repository: "comparison".into(),
            generation: 1,
        };
        let base = SqliteReader::open(database, view)?;
        let snapshot = Snapshot::fetched(base, Vec::new(), Default::default());
        Self::new(snapshot, root, &AtomicBool::new(false))
    }

    /// Run a query on the baseline and the private nodes. The second argument
    /// lists the baseline nodes to leave out.
    pub(super) fn each<T>(
        &self,
        run: impl Fn(&Connection, &str) -> rusqlite::Result<Vec<T>>,
    ) -> Result<Vec<T>> {
        let mask = self.private.as_ref().map_or("[]", |p| p.masked.as_str());
        let mut rows = self.snapshot.base.query(|db| run(db, mask))?;
        if let Some(Private { db, .. }) = &self.private {
            rows.extend(run(&*db.lock().map_err(storage)?, "[]").map_err(storage)?);
        }
        Ok(rows)
    }

    /// Whether a word names the project as a whole.
    pub fn is_project(&self, word: &str) -> bool {
        self.projects.contains(&rank::token(word))
    }

    /// `search` for names that start with `text`. It skips the scans that can
    /// only find names with `text` elsewhere.
    pub fn search_prefix(
        &self,
        text: &str,
        limit: usize,
        filter: &Filter,
    ) -> Result<Vec<(Symbol, f64)>> {
        self.search_with(text, limit, filter, false)
    }

    /// `findNodesByExactName`: names in any case. A file that also defines a
    /// rare name of the query is preferred.
    pub fn exact(
        &self,
        names: &[String],
        limit: usize,
        kinds: &[&str],
        cancel: &AtomicBool,
    ) -> Result<Vec<(Symbol, f64)>> {
        const SAME: &str = "lower(n.name)=lower(?1) AND n.name=?1 COLLATE NOCASE";
        let filter = Filter {
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            languages: vec![],
        };
        let kinds = serde_json::json!(kinds).to_string();
        let mut rare: HashSet<String> = HashSet::new();
        for name in names {
            check(cancel)?;
            let files: HashSet<String> = self
                .each(|db, mask| {
                    db.prepare_cached(&format!(
                        "SELECT DISTINCT n.file_path FROM nodes n WHERE {SAME}
                        AND n.kind IN (SELECT value FROM json_each(?2))
                        AND n.id NOT IN (SELECT value FROM json_each(?3)) LIMIT 10"
                    ))?
                    .query_map([name.as_str(), &kinds, mask], |r| r.get(0))?
                    .collect()
                })?
                .into_iter()
                .collect();
            if files.len() < 10 {
                rare.extend(files);
            }
        }
        let share = limit.div_ceil(names.len().max(1)).max(8);
        let fetch = (share * 3).max(50);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for name in names {
            check(cancel)?;
            let mut rows = self.rows(
                &Query {
                    score: "1.0",
                    condition: SAME,
                    order: "n.rowid",
                    params: vec![Sql::Text(name.clone())],
                    limit: fetch,
                },
                &filter,
            )?;
            rows.truncate(fetch);
            rows.retain(|(n, _)| !seen.contains(&n.id));
            for (n, score) in &mut rows {
                if rare.contains(&n.file) {
                    *score += 20.0;
                }
            }
            rows.sort_by(|a, b| b.1.total_cmp(&a.1));
            for row in rows.into_iter().take(share) {
                seen.insert(row.0.id.clone());
                out.push(row);
            }
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.truncate(limit);
        Ok(out)
    }

    /// `findNodesByNameSubstring` for many terms in one scan of the names.
    pub fn infixes(
        &self,
        terms: &[String],
        groups: &[&[&str]],
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<Infix>> {
        if terms.is_empty() {
            return Ok(vec![]);
        }
        let patterns: Vec<Pattern> = terms.iter().map(|t| Pattern::new(t)).collect();
        let mut kinds: Vec<&str> = groups.concat();
        kinds.sort_unstable();
        let filter = serde_json::json!(kinds).to_string();
        // Slots by term, then group, then `anywhere` and `inside`.
        let slot = |term: usize, group: usize| (term * groups.len() + group) * 2;
        let empty = || -> Vec<Shortest> {
            let slots = 0..slot(terms.len(), 0);
            slots.map(|_| Shortest::default()).collect()
        };
        type Rowids = RangeInclusive<i64>;
        let scan = |db: &Connection, rowids: Rowids, mask: &str, private: bool| {
            let mut found = empty();
            let mut stmt = db.prepare_cached(
                "SELECT n.rowid,n.kind,n.name,length(n.name) FROM nodes n NOT INDEXED
                WHERE n.rowid BETWEEN ?3 AND ?4
                AND n.kind IN (SELECT value FROM json_each(?1))
                AND n.id NOT IN (SELECT value FROM json_each(?2))",
            )?;
            let mut rows = stmt.query(params![filter, mask, rowids.start(), rowids.end()])?;
            let mut count = 0;
            let mut name = String::new();
            while let Some(r) = rows.next()? {
                count += 1;
                if count % 64 == 0 && check(cancel).is_err() {
                    break;
                }
                let kind = r.get_ref(1)?.as_str()?;
                name.clear();
                name.push_str(r.get_ref(2)?.as_str()?);
                name.make_ascii_lowercase();
                let group = groups.iter().position(|g| g.contains(&kind));
                let (Some(group), Ok(order)) = (group, kinds.binary_search(&kind)) else {
                    continue;
                };
                let row = (r.get(3)?, order, private, r.get(0)?);
                for (i, pattern) in patterns.iter().enumerate() {
                    let (any, start) = pattern.find(&name);
                    if any {
                        found[slot(i, group)].add(row, limit);
                        if !start {
                            found[slot(i, group) + 1].add(row, limit);
                        }
                    }
                }
            }
            rusqlite::Result::Ok(found)
        };
        let mask = self.private.as_ref().map_or("[]", |p| p.masked.as_str());
        let base = &self.snapshot.base;
        let mut parts = base.scan(|db, rowids| scan(db, rowids, mask, false))?;
        if let Some(p) = &self.private {
            let db = p.db.lock().map_err(storage)?;
            parts.push(scan(&db, i64::MIN..=i64::MAX, "[]", true).map_err(storage)?);
        }
        check(cancel)?;
        let mut found = empty();
        for part in parts {
            for (all, own) in found.iter_mut().zip(part) {
                own.0.into_iter().for_each(|m| all.add(m, limit));
            }
        }
        let found: Vec<Vec<Match>> = found.into_iter().map(|s| s.0.into_sorted_vec()).collect();
        let read = |db: &Connection, private: bool| -> rusqlite::Result<HashMap<i64, Symbol>> {
            let rows: HashSet<i64> = (found.iter().flatten())
                .filter(|m| m.2 == private)
                .map(|m| m.3)
                .collect();
            db.prepare_cached(&format!(
                "SELECT {COLUMNS},n.rowid FROM json_each(?) i CROSS JOIN nodes n ON n.rowid=i.value"
            ))?
            .query_map([serde_json::json!(rows).to_string()], |r| {
                Ok((r.get(12)?, symbol(r)?))
            })?
            .collect()
        };
        let base = self.snapshot.base.query(|db| read(db, false))?;
        let own = match &self.private {
            Some(p) => read(&*p.db.lock().map_err(storage)?, true).map_err(storage)?,
            None => HashMap::new(),
        };
        let list = |term: usize, inside: usize| -> Vec<Symbol> {
            (0..groups.len())
                .flat_map(|g| &found[slot(term, g) + inside])
                .filter_map(|m| if m.2 { &own } else { &base }.get(&m.3).cloned())
                .collect()
        };
        Ok((0..terms.len())
            .map(|t| Infix {
                anywhere: list(t, 0),
                inside: list(t, 1),
            })
            .collect())
    }

    /// Pairs of a file and a lowercase name that it defines, out of those given.
    pub fn definers(&self, files: &[&str], names: &[String]) -> Result<HashSet<(String, String)>> {
        let files = serde_json::json!(files).to_string();
        let names = serde_json::json!(names).to_string();
        Ok(self
            .each(|db, mask| {
                db.prepare_cached(
                    "SELECT DISTINCT n.file_path,lower(n.name) FROM nodes n
                    WHERE lower(n.name) IN (SELECT value FROM json_each(?1))
                    AND n.file_path IN (SELECT value FROM json_each(?2))
                    AND n.id NOT IN (SELECT value FROM json_each(?3))",
                )?
                .query_map([names.as_str(), &files, mask], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect()
            })?
            .into_iter()
            .collect())
    }

    /// The 20 files with the most edges inside one file, and their counts.
    pub fn busiest(&self, cancel: &AtomicBool) -> Result<&[(String, usize)]> {
        if let Some(files) = self.busiest.get() {
            return Ok(files);
        }
        check(cancel)?;
        let changed: Vec<String> = match &self.snapshot.overlay {
            None => vec![],
            Some(overlay) => {
                let db = overlay.db.lock().map_err(storage)?;
                let mut stmt = db
                    .prepare("SELECT id FROM delta WHERE slot=2 ORDER BY id")
                    .map_err(storage)?;
                let rows = stmt.query_map([], |r| r.get(0)).map_err(storage)?;
                rows.collect::<rusqlite::Result<_>>().map_err(storage)?
            }
        };
        let base = &self.snapshot.base;
        let mut counts = internal(base, &changed)?;
        for batch in changed.chunks(512) {
            let edges = self.reader().edges(batch, Direction::Outgoing, cancel)?;
            let edges: Vec<_> = edges.into_iter().flatten().collect();
            let ends: HashSet<&String> =
                edges.iter().flat_map(|e| [&e.source, &e.target]).collect();
            let nodes = self.get(&ends.into_iter().cloned().collect::<Vec<_>>(), cancel)?;
            for e in edges {
                if let (Some(a), Some(b)) = (nodes.get(&e.source), nodes.get(&e.target)) {
                    if a.file == b.file {
                        *counts.entry(a.file.clone()).or_default() += 1;
                    }
                }
            }
        }
        let mut files: Vec<_> = counts.into_iter().collect();
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        files.truncate(20);
        Ok(self.busiest.get_or_init(|| files))
    }
}

/// Edges inside each file, apart from those of some sources. SQLite would look
/// up both ends of every edge on its own, which is slow in large graphs.
fn internal(base: &SqliteReader, without: &[String]) -> Result<HashMap<String, usize>> {
    let without: HashSet<&str> = without.iter().map(String::as_str).collect();
    // Each part has its own numbers for its files.
    let nodes = base.scan(|db, rowids| {
        let mut paths: Vec<String> = Vec::new();
        let mut known: FastMap<String, u32> = FastMap::default();
        let mut nodes: Vec<(i64, u32, bool)> = Vec::new();
        let sql = "SELECT rowid,file_path,id FROM nodes WHERE rowid BETWEEN ? AND ?";
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([rowids.start(), rowids.end()])?;
        while let Some(r) = rows.next()? {
            let path = r.get_ref(1)?.as_str()?;
            let last = nodes.last().map(|node| node.1);
            let file = match last.filter(|file| paths[*file as usize] == path) {
                Some(file) => file,
                None => *known.entry(path.into()).or_insert_with(|| {
                    paths.push(path.into());
                    paths.len() as u32 - 1
                }),
            };
            let counts = without.is_empty() || !without.contains(r.get_ref(2)?.as_str()?);
            nodes.push((r.get(0)?, file, counts));
        }
        Ok((paths, nodes))
    })?;
    let mut paths: Vec<String> = Vec::new();
    let mut known: FastMap<String, u32> = FastMap::default();
    // The file of each node, and whether its edges count.
    let mut home: Vec<Option<(u32, bool)>> = Vec::new();
    for (own, nodes) in nodes {
        let mut number = |path: String| {
            *known.entry(path).or_insert_with_key(|path| {
                paths.push(path.clone());
                paths.len() as u32 - 1
            })
        };
        let files: Vec<u32> = own.into_iter().map(&mut number).collect();
        for (rowid, file, counts) in nodes {
            let at = usize::try_from(rowid).map_err(|_| Error::Corrupt)?;
            if at >= home.len() {
                home.resize(at + 1, None);
            }
            home[at] = Some((files[file as usize], counts));
        }
    }
    let of = |rowid: i64| *home.get(usize::try_from(rowid).ok()?)?;
    let parts = base.scan(|db, rowids| {
        let mut counts = vec![0; paths.len()];
        let mut stmt = db.prepare(base.ends())?;
        let mut rows = stmt.query([rowids.start(), rowids.end()])?;
        while let Some(r) = rows.next()? {
            if let (Some((a, true)), Some((b, _))) = (of(r.get(0)?), of(r.get(1)?)) {
                if a == b {
                    counts[a as usize] += 1;
                }
            }
        }
        Ok(counts)
    })?;
    let count = |file: usize| parts.iter().map(|part| part[file]).sum();
    let counted = paths.into_iter().enumerate();
    let counted = counted.map(|(file, path)| (path, count(file)));
    Ok(counted.filter(|(_, count)| *count > 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_follow_like() {
        let find = |term: &str, name: &str| Pattern::new(term).find(name);
        assert_eq!(find("Search", "transportsearchaction"), (true, false));
        assert_eq!(find("Search", "searches"), (true, true));
        assert_eq!(find("a_c", "xabc"), (true, false));
        assert_eq!(find("a_c", "aéc"), (true, true));
        assert_eq!(find("a_c", "ac"), (false, false));
    }
}
