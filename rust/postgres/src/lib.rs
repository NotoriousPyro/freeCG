// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Synchronous, pooled reads of immutable FreeCG PostgreSQL generations.
pub mod connect;
pub mod import;
pub mod plan;
use connect::{Database, Tls};
use freecg_contracts::{Direction, Edge, Error, Id, Node, Reader, Result, Search, View};
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{FromSqlOwned, ToSql};
use postgres::{Config, Row};
use r2d2::Pool;
use r2d2_postgres::PostgresConnectionManager;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub struct PgReader {
    pool: Pool<PostgresConnectionManager<Tls>>,
    view: View,
    generation: i64,
    /// Since migration 5 a row can belong to several generations.
    ranges: bool,
    published: i64,
}

/// Keeps the cause as well: a PostgreSQL error displays only "db error".
fn storage(e: impl std::error::Error) -> Error {
    Error::Storage(cause(&e))
}

fn cause(e: &dyn std::error::Error) -> String {
    match e.source() {
        Some(cause) => format!("{e}: {cause}"),
        None => e.to_string(),
    }
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn field<T: FromSqlOwned>(row: &Row, index: usize) -> Result<T> {
    row.try_get(index).map_err(|_| Error::Corrupt)
}

fn position(value: i64) -> Result<u32> {
    value.try_into().map_err(|_| Error::Corrupt)
}

mod queries;

/// Resolve only repositories authorized by the caller in one statement.
/// Unknown names and repositories without visible data are omitted. Each comes
/// with its time of publication in milliseconds since 1970.
pub fn discover(db: &mut postgres::Client, allowed: &[String]) -> Result<Vec<(View, i64)>> {
    db.query(
        r#"SELECT p.repository, p.visible_generation, coalesce(p.published_at,0) FROM publications p
        JOIN generations g ON g.repository=p.repository AND g.generation=p.visible_generation
        WHERE p.repository=ANY($1::text[]) AND g.state='published'
        ORDER BY p.repository COLLATE "C""#,
        &[&allowed],
    )
    .map_err(storage)?
    .iter()
    .map(|r| {
        let view = View {
            repository: field(r, 0)?,
            generation: field::<i64>(r, 1)?.try_into().map_err(|_| Error::Corrupt)?,
        };
        Ok((view, field(r, 2)?))
    })
    .collect()
}

impl PgReader {
    /// Open the currently visible published view on a trusted local server.
    /// Clones share the pool. Publication and rollback retain immutable rows,
    /// so subsequent queries never need to resolve the pointer again.
    pub fn open(config: Config, view: View) -> Result<Self> {
        PgStore::connect(Database::new(config, None).map_err(Error::Storage)?)?.pin(view)
    }
}

#[derive(Clone)]
pub struct PgStore(Pool<PostgresConnectionManager<Tls>>);

pub struct GraphFile {
    pub path: String,
    pub content_hash: String,
    pub language: String,
    pub size: u64,
    pub scip_doc_hash: Option<String>,
}

impl PgStore {
    /// Share one bounded pool across all repositories and generation pins.
    pub fn connect(database: Database) -> Result<Self> {
        let (config, tls) = database.into_parts();
        Pool::builder()
            .max_size(8)
            .min_idle(Some(1))
            .connection_timeout(std::time::Duration::from_secs(3))
            .build(PostgresConnectionManager::new(config, tls))
            .map(Self)
            .map_err(storage)
    }

    pub fn discover(&self, allowed: &[String]) -> Result<Vec<(View, i64)>> {
        let mut db = self.0.get().map_err(storage)?;
        discover(&mut db, allowed)
    }

    pub fn pin(&self, view: View) -> Result<PgReader> {
        let generation = i64::try_from(view.generation).map_err(|_| Error::WrongView)?;
        let pool = self.0.clone();
        let mut db = pool.get().map_err(storage)?;
        // One round trip, because every request of a server starts with it.
        let row = db
            .query_one(
                "SELECT (SELECT max(version) FROM schema_migrations),
                    (SELECT coalesce(published_at,0) FROM generations
                     WHERE repository = $1 AND generation = $2 AND state = 'published'
                       AND generation = freecg_visible($1))",
                &[&view.repository, &generation],
            )
            .map_err(storage)?;
        let ranges = match field::<Option<i32>>(&row, 0)? {
            Some(1..=4) => false,
            Some(5) => true,
            _ => return Err(Error::Unsupported),
        };
        let published = field::<Option<i64>>(&row, 1)?.ok_or(Error::WrongView)?;
        Ok(PgReader {
            pool,
            view,
            generation,
            ranges,
            published,
        })
    }
}

impl PgReader {
    /// When this generation was published, in milliseconds since 1970. After a
    /// restore of the database another one can have the same number.
    pub fn published(&self) -> i64 {
        self.published
    }

    fn pinned(&self, alias: &str) -> String {
        queries::pinned(alias, self.ranges)
    }

    fn batch<T: Default>(
        &self,
        ids: &[Id],
        sql: &str,
        cancel: &AtomicBool,
        mut decode: impl FnMut(&Row, &mut T) -> Result<()>,
    ) -> Result<Vec<T>> {
        check(cancel)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut db = self.pool.get().map_err(storage)?;
        check(cancel)?;
        let statement = db.prepare(sql).map_err(storage)?;
        let mut slots = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(512) {
            check(cancel)?;
            let offset = slots.len();
            slots.resize_with(offset + chunk.len(), T::default);
            let params: [&(dyn ToSql + Sync); 3] =
                [&self.view.repository, &self.generation, &chunk];
            let mut rows = db.query_raw(&statement, params).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                check(cancel)?;
                let ordinal =
                    usize::try_from(field::<i64>(&row, 0)?).map_err(|_| Error::Corrupt)?;
                let index = ordinal.checked_sub(1).ok_or(Error::Corrupt)?;
                let slot = slots[offset..].get_mut(index).ok_or(Error::Corrupt)?;
                decode(&row, slot)?;
            }
        }
        check(cancel)?;
        Ok(slots)
    }

    pub fn graph_files(&self) -> Result<Vec<GraphFile>> {
        let mut db = self.pool.get().map_err(storage)?;
        let args: [&(dyn ToSql + Sync); 2] = [&self.view.repository, &self.generation];
        let mut files = Vec::new();
        let mut rows = db
            .query_raw(
                &format!(
                    "SELECT path,content_hash,language,size,scip_doc_hash FROM files f WHERE {}",
                    self.pinned("f")
                ),
                args,
            )
            .map_err(storage)?;
        while let Some(r) = rows.next().map_err(storage)? {
            if files.len() >= 100_000 {
                return Err(Error::Unsupported);
            }
            files.push(GraphFile {
                path: field(&r, 0)?,
                content_hash: field(&r, 1)?,
                language: field(&r, 2)?,
                size: field::<i64>(&r, 3)?
                    .try_into()
                    .map_err(|_| Error::Corrupt)?,
                scip_doc_hash: field(&r, 4)?,
            });
        }
        Ok(files)
    }

    /// Look up a content address only within this pinned graph.
    pub fn source_hash(&self, path: &str) -> Result<Option<String>> {
        let mut db = self.pool.get().map_err(storage)?;
        db.query_opt(&format!("SELECT content_hash FROM files f WHERE {} AND path=$3 AND size BETWEEN 0 AND 131072",self.pinned("f")),
            &[&self.view.repository,&self.generation,&path]).map_err(storage)?
            .map(|r|field(&r,0)).transpose()
    }

    /// Enumerate the entire pinned node catalog, including isolated nodes.
    pub fn ids(&self, cancel: &AtomicBool) -> Result<Vec<Id>> {
        check(cancel)?;
        let mut db = self.pool.get().map_err(storage)?;
        check(cancel)?;
        let params: [&(dyn ToSql + Sync); 2] = [&self.view.repository, &self.generation];
        let mut rows = db
            .query_raw(
                &format!(
                    r#"SELECT id FROM nodes n WHERE {} ORDER BY id COLLATE "C""#,
                    self.pinned("n")
                ),
                params,
            )
            .map_err(storage)?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            ids.push(field(&row, 0)?);
        }
        check(cancel)?;
        Ok(ids)
    }
}

impl Reader for PgReader {
    fn view(&self) -> &View {
        &self.view
    }

    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.batch(ids, &queries::nodes(self.ranges), cancel, |row, slot| {
            *slot = Some(Node {
                id: field(row, 1)?,
                kind: field(row, 2)?,
                name: field(row, 3)?,
                file: field(row, 4)?,
                line: position(field(row, 5)?)?,
                column: position(field(row, 6)?)?,
                attributes: field(row, 7)?,
            });
            Ok(())
        })
    }

    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        self.bounded_edges(ids, direction, cancel, usize::MAX)
    }
}

impl PgReader {
    /// Fail on overflow instead of returning an incomplete adjacency list.
    /// SQL reads at most one extra row when the caller supplies a limit.
    pub fn bounded_edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
        limit: usize,
    ) -> Result<Vec<Vec<Edge>>> {
        let end = match direction {
            Direction::Incoming => "target",
            Direction::Outgoing => "source",
        };
        let mut sql = queries::edges(end, self.ranges);
        if limit < i64::MAX as usize {
            sql.push_str(&format!(" LIMIT {}", limit + 1));
        }
        let mut remaining = limit;
        let mut slots = self.batch(ids, &sql, cancel, |row, slot: &mut Vec<Edge>| {
            remaining = remaining.checked_sub(1).ok_or(Error::Unsupported)?;
            slot.push(Edge {
                source: field(row, 1)?,
                target: field(row, 2)?,
                kind: field(row, 3)?,
                line: field::<Option<i64>>(row, 4)?.map(position).transpose()?,
                column: field::<Option<i64>>(row, 5)?.map(position).transpose()?,
                metadata: field(row, 6)?,
                provenance: field(row, 7)?,
            });
            Ok(())
        })?;
        for slot in &mut slots {
            check(cancel)?;
            direction.sort(slot);
        }
        check(cancel)?;
        Ok(slots)
    }
}

impl Search for PgReader {
    fn search(&self, view: &View, query: &str, limit: usize) -> Result<Vec<(Id, f64)>> {
        if view != &self.view {
            return Err(Error::WrongView);
        }
        if limit == 0 || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        use freecg_contracts::search::{fuzzy_score, phrases, rank, Candidate};
        let count = i64::try_from(limit.saturating_mul(5).max(100)).unwrap_or(i64::MAX);
        let tsquery = phrases(query)
            .iter()
            .map(|s| format!("({}:*)", s.join(" <-> ")))
            .collect::<Vec<_>>()
            .join(" | ");
        if tsquery.is_empty() {
            return Ok(vec![]);
        }
        let mut db = self.pool.get().map_err(storage)?;
        let pinned = self.pinned("n");
        let mut rows=db.query(&format!(r#"SELECT n.id,n.name,n.kind,n.file_path, ts_rank(n.search_vector,q.term)::float8 AS score
            FROM nodes n CROSS JOIN to_tsquery('simple',$3) AS q(term)
            WHERE {pinned} AND n.search_vector @@ q.term
            ORDER BY lower(n.name)=lower($5) DESC,score DESC,n.id COLLATE "C" LIMIT $4"#),
            &[&self.view.repository,&self.generation,&tsquery,&count,&query]).map_err(storage)?;
        if rows.is_empty() && query.chars().count() >= 2 {
            rows=db.query(&format!(r#"SELECT id,name,kind,file_path,(CASE WHEN strpos(lower(name),lower($3))>0 THEN 0.8 ELSE 0.7 END)::float8 AS score
                FROM nodes n WHERE {pinned} AND (strpos(lower(name),lower($3))>0 OR strpos(lower(qualified_name),lower($3))>0)
                ORDER BY score DESC,length(name),id COLLATE "C" LIMIT $4"#),
                &[&self.view.repository,&self.generation,&query,&count]).map_err(storage)?;
        }
        if rows.is_empty() && (3..=128).contains(&query.encode_utf16().count()) {
            let mut names = Vec::new();
            let params: [&(dyn ToSql + Sync); 2] = [&self.view.repository, &self.generation];
            let mut stream = db
                .query_raw(
                    &format!("SELECT DISTINCT name FROM nodes n WHERE {pinned}"),
                    params,
                )
                .map_err(storage)?;
            while let Some(r) = stream.next().map_err(storage)? {
                let name: String = field(&r, 0)?;
                if let Some(score) = fuzzy_score(&name, query) {
                    names.push((name, score))
                }
            }
            drop(stream);
            names.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            names.truncate(limit.saturating_mul(2).max(50));
            let (names, scores): (Vec<_>, Vec<_>) = names.into_iter().unzip();
            rows = db
                .query(
                    &format!(
                        r#"SELECT n.id,c.name,n.kind,n.file_path,c.score
                FROM unnest($3::text[],$4::float8[]) WITH ORDINALITY c(name,score,ord)
                CROSS JOIN LATERAL (SELECT id,kind,file_path FROM nodes n
                WHERE {pinned} AND name=c.name ORDER BY id COLLATE "C" LIMIT 5) n
                ORDER BY c.ord,n.id COLLATE "C" LIMIT $5"#
                    ),
                    &[
                        &self.view.repository,
                        &self.generation,
                        &names,
                        &scores,
                        &count,
                    ],
                )
                .map_err(storage)?;
        }
        let candidates = rows
            .iter()
            .map(|r| {
                Ok(Candidate {
                    id: field(r, 0)?,
                    name: field(r, 1)?,
                    kind: field(r, 2)?,
                    path: field(r, 3)?,
                    relevance: field(r, 4)?,
                })
            })
            .collect::<Result<_>>()?;
        rank(candidates, query, limit)
    }
}
