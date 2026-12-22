// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Stream the pinned local index into a new, transactionally published generation.
//! Only fixed schema identifiers enter SQL. Content is sent using binary COPY.
use super::{check, storage};
use freecg_contracts::{Error, Result, View};
use postgres::fallible_iterator::FallibleIterator;
use postgres::{
    binary_copy::BinaryCopyInWriter,
    types::{ToSql, Type},
    Client, Transaction,
};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::atomic::AtomicBool,
};

mod incremental;
pub use incremental::{publish_incremental, publish_native, Update};

const TABLES: &[(&str,&str)] = &[
    ("nodes","id,kind,name,qualified_name,file_path,language,start_line,end_line,start_column,end_column,docstring,signature,visibility,is_exported,is_async,is_static,is_abstract,decorators,type_parameters,return_type,updated_at"),
    ("edges","source,target,kind,metadata,line,col,provenance"),
    ("files","path,content_hash,language,size,modified_at,indexed_at,node_count,errors,scip_doc_hash"),
    ("unresolved_refs","from_node_id,reference_name,reference_kind,line,col,candidates,file_path,language,status,name_tail"),
    ("name_segment_vocab","segment,name"),
    ("project_metadata","key,value,updated_at"),
    ("scip_defs","file_path,symbol_full,node_id,kind"),
    ("scip_ext_refs","file_path,symbol_full,node_id,edge_kind,first_line,occ_count"),
];

fn pg_error(err: postgres::Error) -> Error {
    match err.code() {
        Some(&postgres::error::SqlState::T_R_SERIALIZATION_FAILURE)
        | Some(&postgres::error::SqlState::UNIQUE_VIOLATION) => Error::Conflict,
        _ => storage(err),
    }
}

/// Readers of many new rows need statistics. This runs after the commit, so
/// that other publishers never wait for a whole import. The publication stands
/// either way, and autovacuum catches up if this fails.
fn analyze(client: &mut Client) {
    let _ = client.execute("SELECT freecg_analyze()", &[]);
}

/// `until` of a row that the newest generation has. See migration 005.
const OPEN: i64 = i64::MAX;

/// A generation stores only the rows that it changes, which needs migration 5.
fn supported(tx: &mut Transaction<'_>) -> Result<()> {
    let known: bool = tx
        .query_one("SELECT to_regclass('publication_files') IS NOT NULL", &[])
        .map_err(storage)?
        .get(0);
    known.then_some(()).ok_or(Error::Unsupported)
}

/// One value, with the type that its column has in PostgreSQL.
enum Cell {
    Bool(Option<bool>),
    Int(Option<i64>),
    Real(Option<f64>),
    Text(Option<String>),
}

impl Cell {
    fn sql(&self) -> &(dyn ToSql + Sync) {
        match self {
            Cell::Bool(v) => v,
            Cell::Int(v) => v,
            Cell::Real(v) => v,
            Cell::Text(v) => v,
        }
    }

    fn local(row: &rusqlite::Row<'_>, index: usize, ty: &Type) -> Result<Self> {
        Ok(match *ty {
            Type::FLOAT8 => Cell::Real(row.get(index).map_err(storage)?),
            Type::INT8 => Cell::Int(row.get(index).map_err(storage)?),
            Type::BOOL => Cell::Bool(match row.get::<_, Option<i64>>(index).map_err(storage)? {
                Some(0) => Some(false),
                Some(1) => Some(true),
                None => None,
                _ => return Err(Error::Corrupt),
            }),
            Type::TEXT => Cell::Text(row.get(index).map_err(storage)?),
            _ => return Err(Error::Unsupported),
        })
    }

    fn remote(row: &postgres::Row, index: usize, ty: &Type) -> Result<Self> {
        Ok(match *ty {
            Type::FLOAT8 => Cell::Real(crate::field(row, index)?),
            Type::INT8 => Cell::Int(crate::field(row, index)?),
            Type::BOOL => Cell::Bool(crate::field(row, index)?),
            Type::TEXT => Cell::Text(crate::field(row, index)?),
            _ => return Err(Error::Unsupported),
        })
    }
}

/// Equal for equal rows of one table, wherever they come from.
fn digest(cells: &[Cell]) -> [u8; 32] {
    let mut all = Sha256::new();
    let mut add = |bytes: Option<&[u8]>| match bytes {
        None => all.update([0]),
        Some(bytes) => {
            all.update([1]);
            all.update((bytes.len() as u64).to_le_bytes());
            all.update(bytes);
        }
    };
    for cell in cells {
        match cell {
            Cell::Bool(v) => add(v.map(|v| [u8::from(v)]).as_ref().map(|v| &v[..])),
            Cell::Int(v) => add(v.map(i64::to_le_bytes).as_ref().map(|v| &v[..])),
            Cell::Real(v) => add(v.map(f64::to_le_bytes).as_ref().map(|v| &v[..])),
            Cell::Text(v) => add(v.as_deref().map(str::as_bytes)),
        }
    }
    all.finalize().into()
}

/// The new index, and the files whose rows can differ from the open ones.
/// Without a list every row is compared.
struct Next<'a> {
    source: &'a Connection,
    owners: Option<&'a [String]>,
}

impl Next<'_> {
    /// Call `each` for the rows of the listed files, always in the same order.
    fn rows(
        &self,
        (table, cols): (&str, &str),
        types: &[Type],
        cancel: &AtomicBool,
        mut each: impl FnMut(Vec<Cell>) -> Result<()>,
    ) -> Result<()> {
        let list = "(SELECT value FROM json_each(?1))";
        let owners = self.owners.filter(|_| owned(table));
        let filter = match (owners, link(table)) {
            (None, _) => String::new(),
            (_, Some(end)) => {
                format!("WHERE {end} IN (SELECT id FROM nodes WHERE file_path IN {list})")
            }
            _ => format!("WHERE file_path IN {list}"),
        };
        let mut query = self
            .source
            .prepare(&format!("SELECT {cols} FROM {table} {filter}"))
            .map_err(storage)?;
        if let Some(owners) = owners {
            query
                .raw_bind_parameter(1, serde_json::to_string(owners).map_err(storage)?)
                .map_err(storage)?;
        }
        let mut rows = query.raw_query();
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let cells = types.iter().enumerate();
            each(
                cells
                    .map(|(i, ty)| Cell::local(row, i, ty))
                    .collect::<Result<_>>()?,
            )?;
        }
        Ok(())
    }
}

/// Whether each row of the table belongs to one file.
fn owned(table: &str) -> bool {
    !matches!(table, "files" | "name_segment_vocab" | "project_metadata")
}

/// The symbol that decides to which file a row belongs.
fn link(table: &str) -> Option<&'static str> {
    match table {
        "edges" => Some("source"),
        "unresolved_refs" => Some("from_node_id"),
        _ => None,
    }
}

/// What a generation changes in one table.
struct Change {
    types: Vec<Type>,
    /// Open rows, by their place in the table, that the new index lacks.
    close: Vec<String>,
    /// Which rows of the new index are not open yet. All, if there is no list.
    missing: Option<Vec<bool>>,
}

/// Compare as multisets: of three equal links, two stay if two are left.
fn compare(
    tx: &mut Transaction<'_>,
    next: &Next<'_>,
    repo: &str,
    (table, cols): (&str, &str),
    cancel: &AtomicBool,
) -> Result<Change> {
    let projection = tx
        .prepare(&format!("SELECT {cols} FROM {table} LIMIT 0"))
        .map_err(storage)?;
    let types: Vec<_> = projection
        .columns()
        .iter()
        .map(|c| c.type_().clone())
        .collect();
    let owners = next.owners.filter(|_| owned(table));
    let mut args: Vec<&(dyn ToSql + Sync)> = vec![&repo];
    let filter = match (&owners, link(table)) {
        (None, _) => String::new(),
        (Some(_), Some(end)) => format!(
            "AND {end} IN (SELECT id FROM nodes WHERE repository=$1 AND until={OPEN} AND file_path=ANY($2))"
        ),
        _ => "AND file_path=ANY($2)".into(),
    };
    if let Some(owners) = &owners {
        args.push(owners);
    }
    let mut open = HashMap::<[u8; 32], Vec<String>>::new();
    let mut rows = tx
        .query_raw(
            &format!("SELECT {cols},ctid::text FROM {table} WHERE repository=$1 AND until={OPEN} {filter}"),
            args,
        )
        .map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        check(cancel)?;
        let cells = types.iter().enumerate();
        let cells: Vec<_> = cells
            .map(|(i, ty)| Cell::remote(&row, i, ty))
            .collect::<Result<_>>()?;
        open.entry(digest(&cells))
            .or_default()
            .push(crate::field(&row, types.len())?);
    }
    drop(rows);
    if open.is_empty() {
        return Ok(Change {
            types,
            close: Vec::new(),
            missing: None,
        });
    }
    let mut missing = Vec::new();
    next.rows((table, cols), &types, cancel, |cells| {
        let known = open.get_mut(&digest(&cells)).and_then(Vec::pop);
        missing.push(known.is_none());
        Ok(())
    })?;
    Ok(Change {
        types,
        close: open.into_values().flatten().collect(),
        missing: Some(missing),
    })
}

/// Returns the number of rows that were added.
fn copy_table(
    tx: &mut Transaction<'_>,
    next: &Next<'_>,
    (repo, generation): (&str, i64),
    (table, cols): (&str, &str),
    change: &Change,
    cancel: &AtomicBool,
) -> Result<u64> {
    if change.missing.as_ref().is_some_and(|m| !m.contains(&true)) {
        return Ok(0);
    }
    let stream = tx
        .copy_in(&format!(
            "COPY {table} (repository,since,{cols}) FROM STDIN (FORMAT binary)"
        ))
        .map_err(storage)?;
    let types: Vec<_> = [Type::TEXT, Type::INT8]
        .into_iter()
        .chain(change.types.iter().cloned())
        .collect();
    let mut writer = BinaryCopyInWriter::new(stream, &types);
    let (mut index, mut count) = (0, 0);
    next.rows((table, cols), &change.types, cancel, |cells| {
        let wanted = match &change.missing {
            None => true,
            Some(missing) => *missing.get(index).ok_or(Error::Corrupt)?,
        };
        index += 1;
        if wanted {
            let mut values: Vec<&(dyn ToSql + Sync)> = vec![&repo, &generation];
            values.extend(cells.iter().map(Cell::sql));
            writer.write(&values).map_err(storage)?;
            count += 1;
        }
        Ok(())
    })?;
    if writer.finish().map_err(pg_error)? != count {
        return Err(Error::Corrupt);
    }
    Ok(count)
}

/// Rows of a generation by table, and how many of them are new.
struct Written {
    total: BTreeMap<&'static str, u64>,
    added: BTreeMap<&'static str, u64>,
    changed: u64,
}

impl Written {
    fn reused(&self, table: &str) -> u64 {
        self.total[table] - self.added[table]
    }

    /// Statistics stay good until about a tenth of the rows is new.
    fn stale_statistics(&self) -> bool {
        self.changed * 10 > self.total.values().sum()
    }
}

/// Turn the open rows into those of the new index. The generation is staged
/// and the publication of the repository is locked.
fn write_rows(
    tx: &mut Transaction<'_>,
    next: &Next<'_>,
    repo: &str,
    generation: i64,
    cancel: &AtomicBool,
) -> Result<Written> {
    // Which file an open link belongs to depends on the open symbols, so
    // compare everything before the first change.
    let changes = TABLES
        .iter()
        .map(|&table| compare(tx, next, repo, table, cancel))
        .collect::<Result<Vec<_>>>()?;
    let mut written = Written {
        total: BTreeMap::new(),
        added: BTreeMap::new(),
        changed: 0,
    };
    for (&(table, cols), change) in TABLES.iter().zip(&changes) {
        check(cancel)?;
        if !change.close.is_empty() {
            let closed = tx
                .execute(
                    &format!("UPDATE {table} SET until=$2 WHERE repository=$1 AND ctid=ANY($3::text[]::tid[])"),
                    &[&repo, &generation, &change.close],
                )
                .map_err(pg_error)?;
            if closed != change.close.len() as u64 {
                return Err(Error::Corrupt);
            }
            written.changed += closed;
        }
        let added = copy_table(tx, next, (repo, generation), (table, cols), change, cancel)?;
        let total = next
            .source
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .map_err(storage)?;
        written.changed += added;
        written.added.insert(table, added);
        written.total.insert(table, total);
    }
    Ok(written)
}

/// The caller supplies an authenticated connection and a fresh generation ID.
/// Errors, including lost publication races, roll back registration and COPY.
/// Returns the number of rows that the generation has in each table.
pub fn publish_sqlite(
    client: &mut Client,
    path: impl AsRef<Path>,
    view: &View,
    expected: Option<u64>,
    cancel: &AtomicBool,
) -> Result<BTreeMap<&'static str, u64>> {
    check(cancel)?;
    let generation = i64::try_from(view.generation).map_err(|_| Error::WrongView)?;
    let expected = expected
        .map(i64::try_from)
        .transpose()
        .map_err(|_| Error::WrongView)?;
    if view.repository.is_empty() {
        return Err(Error::WrongView);
    }
    let source = open_index(path)?;
    let mut tx = client.transaction().map_err(storage)?;
    supported(&mut tx)?;
    let repo = &view.repository;
    tx.execute("SELECT freecg_register_repository($1)", &[repo])
        .map_err(pg_error)?;
    tx.execute(
        "SELECT freecg_stage_generation($1,$2)",
        &[repo, &generation],
    )
    .map_err(pg_error)?;
    let next = Next {
        source: &source,
        owners: None,
    };
    let written = write_rows(&mut tx, &next, repo, generation, cancel)?;
    // A full import has no receipt, so the next comparison is a full one too.
    tx.execute(
        &format!("UPDATE publication_files SET until=$2 WHERE repository=$1 AND until={OPEN}"),
        &[repo, &generation],
    )
    .map_err(pg_error)?;
    check(cancel)?;
    tx.execute(
        "SELECT freecg_publish($1,$2,$3)",
        &[repo, &generation, &expected],
    )
    .map_err(pg_error)?;
    tx.commit().map_err(pg_error)?;
    if written.stale_statistics() {
        analyze(client);
    }
    Ok(written.total)
}

fn snapshot(path: impl AsRef<Path>) -> Result<Connection> {
    let source =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
    source
        .execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN")
        .map_err(storage)?;
    Ok(source)
}

fn open_index(path: impl AsRef<Path>) -> Result<Connection> {
    let source = snapshot(path)?;
    let version: i64 = source
        .query_row("SELECT max(version) FROM schema_versions", [], |r| r.get(0))
        .map_err(storage)?;
    if version != 10 {
        return Err(Error::Unsupported);
    }
    let complete:bool=source.query_row("SELECT EXISTS(SELECT 1 FROM project_metadata WHERE key='index_state' AND value='complete')",[],|r|r.get(0)).map_err(storage)?;
    if !complete {
        return Err(Error::Corrupt);
    }
    Ok(source)
}
