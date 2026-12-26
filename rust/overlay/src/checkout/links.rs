// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The links of a large project for the next process, so that its first edit links no more
//! than a later one. They are kept for the baseline, beside it, and for the last view of a
//! checkout that linked all files.
use super::*;

const START: &[u8; 16] = b"freecg links 1\n\0";

/// A baseline of so many files keeps its links. Tests have small projects.
pub(super) const LARGE: usize = if cfg!(debug_assertions) {
    1
} else {
    part::LARGE
};

/// Files that differ from the baseline, with their digest unless they are gone.
type Changes = Vec<(String, Option<String>)>;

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
pub(super) fn save(path: &Path, base: Of<'_>, files: &Inventory, links: &[u8]) {
    if links.is_empty() {
        return;
    }
    let changes: Changes = differing(base.1, files)
        .into_iter()
        .map(|path| (files.get(&path).cloned(), path))
        .map(|(digest, path)| (path, digest))
        .collect();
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

/// The files and the links of a view with this baseline.
fn load(path: &Path, base: Of<'_>) -> Option<(Inventory, Vec<u8>)> {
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
    for (path, digest) in changes {
        match digest {
            Some(digest) => files.insert(path, digest),
            None => files.remove(&path),
        };
    }
    all.truncate(links.end);
    Some((files, all.split_off(links.start)))
}

/// Links of a view that is near, and its content of the files that differ.
pub(super) struct Recalled {
    links: Vec<u8>,
    old: Batch,
}

impl Recalled {
    /// The links that still hold for `files`.
    pub fn kept(&self, files: &Files, again: &Again<'_>) -> Kept {
        let new = |path: &String| (path.clone(), files.shared(path).cloned());
        let changes: Vec<_> = self.old.iter().map(|(path, _)| new(path)).collect();
        let mut before = files.clone();
        before.change(
            self.old
                .iter()
                .map(|(path, doc)| (path.clone(), Some(doc.clone()))),
        );
        let mut kept = Kept::read(&self.links, &before).unwrap_or_default();
        kept.change(&before, &changes, again);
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
        for path in [Some(self.links_file()), beside(pin)].into_iter().flatten() {
            check(cancel)?;
            let Some((view, links)) = load(&path, (&pin.key, &self.inventory)) else {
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
                Ok((old, _)) => return Ok(Some(Recalled { links, old })),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {}
            }
        }
        Ok(None)
    }
}
