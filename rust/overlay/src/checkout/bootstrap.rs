use super::*;
use rusqlite::OpenFlags;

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
    bootstrap_with(root, checkout, backup, config, cancel, &Extractor::Native)
}

pub fn bootstrap_with(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    extractor: &Extractor,
) -> Result<(Pin, usize)> {
    if config.get("scip_v1").is_some() {
        return Err(Error::WrongView);
    }
    build(root, checkout, backup, config, cancel, extractor, None)
}

pub fn bootstrap_scip(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    index: &ScipIndex,
    cancel: &AtomicBool,
) -> Result<(Pin, usize)> {
    build(
        root,
        checkout,
        backup,
        &index.config(),
        cancel,
        &Extractor::Native,
        Some(index),
    )
}

fn build(
    root: &Path,
    checkout: &Path,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    extractor: &Extractor,
    scip: Option<&ScipIndex>,
) -> Result<(Pin, usize)> {
    if !config_matches(config, extractor) {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    let git = discover(checkout, config)?;
    if let Some(pin) = cache::pin(root, &git)? {
        return Ok((pin, 0));
    }
    let mut db = cache_db(root, &git)?;
    let mut files = BTreeMap::new();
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
    inventory::committed(&git, cancel, |path, bytes| {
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
    if files.is_empty() {
        return Err(Error::Unsupported);
    }
    let evidence = scip
        .map(|index| index.bind(&mut files, cancel))
        .transpose()?;
    let graph = NativeGraph::build(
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
    dest.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE")
        .map_err(storage)?;
    let tx = dest.transaction().map_err(storage)?;
    tx.execute_batch(include_str!("../../../../src/db/schema.sql"))
        .map_err(storage)?;
    let ids = graph.ids();
    for batch in ids.chunks(256) {
        for node in graph.nodes(batch, cancel)? {
            let n = node.ok_or(Error::Corrupt)?;
            tx.prepare_cached("INSERT INTO nodes(id,kind,name,file_path,start_line,start_column,
                qualified_name,language,end_line,end_column,docstring,signature,visibility,is_exported,
                is_async,is_static,is_abstract,decorators,type_parameters,return_type,updated_at)
                VALUES (?1,?2,?3,?4,?5,?6,
                ?7->>'qualified_name',?7->>'language',?7->>'end_line',?7->>'end_column',
                ?7->>'docstring',?7->>'signature',?7->>'visibility',?7->>'is_exported',
                ?7->>'is_async',?7->>'is_static',?7->>'is_abstract',?7->>'decorators',
                ?7->>'type_parameters',?7->>'return_type',0)").map_err(storage)?
                .execute(params![n.id,n.kind,n.name,n.file,n.line,n.column,n.attributes]).map_err(storage)?;
        }
    }
    for batch in ids.chunks(256) {
        for e in graph
            .edges(batch, Direction::Outgoing, cancel)?
            .into_iter()
            .flatten()
        {
            tx.prepare_cached("INSERT INTO edges(source,target,kind,line,col,metadata,provenance) VALUES(?,?,?,?,?,?,?)").map_err(storage)?
                .execute(params![e.source,e.target,e.kind,e.line,e.column,e.metadata,e.provenance]).map_err(storage)?;
        }
    }
    for (path, digest) in &inventory {
        check(cancel)?;
        // Templates can have component roots, and file-only formats have no nodes.
        let known = language(path).ok_or(Error::Unsupported)?;
        let reason = files[path]["degraded"].as_str();
        let lang = match Some(known) {
            Some(
                lang @ ("yaml" | "twig" | "properties" | "razor" | "astro" | "vue" | "svelte"),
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
        for site in graph.unresolved.get(path).into_iter().flatten() {
            let name = site["referenceName"].as_str().ok_or(Error::Corrupt)?;
            let candidates = site
                .get("candidates")
                .filter(|v| !v.is_null())
                .map(Value::to_string);
            tx.execute("INSERT INTO unresolved_refs(from_node_id,reference_name,reference_kind,line,col,candidates,file_path,language,status,name_tail)
                VALUES(?,?,?,?,?,?,?,?,'failed',?)",params![site["fromNodeId"].as_str(),name,site["referenceKind"].as_str(),
                site["line"].as_u64(),site["column"].as_u64(),candidates,path,lang,name.rsplit('.').next()]).map_err(storage)?;
        }
    }
    if let Some(overlay) = evidence {
        compiler::persist(&tx, &overlay, cancel)?;
    }
    let scope = match extractor {
        Extractor::Native => freecg_contracts::NATIVE_SCOPE,
        Extractor::Recovering => "local-recovery-source-v36",
        Extractor::Local { .. } => "local-reference-source-v36",
    };
    tx.execute("INSERT INTO project_metadata(key,value,updated_at) VALUES ('freecg_commit',?,0),('freecg_scope',?,0)",params![git.head,scope]).map_err(storage)?;
    check(cancel)?;
    tx.commit().map_err(storage)?;
    let ok: String = dest
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(storage)?;
    if ok != "ok" {
        return Err(Error::Corrupt);
    }
    dest.close().map_err(|(_, e)| storage(e))?;
    if discover(checkout, config)?.key != git.key {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    Ok((cache::publish(root, &git, &inventory, backup)?, parsed))
}
