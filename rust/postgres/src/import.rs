// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Stream the pinned local index into a new, transactionally published generation.
//! Only fixed schema identifiers enter SQL. Content is sent using binary COPY.
use super::{check, storage};
use freecg_contracts::{Error, Result, View};
use postgres::{
    binary_copy::BinaryCopyInWriter,
    types::{ToSql, Type},
    Client, Transaction,
};
use rusqlite::{Connection, OpenFlags};
use std::{collections::BTreeMap, path::Path, sync::atomic::AtomicBool};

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

/// Readers of a new generation need statistics. This runs after the commit, so
/// that other publishers never wait for a whole import. The publication stands
/// either way, and autovacuum catches up if this fails.
fn analyze(client: &mut Client) {
    let _ = client.execute("SELECT freecg_analyze()", &[]);
}

fn copy_table(
    source: &Connection,
    tx: &mut Transaction<'_>,
    repo: &str,
    generation: i64,
    (table, cols): (&str, &str),
    reuse: &[String],
    cancel: &AtomicBool,
) -> Result<u64> {
    let predicate = match table {
        "nodes" if !reuse.is_empty() => "WHERE file_path NOT IN (SELECT value FROM json_each(?1))",
        "edges" if !reuse.is_empty() => "WHERE source NOT IN (SELECT id FROM nodes WHERE file_path IN (SELECT value FROM json_each(?1)))",
        _ => "",
    };
    let mut query = source
        .prepare(&format!("SELECT {cols} FROM {table} {predicate}"))
        .map_err(storage)?;
    let projection = tx
        .prepare(&format!(
            "SELECT repository,generation,{cols} FROM {table} LIMIT 0"
        ))
        .map_err(storage)?;
    let types: Vec<_> = projection
        .columns()
        .iter()
        .map(|c| c.type_().clone())
        .collect();
    let stream = tx
        .copy_in(&format!(
            "COPY {table} (repository,generation,{cols}) FROM STDIN (FORMAT binary)"
        ))
        .map_err(storage)?;
    let mut writer = BinaryCopyInWriter::new(stream, &types);
    if !predicate.is_empty() {
        query
            .raw_bind_parameter(1, serde_json::to_string(reuse).map_err(storage)?)
            .map_err(storage)?;
    }
    let mut rows = query.raw_query();
    let mut count = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        check(cancel)?;
        let mut values: Vec<Box<dyn ToSql + Sync + '_>> = Vec::with_capacity(types.len());
        values.push(Box::new(repo));
        values.push(Box::new(generation));
        for (i, ty) in types[2..].iter().enumerate() {
            let value: Box<dyn ToSql + Sync> = match *ty {
                Type::FLOAT8 => Box::new(row.get::<_, Option<f64>>(i).map_err(storage)?),
                Type::INT8 => Box::new(row.get::<_, Option<i64>>(i).map_err(storage)?),
                Type::BOOL => Box::new(match row.get::<_, Option<i64>>(i).map_err(storage)? {
                    Some(0) => Some(false),
                    Some(1) => Some(true),
                    None => None,
                    _ => return Err(Error::Corrupt),
                }),
                Type::TEXT => Box::new(row.get::<_, Option<String>>(i).map_err(storage)?),
                _ => return Err(Error::Unsupported),
            };
            values.push(value);
        }
        writer
            .write_raw(values.iter().map(|v| v.as_ref()))
            .map_err(storage)?;
        count += 1;
    }
    if writer.finish().map_err(storage)? != count {
        return Err(Error::Corrupt);
    }
    Ok(count)
}

/// The caller supplies an authenticated connection and a fresh generation ID.
/// Errors, including lost publication races, roll back registration and COPY.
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
    let schema: Option<i32> = tx
        .query_one("SELECT max(version) FROM schema_migrations", &[])
        .map_err(storage)?
        .get(0);
    if !matches!(schema, Some(1..=4)) {
        return Err(Error::Unsupported);
    }
    let repo = &view.repository;
    tx.execute("SELECT freecg_register_repository($1)", &[repo])
        .map_err(pg_error)?;
    tx.execute(
        "SELECT freecg_stage_generation($1,$2)",
        &[repo, &generation],
    )
    .map_err(pg_error)?;
    let mut counts = BTreeMap::new();
    for &(name, cols) in TABLES {
        check(cancel)?;
        let count = copy_table(
            &source,
            &mut tx,
            repo,
            generation,
            (name, cols),
            &[],
            cancel,
        )?;
        counts.insert(name, count);
    }
    check(cancel)?;
    tx.execute(
        "SELECT freecg_publish($1,$2,$3)",
        &[repo, &generation, &expected],
    )
    .map_err(pg_error)?;
    tx.commit().map_err(pg_error)?;
    analyze(client);
    Ok(counts)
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
