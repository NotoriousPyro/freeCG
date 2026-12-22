// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use crate::projection::COLUMNS;
use freecg_extraction::parallel;
use rusqlite::params_from_iter;

/// Build the experimental source slice from committed Git objects. The caller
/// supplies a private, fresh backup path outside the repository and cache. A
/// successful backup is retained for inspection. The cache publishes only a
/// complete backup. A hit does not touch the backup path.
pub fn bootstrap(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
) -> Result<(Pin, usize)> {
    bootstrap_with(
        root,
        checkout,
        backup,
        config,
        cancel,
        &Extractor::Native,
        &Project::default(),
    )
}

pub fn bootstrap_with(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    extractor: &Extractor,
    project: &Project,
) -> Result<(Pin, usize)> {
    if config.get("scip_v1").is_some() {
        return Err(Error::WrongView);
    }
    let git = discover(checkout, config)?;
    let built = build(
        root,
        &git,
        backup,
        config,
        cancel,
        (extractor, project),
        None,
    )?;
    unmoved(checkout, config, &git)?;
    Ok(built)
}

/// HEAD must not move while a checkout is indexed.
fn unmoved(checkout: &Path, config: &Value, git: &GitIdentity) -> Result<()> {
    if discover(checkout, config)?.key != git.key {
        return Err(Error::WrongView);
    }
    Ok(())
}

/// The view of one commit without any checkout's edits. `git` comes from
/// [`GitIdentity::at`]. The baseline is shared with checkouts of that commit.
pub fn committed(
    root: &Path,
    git: &GitIdentity,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    extractor: &Extractor,
    project: &Project,
) -> Result<Snapshot> {
    if config.get("scip_v1").is_some()
        || git.key.extraction != freecg_worktrees::extraction_key(config)
    {
        return Err(Error::WrongView);
    }
    let (pin, parsed) = build(
        root,
        git,
        backup,
        config,
        cancel,
        (extractor, project),
        None,
    )?;
    let files = pin.files.clone();
    let base = open_base(&pin)?;
    Ok(Snapshot {
        parsed,
        reused: parsed == 0,
        volatile: false,
        changed: vec![],
        degraded: degraded(root, git, extractor, &files)?,
        files,
        base: Arc::new(base),
        csr: None,
        overlay: None,
        _pin: Some(pin),
        ids: OnceLock::new(),
    })
}

pub fn bootstrap_scip(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    index: &ScipIndex,
    cancel: &AtomicBool,
) -> Result<(Pin, usize)> {
    let config = index.config();
    let git = discover(checkout, &config)?;
    let built = build(
        root,
        &git,
        backup,
        &config,
        cancel,
        (&Extractor::Native, &Project::default()),
        Some(index),
    )?;
    unmoved(checkout, &config, &git)?;
    Ok(built)
}

/// Drop the lookup indexes of an empty database. Building them from full tables
/// is much faster than updating them row by row.
fn drop_indexes(db: &Connection) -> Result<Vec<(String, String)>> {
    let indexes: Vec<(String, String, String)> = db
        .prepare("SELECT name,tbl_name,sql FROM sqlite_master WHERE type='index' AND sql IS NOT NULL ORDER BY rowid")
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .map_err(storage)?;
    for (name, ..) in &indexes {
        db.execute_batch(&format!("DROP INDEX \"{name}\""))
            .map_err(storage)?;
    }
    Ok(indexes
        .into_iter()
        .map(|(_, table, sql)| (table, sql))
        .collect())
}

/// Keep the order of the schema, which decides between equally good indexes.
fn create_indexes(
    db: &Connection,
    indexes: &[(String, String)],
    wanted: impl Fn(&str) -> bool,
    cancel: &AtomicBool,
) -> Result<()> {
    for (table, sql) in indexes {
        if wanted(table) {
            check(cancel)?;
            db.execute_batch(sql).map_err(storage)?;
        }
    }
    Ok(())
}

fn write_nodes(db: &Connection, graph: &NativeGraph<'_>, cancel: &AtomicBool) -> Result<()> {
    let sql = format!(
        "INSERT INTO nodes({},updated_at) VALUES({}0)",
        COLUMNS.join(","),
        "?,".repeat(COLUMNS.len())
    );
    let mut insert = db.prepare(&sql).map_err(storage)?;
    for file in 0..graph.len() {
        check(cancel)?;
        for number in graph.numbers(file) {
            if let Some(cells) = graph.cells(number)? {
                insert.execute(params_from_iter(&cells)).map_err(storage)?;
            }
        }
    }
    Ok(())
}

fn write_edges(db: &Connection, graph: &NativeGraph<'_>, cancel: &AtomicBool) -> Result<()> {
    let mut insert = db
        .prepare("INSERT INTO edges(source,target,kind,line,col,metadata,provenance) VALUES(?,?,?,?,?,?,?)")
        .map_err(storage)?;
    for chunk in parallel::ranges(graph.len(), 512) {
        check(cancel)?;
        let files: Vec<usize> = chunk.collect();
        let rows = parallel::map(&files, |file| {
            let rows = graph.ordered(*file).into_iter();
            rows.map(|r| (r, r.metadata())).collect::<Vec<_>>()
        });
        for (r, metadata) in rows.into_iter().flatten() {
            insert
                .execute(params![
                    graph.id(r.source),
                    graph.id(r.target),
                    r.kind(),
                    r.line,
                    r.column,
                    metadata,
                    r.provenance()
                ])
                .map_err(storage)?;
        }
    }
    Ok(())
}

fn build(
    root: &Path,
    git: &GitIdentity,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    (extractor, project): (&Extractor, &Project),
    scip: Option<&ScipIndex>,
) -> Result<(Pin, usize)> {
    if !config_matches(config, extractor) {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    if let Some(pin) = cache::pin(root, git)? {
        return Ok((pin, 0));
    }
    let mut db = cache_db(root, git)?;
    let mut files = Vec::new();
    let mut inventory = Inventory::new();
    let mut sizes = BTreeMap::new();
    let mut parsed = 0;
    let extraction_key = if scip.is_some() {
        freecg_worktrees::extraction_key(&extractor.config())
    } else {
        git.key.extraction.clone()
    };
    // Bound the source text held while a batch is waiting.
    let mut batch = Vec::new();
    let mut blobs: Vec<Vec<u8>> = Vec::new();
    let mut held = 0;
    let mut decode = |batch: &mut Vec<(String, String)>, blobs: &mut Vec<Vec<u8>>| {
        let (data, count) = decode_batch(
            extractor,
            project,
            &mut db,
            &extraction_key,
            std::mem::take(batch),
            &|i, _| Ok(blobs[i].clone()),
            cancel,
        )?;
        blobs.clear();
        parsed += count;
        files.extend(data);
        Ok(())
    };
    inventory::committed(git, project, cancel, |path, bytes| {
        let digest = hash(bytes);
        sizes.insert(path.to_owned(), bytes.len());
        inventory.insert(path.to_owned(), digest.clone());
        batch.push((path.to_owned(), digest));
        blobs.push(bytes.to_vec());
        held += bytes.len();
        if batch.len() == 512 || held > 32 * 1024 * 1024 {
            held = 0;
            decode(&mut batch, &mut blobs)?;
        }
        Ok(())
    })?;
    decode(&mut batch, &mut blobs)?;
    let mut files: Files = files.into_iter().collect();
    // A local checkout may hold nothing but uncommitted files.
    if files.is_empty() && !matches!(extractor, Extractor::Recovering) {
        return Err(Error::Unsupported);
    }
    let evidence = scip
        .map(|index| index.bind(&mut files, cancel))
        .transpose()?;
    let mut graph = NativeGraph::build(
        View {
            repository: git.key.fingerprint(),
            generation: 1,
        },
        &files,
    )?;
    check(cancel)?;
    let parent = backup
        .parent()
        .ok_or(Error::Unsupported)?
        .canonicalize()
        .map_err(storage)?;
    for dir in [root, &git.checkout_root, &git.admin_dir, &git.common_dir] {
        if parent.starts_with(dir.canonicalize().map_err(storage)?) {
            return Err(Error::Unsupported);
        }
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = backup.as_os_str().to_owned();
        name.push(suffix);
        if !matches!(fs::symlink_metadata(name),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            return Err(Error::Conflict);
        }
    }
    fs::File::create_new(backup).map_err(storage)?;
    let mut dest =
        Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(storage)?;
    // This file is a staging copy. After any failure it is thrown away, and
    // publication copies, syncs and verifies it. So it needs no journal.
    dest.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA cache_size=-262144",
    )
    .map_err(storage)?;
    let tx = dest.transaction().map_err(storage)?;
    tx.execute_batch(include_str!("../../../../src/db/schema.sql"))
        .map_err(storage)?;
    let indexes = drop_indexes(&tx)?;
    // The reference inserts in path and extraction order, and row order breaks
    // search ties. It also keeps the nodes of one file on neighbouring pages.
    write_nodes(&tx, &graph, cancel)?;
    write_edges(&tx, &graph, cancel)?;
    create_indexes(
        &tx,
        &indexes,
        |table| matches!(table, "nodes" | "edges"),
        cancel,
    )?;
    for (path, digest) in &inventory {
        check(cancel)?;
        // Templates can have component roots, and file-only formats have no nodes.
        let known = project.language(path).ok_or(Error::Unsupported)?;
        let reason = files[path]["degraded"].as_str();
        let lang = match Some(known) {
            Some(
                lang @ ("yaml" | "json" | "twig" | "properties" | "razor" | "astro" | "vue"
                | "svelte"),
            ) => lang,
            _ => files[path]["nodes"]
                .as_array()
                .and_then(|nodes| nodes.iter().find(|n| n["kind"] == "file"))
                .and_then(|node| node["language"].as_str())
                .or(reason.map(|_| known))
                .ok_or(Error::Corrupt)?,
        };
        tx.execute(
            "INSERT INTO files(path,content_hash,language,size,modified_at,indexed_at,node_count,errors)
            VALUES(?1,?2,?3,?4,0,0,(SELECT count(*) FROM nodes WHERE file_path=?1),?5)",
            params![
                path,
                digest,
                lang,
                sizes[path],
                reason.map(|r| json!([{"message":r,"severity":"warning"}]).to_string())
            ],
        )
        .map_err(storage)?;
        for site in graph.unresolved.remove(path.as_str()).into_iter().flatten() {
            let name = site["referenceName"].as_str().ok_or(Error::Corrupt)?;
            let candidates = site
                .get("candidates")
                .filter(|v| !v.is_null())
                .map(Facts::to_string);
            tx.execute("INSERT INTO unresolved_refs(from_node_id,reference_name,reference_kind,line,col,candidates,file_path,language,status,name_tail)
                VALUES(?,?,?,?,?,?,?,?,'failed',?)",params![site["fromNodeId"].as_str(),name,site["referenceKind"].as_str(),
                site["line"].as_u64(),site["column"].as_u64(),candidates,path,lang,name.rsplit('.').next()]).map_err(storage)?;
        }
    }
    create_indexes(
        &tx,
        &indexes,
        |table| !matches!(table, "nodes" | "edges"),
        cancel,
    )?;
    if let Some(overlay) = evidence {
        compiler::persist(&tx, &overlay, cancel)?;
    }
    let scope = match extractor {
        Extractor::Native => freecg_contracts::NATIVE_SCOPE,
        Extractor::Recovering => freecg_contracts::RECOVERY_SCOPE,
        Extractor::Local { .. } => "local-reference-source-v48",
    };
    tx.execute("INSERT INTO project_metadata(key,value,updated_at) VALUES ('freecg_commit',?,0),('freecg_scope',?,0)",params![git.head,scope]).map_err(storage)?;
    check(cancel)?;
    tx.commit().map_err(storage)?;
    // Freeing a large parsed graph takes long. Nothing below needs it.
    graph.discard();
    std::thread::spawn(move || drop(files));
    // The full check also compares every index with its table. Those indexes
    // were built from the finished tables a moment ago.
    let ok: String = dest
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(storage)?;
    if ok != "ok" {
        return Err(Error::Corrupt);
    }
    dest.close().map_err(|(_, e)| storage(e))?;
    // The commit fixes the content. Only the clone itself could have changed.
    if discover(&git.checkout_root, config)?.common_dir != git.common_dir {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    Ok((cache::publish(root, git, &inventory, backup)?, parsed))
}
