// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Experimental local native source slice. Only the extraction
//! cache is shared by writers. Every checkout has its own WAL database.
use super::{
    bind,
    catalog::bodies,
    check, digest, key,
    projection::{
        again::Before,
        delta::{changes, Baseline, Change},
        NativeGraph, Numbering,
    },
    remove, storage, OverlayReader,
};
use freecg_contracts::{log, phase, Direction, Error, Id, Reader, Result, View};
use freecg_csr::{Layer, Usage};
pub use freecg_extraction::local::Extractor;
use freecg_extraction::{
    files::{Doc, Files},
    parallel,
    resolve::{
        kept::{Kept, Texts},
        RUN_TIME_NAME,
    },
    value::Value as Facts,
};
use freecg_sqlite::SqliteReader;
use freecg_worktrees::{
    cache::{self, Inventory, Pin},
    discover, inventory,
    inventory::{content, Project, Tree},
    GitIdentity, IdentityKey, Status,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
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
    known: OnceLock<Baseline>,
    /// The decoded files of the last view that needed them. The next one
    /// decodes only what changed since.
    warm: Mutex<Warm>,
    /// Projects of so many files take the short way of `part`.
    large: usize,
    /// What that way knows of the baseline. `None` inside if it cannot serve.
    briefed: Mutex<Option<Option<part::Known>>>,
    /// What the Lean compiler wrote in this checkout. Views of commits do not use it.
    builds: Option<Builds>,
}

#[derive(Default)]
struct Warm {
    files: Inventory,
    decoded: Files,
    /// Links that still hold for `files`. Only for projects that are large.
    kept: Kept,
    before: Option<Before>,
    texts: Edited,
}

/// Digest and text of files that were edited.
type Edited = BTreeMap<String, (String, String)>;

/// So many files at a time are edits, whose text is kept for the next one.
const FEW: usize = 64;

/// Texts of the files of two views.
struct Sources<'s> {
    of: &'s Checkout,
    old: &'s Inventory,
    new: &'s Inventory,
    texts: &'s Edited,
}

impl Texts for Sources<'_> {
    fn old(&self, path: &str) -> Option<String> {
        let digest = self.old.get(path)?;
        if self.new.get(path) == Some(digest) {
            return self.now(path);
        }
        if let Some((_, text)) = self.texts.get(path).filter(|(own, _)| own == digest) {
            return Some(text.clone());
        }
        let bytes = freecg_worktrees::refs::blob(&self.of.git, path).ok()??;
        String::from_utf8(inventory::matching(bytes, digest)?).ok()
    }

    fn now(&self, path: &str) -> Option<String> {
        self.of.text(path, self.new.get(path)?)
    }

    fn read(&self, path: &str, text: &str) -> Option<Doc> {
        decode::plain(&self.of.extractor, &self.of.project, path, text)
    }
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
    /// Whether only a part of the project was linked for it.
    pub partial: bool,
    /// A damaged private database forced an in-memory rebuild.
    pub volatile: bool,
    /// Files with incomplete results in this view, with the reason.
    pub degraded: BTreeMap<String, String>,
    /// Files with links from what the Lean compiler wrote.
    pub compiled: usize,
    /// Jars of libraries that gave types to Java, Kotlin and Scala.
    pub libraries: usize,
    /// Content digests of every indexed file in this view, with a mark if there is
    /// compiler output for it.
    pub files: Inventory,
    pub(crate) base: Arc<SqliteReader>,
    pub(crate) csr: Option<Arc<Layer<SqliteReader>>>,
    pub(crate) overlay: Option<OverlayReader<'static>>,
    /// Set if no checkout holds the baseline.
    pub(crate) _pin: Option<Pin>,
    /// Only for a graph that came with its IDs.
    pub(crate) ids: OnceLock<Vec<Id>>,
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
            partial: false,
            volatile: false,
            degraded: BTreeMap::new(),
            compiled: 0,
            libraries: 0,
            files,
            base: Arc::new(base),
            csr: None,
            overlay: None,
            _pin: None,
            ids: ids.into(),
        }
    }

    /// Every node ID of this view, in order.
    pub fn ids(&self, cancel: &AtomicBool) -> Result<Vec<Id>> {
        if let Some(ids) = self.ids.get() {
            return Ok(ids.clone());
        }
        let base = self.base.ids(cancel)?;
        let Some(overlay) = &self.overlay else {
            return Ok(base);
        };
        let mut ids: BTreeSet<_> = base.into_iter().collect();
        let db = overlay.db.lock().map_err(storage)?;
        let mut stmt = db
            .prepare("SELECT id,value='null' FROM delta WHERE slot=0")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let id: String = row.get(0).map_err(storage)?;
            if row.get::<_, bool>(1).map_err(storage)? {
                ids.remove(&id);
            } else {
                ids.insert(id);
            }
        }
        Ok(ids.into_iter().collect())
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

/// Whether a new process trusts the times of files that another one saw. On Windows a write
/// can leave them as they were.
const KEPT: bool = cfg!(unix);

/// Make these the rows of a private database.
fn write(
    tx: &rusqlite::Transaction<'_>,
    (base, view): (&View, &View),
    rows: &[Change],
    cancel: &AtomicBool,
) -> Result<()> {
    let mut old = bind(tx, base, view)?;
    let mut insert = tx
        .prepare("INSERT OR REPLACE INTO delta VALUES(?,?,?)")
        .map_err(storage)?;
    for (id, slot, text) in rows {
        check(cancel)?;
        if old.remove(&(id.clone(), *slot)) != Some(digest(text)) {
            insert.execute(params![id, slot, text]).map_err(storage)?;
        }
    }
    drop(insert);
    remove(tx, old)
}

mod bootstrap;
mod builds;
mod commits;
mod compiler;
mod decode;
pub mod early;
mod jars;
mod links;
mod nodes;
mod others;
mod part;
mod places;
mod text;
pub use bootstrap::{bootstrap, bootstrap_scip, bootstrap_with};
use builds::Builds;
pub use commits::committed;
pub use compiler::ScipIndex;
use decode::{decode, Batch, Job};
pub use places::RunTimeName;

/// Paths that only one side has or whose content differs.
fn differing(a: &Inventory, b: &Inventory) -> BTreeSet<String> {
    (a.keys().chain(b.keys()))
        .filter(|path| a.get(*path) != b.get(*path))
        .cloned()
        .collect()
}

/// An inventory without the marks of compiler output.
fn plain(files: &Inventory) -> Inventory {
    let digest = |(path, digest): (&String, &String)| (path.clone(), content(digest).into());
    files.iter().map(digest).collect()
}

fn writable(path: &Path) -> Result<(Connection, bool)> {
    match database(path) {
        Ok(db) => Ok((db, false)),
        // Do not delete a damaged file or overwrite a currently mapped generation.
        Err(Error::Storage(_)) => Ok((Connection::open_in_memory().map_err(storage)?, true)),
        Err(e) => Err(e),
    }
}

/// Where the decoded files of a clone are kept. Version 1 held JSON text. Version 2 kept
/// them in the order of their keys, so that each new one went to a random page.
fn extracts(git: &GitIdentity, version: u32) -> String {
    format!("extract-v{version}-{}.sqlite", hash(&git.key.clone))
}

fn cache_db(root: &Path, git: &GitIdentity) -> Result<Connection> {
    let (db, _) = writable(&root.join(extracts(git, 3)))?;
    // A power cut can take the last files, which are then read again, but not damage it.
    // Waiting for the disk at each commit took a third of the first index.
    db.execute_batch(
        "PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=16384; PRAGMA cache_size=-32768",
    )
    .map_err(storage)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS extracts(k TEXT PRIMARY KEY, data BLOB NOT NULL, checksum TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS briefs(k TEXT PRIMARY KEY, data BLOB NOT NULL, words BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS degraded(k TEXT PRIMARY KEY, path TEXT NOT NULL, content TEXT NOT NULL, reason TEXT NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS unfit(k TEXT PRIMARY KEY) WITHOUT ROWID").map_err(storage)?;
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
    hash(json!(["native-v2", extraction_key, path, content]).to_string())
}

/// Only the recovering extractor accepts bytes that are not valid UTF-8.
fn utf8<'a>(extractor: &Extractor, bytes: &'a [u8]) -> Result<Cow<'a, str>> {
    match std::str::from_utf8(bytes) {
        Ok(source) => Ok(source.into()),
        Err(_) if matches!(extractor, Extractor::Recovering) => Ok(String::from_utf8_lossy(bytes)),
        Err(_) => Err(Error::Unsupported),
    }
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
        let head = plain(&pin.files);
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
            warm: Mutex::default(),
            large: part::LARGE,
            briefed: Mutex::default(),
            builds: None,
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
            warm: Mutex::default(),
            large: part::LARGE,
            briefed: Mutex::default(),
            builds: None,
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

    /// The files on disk, with marks where compiler output fits them.
    fn scan(&self, cancel: &AtomicBool) -> Result<Inventory> {
        let mut files = self.sources(cancel)?;
        if let Some(builds) = &self.builds {
            let (packages, named) = {
                let seen = self.seen.lock().map_err(storage)?;
                (seen.packages.clone(), seen.builds.clone())
            };
            let paths = || files.keys().map(String::as_str);
            builds.update(paths(), &packages, false)?;
            builds.jars.update(paths(), &named)?;
            builds.mark(&mut files, &self.inventory)?;
            builds.jars.mark(&mut files)?;
        }
        Ok(files)
    }

    fn seen_file(&self) -> PathBuf {
        self.private.with_extension("seen")
    }

    fn sources(&self, cancel: &AtomicBool) -> Result<Inventory> {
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
        let files = inventory::scan_against(&now, &self.project, &self.head, &mut seen, cancel)?;
        if KEPT && seen.is_worth_saving() {
            // Without it the next process reads all files again.
            let _ = seen.save(&self.seen_file(), &self.head);
        }
        Ok(files)
    }

    /// The current view, or `None` if the checkout still matches `snapshot`. After
    /// the first scan this reads only files whose size or modification time changed.
    pub fn refresh(&self, snapshot: &Snapshot, cancel: &AtomicBool) -> Result<Option<Snapshot>> {
        let files = self.scan(cancel)?;
        if files == snapshot.files {
            return Ok(None);
        }
        if self.rebuilt(&files) {
            return Err(Error::WrongView);
        }
        self.at(files, cancel).map(Some)
    }

    /// Whether many files of the baseline have other compiler output now. Then another
    /// baseline serves better.
    fn rebuilt(&self, files: &Inventory) -> bool {
        if !self.builds.as_ref().is_some_and(Builds::moved) {
            return false;
        }
        let other = (files.iter()).filter(|(path, digest)| {
            let known = self.inventory.get(*path).filter(|known| known != digest);
            known.is_some_and(|known| content(known) == content(digest))
        });
        !commits::near(other.count(), files.len())
    }

    fn verify(&self, files: &Inventory, cancel: &AtomicBool) -> Result<()> {
        // A build can go on. Facts are read by their own digest.
        let now = self.sources(cancel)?;
        let same =
            |((a, x), (b, y)): ((&String, &String), (&String, &String))| a == b && x == content(y);
        if now.len() != files.len() || !now.iter().zip(files).all(same) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        match &self.blobs {
            None => fs::read(self.git.checkout_root.join(path)).map_err(|e| match e.kind() {
                // Deleted since the scan.
                std::io::ErrorKind::NotFound => Error::Conflict,
                _ => storage(e),
            }),
            Some(blobs) => match blobs.get(path) {
                Some(bytes) => Ok(bytes.clone()),
                None => freecg_worktrees::refs::blob(&self.git, path)?.ok_or(Error::Corrupt),
            },
        }
    }

    /// Decode files with these digests. Also returns the number of files parsed.
    fn decoded(&self, files: &[(String, String)], cancel: &AtomicBool) -> Result<(Batch, usize)> {
        if files.is_empty() {
            return Ok((Batch::new(), 0));
        }
        let db = cache_db(&self.root, &self.git)?;
        // Opening the cache once more for each thread pays off for many files.
        let few = files.len() <= 16;
        let mut jobs = Vec::new();
        for (path, digest) in files {
            let mut job = Job::known(&self.git.key.extraction, path, digest);
            if few {
                job.find(&db)?;
            }
            jobs.push(job);
        }
        drop(db);
        self.run(jobs, &|path| self.bytes(path), cancel)
    }

    fn run(
        &self,
        jobs: Vec<Job>,
        read: decode::Read<'_>,
        cancel: &AtomicBool,
    ) -> Result<(Batch, usize)> {
        let (out, parsed) = decode(
            (&self.extractor, &self.project, self.builds.as_ref()),
            &mut cache_db(&self.root, &self.git)?,
            (&self.git.key.extraction, jobs.len()),
            read,
            cancel,
            None,
            |send| jobs.into_iter().try_for_each(send),
        )?;
        // The next scan leaves its mark out.
        if self.builds.as_ref().is_some_and(Builds::lost) {
            return Err(Error::Conflict);
        }
        let open = |f: decode::Decoded| {
            let (path, doc) = f.open();
            Ok((path, doc.ok_or(Error::Corrupt)?))
        };
        Ok((out.into_iter().map(open).collect::<Result<_>>()?, parsed))
    }

    /// The present text of a file if it has this digest.
    fn text(&self, path: &str, digest: &str) -> Option<String> {
        String::from_utf8(inventory::matching(self.bytes(path).ok()?, digest)?).ok()
    }

    /// The decoded files of a view and the number of files parsed for it.
    fn extract(&self, files: &Inventory, cancel: &AtomicBool) -> Result<(Files, usize)> {
        let mut warm = self.warm.lock().map_err(storage)?;
        let stale = |path: &String| warm.files.get(path) != files.get(path);
        let mut fresh = Vec::new();
        for (path, digest) in files.iter().filter(|(path, _)| stale(path)) {
            fresh.push((path.clone(), digest.clone()));
        }
        let gone = warm.files.keys().filter(|path| !files.contains_key(*path));
        let mut changed: Vec<_> = gone.map(|path| (path.clone(), None)).collect();
        let recalled = match warm.files.is_empty() {
            true => self.recall(files, cancel)?,
            false => None,
        };
        let (data, parsed) = self.decoded(&fresh, cancel)?;
        changed.extend(data.into_iter().map(|(path, doc)| (path, Some(doc))));
        let old = recalled.as_ref().map(|recalled| recalled.files.clone());
        let Warm {
            decoded,
            kept,
            texts,
            files: before,
            ..
        } = &mut *warm;
        if let Some(recalled) = &recalled {
            texts.extend(recalled.texts.clone());
        }
        let sources = Sources {
            of: self,
            old: old.as_ref().unwrap_or(before),
            new: files,
            texts,
        };
        kept.change(decoded, &changed, &sources);
        decoded.change(changed);
        if let Some(recalled) = recalled {
            *kept = recalled.kept(decoded, &sources);
        }
        // For the next edit of these files.
        let own = fresh.iter().filter(|_| fresh.len() <= FEW);
        let own = own.filter_map(|(path, digest)| {
            let text = self.text(path, digest)?;
            Some((path.clone(), (digest.clone(), text)))
        });
        let own: Vec<_> = own.collect();
        warm.texts.extend(own);
        warm.files.clone_from(files);
        if let Some(builds) = &self.builds {
            warm.decoded.set_libraries(builds.jars.set(files)?);
        }
        Ok((warm.decoded.clone(), parsed))
    }

    /// Give the memory of decoded files and libraries back.
    fn close(&self) -> Result<()> {
        *self.warm.lock().map_err(storage)? = Warm::default();
        self.builds.iter().for_each(|builds| builds.jars.close());
        Ok(())
    }

    /// Give back what only makes the next edit faster.
    pub fn rest(&mut self) -> Result<()> {
        self.known = OnceLock::new();
        self.close()
    }

    /// Never free what the next edit would use. Only for a process that ends.
    pub fn leave(&self) {
        if let Ok(mut warm) = self.warm.lock() {
            std::mem::forget(std::mem::take(&mut *warm));
        }
    }

    /// Take the known links of a view. Another edit that comes meanwhile has none.
    fn kept(&self, files: &Inventory) -> Result<(Mutex<Kept>, Option<Before>)> {
        let mut warm = self.warm.lock().map_err(storage)?;
        let kept = std::mem::take(&mut warm.kept);
        let before = warm.before.take();
        Ok(match warm.files == *files {
            true => (Mutex::new(kept), before),
            false => Default::default(),
        })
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

    /// How many jars gave types to this view.
    fn libraries(&self, files: &Inventory) -> usize {
        let builds = self.builds.as_ref();
        builds.map_or(0, |builds| builds.jars.count(files))
    }

    /// How many of these files have facts from the compiler that hold.
    fn compiled(&self, files: &Inventory) -> Result<usize> {
        let marked = || (files.iter()).filter(|(_, digest)| inventory::compiled(digest));
        let count = marked().count();
        if count == 0 {
            return Ok(0);
        }
        let db = cache_db(&self.root, &self.git)?;
        let mut stmt = db.prepare("SELECT k FROM unfit").map_err(storage)?;
        let unfit = stmt
            .query_map([], |r| r.get(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<BTreeSet<String>>>())
            .map_err(storage)?;
        if unfit.is_empty() {
            return Ok(count);
        }
        let known = |(path, digest): &(&String, &String)| {
            unfit.contains(&extract_key(&self.git.key.extraction, path, digest))
        };
        Ok(count - marked().filter(known).count())
    }

    /// As `sync`, or `None` if `attach` would find a better baseline after a large build.
    pub fn sync_near(&self, cancel: &AtomicBool) -> Result<Option<Snapshot>> {
        let files = self.scan(cancel)?;
        if self.rebuilt(&files) {
            return Ok(None);
        }
        self.at(files, cancel).map(Some)
    }

    pub fn sync(&self, cancel: &AtomicBool) -> Result<Snapshot> {
        self.at(self.scan(cancel)?, cancel)
    }

    /// The view of an inventory that was just taken. A second one shows that it
    /// is of one moment. That runs next to the work, which only reads content
    /// with the digests of the first.
    fn at(&self, files: Inventory, cancel: &AtomicBool) -> Result<Snapshot> {
        if !config_matches(&self.config, &self.extractor) {
            return Err(Error::WrongView);
        }
        std::thread::scope(|scope| {
            let second = scope.spawn(|| self.verify(&files, cancel));
            let verified = || second.join().map_err(|_| Error::Corrupt)?;
            self.view(&files, verified, cancel)
        })
    }

    fn view(
        &self,
        files: &Inventory,
        verified: impl FnOnce() -> Result<()>,
        cancel: &AtomicBool,
    ) -> Result<Snapshot> {
        let changed = differing(&plain(files), &self.head).into_iter().collect();
        let replaced = differing(files, &self.inventory);
        if replaced.is_empty() {
            verified()?;
            return Ok(Snapshot {
                parsed: 0,
                reused: true,
                partial: false,
                volatile: false,
                changed,
                replaced: vec![],
                unlinked: None,
                degraded: self.degraded(files)?,
                compiled: self.compiled(files)?,
                libraries: self.libraries(files),
                files: files.clone(),
                base: self.base.clone(),
                csr: self.csr.clone(),
                overlay: None,
                _pin: None,
                ids: OnceLock::new(),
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
        let mut partial = false;
        let numbers = [("files", files.len()), ("changed", replaced.len())];
        log::note("view", &numbers.map(|(name, n)| (name, n as u64)));
        phase("view: check changes");
        let (overlay, unlinked, parsed, reused, volatile) = match self.recover(&view, cancel) {
            Ok((reader, unlinked)) => {
                verified()?;
                (reader, unlinked, 0, true, false)
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                let short = self.part(&view, files, &replaced, cancel)?;
                let known = short.is_some();
                let (found, kept) = match short {
                    Some(found) => (found, false),
                    None => self.changes(&view, files, &replaced, cancel)?,
                };
                let (rows, unlinked, parsed) = found;
                partial = known || kept;
                let (mut db, volatile) = writable(&self.private)?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                tx.execute_batch("DROP TABLE IF EXISTS integrity;
                CREATE TABLE integrity(id INTEGER PRIMARY KEY,checksum TEXT NOT NULL,unlinked INTEGER NOT NULL)").map_err(storage)?;
                write(&tx, (self.base.view(), &view), &rows, cancel)?;
                self.count_words(&tx, files, &replaced, cancel)?;
                let sum = seal(&tx, &view, unlinked, cancel)?;
                tx.execute(
                    "INSERT INTO integrity VALUES(1,?,?)",
                    params![sum, unlinked],
                )
                .map_err(storage)?;
                verified()?;
                tx.commit().map_err(storage)?;
                let reader = if volatile {
                    OverlayReader::pin(db, self.graph(), &view)?
                } else {
                    self.recover(&view, cancel)?.0
                };
                (reader, unlinked, parsed, false, volatile)
            }
        };
        Ok(Snapshot {
            parsed,
            reused,
            partial,
            volatile,
            changed,
            replaced: replaced.into_iter().collect(),
            unlinked: Some(unlinked),
            degraded: self.degraded(files)?,
            compiled: self.compiled(files)?,
            libraries: self.libraries(files),
            files: files.clone(),
            base: self.base.clone(),
            csr: self.csr.clone(),
            overlay: Some(overlay),
            _pin: None,
            ids: OnceLock::new(),
        })
    }

    /// Keep the words in the text of the changed files.
    fn count_words(
        &self,
        tx: &Connection,
        files: &Inventory,
        changed: &BTreeSet<String>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let present = changed.iter().filter_map(|path| files.get_key_value(path));
        let present = present.map(|(path, digest)| (path.as_str(), content(digest)));
        let missing = bodies::missing(tx, present).map_err(storage)?;
        for part in missing.chunks(512) {
            check(cancel)?;
            let found = parallel::map(part, |(path, digest)| {
                let bytes =
                    inventory::matching(self.bytes(path)?, digest).ok_or(Error::Conflict)?;
                Ok(bodies::count(path, self.project.language(path), &bytes))
            });
            for ((path, digest), words) in part.iter().zip(found) {
                bodies::keep(tx, path, digest, &words?).map_err(storage)?;
            }
        }
        Ok(())
    }

    /// What the private database of a view holds, with the number of unresolved
    /// references and of files parsed. Then whether known links were used.
    fn changes(
        &self,
        view: &View,
        files: &Inventory,
        changed: &BTreeSet<String>,
        cancel: &AtomicBool,
    ) -> Result<(part::Rows, bool)> {
        phase("view: read files");
        let (covered, compiled) = self.base.compiler_partition(changed, cancel)?;
        std::thread::scope(|scope| {
            // Only the first edit has to read the baseline. The rest can go on.
            let read = || Baseline::read(&self.base, cancel);
            let reading = (self.known.get().is_none()).then(|| scope.spawn(read));
            let (mut decoded, parsed) = self.extract(files, cancel)?;
            let alone = covered.is_empty() && files.len() >= self.large;
            for path in covered {
                compiler::retain_imports(decoded.get_mut(&path).ok_or(Error::Corrupt)?)?;
            }
            let give = files.len() >= part::HUGE && self.briefly()?;
            let (kept, mut before) = self.kept(files)?;
            let mut partial = false;
            let native = if alone && !give {
                partial = kept.lock().map_err(storage)?.any();
                let save = |own: &Numbering<'_>| {
                    if let (Some(pin), Ok(kept)) = (&self.pin, kept.lock()) {
                        let of = (&pin.key, &self.inventory);
                        let text = |path: &str, digest: &str| self.text(path, digest);
                        let links = links::bytes(&kept, own);
                        links::save(&self.links_file(), of, files, &text, &links);
                    }
                };
                // An edit that keeps links is near the view that was saved.
                let save: Option<&dyn Fn(&Numbering<'_>)> = (!partial).then_some(&save);
                NativeGraph::after(view.clone(), &decoded, compiled, &kept, &mut before, save)?
            } else {
                NativeGraph::with_compiler_edges(view.clone(), &decoded, compiled)?
            };
            if let Ok(kept) = kept.into_inner() {
                let mut warm = self.warm.lock().map_err(storage)?;
                if alone && !give && warm.files == *files {
                    warm.kept = kept;
                    warm.before = before;
                }
            }
            let mut own = None;
            if let Some(reading) = reading {
                let known = reading.join().map_err(|_| Error::Corrupt)??;
                if give {
                    own = Some(known);
                } else {
                    self.known.get_or_init(|| known);
                }
            }
            let known = own.as_ref().or(self.known.get());
            phase("view: compare");
            let rows = changes(known.ok_or(Error::Corrupt)?, &native, cancel)?;
            let sites = native.unresolved.values().flatten();
            let unlinked = sites
                .filter(|site| site["referenceName"].as_str() != Some(RUN_TIME_NAME))
                .count();
            native.discard();
            if give {
                // The next edit seldom needs them, and they take gigabytes.
                self.close()?;
            }
            Ok(((rows, unlinked, parsed), partial))
        })
    }
}
