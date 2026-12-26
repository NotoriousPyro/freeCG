// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Parse files, or read them from the cache of parsed files. One thread hands
//! them out, several decode them and one stores what is new. Only a few files
//! wait between two steps, so the text of a file and its stored form are gone
//! before the next ones arrive.
use super::{nodes::Give, *};
use crate::catalog::bodies;
use freecg_extraction::files::Packed;
use freecg_extraction::lean::compiled;
use freecg_extraction::resolve::lean::part::{words, Brief};
use freecg_extraction::spill::Spill;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

/// Files in one transaction. They are read again if it is lost.
const COMMIT: usize = 512;
/// Decoded files that wait to be stored, so that threads go on during a commit.
const READY: usize = 64;
/// Deeply nested sources recurse far beyond the default stack of a thread.
const STACK: usize = 64 * 1024 * 1024;

pub(super) type Batch = Vec<(String, Arc<Doc>)>;

/// For a build: where each file goes whole. What is returned has only what links need.
#[derive(Clone, Copy)]
pub(super) struct Split<'s> {
    pub nodes: &'s Give,
    pub spill: &'s Arc<Spill>,
}

/// From so many files on, facts of the others are read back from the disk for links.
const SPILL: usize = 4096;

/// The stored form of a file and its checksum.
type Stored = (Vec<u8>, String);

/// A file to decode, by its content or by the digest of it.
pub(super) struct Job {
    path: String,
    content: Content,
    /// From the cache. `None` means that nobody looked.
    stored: Option<Option<Stored>>,
}

enum Content {
    Bytes(Vec<u8>),
    /// The digest and the key in the cache.
    Known(String, String),
}

impl Job {
    pub fn new(path: &str, bytes: &[u8]) -> Self {
        Self {
            path: path.into(),
            content: Content::Bytes(bytes.into()),
            stored: None,
        }
    }

    pub fn known(extraction_key: &str, path: &str, digest: &str) -> Self {
        let key = extract_key(extraction_key, path, digest);
        Self {
            path: path.into(),
            content: Content::Known(digest.into(), key),
            stored: None,
        }
    }

    pub fn is_stored(&self) -> bool {
        matches!(self.stored, Some(Some(_)))
    }

    /// Look into the cache now instead of on the thread that decodes.
    pub fn find(&mut self, db: &Connection) -> Result<()> {
        if let Content::Known(_, key) = &self.content {
            self.stored = Some(stored(db, key)?);
        }
        Ok(())
    }
}

/// A decoded file.
pub(super) struct Decoded {
    pub path: String,
    pub digest: String,
    doc: Kept,
    /// All of it for the writer of nodes. Then `doc` has only what links need.
    whole: Option<Arc<Doc>>,
    /// Bytes of the source, if the job had them.
    pub size: usize,
    /// The words of its text, also only then.
    pub words: Vec<u8>,
}

enum Kept {
    Doc(Arc<Doc>),
    Packed(Box<Packed>),
}

impl Decoded {
    /// The path, and the file if its stored form is whole.
    pub fn open(self) -> (String, Option<Arc<Doc>>) {
        let doc = match self.doc {
            Kept::Doc(doc) => Some(doc),
            Kept::Packed(packed) => packed.open().map(Arc::new),
        };
        (self.path, doc)
    }
}

/// What the cache does not have yet.
struct Fresh {
    key: String,
    data: Vec<u8>,
    checksum: String,
    degraded: Option<String>,
    /// With its words.
    brief: Option<(Brief, Vec<u8>)>,
    /// Whether it has a mark for facts that do not hold.
    unfit: bool,
}

type Done = Result<(Decoded, Option<Fresh>)>;
pub(super) type Source<'s> = (&'s Extractor, &'s Project, Option<&'s Builds>);
pub(super) type Read<'r> = &'r (dyn Fn(&str) -> Result<Vec<u8>> + Sync);

fn checksum(key: &str, data: &[u8]) -> String {
    let digest = Sha256::new().chain_update(key).chain_update(data);
    format!("{:x}", digest.finalize())
}

fn stored(db: &Connection, key: &str) -> Result<Option<Stored>> {
    db.prepare_cached("SELECT data,checksum FROM extracts WHERE k=?")
        .and_then(|mut stmt| {
            stmt.query_row([key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
        })
        .map_err(storage)
}

/// Another connection to the cache. One alone reads far slower than several
/// threads decode.
fn connect(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    // A row spans many pages, and each would be one call.
    db.pragma_update(None, "mmap_size", i64::from(i32::MAX))
        .ok()?;
    Some(db)
}

/// The facts of a text, and its language.
fn parse<'p>(
    extractor: &Extractor,
    project: &'p Project,
    path: &str,
    source: &str,
) -> Result<(freecg_extraction::value::Value, &'p str)> {
    let lang = project.language(path).ok_or(Error::Unsupported)?;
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
    Ok((data, lang))
}

/// A text as a decoded file that no cache has.
pub(super) fn plain(
    extractor: &Extractor,
    project: &Project,
    path: &str,
    source: &str,
) -> Option<Doc> {
    let (data, _) = parse(extractor, project, path, source).ok()?;
    Doc::decode(&Doc::encode(data))
}

/// Everything except the cache database, so that files can run in parallel.
fn file(
    (extractor, project, builds): Source<'_>,
    extraction_key: &str,
    job: Job,
    db: &Db,
    read: Read<'_>,
    split: Option<Option<&Arc<Spill>>>,
) -> Done {
    let Job {
        path,
        content,
        stored: found,
    } = job;
    let committed = matches!(content, Content::Bytes(_));
    let (mut digest, mut key, bytes) = match content {
        Content::Bytes(bytes) => {
            let mut digest = hash(&bytes);
            if let Some(builds) = builds {
                digest = builds.marked(&path, digest, &bytes);
                digest = builds.jars.marked(&path, digest);
            }
            let key = extract_key(extraction_key, &path, &digest);
            (digest, key, Some(bytes))
        }
        Content::Known(digest, key) => (digest, key, None),
    };
    let size = bytes.as_ref().map_or(0, Vec::len);
    let own = (bytes.as_ref()).map(|raw| bodies::count(&path, project.language(&path), raw));
    let own = own.unwrap_or_default();
    let source = |digest: &str| match bytes {
        Some(bytes) => Ok(bytes),
        None => inventory::matching(read(&path)?, digest).ok_or(Error::Conflict),
    };
    // `stored` is what the file was decoded from, if nothing has changed it since.
    let done = |doc: Doc, stored: Option<&[u8]>, digest, path| {
        let doc = Arc::new(doc);
        let part = split.and_then(|spill| {
            let slim = doc.slim(spill).map(|doc| Kept::Doc(doc.into()));
            let packed = || Some(Kept::Packed(Packed::new(stored?, spill)?.into()));
            slim.or_else(packed)
        });
        Decoded {
            path,
            digest,
            whole: split.map(|_| doc.clone()),
            doc: part.unwrap_or(Kept::Doc(doc)),
            size,
            words: own,
        }
    };
    // A cache that cannot be read only costs time.
    let look = || db.as_ref().and_then(|db| stored(db, &key).ok().flatten());
    if let Some((data, sum)) = found.unwrap_or_else(look) {
        if checksum(&key, &data) == sum {
            if let Some(mut doc) = Doc::decode(&data) {
                // Terraform defaults are input data. Rebuild transient hints
                // from verified bytes instead of storing them in extracts.
                let own = project.language(&path) == Some("terraform");
                if own {
                    let bytes = source(&digest)?;
                    let source = utf8(extractor, &bytes)?;
                    freecg_extraction::resolve::annotate_terraform(doc.value_mut(), &source);
                }
                let stored = (!own).then_some(&data[..]);
                return Ok((done(doc, stored, digest, path), None));
            }
        }
    }
    let bytes = source(&digest)?;
    let source = utf8(extractor, &bytes)?;
    let lossy = matches!(source, Cow::Owned(_));
    let source = source.as_ref();
    let (mut data, lang) = parse(extractor, project, &path, source)?;
    let (mut unfit, mut lost) = (false, false);
    if let Some((plain, hash)) = digest.split_once(['+', '~']) {
        match builds.and_then(|builds| builds.ilean(&path, hash)) {
            Some(ilean) => {
                unfit = !compiled::add(&mut data, source, &ilean, digest.contains('~'));
            }
            // The baseline takes the file without them. A view is made again.
            None if committed => {
                digest = plain.into();
                key = extract_key(extraction_key, &path, &digest);
            }
            None => lost = true,
        }
    }
    if lossy && data["degraded"] != "binary file" {
        data["degraded"] = "not valid UTF-8".into();
    }
    // The time of the extraction. Nothing reads it.
    for node in data["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(node) = node.as_object_mut() {
            node.remove("updatedAt");
        }
    }
    let degraded = data["degraded"].as_str().map(str::to_owned);
    let encoded = Doc::encode(data);
    // The decoded form takes far less memory than what the extractor made.
    let mut doc = Doc::decode(&encoded).ok_or(Error::Corrupt)?;
    let brief = Brief::of(doc.value()).map(|brief| (brief, words(&doc)));
    if lang == "terraform" {
        freecg_extraction::resolve::annotate_terraform(doc.value_mut(), source);
    }
    let stored = (lang != "terraform").then_some(&encoded[..]);
    let done = done(doc, stored, digest, path);
    let fresh = Fresh {
        brief,
        checksum: checksum(&key, &encoded),
        data: encoded,
        key,
        degraded,
        unfit,
    };
    Ok((done, (!lost).then_some(fresh)))
}

type Db = Option<Connection>;

/// Store new results as they come. Returns all files in their first order and
/// the number of files parsed.
fn store(db: &mut Connection, done: Receiver<(usize, Done)>) -> Result<(Vec<Decoded>, usize)> {
    let mut out = Vec::new();
    let mut parsed = 0;
    let mut failed: Option<(usize, Error)> = None;
    let mut open = true;
    while open {
        let tx = db.transaction().map_err(storage)?;
        let mut count = 0;
        while count < COMMIT {
            let Ok((at, result)) = done.recv() else {
                open = false;
                break;
            };
            let (file, fresh) = match result {
                Ok(done) => done,
                // Report the first failure. Later ones can follow from it.
                Err(e) => {
                    if failed.as_ref().is_none_or(|(first, _)| at < *first) {
                        failed = Some((at, e));
                    }
                    continue;
                }
            };
            if let Some(fresh) = fresh {
                parsed += 1;
                count += 1;
                let Fresh { key, data, .. } = &fresh;
                tx.prepare_cached("INSERT OR REPLACE INTO extracts VALUES(?,?,?)")
                    .map_err(storage)?
                    .execute(params![key, data, fresh.checksum])
                    .map_err(storage)?;
                if let Some((brief, words)) = &fresh.brief {
                    part::store_brief(&tx, key, brief, words)?;
                }
                if fresh.unfit {
                    tx.prepare_cached("INSERT OR REPLACE INTO unfit VALUES(?)")
                        .map_err(storage)?
                        .execute([key])
                        .map_err(storage)?;
                }
                if let Some(reason) = &fresh.degraded {
                    tx.prepare_cached("INSERT OR REPLACE INTO degraded VALUES(?,?,?,?)")
                        .map_err(storage)?
                        .execute(params![key, file.path, file.digest, reason])
                        .map_err(storage)?;
                }
            }
            out.push((at, file));
        }
        tx.commit().map_err(storage)?;
    }
    if let Some((_, e)) = failed {
        return Err(e);
    }
    out.sort_unstable_by_key(|(at, _)| *at);
    Ok((out.into_iter().map(|(_, file)| file).collect(), parsed))
}

/// Decode what `feed` sends, and store what the cache `db` does not have.
/// `read` finds the content of a file that is only known by its digest. With
/// `split` the files that come back are not whole.
pub(super) fn decode(
    source: Source<'_>,
    db: &mut Connection,
    (extraction_key, files): (&str, usize),
    read: Read<'_>,
    cancel: &AtomicBool,
    split: Option<Split<'_>>,
    feed: impl FnOnce(&mut dyn FnMut(Job) -> Result<()>) -> Result<()>,
) -> Result<(Vec<Decoded>, usize)> {
    // The reference adapter starts a process per file. Keep those sequential.
    let threads = match source.0 {
        Extractor::Local { .. } => 1,
        _ => std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(16)
            .min(files.max(1)),
    };
    let cache = db.path().map(PathBuf::from).filter(|_| files > 16);
    let stop = AtomicBool::new(false);
    let (send, jobs) = sync_channel::<(usize, Job)>(threads);
    let jobs = Arc::new(Mutex::new(jobs));
    let (give, done) = sync_channel(READY);
    let work = |jobs: Arc<Mutex<Receiver<(usize, Job)>>>, give: SyncSender<(usize, Done)>| {
        let own = cache.as_deref().and_then(connect);
        while !stop.load(Ordering::Relaxed) {
            let next = jobs.lock().map(|jobs| jobs.recv());
            let Ok(Ok((at, job))) = next else { break };
            let mut result = check(cancel).and_then(|()| {
                file(
                    source,
                    extraction_key,
                    job,
                    &own,
                    read,
                    split.map(|split| (at >= SPILL).then_some(split.spill)),
                )
            });
            let whole = result.as_mut().ok().and_then(|(file, _)| file.whole.take());
            if let Some((split, whole)) = split.zip(whole) {
                // It fails only after an error of the writer, which reports it. Not from
                // the thread that stores, or each would wait for the other.
                let _ = split.nodes.send((at, whole));
            }
            let failed = result.is_err();
            if give.send((at, result)).is_err() || failed {
                stop.store(true, Ordering::Relaxed);
            }
        }
    };
    std::thread::scope(|scope| {
        let store = scope.spawn(move || store(db, done));
        let work = &work;
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let (jobs, give) = (jobs.clone(), give.clone());
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, move || work(jobs, give))
            })
            .collect();
        // Without these the threads would wait for more forever.
        drop((jobs, give));
        let mut next = 0..;
        // It fails only when all threads have stopped. They know the reason.
        let fed = feed(&mut |job| {
            let at = next.next().unwrap_or_default();
            send.send((at, job)).map_err(|_| Error::Cancelled)
        });
        drop(send);
        let mut lost = None;
        for worker in workers {
            match worker {
                Ok(worker) => {
                    if worker.join().is_err() {
                        lost = Some(Error::Unsupported);
                    }
                }
                Err(e) => lost = Some(storage(e)),
            }
        }
        let stored = store.join().map_err(|_| Error::Corrupt)??;
        match lost {
            Some(e) => Err(e),
            None => fed.map(|()| stored),
        }
    })
}
