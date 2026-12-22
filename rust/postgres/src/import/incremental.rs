// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use crate::plan::{plan, Manifest, ManifestFile, Plan, PublishedState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug)]
pub struct Update {
    pub replay: bool,
    pub plan: Plan,
    pub reused_nodes: u64,
    pub reused_edges: u64,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Receipt {
    manifest: Manifest,
    extractor: String,
    digest: String,
    graph: BTreeMap<String, String>,
}

// Hash the actual projected values, including nullable fields, duplicate rows
// and fractional timestamps. Do not trust source fingerprints as proof that
// resolution on another file left incoming or outgoing edges unchanged.
fn inspect(
    source: &Connection,
    view: &View,
    expected: u64,
    extractor: &str,
    cancel: &AtomicBool,
) -> Result<Receipt> {
    let mut all = Sha256::new();
    let mut per_file = BTreeMap::<String, Sha256>::new();
    for &(table, cols) in TABLES {
        check(cancel)?;
        all.update(table.as_bytes());
        let owner = match table {
            "nodes" | "unresolved_refs" | "scip_defs" | "scip_ext_refs" => "file_path",
            "edges" => "(SELECT file_path FROM nodes WHERE id=edges.source)",
            _ => "NULL",
        };
        let mut stmt = source
            .prepare(&format!(
                "SELECT {owner}, {cols} FROM {table} ORDER BY {cols}"
            ))
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let mut digest = Sha256::new();
            digest.update(table.as_bytes());
            for i in 1..row.as_ref().column_count() {
                use rusqlite::types::ValueRef::*;
                match row.get_ref(i).map_err(storage)? {
                    Null => digest.update([0]),
                    Integer(v) => {
                        digest.update([1]);
                        digest.update(v.to_le_bytes());
                    }
                    Real(v) => {
                        digest.update([2]);
                        digest.update(v.to_bits().to_le_bytes());
                    }
                    Text(v) => {
                        digest.update([3]);
                        digest.update((v.len() as u64).to_le_bytes());
                        digest.update(v);
                    }
                    Blob(_) => return Err(Error::Corrupt),
                }
            }
            let hash = digest.finalize();
            all.update(hash);
            if let Some(path) = row.get::<_, Option<String>>(0).map_err(storage)? {
                per_file.entry(path).or_default().update(hash);
            }
        }
    }
    let mut dependencies = BTreeMap::<String, Vec<String>>::new();
    let mut stmt=source.prepare("SELECT DISTINCT a.file_path,b.file_path FROM edges e JOIN nodes a ON a.id=e.source JOIN nodes b ON b.id=e.target WHERE a.file_path<>b.file_path ORDER BY 1,2").map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        check(cancel)?;
        dependencies
            .entry(row.get(0).map_err(storage)?)
            .or_default()
            .push(row.get(1).map_err(storage)?);
    }
    let mut files = Vec::new();
    let mut stmt = source
        .prepare("SELECT path,content_hash,scip_doc_hash FROM files ORDER BY path")
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let path: String = row.get(0).map_err(storage)?;
        let hash: String = row.get(1).map_err(storage)?;
        let scip: Option<String> = row.get(2).map_err(storage)?;
        files.push(ManifestFile {
            fingerprint: format!(
                "{:x}",
                Sha256::new()
                    .chain_update(hash.as_bytes())
                    .chain_update([0])
                    .chain_update(extractor.as_bytes())
                    .chain_update([0])
                    .chain_update(scip.as_deref().unwrap_or_default().as_bytes())
                    .finalize()
            ),
            dependencies: dependencies.remove(&path).unwrap_or_default(),
            path,
        });
    }
    Ok(Receipt {
        manifest: Manifest {
            repo: view.repository.clone(),
            expected_revision: expected,
            next_revision: view.generation,
            files,
        },
        extractor: extractor.into(),
        digest: format!("{:x}", all.finalize()),
        graph: per_file
            .into_iter()
            .map(|(k, v)| (k, format!("{:x}", v.finalize())))
            .collect(),
    })
}

/// Publish a completed trusted CI index. Revision zero denotes no prior
/// publication. Only an identical retry of the visible receipt is a no-op.
/// The index must already contain the full resolved graph for this revision.
pub fn publish_incremental(
    client: &mut Client,
    path: impl AsRef<Path>,
    view: &View,
    expected: u64,
    extractor: &str,
    cancel: &AtomicBool,
) -> Result<Update> {
    check(cancel)?;
    if native_scope(extractor) {
        return Err(Error::WrongView);
    }
    publish(
        client,
        open_index(path)?,
        view,
        expected,
        extractor,
        cancel,
        || true,
    )
}

/// Only for the native Git bootstrap. The v10 importer remains strict.
/// Single-scope receipts prevent silently replacing a full-language index.
pub fn publish_native(
    client: &mut Client,
    path: impl AsRef<Path>,
    view: &View,
    expected: u64,
    commit: &str,
    cancel: &AtomicBool,
    authorized: impl Fn() -> bool,
) -> Result<Update> {
    check(cancel)?;
    if !authorized() {
        return Err(Error::WrongView);
    }
    let source = snapshot(path)?;
    let scope = |scope: &str| -> Result<bool> {
        source
            .query_row(
                "SELECT (SELECT max(version) FROM schema_versions)=?3
       AND EXISTS(SELECT 1 FROM project_metadata WHERE key='freecg_commit' AND value=?1)
       AND EXISTS(SELECT 1 FROM project_metadata WHERE key='freecg_scope' AND value=?2)",
                rusqlite::params![commit, scope, freecg_contracts::LAYOUT],
                |r| r.get(0),
            )
            .map_err(storage)
    };
    let scope = if scope(NATIVE)? {
        NATIVE
    } else if scope(RECOVERY)? {
        RECOVERY
    } else {
        return Err(Error::WrongView);
    };
    publish(client, source, view, expected, scope, cancel, authorized)
}

use freecg_contracts::{NATIVE_SCOPE as NATIVE, RECOVERY_SCOPE as RECOVERY};

/// Whether this extractor made the graph, in any version. A new version has to
/// be able to publish the next generation after an older one.
fn native_scope(extractor: &str) -> bool {
    let version = |prefix| {
        extractor
            .strip_prefix(prefix)
            .is_some_and(|v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    };
    extractor == "native-ts-tsx-luau-v1"
        || version("native-source-v")
        || version("local-recovery-source-v")
}

fn publish(
    client: &mut Client,
    source: Connection,
    view: &View,
    expected: u64,
    extractor: &str,
    cancel: &AtomicBool,
    authorized: impl Fn() -> bool,
) -> Result<Update> {
    if extractor.is_empty() || view.repository.is_empty() || view.generation <= expected {
        return Err(Error::WrongView);
    }
    let repo = &view.repository;
    let generation = i64::try_from(view.generation).map_err(|_| Error::WrongView)?;
    let next = inspect(&source, view, expected, extractor, cancel)?;
    let mut tx = client.transaction().map_err(storage)?;
    tx.execute("SELECT freecg_register_repository($1)", &[repo])
        .map_err(pg_error)?;
    let visible: Option<i64> = tx
        .query_one(
            "SELECT visible_generation FROM publications WHERE repository=$1 FOR UPDATE",
            &[repo],
        )
        .map_err(storage)?
        .get(0);
    let revision = match visible {
        None => 0,
        Some(n) if n > 0 => n as u64,
        _ => return Err(Error::WrongView),
    };
    if revision != expected && revision != view.generation {
        return Err(Error::Conflict);
    }
    let mut state = PublishedState {
        repo: repo.clone(),
        revision,
        ..Default::default()
    };
    let mut prior_graph = BTreeMap::new();
    if let Some(old) = visible {
        let row = tx
            .query_opt(
                "SELECT receipt FROM publication_receipts WHERE repository=$1 AND generation=$2",
                &[repo, &old],
            )
            .map_err(storage)?
            .ok_or(Error::Conflict)?;
        let prior: Receipt = serde_json::from_str(row.get(0)).map_err(|_| Error::Corrupt)?;
        if native_scope(&prior.extractor) != native_scope(extractor) {
            return Err(Error::WrongView);
        }
        if prior.manifest.repo != *repo || prior.manifest.next_revision != revision {
            return Err(Error::Corrupt);
        }
        if revision == view.generation && prior != next {
            return Err(Error::Conflict);
        }
        state.files = prior
            .manifest
            .files
            .iter()
            .map(|f| (f.path.clone(), f.fingerprint.clone()))
            .collect();
        state.last = Some(prior.manifest);
        prior_graph = prior.graph;
    }
    let mut plan = plan(&state, &next.manifest).map_err(|_| Error::Conflict)?;
    check(cancel)?;
    if revision == view.generation {
        if !authorized() {
            return Err(Error::WrongView);
        }
        tx.commit().map_err(pg_error)?;
        return Ok(Update {
            replay: true,
            plan,
            reused_nodes: 0,
            reused_edges: 0,
        });
    }
    // An unchanged file can acquire a newly resolved edge without having
    // any dependency in the previous graph. Report those changes too.
    let affected: BTreeSet<_> = plan
        .changed
        .iter()
        .chain(&plan.reresolve)
        .cloned()
        .collect();
    let mut reuse = Vec::new();
    for f in &next.manifest.files {
        if affected.contains(&f.path) {
            continue;
        }
        if next.graph.get(&f.path) == prior_graph.get(&f.path) {
            reuse.push(f.path.clone());
        } else {
            plan.reresolve.push(f.path.clone());
        }
    }
    plan.reresolve.sort();
    plan.unchanged = reuse.len();
    tx.execute(
        "SELECT freecg_stage_generation($1,$2)",
        &[repo, &generation],
    )
    .map_err(pg_error)?;
    let mut update = Update {
        replay: false,
        plan,
        reused_nodes: 0,
        reused_edges: 0,
    };
    for &(name, cols) in TABLES {
        check(cancel)?;
        let mut reused = 0;
        if !reuse.is_empty() && matches!(name, "nodes" | "edges") {
            let filter = if name == "nodes" {
                "file_path=ANY($4)"
            } else {
                "source IN (SELECT id FROM nodes WHERE repository=$1 AND generation=$3 AND file_path=ANY($4))"
            };
            reused=tx.execute(&format!("INSERT INTO {name}(repository,generation,{cols}) SELECT repository,$2,{cols} FROM {name} WHERE repository=$1 AND generation=$3 AND {filter}"),&[repo,&generation,&visible,&reuse]).map_err(pg_error)?;
            if name == "nodes" {
                update.reused_nodes = reused
            } else {
                update.reused_edges = reused
            }
        }
        let copied = copy_table(
            &source,
            &mut tx,
            repo,
            generation,
            (name, cols),
            &reuse,
            cancel,
        )?;
        let total: u64 = source
            .query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r.get(0))
            .map_err(storage)?;
        if reused + copied != total {
            return Err(Error::Corrupt);
        }
    }
    tx.execute(
        "INSERT INTO publication_receipts VALUES ($1,$2,$3)",
        &[
            repo,
            &generation,
            &serde_json::to_string(&next).map_err(storage)?,
        ],
    )
    .map_err(pg_error)?;
    check(cancel)?;
    tx.execute(
        "SELECT freecg_publish($1,$2,$3)",
        &[repo, &generation, &visible],
    )
    .map_err(pg_error)?;
    check(cancel)?;
    if !authorized() {
        return Err(Error::WrongView);
    }
    tx.commit().map_err(pg_error)?;
    analyze(client);
    Ok(update)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_versions_of_the_extractor_can_be_replaced() {
        for scope in [NATIVE, RECOVERY, "native-source-v43"] {
            assert!(native_scope(scope), "{scope}");
        }
        for scope in ["", "spannercg", "native-source-v", "native-source-vx"] {
            assert!(!native_scope(scope), "{scope}");
        }
    }
}
