// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Experimental local native source slice. Only the extraction
//! cache is shared by writers. Every checkout has its own WAL database.
use super::{check, key, populate, projection::NativeGraph, storage, Digests, OverlayReader};
use freecg_contracts::{Direction, Error, Id, Reader, Result, View};
use freecg_csr::{Layer, Usage};
pub use freecg_extraction::local::Extractor;
use freecg_sqlite::SqliteReader;
use freecg_worktrees::{
    cache::{self, Inventory, Pin},
    discover, inventory,
    inventory::{Project, Tree},
    GitIdentity, Status,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

pub struct Checkout {
    root: PathBuf,
    config: Value,
    extractor: Extractor,
    project: Project,
    git: GitIdentity,
    pin: Option<Pin>,
    /// Content of the baseline.
    inventory: Inventory,
    /// Content of HEAD, which can be another commit than that of the baseline.
    head: Inventory,
    /// Committed content for a view of a commit instead of the files on disk.
    blobs: Option<BTreeMap<String, Vec<u8>>>,
    base: Arc<SqliteReader>,
    csr: Option<Arc<Layer<SqliteReader>>>,
    private: PathBuf,
    seen: Mutex<inventory::Seen>,
    known: OnceLock<Digests>,
}

pub struct Snapshot {
    pub parsed: usize,
    /// Paths that differ from the commit.
    pub changed: Vec<String>,
    /// Paths that differ from the baseline, which can be an older commit.
    pub(crate) replaced: Vec<String>,
    /// Unresolved references of the view, unless it is the baseline.
    pub(crate) unlinked: Option<usize>,
    pub reused: bool,
    /// A damaged private database forced an in-memory rebuild.
    pub volatile: bool,
    pub ids: Vec<Id>,
    /// Files with incomplete results in this view, with the reason.
    pub degraded: BTreeMap<String, String>,
    /// Content digests of every indexed file in this view.
    pub files: Inventory,
    pub(crate) base: Arc<SqliteReader>,
    pub(crate) csr: Option<Arc<Layer<SqliteReader>>>,
    pub(crate) overlay: Option<OverlayReader<'static>>,
    /// Set if no checkout holds the baseline.
    pub(crate) _pin: Option<Pin>,
}

fn open_base(pin: &Pin) -> Result<SqliteReader> {
    SqliteReader::open(
        pin.path(),
        View {
            repository: format!("{}:{}", pin.key.fingerprint(), pin.sha256),
            generation: 1,
        },
    )
}

impl Snapshot {
    /// A complete graph from elsewhere, without private changes. The caller
    /// supplies the IDs and content digests that belong to it.
    pub fn fetched(base: SqliteReader, ids: Vec<Id>, files: Inventory) -> Self {
        Self {
            parsed: 0,
            changed: Vec::new(),
            replaced: Vec::new(),
            unlinked: None,
            reused: true,
            volatile: false,
            ids,
            degraded: BTreeMap::new(),
            files,
            base: Arc::new(base),
            csr: None,
            overlay: None,
            _pin: None,
        }
    }

    pub fn reader(&self) -> &dyn Reader {
        match &self.overlay {
            Some(r) => r,
            None => match &self.csr {
                Some(layer) => &**layer,
                None => &*self.base,
            },
        }
    }

    /// Use of the CSR snapshot, or `None` if this view always reads SQLite.
    pub fn traversal(&self) -> Option<Usage> {
        self.csr.as_ref().map(|layer| layer.usage())
    }
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

fn database(path: &Path) -> Result<Connection> {
    // As for baseline publication, the cache root must be private and trusted.
    for suffix in ["", "-shm", "-wal", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(name) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(Error::Corrupt);
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(Error::Corrupt);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(storage(e)),
        }
    }
    let db = Connection::open(path).map_err(storage)?;
    db.busy_timeout(Duration::from_secs(10)).map_err(storage)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL")
        .map_err(storage)?;
    Ok(db)
}

// Cover data as well as the two view keys. A valid SQLite page can still
// contain a stale or truncated logical record.
fn seal(db: &Connection, view: &View, unlinked: usize, cancel: &AtomicBool) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(key(view));
    digest.update(unlinked.to_string());
    let mut stmt = db
        .prepare("SELECT id,slot,value FROM delta ORDER BY id,slot")
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(r) = rows.next().map_err(storage)? {
        check(cancel)?;
        let data: (String, i32, String) = (
            r.get(0).map_err(storage)?,
            r.get(1).map_err(storage)?,
            r.get(2).map_err(storage)?,
        );
        digest.update(serde_json::to_vec(&data).map_err(storage)?);
    }
    Ok(format!("{:x}", digest.finalize()))
}

mod bootstrap;
mod commits;
mod compiler;
mod places;
pub use bootstrap::{bootstrap, bootstrap_scip, bootstrap_with};
pub use commits::committed;
pub use compiler::ScipIndex;
pub use places::RunTimeName;

/// Paths that only one side has or whose content differs.
fn differing(a: &Inventory, b: &Inventory) -> BTreeSet<String> {
    (a.keys().chain(b.keys()))
        .filter(|path| a.get(*path) != b.get(*path))
        .cloned()
        .collect()
}

fn writable(path: &Path) -> Result<(Connection, bool)> {
    match database(path) {
        Ok(db) => Ok((db, false)),
        // Do not delete a damaged file or overwrite a currently mapped generation.
        Err(Error::Storage(_)) => Ok((Connection::open_in_memory().map_err(storage)?, true)),
        Err(e) => Err(e),
    }
}

fn cache_db(root: &Path, git: &GitIdentity) -> Result<Connection> {
    let name = format!("extract-v1-{}.sqlite", hash(&git.key.clone));
    let (db, _) = writable(&root.join(name))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS extracts(k TEXT PRIMARY KEY, data TEXT NOT NULL, checksum TEXT NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS degraded(k TEXT PRIMARY KEY, path TEXT NOT NULL, content TEXT NOT NULL, reason TEXT NOT NULL) WITHOUT ROWID").map_err(storage)?;
    Ok(db)
}

/// Cache identity of a local checkout with its project settings.
pub fn config(extractor: &Extractor, project: &Project) -> Value {
    let mut config = extractor.config();
    let settings = project.settings();
    if !settings.is_empty() {
        config["project"] = settings.into();
    }
    config
}

fn config_matches(config: &Value, extractor: &Extractor) -> bool {
    match extractor {
        Extractor::Native => config.get("reference").is_none() && config.get("recovery").is_none(),
        Extractor::Recovering | Extractor::Local { .. } => {
            let mut plain = config.clone();
            if let Some(config) = plain.as_object_mut() {
                config.remove("project");
            }
            plain == extractor.config()
        }
    }
}

fn extract_key(extraction_key: &str, path: &str, content: &str) -> String {
    hash(json!(["native-v1", extraction_key, path, content]).to_string())
}

/// Only the recovering extractor accepts bytes that are not valid UTF-8.
fn utf8<'a>(extractor: &Extractor, bytes: &'a [u8]) -> Result<Cow<'a, str>> {
    match std::str::from_utf8(bytes) {
        Ok(source) => Ok(source.into()),
        Err(_) if matches!(extractor, Extractor::Recovering) => Ok(String::from_utf8_lossy(bytes)),
        Err(_) => Err(Error::Unsupported),
    }
}

/// A file to decode with its expected content hash.
struct Job {
    path: String,
    expected: String,
    cached: Option<(String, String)>,
}

struct Fresh {
    text: String,
    degraded: Option<String>,
}

type Decoded = Result<(Value, Option<Fresh>)>;

/// Everything except the cache database, so that files can run in parallel.
fn decode(
    extractor: &Extractor,
    project: &Project,
    k: &str,
    job: &Job,
    content: impl FnOnce() -> Result<Vec<u8>>,
) -> Decoded {
    let Job { path, expected, .. } = job;
    let source = || {
        let bytes = content()?;
        inventory::matching(bytes, expected).ok_or(Error::Conflict)
    };
    if let Some((text, sum)) = &job.cached {
        if hash(format!("{k}{text}")) == *sum {
            if let Ok(mut data) = serde_json::from_str(text) {
                // Terraform defaults are input data. Rebuild transient hints
                // from verified bytes instead of storing them in extracts.
                if project.language(path) == Some("terraform") {
                    let bytes = source()?;
                    let source = utf8(extractor, &bytes)?;
                    freecg_extraction::resolve::annotate_terraform(&mut data, &source);
                }
                return Ok((data, None));
            }
        }
    }
    let bytes = source()?;
    let lang = project.language(path).ok_or(Error::Unsupported)?;
    let source = utf8(extractor, &bytes)?;
    let lossy = matches!(source, Cow::Owned(_));
    let source = source.as_ref();
    let lang = if lang == "c" && path.to_lowercase().ends_with(".h") {
        freecg_extraction::header::language(source)
    } else {
        lang
    };
    let mut data = extractor
        .extract_for_resolution(path, lang, source)
        .map_err(|_| Error::Unsupported)?;
    if matches!(lang, "typescript" | "tsx" | "javascript" | "jsx") {
        freecg_extraction::resolve::annotate_exports(&mut data, source);
        freecg_extraction::resolve::annotate_receivers(&mut data, source);
    }
    if lossy {
        data["degraded"] = "not valid UTF-8".into();
    }
    let fresh = Fresh {
        text: serde_json::to_string(&data).map_err(storage)?,
        degraded: data["degraded"].as_str().map(str::to_owned),
    };
    if lang == "terraform" {
        freecg_extraction::resolve::annotate_terraform(&mut data, source);
    }
    Ok((data, Some(fresh)))
}

/// Decode a batch in parallel, then store new results in one transaction.
/// Returns the data in input order and the number of files parsed.
fn decode_batch(
    extractor: &Extractor,
    project: &Project,
    db: &mut Connection,
    extraction_key: &str,
    batch: Vec<(String, String)>,
    content: &(dyn Fn(usize, &str) -> Result<Vec<u8>> + Sync),
    cancel: &AtomicBool,
) -> Result<(Vec<(String, Value)>, usize)> {
    // Deeply nested sources recurse far beyond the default stack of a thread.
    const STACK: usize = 64 * 1024 * 1024;
    let mut jobs = Vec::with_capacity(batch.len());
    for (path, expected) in batch {
        let k = extract_key(extraction_key, &path, &expected);
        let cached = db
            .prepare_cached("SELECT data,checksum FROM extracts WHERE k=?")
            .map_err(storage)?
            .query_row([&k], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(storage)?;
        jobs.push((
            k,
            Job {
                path,
                expected,
                cached,
            },
        ));
    }
    // The reference adapter starts a process per file. Keep those sequential.
    let threads = match extractor {
        Extractor::Local { .. } => 1,
        _ => std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(8)
            .min(jobs.len()),
    };
    let next = AtomicUsize::new(0);
    let results = Mutex::new(jobs.iter().map(|_| None).collect::<Vec<Option<Decoded>>>());
    std::thread::scope(|scope| -> Result<()> {
        let mut workers = Vec::new();
        for _ in 0..threads {
            let work = || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((k, job)) = jobs.get(i) else { break };
                let result = check(cancel)
                    .and_then(|_| decode(extractor, project, k, job, || content(i, &job.path)));
                let failed = result.is_err();
                if let Ok(mut slots) = results.lock() {
                    slots[i] = Some(result);
                }
                if failed {
                    next.store(jobs.len(), Ordering::Relaxed);
                }
            };
            workers.push(
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, work)
                    .map_err(storage)?,
            );
        }
        for worker in workers {
            worker.join().map_err(|_| Error::Unsupported)?;
        }
        Ok(())
    })?;
    // Report the failure itself. Later files have no result after one.
    let mut results = results.into_inner().map_err(storage)?;
    if let Some(i) = results.iter().position(|r| matches!(r, Some(Err(_)))) {
        if let Some(Err(e)) = results.swap_remove(i) {
            return Err(e);
        }
    }
    let tx = db.transaction().map_err(storage)?;
    let mut out = Vec::with_capacity(jobs.len());
    let mut parsed = 0;
    for ((k, job), result) in jobs.into_iter().zip(results) {
        let (data, fresh) = result.ok_or(Error::Unsupported)??;
        if let Some(Fresh { text, degraded }) = fresh {
            parsed += 1;
            tx.prepare_cached("INSERT OR REPLACE INTO extracts VALUES(?,?,?)")
                .map_err(storage)?
                .execute(params![k, text, hash(format!("{k}{text}"))])
                .map_err(storage)?;
            if let Some(reason) = degraded {
                tx.prepare_cached("INSERT OR REPLACE INTO degraded VALUES(?,?,?,?)")
                    .map_err(storage)?
                    .execute(params![k, job.path, job.expected, reason])
                    .map_err(storage)?;
            }
        }
        out.push((job.path, data));
    }
    tx.commit().map_err(storage)?;
    Ok((out, parsed))
}

/// Files of this view whose extraction was incomplete, with the reason.
fn degraded(
    root: &Path,
    git: &GitIdentity,
    extractor: &Extractor,
    files: &Inventory,
) -> Result<BTreeMap<String, String>> {
    if !matches!(extractor, Extractor::Recovering) {
        return Ok(BTreeMap::new());
    }
    let db = cache_db(root, git)?;
    let mut stmt = db
        .prepare("SELECT k,path,content,reason FROM degraded")
        .map_err(storage)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(storage)?;
    let mut found = BTreeMap::new();
    for row in rows {
        let (k, path, content, reason) = row.map_err(storage)?;
        if files.get(&path) == Some(&content)
            && k == extract_key(&git.key.extraction, &path, &content)
        {
            found.insert(path, reason);
        }
    }
    Ok(found)
}

impl Checkout {
    /// Prefer the baseline for this HEAD. If missing, diff the complete source
    /// inventory against a known pinned base from another checkout of this clone.
    pub fn open(root: &Path, checkout: &Path, fallback: &Path, config: &Value) -> Result<Self> {
        let git = discover(checkout, config)?;
        let pin = match cache::pin(root, &git)? {
            Some(p) => p,
            None => {
                let candidate = discover(fallback, config)?;
                if git.common_dir != candidate.common_dir {
                    return Err(Error::WrongView);
                }
                cache::pin(root, &candidate)?.ok_or(Error::WrongView)?
            }
        };
        let head = pin.files.clone();
        Self::over(root, git, pin, head, config)
    }

    fn over(
        root: &Path,
        git: GitIdentity,
        pin: Pin,
        head: Inventory,
        config: &Value,
    ) -> Result<Self> {
        let base = open_base(&pin)?;
        let private = root.join(format!(
            "overlay-{}.sqlite",
            hash(serde_json::to_vec(&(&git.admin_dir, &git.checkout_root)).map_err(storage)?)
        ));
        Ok(Self {
            root: root.into(),
            config: config.clone(),
            extractor: Extractor::Native,
            project: Project::default(),
            git,
            inventory: pin.files.clone(),
            head,
            blobs: None,
            pin: Some(pin),
            base: Arc::new(base),
            csr: None,
            private,
            seen: Mutex::default(),
            known: OnceLock::new(),
        })
    }

    /// The caller supplies a verified immutable graph and its matching inventory.
    /// Separate the downloaded base from locally bootstrapped overlays.
    pub fn synced(
        root: &Path,
        checkout: &Path,
        config: &Value,
        base: SqliteReader,
        inventory: Inventory,
    ) -> Result<Self> {
        if inventory.keys().any(|p| inventory::language(p).is_none()) {
            return Err(Error::Unsupported);
        }
        let git = discover(checkout, config)?;
        let private = root.join(format!(
            "synced-{}.sqlite",
            hash(serde_json::to_vec(&(&git.admin_dir, &git.checkout_root)).map_err(storage)?)
        ));
        Ok(Self {
            root: root.into(),
            config: config.clone(),
            extractor: Extractor::Native,
            project: Project::default(),
            git,
            pin: None,
            head: inventory.clone(),
            inventory,
            blobs: None,
            base: Arc::new(base),
            csr: None,
            private,
            seen: Mutex::default(),
            known: OnceLock::new(),
        })
    }

    /// Changing the extractor also changes the cache identity.
    pub fn with_extractor(self, extractor: Extractor) -> Result<Self> {
        self.with_project(extractor, Project::default())
    }

    pub fn with_project(mut self, extractor: Extractor, project: Project) -> Result<Self> {
        if self.config != config(&extractor, &project) {
            return Err(Error::WrongView);
        }
        self.extractor = extractor;
        self.project = project;
        Ok(self)
    }

    /// Read edges of the shared baseline from a CSR snapshot next to it. Without
    /// `wait`, SQLite answers until the snapshot is ready.
    pub fn with_csr(mut self, wait: bool) -> Self {
        let name = format!("csr-{}.bin", hash(key(self.base.view())));
        self.csr = Some(Layer::start(
            self.base.clone(),
            Some(self.root.join(name)),
            |base, cancel| base.ids(cancel),
            wait,
        ));
        self
    }

    fn graph(&self) -> Arc<dyn Reader> {
        match &self.csr {
            Some(layer) => layer.clone(),
            None => self.base.clone(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.private
    }

    /// The commit that `Snapshot::changed` refers to.
    pub fn head(&self) -> &str {
        &self.git.head
    }

    fn scan(&self, cancel: &AtomicBool) -> Result<Inventory> {
        check(cancel)?;
        if self.blobs.is_some() {
            return Ok(self.head.clone());
        }
        let now = discover(&self.git.checkout_root, &self.config)?;
        if now.status == Status::Ambiguous
            || now.key != self.git.key
            || now.admin_dir != self.git.admin_dir
            || now.checkout_root != self.git.checkout_root
        {
            return Err(Error::WrongView);
        }
        let mut seen = self.seen.lock().map_err(storage)?;
        inventory::scan_against(&now, &self.project, &self.head, &mut seen, cancel)
    }

    /// Whether the checkout still matches `snapshot`. After the first scan
    /// this reads only files whose size or modification time changed.
    pub fn unchanged(&self, snapshot: &Snapshot, cancel: &AtomicBool) -> Result<bool> {
        Ok(self.scan(cancel)? == snapshot.files)
    }

    fn verify(&self, files: &Inventory, cancel: &AtomicBool) -> Result<()> {
        if &self.scan(cancel)? != files {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn content(&self, path: &str) -> Result<Vec<u8>> {
        match &self.blobs {
            None => fs::read(self.git.checkout_root.join(path)).map_err(storage),
            Some(blobs) => match blobs.get(path) {
                Some(bytes) => Ok(bytes.clone()),
                None => freecg_worktrees::refs::blob(&self.git, path)?.ok_or(Error::Corrupt),
            },
        }
    }

    fn extract(
        &self,
        files: &Inventory,
        cancel: &AtomicBool,
    ) -> Result<(BTreeMap<String, Value>, usize)> {
        let mut db = cache_db(&self.root, &self.git)?;
        let mut out = BTreeMap::new();
        let mut parsed = 0;
        let files: Vec<_> = files.iter().map(|(p, h)| (p.clone(), h.clone())).collect();
        for batch in files.chunks(512) {
            let (data, count) = decode_batch(
                &self.extractor,
                &self.project,
                &mut db,
                &self.git.key.extraction,
                batch.to_vec(),
                &|_, path| self.content(path),
                cancel,
            )?;
            parsed += count;
            out.extend(data);
        }
        Ok((out, parsed))
    }

    /// Optional one-time cache fill for a verified clean checkout. Check the
    /// entire native projection against the original SQLite graph.
    pub fn prime(&self, cancel: &AtomicBool) -> Result<usize> {
        if !config_matches(&self.config, &self.extractor) {
            return Err(Error::WrongView);
        }
        let files = self.scan(cancel)?;
        if files != self.inventory || self.config.get("scip_v1").is_some() {
            return Err(Error::WrongView);
        }
        let (decoded, parsed) = self.extract(&files, cancel)?;
        let native = NativeGraph::build(self.base.view().clone(), &decoded)?;
        let mut ids = self.base.ids(cancel)?;
        ids.sort();
        let mut projected = native.ids();
        projected.sort();
        if ids != projected {
            return Err(Error::Conflict);
        }
        for batch in ids.chunks(256) {
            if native.nodes(batch, cancel)? != self.base.nodes(batch, cancel)? {
                return Err(Error::Conflict);
            }
            for d in [Direction::Incoming, Direction::Outgoing] {
                if native.edges(batch, d, cancel)? != self.base.edges(batch, d, cancel)? {
                    return Err(Error::Conflict);
                }
            }
        }
        self.verify(&files, cancel)?;
        Ok(parsed)
    }

    fn recover(&self, view: &View, cancel: &AtomicBool) -> Result<(OverlayReader<'static>, usize)> {
        let reader = OverlayReader::pin(database(&self.private)?, self.graph(), view)?;
        let unlinked = {
            let db = reader.db.lock().map_err(storage)?;
            let (sum, unlinked): (String, usize) = db
                .query_row(
                    "SELECT checksum,unlinked FROM integrity WHERE id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(storage)?;
            if seal(&db, view, unlinked, cancel)? != sum {
                return Err(Error::Corrupt);
            }
            unlinked
        };
        Ok((reader, unlinked))
    }

    fn degraded(&self, files: &Inventory) -> Result<BTreeMap<String, String>> {
        degraded(&self.root, &self.git, &self.extractor, files)
    }

    pub fn sync(&self, cancel: &AtomicBool) -> Result<Snapshot> {
        if !config_matches(&self.config, &self.extractor) {
            return Err(Error::WrongView);
        }
        let files = self.scan(cancel)?;
        let mut ids: BTreeSet<_> = self.base.ids(cancel)?.into_iter().collect();
        let changed = differing(&files, &self.head).into_iter().collect();
        let replaced = differing(&files, &self.inventory);
        if replaced.is_empty() {
            self.verify(&files, cancel)?;
            return Ok(Snapshot {
                parsed: 0,
                reused: true,
                volatile: false,
                ids: ids.into_iter().collect(),
                changed,
                replaced: vec![],
                unlinked: None,
                degraded: self.degraded(&files)?,
                files,
                base: self.base.clone(),
                csr: self.csr.clone(),
                overlay: None,
                _pin: None,
            });
        }
        let view = View {
            repository: hash(
                json!([
                    // The commit is left out. Its content alone decides, so a
                    // commit of the edits in view writes nothing.
                    "overlay-v3",
                    key(self.base.view()),
                    [&self.git.key.clone, &self.git.key.extraction],
                    self.git.checkout_root,
                    self.git.admin_dir,
                    files
                ])
                .to_string(),
            ),
            generation: 2,
        };
        let (overlay, unlinked, parsed, reused, volatile) = match self.recover(&view, cancel) {
            Ok((reader, unlinked)) => {
                self.verify(&files, cancel)?;
                (reader, unlinked, 0, true, false)
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                let (mut decoded, parsed) = self.extract(&files, cancel)?;
                let (covered, links) = self.base.compiler_partition(&replaced, cancel)?;
                for path in covered {
                    compiler::retain_imports(decoded.get_mut(&path).ok_or(Error::Corrupt)?)?;
                }
                let native = NativeGraph::with_compiler_edges(view.clone(), &decoded, links)?;
                let known = match self.known.get() {
                    Some(known) => known,
                    None => {
                        let base: Vec<_> = ids.iter().cloned().collect();
                        let known = Digests::new(&*self.base, &base, cancel)?;
                        self.known.get_or_init(|| known)
                    }
                };
                let (mut db, volatile) = writable(&self.private)?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                tx.execute_batch("DROP TABLE IF EXISTS integrity;
                CREATE TABLE integrity(id INTEGER PRIMARY KEY,checksum TEXT NOT NULL,unlinked INTEGER NOT NULL)").map_err(storage)?;
                populate(&tx, self.base.view(), known, &native, &native.ids(), cancel)?;
                let unlinked = (native.unresolved.values().flatten())
                    .filter(|site| {
                        site["referenceName"] != freecg_extraction::resolve::RUN_TIME_NAME
                    })
                    .count();
                let sum = seal(&tx, &view, unlinked, cancel)?;
                tx.execute(
                    "INSERT INTO integrity VALUES(1,?,?)",
                    params![sum, unlinked],
                )
                .map_err(storage)?;
                self.verify(&files, cancel)?;
                tx.commit().map_err(storage)?;
                // Freeing the parsed graph takes longer than writing the delta.
                std::thread::spawn(move || drop((decoded, native)));
                let reader = if volatile {
                    OverlayReader::pin(db, self.graph(), &view)?
                } else {
                    self.recover(&view, cancel)?.0
                };
                (reader, unlinked, parsed, false, volatile)
            }
        };
        {
            let db = overlay.db.lock().map_err(storage)?;
            let mut stmt = db
                .prepare("SELECT id,value='null' FROM delta WHERE slot=0")
                .map_err(storage)?;
            let mut rows = stmt.query([]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                let id: String = row.get(0).map_err(storage)?;
                if row.get::<_, bool>(1).map_err(storage)? {
                    ids.remove(&id);
                } else {
                    ids.insert(id);
                }
            }
        }
        Ok(Snapshot {
            parsed,
            reused,
            volatile,
            ids: ids.into_iter().collect(),
            changed,
            replaced: replaced.into_iter().collect(),
            unlinked: Some(unlinked),
            degraded: self.degraded(&files)?,
            files,
            base: self.base.clone(),
            csr: self.csr.clone(),
            overlay: Some(overlay),
            _pin: None,
        })
    }
}
