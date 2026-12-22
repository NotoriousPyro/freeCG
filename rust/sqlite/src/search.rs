// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::{storage, SqliteReader};
use freecg_contracts::{
    search::{fuzzy_score, phrases, rank, Candidate},
    Error, Id, Result, Search, View,
};

impl Search for SqliteReader {
    fn search(&self, view: &View, query: &str, limit: usize) -> Result<Vec<(Id, f64)>> {
        if view != self.view() {
            return Err(Error::WrongView);
        }
        let tokens = phrases(query);
        if tokens.is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let db = self
            .db
            .lock()
            .map_err(|_| Error::Storage("reader lock poisoned".into()))?;
        let count = i64::try_from(limit.saturating_mul(5).max(100)).unwrap_or(i64::MAX);
        let fts = tokens
            .iter()
            .map(|t| format!("\"{}\"*", t.join(" ")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let fetch = |sql: &str, pattern: &str| -> Result<Vec<Candidate>> {
            let mut stmt = db.prepare_cached(sql).map_err(storage)?;
            let rows = stmt
                .query_map((pattern, count, query), |r| {
                    Ok(Candidate {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        path: r.get(3)?,
                        relevance: r.get(4)?,
                    })
                })
                .map_err(storage)?;
            rows.collect::<rusqlite::Result<_>>().map_err(storage)
        };
        let mut rows = fetch(
            "SELECT n.id,n.name,n.kind,n.file_path,-bm25(nodes_fts,0,20,5,1,2) AS score
            FROM nodes_fts JOIN nodes n ON n.rowid=nodes_fts.rowid WHERE nodes_fts MATCH ?1
            ORDER BY n.name=?3 COLLATE NOCASE DESC,score DESC,n.id LIMIT ?2",
            &fts,
        )?;
        if rows.is_empty() && query.chars().count() >= 2 {
            rows=fetch("SELECT id,name,kind,file_path,CASE WHEN instr(lower(name),lower(?1))>0 THEN 0.8 ELSE 0.7 END AS score
                FROM nodes WHERE instr(lower(name),lower(?1))>0 OR instr(lower(qualified_name),lower(?3))>0
                ORDER BY score DESC,length(name),id LIMIT ?2",query)?;
        }
        if rows.is_empty() && (3..=128).contains(&query.encode_utf16().count()) {
            let mut stmt = db
                .prepare_cached("SELECT DISTINCT name FROM nodes")
                .map_err(storage)?;
            let mut names = Vec::new();
            for name in stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(storage)?
            {
                let name = name.map_err(storage)?;
                if let Some(score) = fuzzy_score(&name, query) {
                    names.push((name, score))
                }
            }
            names.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut fetch_name = db
                .prepare_cached(
                    "SELECT id,kind,file_path FROM nodes WHERE name=?1 ORDER BY id LIMIT 5",
                )
                .map_err(storage)?;
            for (name, relevance) in names.into_iter().take(limit.saturating_mul(2).max(50)) {
                for row in fetch_name
                    .query_map([&name], |r| {
                        Ok(Candidate {
                            id: r.get(0)?,
                            name: name.clone(),
                            kind: r.get(1)?,
                            path: r.get(2)?,
                            relevance,
                        })
                    })
                    .map_err(storage)?
                {
                    rows.push(row.map_err(storage)?);
                }
                if rows.len() >= limit {
                    break;
                }
            }
        }
        rank(rows, query, limit)
    }
}
use freecg_contracts::Reader;
