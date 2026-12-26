// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The links of a large project for the next process, so that its first edit links no more
//! than a later one. They are kept for the baseline, beside it, and for the last view of a
//! checkout that linked all files.
use super::*;
use std::io::Read;

const START: &[u8; 16] = b"freecg links 1\n\0";

/// A baseline of so many files keeps its links. Tests have small projects.
pub(super) const LARGE: usize = if cfg!(debug_assertions) {
    1
} else {
    part::LARGE
};

/// Files that differ from the baseline, with their digest unless they are gone, and the text.
type Changes = Vec<(String, Option<String>, Option<String>)>;

/// The view that a file is of.
type Of<'v> = (&'v IdentityKey, &'v Inventory);

fn identity((key, files): Of<'_>) -> String {
    hash(json!([key.fingerprint(), files]).to_string())
}

/// Where the links of a baseline are.
pub(super) fn beside(pin: &Pin) -> Option<PathBuf> {
    Some(pin.path().parent()?.with_extension("links"))
}

pub(super) fn bytes(kept: &Kept, own: &Numbering<'_>) -> Vec<u8> {
    kept.write(&|id| own.node_at(id))
}

/// Write the links of a view. Without them the next process links all files.
pub(super) fn save(
    path: &Path,
    base: Of<'_>,
    files: &Inventory,
    text: &dyn Fn(&str, &str) -> Option<String>,
    links: &[u8],
) {
    if links.is_empty() {
        return;
    }
    let changed = differing(base.1, files);
    let few = changed.len() <= FEW;
    let changes = changed.into_iter().map(|path| {
        let digest = files.get(&path).cloned();
        let own = digest.as_ref().filter(|_| few);
        let own = own.and_then(|digest| text(&path, digest));
        (path, digest, own)
    });
    let changes: Changes = changes.collect();
    let head = json!([identity(base), changes]).to_string();
    let mut out = Vec::with_capacity(links.len() + head.len() + 64);
    out.extend(START);
    out.extend((head.len() as u64).to_le_bytes());
    out.extend(head.as_bytes());
    out.extend(links);
    out.extend(Sha256::digest(&out));
    let part = path.with_extension(format!("{}.part", std::process::id()));
    if fs::write(&part, out)
        .and_then(|()| fs::rename(&part, path))
        .is_err()
    {
        let _ = fs::remove_file(&part);
    }
}

/// How many files differ from those of a saved view. `load` checks the sum.
fn distance(path: &Path, base: Of<'_>, files: &Inventory) -> Option<usize> {
    let mut file = fs::File::open(path).ok()?;
    let mut start = [0; START.len() + 8];
    file.read_exact(&mut start).ok()?;
    let count = u64::from_le_bytes(*start.strip_prefix(START)?.first_chunk()?);
    let mut head = Vec::new();
    file.take(count).read_to_end(&mut head).ok()?;
    let (_, changes): (String, Changes) = serde_json::from_slice(&head).ok()?;
    let mut paths = differing(base.1, files);
    paths.extend(changes.iter().map(|(path, ..)| path.clone()));
    let now = |path: &String| {
        let saved = changes.iter().find(|(own, ..)| own == path);
        saved.map_or(base.1.get(path), |(_, digest, _)| digest.as_ref())
    };
    let differ = |path: &&String| now(path) != files.get(*path);
    Some(paths.iter().filter(differ).count())
}

/// The files and the links of a view with this baseline.
fn load(path: &Path, base: Of<'_>) -> Option<(Inventory, Edited, Vec<u8>)> {
    let mut all = fs::read(path).ok()?;
    let (body, sum) = all.split_last_chunk::<32>()?;
    if Sha256::digest(body)[..] != sum[..] {
        return None;
    }
    let (count, rest) = body.strip_prefix(START)?.split_first_chunk::<8>()?;
    let count = usize::try_from(u64::from_le_bytes(*count)).ok()?;
    let (head, links) = rest.split_at_checked(count)?;
    let (own, changes): (String, Changes) = serde_json::from_slice(head).ok()?;
    if own != identity(base) {
        return None;
    }
    let links = body.len() - links.len()..body.len();
    let mut files = base.1.clone();
    let mut texts = Edited::new();
    for (path, digest, text) in changes {
        if let (Some(digest), Some(text)) = (&digest, text) {
            texts.insert(path.clone(), (digest.clone(), text));
        }
        match digest {
            Some(digest) => files.insert(path, digest),
            None => files.remove(&path),
        };
    }
    all.truncate(links.end);
    Some((files, texts, all.split_off(links.start)))
}

/// Links of a view that is near, and its content of the files that differ.
pub(super) struct Recalled {
    links: Vec<u8>,
    old: Batch,
    /// The files of that view.
    pub files: Inventory,
    pub texts: Edited,
}

impl Recalled {
    /// The links that still hold for `files`.
    pub fn kept(&self, files: &Files, texts: &dyn Texts) -> Kept {
        let new = |path: &String| (path.clone(), files.shared(path).cloned());
        let changes: Vec<_> = self.old.iter().map(|(path, _)| new(path)).collect();
        let mut before = files.clone();
        before.change(
            self.old
                .iter()
                .map(|(path, doc)| (path.clone(), Some(doc.clone()))),
        );
        let mut kept = Kept::read(&self.links, &before).unwrap_or_default();
        kept.change(&before, &changes, texts);
        kept
    }
}

impl Checkout {
    pub(super) fn links_file(&self) -> PathBuf {
        self.private.with_extension("links")
    }

    /// What another process linked, if its files are nearly these.
    pub(super) fn recall(
        &self,
        files: &Inventory,
        cancel: &AtomicBool,
    ) -> Result<Option<Recalled>> {
        let Some(pin) = self.pin.as_ref().filter(|_| files.len() >= self.large) else {
            return Ok(None);
        };
        if files.len() >= part::HUGE && self.briefly()? {
            return Ok(None);
        }
        let base = (&pin.key, &self.inventory);
        let saved = [Some(self.links_file()), beside(pin)].into_iter().flatten();
        let saved = saved.filter_map(|path| Some((distance(&path, base, files)?, path)));
        let mut saved: Vec<_> = saved.collect();
        // An edit that was undone can have changed many links.
        saved.sort_by_key(|(distance, _)| *distance);
        for (_, path) in saved {
            check(cancel)?;
            let Some((view, texts, links)) = load(&path, base) else {
                continue;
            };
            let differ = differing(&view, files);
            // A file that came or went can change any link.
            if !view.keys().eq(files.keys()) || !commits::near(differ.len(), files.len()) {
                continue;
            }
            let db = cache_db(&self.root, &self.git)?;
            let mut jobs = Vec::new();
            for path in &differ {
                let mut job = Job::known(&self.git.key.extraction, path, &view[path]);
                job.find(&db)?;
                jobs.push(job);
            }
            // Nobody can read their content any more if the cache has lost it.
            if !jobs.iter().all(Job::is_stored) {
                continue;
            }
            drop(db);
            match self.run(jobs, &|_| Err(Error::Conflict), cancel) {
                Ok((old, _)) => {
                    return Ok(Some(Recalled {
                        links,
                        old,
                        files: view,
                        texts,
                    }))
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {}
            }
        }
        Ok(None)
    }
}
