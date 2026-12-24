// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files of a checkout have an `.ilean` of the Lean compiler that fits them.
//!
//! Lake writes a `.trace` next to each module that it built. It has the hash of the
//! `.ilean` and, for a module that was built here, that of the source. An entry of an
//! inventory gets the hash of the `.ilean` as a mark if the file still is that source:
//! `+` if the trace says so. A downloaded module does not say what its source was. Then
//! the file must be no newer than the trace, the mark is `~`, and the places in the
//! `.ilean` have to hold names when it is read. So parsed files, views and baselines
//! with other facts never share a key.
use super::{commits::near, *};
use freecg_extraction::parallel;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// While Lake writes more modules, a large part of them is not taken over.
const QUIET: Duration = Duration::from_secs(60);
/// File clocks can hide a second write soon after the first.
const SETTLED: Duration = Duration::from_secs(2);
const LIB: &str = ".lake/build/lib";
/// The form of traces that Lean 4.31 to 4.38 write.
const TRACE: &str = "2025-09-10";

/// What a trace said when it was read last.
#[derive(Clone, Serialize, Deserialize)]
struct Row {
    /// Path in the checkout, without its extension.
    module: String,
    /// Size of the trace, or 0 if it has to be read again.
    size: u64,
    /// Its time in nanoseconds.
    time: u64,
    /// Hash of the source. A downloaded module has none.
    source: Option<String>,
    /// Hash of the `.ilean`. `None` if it cannot be used.
    ilean: Option<String>,
    /// Digest of the source that is known to fit.
    fits: Option<String>,
    /// Digest of the last one that did not.
    other: Option<String>,
    /// Hash that the trace names although the `.ilean` with this stamp has another.
    lost: Option<(String, Stamp)>,
}

/// Size and time in nanoseconds. Zero if there is no such file.
type Stamp = (u64, u64);

fn stamp(path: &Path) -> Stamp {
    let meta = fs::metadata(path).ok();
    let stamp = meta.and_then(|meta| Some((meta.len(), nanos(meta.modified().ok()?))));
    stamp.unwrap_or_default()
}

impl Row {
    fn facts(&self) -> (Option<&str>, Option<&str>) {
        (self.source.as_deref(), self.ilean.as_deref())
    }

    fn mark(&self, digest: &str) -> Option<String> {
        let sign = if self.source.is_some() { '+' } else { '~' };
        Some(format!("{digest}{sign}{}", self.ilean.as_ref()?))
    }
}

type Rows = BTreeMap<String, Row>;

pub(super) struct Builds {
    root: PathBuf,
    /// Where the rows are kept for the next process.
    saved: PathBuf,
    rows: Mutex<Rows>,
    /// Whether they changed since the baseline was chosen.
    moved: AtomicBool,
    /// Whether an `.ilean` was not the one of its trace.
    lost: AtomicBool,
    /// What gives types to the JVM languages.
    pub jars: jars::Jars,
}

/// The hash that Lake gives a file: MurmurHash64A of its bytes.
fn lake(bytes: &[u8]) -> String {
    const M: u64 = 0xc6a4_a793_5bd1_e995;
    let mixed = |k: u64| {
        let k = k.wrapping_mul(M);
        (k ^ (k >> 47)).wrapping_mul(M)
    };
    let mut h = 11 ^ (bytes.len() as u64).wrapping_mul(M);
    let (words, rest) = bytes.as_chunks();
    for word in words {
        h = (h ^ mixed(u64::from_le_bytes(*word))).wrapping_mul(M);
    }
    if !rest.is_empty() {
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        h = (h ^ u64::from_le_bytes(last)).wrapping_mul(M);
    }
    h = (h ^ (h >> 47)).wrapping_mul(M);
    h ^= h >> 47;
    // Lake mixes it into the hash of nothing.
    let k = h.wrapping_mul(M);
    let k = (k ^ (k >> 47)) ^ M;
    format!("{:016x}", (1723 ^ k).wrapping_mul(M))
}

/// Lake hashes text with LF line ends.
fn lake_text(bytes: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return lake(bytes);
    };
    lake(text.replace("\r\n", "\n").as_bytes())
}

fn nanos(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
}

fn hash16(text: &str) -> Option<String> {
    let hex = text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| text.to_owned())
}

/// Hashes of the source and of the `.ilean`. `path` is that of the source in its package.
fn read(trace: &[u8], path: &str) -> (Option<String>, Option<String>) {
    let Ok(trace) = serde_json::from_slice::<Value>(trace) else {
        return (None, None);
    };
    let ilean = trace["outputs"]["i"].as_str();
    let ilean = ilean.and_then(|name| hash16(name.strip_suffix(".ilean")?));
    if trace["schemaVersion"] != TRACE || ilean.is_none() {
        return (None, None);
    }
    let Some(inputs) = trace["inputs"].as_array() else {
        return (None, ilean);
    };
    let source = inputs.iter().find_map(|input| {
        let name = input[0].as_str()?.replace('\\', "/");
        let own = name.strip_suffix(path)?.ends_with('/');
        hash16(input[1].as_str().filter(|_| own)?)
    });
    // It read another file, or one that nothing names.
    let ilean = ilean.filter(|_| source.is_some());
    (source, ilean)
}

/// A package that was built: its directory with a slash, where its modules are, and the
/// first parts of their names.
struct Package {
    root: String,
    lib: String,
    tops: BTreeSet<String>,
}

impl Package {
    fn find(checkout: &Path, root: &str) -> Self {
        let root = match root {
            "" => String::new(),
            _ => format!("{root}/"),
        };
        let mut own = Self {
            lib: String::new(),
            tops: BTreeSet::new(),
            root,
        };
        // Older versions of Lake have no directory of that name.
        for lib in [format!("{LIB}/lean"), LIB.to_owned()] {
            let lib = format!("{}{lib}/", own.root);
            let Ok(entries) = fs::read_dir(checkout.join(&lib)) else {
                continue;
            };
            let names = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok());
            own.tops = names
                .filter_map(|name| Some(name.split('.').next()?.to_owned()))
                .collect();
            own.lib = lib;
            break;
        }
        own
    }

    /// Where the compiler writes about a source, without the extension.
    fn module(&self, path: &str) -> Option<String> {
        let mut rest = path.strip_prefix(&*self.root)?.strip_suffix(".lean")?;
        // A library can keep its sources in a directory of its own.
        loop {
            let (top, below) = match rest.split_once('/') {
                Some((top, below)) => (top, Some(below)),
                None => (rest, None),
            };
            if self.tops.contains(top) {
                return Some(format!("{}{rest}", self.lib));
            }
            rest = below?;
        }
    }
}

impl Builds {
    /// For a checkout that has a build, or had one.
    pub fn of(root: &Path, git: &GitIdentity) -> Result<Self> {
        let name =
            hash(serde_json::to_vec(&(&git.admin_dir, &git.checkout_root)).map_err(storage)?);
        let saved = root.join(format!("builds-{name}.json"));
        let rows = fs::read(&saved).ok();
        let rows = rows.and_then(|rows| serde_json::from_slice(&rows).ok());
        Ok(Self {
            root: git.checkout_root.clone(),
            saved,
            rows: Mutex::new(rows.unwrap_or_default()),
            moved: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            jars: jars::Jars::of(root, git)?,
        })
    }

    /// Whether the baseline can have facts. Without a build this costs one look.
    pub fn expected(&self) -> bool {
        let known = self.rows.lock().is_ok_and(|rows| !rows.is_empty());
        known || self.root.join(LIB).is_dir()
    }

    /// Whether one of these packages has a build.
    pub fn below(&self, packages: &BTreeSet<String>) -> bool {
        packages
            .iter()
            .any(|p| self.root.join(p).join(LIB).is_dir())
    }

    fn save(&self, rows: &Rows) {
        // Without them only the traces have to be read again.
        if rows.is_empty() {
            let _ = fs::remove_file(&self.saved);
            return;
        }
        let part = self
            .saved
            .with_extension(format!("{}.part", std::process::id()));
        let data = serde_json::to_vec(rows).unwrap_or_default();
        if fs::write(&part, data).is_err() || fs::rename(&part, &self.saved).is_err() {
            let _ = fs::remove_file(part);
        }
    }

    fn row(&self, path: &str, package: &Package, old: Option<&Row>) -> Option<Row> {
        let module = package.module(path)?;
        let old = old.filter(|old| old.module == module);
        let full = self.root.join(&module);
        let trace = full.with_file_name(format!("{}.trace", full.file_name()?.to_str()?));
        let Ok(meta) = fs::metadata(&trace) else {
            // Lake removes it before it builds the module again.
            return old.filter(|_| self.ilean_of(&module).is_file()).cloned();
        };
        let time = meta.modified().ok()?;
        let stamp = (meta.len(), nanos(time));
        let lost = old.and_then(|old| old.lost.clone());
        let lost = lost.filter(|(_, stamp)| *stamp == self::stamp(&self.ilean_of(&module)));
        let same = |old: &&Row| (old.size, old.time) == stamp && old.lost == lost;
        if let Some(old) = old.filter(same) {
            return Some(old.clone());
        }
        let settled = SystemTime::now()
            .duration_since(time)
            .is_ok_and(|d| d > SETTLED);
        let own = path.strip_prefix(&*package.root)?;
        let (source, ilean) = read(&fs::read(trace).ok()?, own);
        let mut row = Row {
            module,
            size: if settled { stamp.0 } else { 0 },
            time: stamp.1,
            source,
            ilean,
            fits: None,
            other: None,
            lost: None,
        };
        if lost
            .as_ref()
            .is_some_and(|lost| Some(&lost.0) == row.ilean.as_ref())
        {
            row.ilean = None;
            row.lost = lost;
        }
        if let Some(old) = old.filter(|old| old.facts() == row.facts()) {
            row.fits.clone_from(&old.fits);
            // A newer trace can fit a file that was too new.
            row.other = old.other.clone().filter(|_| row.source.is_some());
        }
        Some(row)
    }

    fn ilean_of(&self, module: &str) -> PathBuf {
        self.root.join(format!("{module}.ilean"))
    }

    /// Look at the traces of these files again. This reads only new ones.
    pub fn update<'p>(
        &self,
        paths: impl Iterator<Item = &'p str>,
        packages: &BTreeSet<String>,
        first: bool,
    ) -> Result<()> {
        let mut rows = self.rows.lock().map_err(storage)?;
        let mut found: Vec<_> = (packages.iter())
            .map(|root| Package::find(&self.root, root))
            .collect();
        if rows.is_empty() && found.iter().all(|p| p.lib.is_empty()) {
            return Ok(());
        }
        // The innermost package owns a file.
        found.sort_by_key(|p| std::cmp::Reverse(p.root.len()));
        let paths: Vec<&str> = paths.filter(|p| p.ends_with(".lean")).collect();
        let read = parallel::map(&paths, |path| {
            let package = found.iter().find(|p| path.starts_with(&*p.root))?;
            let row = self.row(path, package, rows.get(*path))?;
            Some(((*path).to_owned(), row))
        });
        let new: Rows = read.into_iter().flatten().collect();
        let differs = |path: &&String| {
            let facts = |rows: &Rows| {
                let (source, ilean) = rows.get(*path)?.facts();
                Some((source.map(str::to_owned), ilean?.to_owned()))
            };
            facts(&rows) != facts(&new)
        };
        let all: BTreeSet<&String> = rows.keys().chain(new.keys()).collect();
        let changed: Vec<_> = all.into_iter().filter(differs).collect();
        let newest = changed.iter().filter_map(|p| Some(new.get(*p)?.time)).max();
        let quiet = nanos(SystemTime::now()).saturating_sub(QUIET.as_nanos() as u64);
        let running = newest.is_some_and(|time| time > quiet);
        if running && !near(changed.len(), paths.len()) && !(first && rows.is_empty()) {
            return Ok(());
        }
        let written = |(path, row): (&String, &Row)| {
            let old = rows.get(path);
            old.is_none_or(|old| {
                (old.size, old.time, &old.module) != (row.size, row.time, &row.module)
            })
        };
        let save = !changed.is_empty() || new.len() != rows.len() || new.iter().any(written);
        if !changed.is_empty() && !first {
            self.moved.store(true, Ordering::Relaxed);
        }
        *rows = new;
        if save {
            self.save(&rows);
        }
        Ok(())
    }

    /// Whether other facts can be there than when the baseline was chosen.
    pub fn moved(&self) -> bool {
        self.moved.load(Ordering::Relaxed)
    }

    /// Identity of what the compiler wrote about these files. Empty if it is nothing.
    pub fn key<'p>(&self, paths: impl Iterator<Item = &'p str>) -> Result<String> {
        let rows = self.rows.lock().map_err(storage)?;
        let mut digest = Sha256::new();
        let mut none = true;
        for path in paths {
            let Some(row) = rows.get(path).filter(|row| row.ilean.is_some()) else {
                continue;
            };
            none = false;
            digest.update(json!([path, row.source, row.ilean]).to_string());
        }
        Ok(match none {
            true => String::new(),
            false => format!("{:x}", digest.finalize()),
        })
    }

    /// Hash of the `.ilean` of a file, whether or not it fits.
    pub fn hash_of(&self, path: &str) -> Option<String> {
        self.rows.lock().ok()?.get(path)?.ilean.clone()
    }

    /// Whether a source with this digest is the one that the compiler read. `None` if
    /// the file changes at this moment.
    fn fits(&self, path: &str, row: &Row, digest: &str) -> Option<bool> {
        let full = self.root.join(path);
        let time = nanos(fs::metadata(&full).ok()?.modified().ok()?);
        let bytes = inventory::matching(fs::read(full).ok()?, digest)?;
        Some(match &row.source {
            Some(source) => *source == lake_text(&bytes),
            None => time <= row.time,
        })
    }

    /// Mark the files that have facts. Those of the baseline are known to fit.
    pub fn mark(&self, files: &mut Inventory, baseline: &Inventory) -> Result<()> {
        let mut rows = self.rows.lock().map_err(storage)?;
        let mut open = Vec::new();
        for (path, row) in rows.iter_mut().filter(|(_, row)| row.ilean.is_some()) {
            let Some(digest) = files.get_mut(path) else {
                continue;
            };
            let Some(mark) = row.mark(digest) else {
                continue;
            };
            if row.fits.as_ref() == Some(digest) {
                *digest = mark;
            } else if baseline.get(path) == Some(&mark) {
                row.fits = Some(std::mem::replace(digest, mark));
            } else if row.other.as_ref() != Some(digest) {
                open.push((path.clone(), row.clone(), digest.clone()));
            }
        }
        let fits = parallel::map(&open, |(path, row, digest)| self.fits(path, row, digest));
        let mut save = false;
        for ((path, _, digest), fits) in open.into_iter().zip(fits) {
            let Some((row, fits)) = rows.get_mut(&path).zip(fits) else {
                continue;
            };
            if fits {
                files.extend(row.mark(&digest).map(|mark| (path, mark)));
                row.fits = Some(digest);
                save = true;
            } else {
                row.other = Some(digest);
            }
        }
        if save {
            self.save(&rows);
        }
        Ok(())
    }

    /// The digest of committed content, with a mark if facts fit it.
    pub fn marked(&self, path: &str, digest: String, bytes: &[u8]) -> String {
        let row = self
            .rows
            .lock()
            .ok()
            .and_then(|rows| rows.get(path).cloned());
        let Some(row) = row.filter(|row| row.ilean.is_some()) else {
            return digest;
        };
        let fits = row.fits.as_ref() == Some(&digest)
            || match &row.source {
                Some(source) => *source == lake_text(bytes),
                None => self.fits(path, &row, &digest) == Some(true),
            };
        match fits {
            true => row.mark(&digest).unwrap_or(digest),
            false => digest,
        }
    }

    /// The `.ilean` with this hash. If there is none, the file does without from now on.
    pub fn ilean(&self, path: &str, hash: &str) -> Option<Vec<u8>> {
        let module = self.rows.lock().ok()?.get(path)?.module.clone();
        let file = self.ilean_of(&module);
        let stamp = stamp(&file);
        let data = fs::read(file).ok();
        let data = data.filter(|data| lake(data) == hash);
        if data.is_none() {
            self.lost.store(true, Ordering::Relaxed);
            let mut rows = self.rows.lock().ok()?;
            if let Some(row) = rows.get_mut(path) {
                row.ilean = None;
                row.lost = Some((hash.to_owned(), stamp));
            }
        }
        data
    }

    /// Whether one was lost since the last call.
    pub fn lost(&self) -> bool {
        self.lost.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests;
