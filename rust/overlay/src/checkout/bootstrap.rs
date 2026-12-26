// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use crate::catalog::bodies;
use crate::projection::{Number, Steps};
use decode::Split;
use freecg_extraction::{parallel, spill::Spill, value::Text};
use freecg_sqlite::layout;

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
        (extractor, project, None),
        None,
        &|_| {},
        |root, git, files, backup, _| cache::publish(root, git, files, backup),
    )?;
    unmoved(checkout, config, &git)?;
    Ok(built)
}

/// HEAD must not move while a checkout is indexed.
pub(super) fn unmoved(checkout: &Path, config: &Value, git: &GitIdentity) -> Result<()> {
    if discover(checkout, config)?.key != git.key {
        return Err(Error::WrongView);
    }
    Ok(())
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
        (&Extractor::Native, &Project::default(), None),
        Some(index),
        &|_| {},
        |root, git, files, backup, _| cache::publish(root, git, files, backup),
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

/// Pages kept while tables are filled, in one thread.
const CACHE: &str = "PRAGMA cache_size=-65536; PRAGMA threads=0";

/// Open the database of a new baseline.
pub(super) fn open_new(backup: &Path) -> Result<Connection> {
    // One thread at a time has it. The locks of SQLite for more took a fifth of the time.
    let alone = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(backup, alone).map_err(storage)?;
    // This file is a staging copy. After any failure it is thrown away, and
    // publication syncs and verifies it. So it needs no journal.
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF")
        .map_err(storage)?;
    db.execute_batch(CACHE).map_err(storage)?;
    Ok(db)
}

/// Keep the order of the schema, which decides between equally good indexes.
pub(super) fn create_indexes(
    db: &Connection,
    indexes: &[(String, String)],
    wanted: impl Fn(&str) -> bool,
    cancel: &AtomicBool,
) -> Result<()> {
    // Threads sort one share of the rows each, and a share is as large as the cache.
    db.execute_batch("PRAGMA cache_size=-32768; PRAGMA threads=8")
        .map_err(storage)?;
    for (table, sql) in indexes {
        if wanted(table) {
            check(cancel)?;
            db.execute_batch(sql).map_err(storage)?;
        }
    }
    db.execute_batch(CACHE).map_err(storage)
}

/// The rowid that each number will have.
fn rowids(nodes: &Numbering<'_>, files: usize) -> Vec<i64> {
    let mut next = 0;
    let row = |number| match nodes.has(number) {
        true => {
            next += 1;
            next
        }
        false => 0,
    };
    (0..files)
        .flat_map(|file| nodes.range(file))
        .map(row)
        .collect()
}

fn write_edges(
    db: &Connection,
    graph: &NativeGraph<'_>,
    rowids: &[i64],
    cancel: &AtomicBool,
) -> Result<()> {
    let mut links = layout::Links::new(db).map_err(storage)?;
    std::thread::scope(|scope| {
        // Files are put in order while those before them are written.
        let (send, parts) = std::sync::mpsc::sync_channel(4);
        scope.spawn(move || {
            for chunk in parallel::ranges(graph.len(), 512) {
                let files: Vec<usize> = chunk.collect();
                let rows = parallel::map(&files, |file| graph.ordered(*file));
                if send.send(rows).is_err() {
                    return;
                }
            }
        });
        for rows in parts {
            check(cancel)?;
            for (r, label) in rows.into_iter().flatten() {
                links
                    .add(&layout::Link {
                        source: rowids[r.source as usize],
                        target: rowids[r.target as usize],
                        kind: label.kind.as_str(),
                        line: r.line(),
                        column: r.column(),
                        metadata: label.metadata.as_deref(),
                        provenance: label.provenance.as_ref().map(Text::as_str),
                    })
                    .map_err(storage)?;
            }
        }
        Ok(())
    })
}

/// The full-text index of the nodes, which takes as long to check as they do.
const LONG: [&str; 2] = ["nodes", "nodes_fts"];

/// Check the tables of a finished database on a few threads. The check of all at once
/// also compares every index with its table. Those were built from the finished tables
/// a moment ago.
fn sound(backup: &Path) -> Result<bool> {
    let alone = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let open = || Connection::open_with_flags(backup, alone).map_err(storage);
    let sql = "SELECT name FROM sqlite_master WHERE type='table' ORDER BY rowid";
    let tables: Vec<String> = open()?
        .prepare(sql)
        .and_then(|mut stmt| stmt.query_map([], |r| r.get(0))?.collect())
        .map_err(storage)?;
    let (long, short): (Vec<_>, Vec<_>) = tables
        .into_iter()
        .partition(|name| LONG.contains(&name.as_str()));
    let mut parts: Vec<_> = long.into_iter().map(|name| vec![name]).collect();
    parts.push(short);
    let parts = parallel::map(&parts, |names| {
        let db = open()?;
        for name in names {
            let sql = format!("PRAGMA quick_check(\"{name}\")");
            let said: String = db.query_row(&sql, [], |r| r.get(0)).map_err(storage)?;
            if said != "ok" {
                return Ok(false);
            }
        }
        Ok(true)
    });
    Ok(parts
        .into_iter()
        .collect::<Result<Vec<_>>>()?
        .iter()
        .all(|ok| *ok))
}

/// The last argument is the digest of the database.
type Publish = fn(&Path, &GitIdentity, &Inventory, &Path, &str) -> Result<Pin>;

#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    root: &Path,
    git: &GitIdentity,
    backup: &Path,
    config: &Value,
    cancel: &AtomicBool,
    (extractor, project, builds): decode::Source<'_>,
    scip: Option<&ScipIndex>,
    writing: &dyn Fn(&Inventory),
    publish: Publish,
) -> Result<(Pin, usize)> {
    if !config_matches(config, extractor) {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    if let Some(pin) = cache::pin(root, git)? {
        return Ok((pin, 0));
    }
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
    let dest = open_new(backup)?;
    dest.execute_batch("BEGIN").map_err(storage)?;
    layout::create(&dest).map_err(storage)?;
    let indexes = drop_indexes(&dest)?;
    let mut name = backup.as_os_str().to_owned();
    name.push("-facts");
    let spill = Arc::new(Spill::new(name.into()));
    let mut writer = nodes::Writer::start(dest, &git.checkout_root, backup, indexes.clone());
    phase("parse");
    let mut db = cache_db(root, git)?;
    let extraction_key = if scip.is_some() {
        freecg_worktrees::extraction_key(&extractor.config())
    } else {
        git.key.extraction.clone()
    };
    let (mut decoded, parsed) = decode(
        (extractor, project, builds),
        &mut db,
        (&extraction_key, usize::MAX),
        &|_| Err(Error::Corrupt),
        cancel,
        (writer.files().filter(|_| scip.is_none())).map(|nodes| Split {
            nodes,
            spill: &spill,
        }),
        |send| {
            inventory::committed(git, project, cancel, |path, bytes| {
                send(Job::new(path, bytes))
            })
        },
    )?;
    // Files without theirs have no mark.
    builds.map(Builds::lost);
    if scip.is_none() {
        writer.close();
    }
    let mut inventory = Inventory::new();
    let mut sizes = BTreeMap::new();
    let mut words = BTreeMap::new();
    for file in &mut decoded {
        sizes.insert(file.path.clone(), file.size);
        words.insert(file.path.clone(), std::mem::take(&mut file.words));
        inventory.insert(file.path.clone(), std::mem::take(&mut file.digest));
    }
    phase("open files");
    let opened = parallel::map_owned(decoded, |_, file| file.open()).into_iter();
    let opened = opened.map(|(path, doc)| Some((path, doc?)));
    let mut files: Files = opened.collect::<Option<_>>().ok_or(Error::Corrupt)?;
    if let Some(builds) = builds {
        files.set_libraries(builds.jars.set(&inventory)?);
    }
    // In the order of the rows of `files`.
    let mut lists = bodies::Lists::default();
    words.into_values().for_each(|words| lists.add(&words));
    // A local checkout may hold nothing but uncommitted files.
    if files.is_empty() && !matches!(extractor, Extractor::Recovering) {
        return Err(Error::Unsupported);
    }
    let evidence = scip
        .map(|index| index.bind(&mut files, cancel))
        .transpose()?;
    if let Some(give) = writer.files().filter(|_| scip.is_some()) {
        // The compiler has changed them until now.
        for (at, path) in files.keys().enumerate() {
            let file = files.shared(path).ok_or(Error::Corrupt)?;
            let _ = give.send((at, file.clone()));
        }
    }
    writer.close();
    let nodes = Arc::new(Numbering::of(&files)?);
    check(cancel)?;
    let rowids = rowids(&nodes, files.len());
    let rename = |renames: Vec<(Number, String)>| {
        let rows = renames.into_iter();
        writer.rename(rows.map(|(n, name)| (rowids[n as usize], name)).collect());
    };
    let kept = Mutex::new(Kept::default());
    let known = OnceLock::new();
    let keep = |own: &Numbering<'_>| {
        if let Ok(mut kept) = kept.lock() {
            let _ = known.set(links::bytes(&kept, own));
            *kept = Kept::default();
        }
    };
    let large = scip.is_none() && files.len() >= links::LARGE;
    let steps = Steps {
        nodes: Some(nodes),
        renames: Some(&rename),
        kept: large.then_some(&kept),
        linked: large.then_some(&keep),
        ..Steps::default()
    };
    let view = View {
        repository: git.key.fingerprint(),
        generation: 1,
    };
    let mut graph = NativeGraph::in_steps(view, &files, steps)?;
    if spill.failed() {
        return Err(Error::Storage("cannot read a temporary file".into()));
    }
    spill.close();
    phase("index words");
    let (dest, count, early) = writer.finish()?;
    if Some(count) != rowids.iter().max().copied().or(Some(0)) {
        return Err(Error::Corrupt);
    }
    check(cancel)?;
    let tx = &dest;
    phase("write links");
    writing(&inventory);
    write_edges(tx, &graph, &rowids, cancel)?;
    // From now on the schema changes, and then the file moves.
    drop(early);
    phase("index links");
    create_indexes(tx, &indexes, |table| table == "links", cancel)?;
    phase("write references");
    let mut references = layout::References::new(tx).map_err(storage)?;
    for (row, (path, digest)) in (1..).zip(&inventory) {
        check(cancel)?;
        // Templates can have component roots, and file-only formats have no nodes.
        let known = project.language(path).ok_or(Error::Unsupported)?;
        let reason = files[path]["degraded"].as_str();
        let lang = match Some(known) {
            Some(
                lang @ ("yaml" | "json" | "twig" | "properties" | "razor" | "astro" | "vue"
                | "html" | "css" | "svelte" | "gradle"),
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
        let file = tx.last_insert_rowid();
        if file != row {
            return Err(Error::Corrupt);
        }
        for site in graph.unresolved.remove(path.as_str()).into_iter().flatten() {
            let name = site["referenceName"].as_str().ok_or(Error::Corrupt)?;
            let candidates = site
                .get("candidates")
                .filter(|v| !v.is_null())
                .map(Facts::to_string);
            let node = site["fromNodeId"].as_str().and_then(|id| graph.number(id));
            let place = |key: &str| site[key].as_u64().and_then(|n| u32::try_from(n).ok());
            references
                .add(&layout::Reference {
                    node: rowids[node.ok_or(Error::Corrupt)? as usize],
                    file,
                    name,
                    kind: site["referenceKind"].as_str().ok_or(Error::Corrupt)?,
                    line: place("line").ok_or(Error::Corrupt)?,
                    column: place("column").ok_or(Error::Corrupt)?,
                    candidates: candidates.as_deref(),
                })
                .map_err(storage)?;
        }
    }
    drop(references);
    phase("write words");
    lists.write(tx).map_err(storage)?;
    phase("index references");
    create_indexes(
        tx,
        &indexes,
        |table| !matches!(table, "nodes" | "links"),
        cancel,
    )?;
    if let Some(overlay) = evidence {
        compiler::persist(tx, &overlay, cancel)?;
    }
    let scope = match extractor {
        Extractor::Native => freecg_contracts::NATIVE_SCOPE,
        Extractor::Recovering => freecg_contracts::RECOVERY_SCOPE,
        Extractor::Local { .. } => "local-reference-source-v52",
    };
    tx.execute("INSERT INTO project_metadata(key,value,updated_at) VALUES ('freecg_commit',?,0),('freecg_scope',?,0)",params![git.head,scope]).map_err(storage)?;
    check(cancel)?;
    tx.execute_batch("COMMIT").map_err(storage)?;
    // Freeing a large parsed graph takes long. Nothing below needs it.
    graph.discard();
    std::thread::spawn(move || drop(files));
    phase("check");
    dest.close().map_err(|(_, e)| storage(e))?;
    let (ok, digest) = std::thread::scope(|scope| {
        // Both read all of the file, which nobody changes any more.
        let digest = scope.spawn(|| cache::digest_of(backup));
        (sound(backup), parallel::join(digest))
    });
    if !ok? {
        return Err(Error::Corrupt);
    }
    // The commit fixes the content. Only the clone itself could have changed.
    if discover(&git.checkout_root, config)?.common_dir != git.common_dir {
        return Err(Error::WrongView);
    }
    check(cancel)?;
    phase("publish");
    let pin = publish(root, git, &inventory, backup, &digest?)?;
    if let (Some(known), Some(path)) = (known.get(), links::beside(&pin)) {
        links::save(
            &path,
            (&pin.key, &pin.files),
            &pin.files,
            &|_, _| None,
            known,
        );
    }
    Ok((pin, parsed))
}
