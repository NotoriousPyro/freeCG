// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use crate::plan::{plan, Manifest, ManifestFile, Plan, PublishedState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug)]
pub struct Update {
    pub replay: bool,
    pub plan: Plan,
    /// Rows that were already there.
    pub reused_nodes: u64,
    pub reused_edges: u64,
}

/// Stored for each generation. The digest covers every row of the graph, so an
/// equal receipt means an equal publication.
#[derive(Serialize, Deserialize, PartialEq)]
struct Receipt {
    expected: u64,
    extractor: String,
    digest: String,
}

/// Stored in publication_files, and only again when it changes.
#[derive(Default, PartialEq)]
struct FileReceipt {
    /// None without a row in `files`.
    fingerprint: Option<String>,
    dependencies: Vec<String>,
    /// Hash of the rows of this file. None if it has no rows.
    graph: Option<String>,
}

type Files = BTreeMap<String, FileReceipt>;

fn manifest(repo: &str, expected: u64, next: u64, files: &Files) -> Manifest {
    let files = files.iter().filter_map(|(path, file)| {
        Some(ManifestFile {
            path: path.clone(),
            fingerprint: file.fingerprint.clone()?,
            dependencies: file.dependencies.clone(),
        })
    });
    Manifest {
        repo: repo.into(),
        expected_revision: expected,
        next_revision: next,
        files: files.collect(),
    }
}

/// The files of one generation, as they were published.
fn published_files(tx: &mut Transaction<'_>, repo: &str, generation: i64) -> Result<Files> {
    tx.query(
        "SELECT path,fingerprint,dependencies,graph FROM publication_files
         WHERE repository=$1 AND since<=$2 AND until>$2",
        &[&repo, &generation],
    )
    .map_err(storage)?
    .iter()
    .map(|r| {
        let file = FileReceipt {
            fingerprint: r.get(1),
            dependencies: serde_json::from_str(r.get(2)).map_err(|_| Error::Corrupt)?,
            graph: r.get(3),
        };
        Ok((r.get(0), file))
    })
    .collect()
}

/// Turn the open rows of publication_files into those of `next`.
fn write_files(
    tx: &mut Transaction<'_>,
    repo: &str,
    generation: i64,
    open: &Files,
    next: &Files,
) -> Result<()> {
    let differs = |a: &Files, b: &Files| -> Vec<String> {
        a.iter()
            .filter(|(path, file)| b.get(*path) != Some(file))
            .map(|(path, _)| path.clone())
            .collect()
    };
    tx.execute(
        &format!("UPDATE publication_files SET until=$2 WHERE repository=$1 AND until={OPEN} AND path=ANY($3)"),
        &[&repo, &generation, &differs(open, next)],
    )
    .map_err(pg_error)?;
    let paths = differs(next, open);
    let files = || paths.iter().map(|path| &next[path]);
    let fingerprints: Vec<_> = files().map(|f| &f.fingerprint).collect();
    let graphs: Vec<_> = files().map(|f| &f.graph).collect();
    let dependencies = files()
        .map(|f| serde_json::to_string(&f.dependencies).map_err(storage))
        .collect::<Result<Vec<_>>>()?;
    tx.execute(
        "INSERT INTO publication_files(repository,since,path,fingerprint,dependencies,graph)
         SELECT $1,$2,* FROM unnest($3::text[],$4::text[],$5::text[],$6::text[])",
        &[
            &repo,
            &generation,
            &paths,
            &fingerprints,
            &dependencies,
            &graphs,
        ],
    )
    .map_err(pg_error)?;
    Ok(())
}

// Hash the actual projected values, including nullable fields, duplicate rows
// and fractional timestamps. Do not trust source fingerprints as proof that
// resolution on another file left incoming or outgoing edges unchanged.
fn inspect(
    source: &Connection,
    expected: u64,
    extractor: &str,
    cancel: &AtomicBool,
) -> Result<(Receipt, Files)> {
    let mut all = Sha256::new();
    let mut per_file = BTreeMap::<String, Sha256>::new();
    for &(table, cols) in TABLES {
        check(cancel)?;
        all.update(table.as_bytes());
        let owner = match link(table) {
            Some(end) => format!("(SELECT file_path FROM nodes WHERE id={table}.{end})"),
            None if owned(table) => "file_path".into(),
            None => "NULL".into(),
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
            } else if owned(table) {
                return Err(Error::Corrupt); // A link that starts nowhere.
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
    let mut files = Files::new();
    let mut stmt = source
        .prepare("SELECT path,content_hash,scip_doc_hash FROM files")
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let path: String = row.get(0).map_err(storage)?;
        let hash: String = row.get(1).map_err(storage)?;
        let scip: Option<String> = row.get(2).map_err(storage)?;
        let fingerprint = Sha256::new()
            .chain_update(hash.as_bytes())
            .chain_update([0])
            .chain_update(extractor.as_bytes())
            .chain_update([0])
            .chain_update(scip.as_deref().unwrap_or_default().as_bytes())
            .finalize();
        let file = FileReceipt {
            fingerprint: Some(format!("{fingerprint:x}")),
            dependencies: dependencies.remove(&path).unwrap_or_default(),
            graph: None,
        };
        files.insert(path, file);
    }
    for (path, graph) in per_file {
        files.entry(path).or_default().graph = Some(format!("{:x}", graph.finalize()));
    }
    let receipt = Receipt {
        expected,
        extractor: extractor.into(),
        digest: format!("{:x}", all.finalize()),
    };
    Ok((receipt, files))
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
    let (next, files) = inspect(&source, expected, extractor, cancel)?;
    let next_manifest = manifest(repo, expected, view.generation, &files);
    let mut tx = client.transaction().map_err(storage)?;
    supported(&mut tx)?;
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
    let mut prior_files = Files::new();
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
        if revision == view.generation && prior != next {
            return Err(Error::Conflict);
        }
        prior_files = published_files(&mut tx, repo, old)?;
        let last = manifest(repo, prior.expected, revision, &prior_files);
        state.files = last
            .files
            .iter()
            .map(|f| (f.path.clone(), f.fingerprint.clone()))
            .collect();
        state.last = Some(last);
    }
    let mut plan = plan(&state, &next_manifest).map_err(|_| Error::Conflict)?;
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
    plan.unchanged = 0;
    for f in &next_manifest.files {
        if affected.contains(&f.path) {
            continue;
        }
        if prior_files.get(&f.path).map(|p| &p.graph) == Some(&files[&f.path].graph) {
            plan.unchanged += 1;
        } else {
            plan.reresolve.push(f.path.clone());
        }
    }
    plan.reresolve.sort();
    // The open rows are those of the newest generation with rows. After a
    // rollback that is not the visible one.
    let tip: Option<i64> = tx
        .query_one(
            "SELECT max(generation) FROM generations WHERE repository=$1 AND state<>'deleted'",
            &[repo],
        )
        .map_err(storage)?
        .get(0);
    let open = if tip == visible {
        prior_files
    } else {
        published_files(&mut tx, repo, OPEN - 1)?
    };
    let known: bool = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM publication_receipts WHERE repository=$1 AND generation=$2)",
            &[repo, &tip],
        )
        .map_err(storage)?
        .get(0);
    let owners: BTreeSet<_> = files
        .keys()
        .chain(open.keys())
        .filter(|path| {
            files.get(*path).and_then(|f| f.graph.as_ref())
                != open.get(*path).and_then(|f| f.graph.as_ref())
        })
        .cloned()
        .collect();
    let owners: Vec<_> = owners.into_iter().collect();
    tx.execute(
        "SELECT freecg_stage_generation($1,$2)",
        &[repo, &generation],
    )
    .map_err(pg_error)?;
    let rows = Next {
        source: &source,
        owners: known.then_some(&owners),
    };
    let written = write_rows(&mut tx, &rows, repo, generation, cancel)?;
    write_files(&mut tx, repo, generation, &open, &files)?;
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
    if written.stale_statistics() {
        analyze(client);
    }
    Ok(Update {
        replay: false,
        plan,
        reused_nodes: written.reused("nodes"),
        reused_edges: written.reused("edges"),
    })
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
