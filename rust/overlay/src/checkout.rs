//! Experimental local native source slice. Only the extraction
//! cache is shared by writers. Every checkout has its own WAL database.
use super::{check, key, populate, projection::NativeGraph, storage, OverlayReader};
use freecg_contracts::{Direction, Error, Id, Reader, Result, View};
pub use freecg_extraction::local::Extractor;
use freecg_sqlite::SqliteReader;
use freecg_worktrees::{
    cache::{self, Inventory, Pin},
    discover, inventory,
    inventory::language,
    GitIdentity, Status,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

pub struct Checkout {
    root: PathBuf,
    config: Value,
    extractor: Extractor,
    git: GitIdentity,
    _pin: Option<Pin>,
    inventory: Inventory,
    base: SqliteReader,
    private: PathBuf,
}

pub struct Snapshot<'a> {
    pub parsed: usize,
    pub changed: Vec<String>,
    pub reused: bool,
    /// A damaged private database forced an in-memory rebuild.
    pub volatile: bool,
    pub ids: Vec<Id>,
    base: &'a SqliteReader,
    overlay: Option<OverlayReader<'a>>,
}

impl Snapshot<'_> {
    pub fn reader(&self) -> &dyn Reader {
        match &self.overlay {
            Some(r) => r,
            None => self.base,
        }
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
fn seal(db: &Connection, view: &View, cancel: &AtomicBool) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(key(view));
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
mod compiler;
pub use bootstrap::{bootstrap, bootstrap_scip, bootstrap_with};
pub use compiler::ScipIndex;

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
    db.execute_batch("CREATE TABLE IF NOT EXISTS extracts(k TEXT PRIMARY KEY, data TEXT NOT NULL, checksum TEXT NOT NULL) WITHOUT ROWID").map_err(storage)?;
    Ok(db)
}

fn config_matches(config: &Value, extractor: &Extractor) -> bool {
    match extractor {
        Extractor::Native => config.get("reference").is_none(),
        Extractor::Local { .. } => config == &extractor.config(),
    }
}

fn decode(
    extractor: &Extractor,
    db: &Connection,
    extraction_key: &str,
    path: &str,
    expected: &str,
    content: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<(Value, usize)> {
    let k = hash(json!(["native-v1", extraction_key, path, expected]).to_string());
    let cached: Option<(String, String)> = db
        .query_row("SELECT data,checksum FROM extracts WHERE k=?", [&k], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(storage)?;
    if let Some((text, sum)) = cached {
        if hash(format!("{k}{text}")) == sum {
            if let Ok(mut data) = serde_json::from_str(&text) {
                // Terraform defaults are input data. Rebuild transient hints
                // from verified bytes instead of storing them in extracts.
                if language(path) == Some("terraform") {
                    let bytes = content()?;
                    if hash(&bytes) != expected {
                        return Err(Error::Conflict);
                    }
                    let source = std::str::from_utf8(&bytes).map_err(|_| Error::Unsupported)?;
                    freecg_extraction::resolve::annotate_terraform(&mut data, source);
                }
                return Ok((data, 0));
            }
        }
    }
    let bytes = content()?;
    if hash(&bytes) != expected {
        return Err(Error::Conflict);
    }
    let lang = language(path).ok_or(Error::Unsupported)?;
    let source = std::str::from_utf8(&bytes).map_err(|_| Error::Unsupported)?;
    let lang = if path.ends_with(".h") {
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
    let text = serde_json::to_string(&data).map_err(storage)?;
    db.execute(
        "INSERT OR REPLACE INTO extracts VALUES(?,?,?)",
        params![k, text, hash(format!("{k}{text}"))],
    )
    .map_err(storage)?;
    if lang == "terraform" {
        freecg_extraction::resolve::annotate_terraform(&mut data, source);
    }
    Ok((data, 1))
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
        if pin.files.keys().any(|f| language(f).is_none()) {
            return Err(Error::Unsupported);
        }
        let base = SqliteReader::open(
            pin.path(),
            View {
                repository: format!("{}:{}", pin.key.fingerprint(), pin.sha256),
                generation: 1,
            },
        )?;
        let private = root.join(format!(
            "overlay-{}.sqlite",
            hash(serde_json::to_vec(&(&git.admin_dir, &git.checkout_root)).map_err(storage)?)
        ));
        Ok(Self {
            root: root.into(),
            config: config.clone(),
            extractor: Extractor::Native,
            git,
            inventory: pin.files.clone(),
            _pin: Some(pin),
            base,
            private,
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
        if inventory.keys().any(|p| language(p).is_none()) {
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
            git,
            _pin: None,
            inventory,
            base,
            private,
        })
    }

    /// Changing the extractor also changes the cache identity.
    pub fn with_extractor(mut self, extractor: Extractor) -> Result<Self> {
        if self.config != extractor.config() {
            return Err(Error::WrongView);
        }
        self.extractor = extractor;
        Ok(self)
    }

    pub fn path(&self) -> &Path {
        &self.private
    }

    fn scan(&self, cancel: &AtomicBool) -> Result<Inventory> {
        check(cancel)?;
        let now = discover(&self.git.checkout_root, &self.config)?;
        if now.status != Status::Stable
            || now.key != self.git.key
            || now.admin_dir != self.git.admin_dir
            || now.checkout_root != self.git.checkout_root
        {
            return Err(Error::WrongView);
        }
        inventory::scan(&now, cancel)
    }

    fn verify(&self, files: &Inventory, cancel: &AtomicBool) -> Result<()> {
        if &self.scan(cancel)? != files {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn extract(
        &self,
        files: &Inventory,
        cancel: &AtomicBool,
    ) -> Result<(BTreeMap<String, Value>, usize)> {
        let db = cache_db(&self.root, &self.git)?;
        let mut out = BTreeMap::new();
        let mut parsed = 0;
        for (path, expected) in files {
            check(cancel)?;
            let (data, count) = decode(
                &self.extractor,
                &db,
                &self.git.key.extraction,
                path,
                expected,
                || fs::read(self.git.checkout_root.join(path)).map_err(storage),
            )?;
            parsed += count;
            out.insert(path.clone(), data);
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

    fn recover<'a>(&'a self, view: &View, cancel: &AtomicBool) -> Result<OverlayReader<'a>> {
        let reader = OverlayReader::pin(database(&self.private)?, &self.base, view)?;
        {
            let db = reader.db.lock().map_err(storage)?;
            let sum: String = db
                .query_row("SELECT checksum FROM integrity WHERE id=1", [], |r| {
                    r.get(0)
                })
                .map_err(storage)?;
            if seal(&db, view, cancel)? != sum {
                return Err(Error::Corrupt);
            }
        }
        Ok(reader)
    }

    pub fn sync(&self, cancel: &AtomicBool) -> Result<Snapshot<'_>> {
        if !config_matches(&self.config, &self.extractor) {
            return Err(Error::WrongView);
        }
        let files = self.scan(cancel)?;
        let mut ids: BTreeSet<_> = self.base.ids(cancel)?.into_iter().collect();
        let mut changed: BTreeSet<_> = BTreeSet::new();
        for path in files.keys().chain(self.inventory.keys()) {
            if files.get(path) != self.inventory.get(path) {
                changed.insert(path.clone());
            }
        }
        if changed.is_empty() {
            self.verify(&files, cancel)?;
            return Ok(Snapshot {
                parsed: 0,
                reused: true,
                volatile: false,
                ids: ids.into_iter().collect(),
                changed: vec![],
                base: &self.base,
                overlay: None,
            });
        }
        let view = View {
            repository: hash(
                json!([
                    "overlay-v2",
                    key(self.base.view()),
                    self.git.key.fingerprint(),
                    self.git.checkout_root,
                    self.git.admin_dir,
                    files
                ])
                .to_string(),
            ),
            generation: 2,
        };
        let (overlay, parsed, reused, volatile) = match self.recover(&view, cancel) {
            Ok(reader) => (reader, 0, true, false),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {
                let (mut decoded, parsed) = self.extract(&files, cancel)?;
                let (covered, links) = self.base.compiler_partition(&changed, cancel)?;
                for path in covered {
                    compiler::retain_imports(decoded.get_mut(&path).ok_or(Error::Corrupt)?)?;
                }
                let native = NativeGraph::with_compiler_edges(view.clone(), &decoded, links)?;
                let (mut db, volatile) = writable(&self.private)?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                self.verify(&files, cancel)?;
                tx.execute_batch("DROP TABLE IF EXISTS manifest; DROP TABLE IF EXISTS delta; DROP TABLE IF EXISTS integrity;
                CREATE TABLE integrity(id INTEGER PRIMARY KEY,checksum TEXT NOT NULL)").map_err(storage)?;
                populate(
                    &tx,
                    &self.base,
                    &native,
                    &ids.iter().cloned().collect::<Vec<_>>(),
                    &native.ids(),
                    cancel,
                )?;
                let sum = seal(&tx, &view, cancel)?;
                tx.execute("INSERT INTO integrity VALUES(1,?)", [sum])
                    .map_err(storage)?;
                self.verify(&files, cancel)?;
                tx.commit().map_err(storage)?;
                let reader = if volatile {
                    OverlayReader::pin(db, &self.base, &view)?
                } else {
                    self.recover(&view, cancel)?
                };
                (reader, parsed, false, volatile)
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
        self.verify(&files, cancel)?;
        Ok(Snapshot {
            parsed,
            reused,
            volatile,
            ids: ids.into_iter().collect(),
            changed: changed.into_iter().collect(),
            base: &self.base,
            overlay: Some(overlay),
        })
    }
}
