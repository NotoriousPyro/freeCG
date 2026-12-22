// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source files of a publication, one per content and generation.
//!
//! A file that the previous generation also has becomes a hard link to it, so a
//! small commit writes little. New files get their final name after they are on
//! disk, many at a time, because waiting for each one alone is slow.
use crate::body_key;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

/// Fewer than the usual limit of 1,024 open files.
const BATCH: usize = 256;
const THREADS: usize = 16;

pub struct Bodies<'a> {
    root: &'a Path,
    repository: &'a str,
    generation: u64,
    previous: u64,
    seen: HashSet<String>,
    /// Written, but not certain to be on disk yet: file, name now, name later.
    waiting: Vec<(fs::File, PathBuf, PathBuf)>,
}

impl<'a> Bodies<'a> {
    pub fn new(root: &'a Path, repository: &'a str, generation: u64, previous: u64) -> Self {
        Self {
            root,
            repository,
            generation,
            previous,
            seen: HashSet::new(),
            waiting: Vec::new(),
        }
    }

    /// `hash` is the checked SHA-256 of `raw`. A stored file with other content
    /// is an error: an operator has to restore it.
    pub fn add(&mut self, hash: &str, raw: &[u8]) -> io::Result<()> {
        if !self.seen.insert(hash.into()) {
            return Ok(());
        }
        let key = body_key(self.repository, self.generation, hash);
        let file = self.root.join(&key);
        match fs::read(&file) {
            Ok(data) if data == raw => return Ok(()),
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let old = self
            .root
            .join(body_key(self.repository, self.previous, hash));
        // Not every file system has links. The copy below always works.
        if fs::read(&old).is_ok_and(|data| data == raw) && fs::hard_link(&old, &file).is_ok() {
            return Ok(());
        }
        let part = self.root.join(format!("{key}.{}.part", std::process::id()));
        let mut out = fs::File::create(&part)?;
        self.waiting.push((out.try_clone()?, part, file));
        io::Write::write_all(&mut out, raw)?;
        if self.waiting.len() == BATCH {
            self.flush()?;
        }
        Ok(())
    }

    /// Call this after the last file. Without it, waiting files are dropped.
    pub fn flush(&mut self) -> io::Result<()> {
        let size = self.waiting.len().div_ceil(THREADS).max(1);
        std::thread::scope(|scope| {
            let running: Vec<_> = (self.waiting.chunks(size))
                .map(|part| scope.spawn(|| part.iter().try_for_each(|(f, ..)| f.sync_all())))
                .collect();
            running
                .into_iter()
                .try_for_each(|t| t.join().unwrap_or(Err(io::ErrorKind::Other.into())))
        })?;
        while let Some((file, part, name)) = self.waiting.pop() {
            drop(file);
            if let Err(e) = fs::rename(&part, name) {
                let _ = fs::remove_file(part);
                return Err(e);
            }
        }
        Ok(())
    }
}

impl Drop for Bodies<'_> {
    fn drop(&mut self) {
        for (file, part, _) in self.waiting.drain(..) {
            drop(file);
            let _ = fs::remove_file(part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generation_links_what_the_previous_one_has() {
        let root = std::env::temp_dir().join(format!("freecg-bodies-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let at = |generation, hash| root.join(body_key("shop", generation, hash));
        let count = || fs::read_dir(&root).unwrap().count();
        let mut first = Bodies::new(&root, "shop", 1, 0);
        for n in 0..BATCH + 3 {
            first.add(&n.to_string(), n.to_string().as_bytes()).unwrap();
        }
        first.add("0", b"0").unwrap();
        first.flush().unwrap();
        drop(first);
        assert_eq!(count(), BATCH + 3);

        let mut second = Bodies::new(&root, "shop", 2, 1);
        second.add("0", b"0").unwrap();
        second.add("new", b"new").unwrap();
        // Linked at once, while a new file waits for its name.
        assert!(at(2, "0").exists() && !at(2, "new").exists());
        second.flush().unwrap();
        assert_eq!(fs::read(at(2, "new")).unwrap(), b"new");
        // The same content behind both names.
        fs::write(at(1, "0"), b"changed").unwrap();
        assert_eq!(fs::read(at(2, "0")).unwrap(), b"changed");
        drop(second);

        // A damaged file is not linked. In the own generation it is an error.
        let mut third = Bodies::new(&root, "shop", 3, 2);
        third.add("0", b"0").unwrap();
        third.flush().unwrap();
        assert_eq!(fs::read(at(3, "0")).unwrap(), b"0");
        let before = count();
        let mut again = Bodies::new(&root, "shop", 2, 1);
        assert!(again.add("0", b"0").is_err());
        // An interrupted publication leaves nothing behind.
        again.add("late", b"late").unwrap();
        drop(again);
        assert_eq!(count(), before);
        fs::remove_dir_all(&root).unwrap();
    }
}
