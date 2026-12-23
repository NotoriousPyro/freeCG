// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A temporary file for what a large build reads only once more. The system removes
//! it with its last user, also if the process is killed.
use std::{
    fs::{File, OpenOptions},
    io::{self, Error, ErrorKind},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        RwLock,
    },
};

pub struct Spill {
    path: PathBuf,
    /// Made for the first bytes.
    file: RwLock<Option<File>>,
    end: AtomicU64,
    failed: AtomicBool,
}

#[cfg(windows)]
fn create(path: &PathBuf) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    options.custom_flags(DELETE_ON_CLOSE).open(path)
}

#[cfg(not(windows))]
fn create(path: &PathBuf) -> io::Result<File> {
    let mut options = OpenOptions::new();
    let file = options.read(true).write(true).create_new(true).open(path)?;
    std::fs::remove_file(path)?;
    Ok(file)
}

#[cfg(windows)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, bytes, at)
}

#[cfg(not(windows))]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, bytes, at)
}

#[cfg(windows)]
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, bytes, at)
}

#[cfg(not(windows))]
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, bytes, at)
}

/// Run a call that can stop early until it has done `len` bytes.
fn all(len: usize, mut call: impl FnMut(usize) -> io::Result<usize>) -> io::Result<()> {
    let mut done = 0;
    while done < len {
        match call(done) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => done += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Spill {
    /// `path` must not exist and be private to the process.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: RwLock::default(),
            end: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        }
    }

    fn with<T>(&self, run: impl FnOnce(&File) -> io::Result<T>) -> io::Result<T> {
        let file = self.file.read().map_err(|_| Error::other("lock"))?;
        run(file.as_ref().ok_or(ErrorKind::NotFound)?)
    }

    /// Store bytes and return their place.
    pub fn put(&self, bytes: &[u8]) -> io::Result<u64> {
        if self.end.load(Ordering::Acquire) == 0 {
            let mut file = self.file.write().map_err(|_| Error::other("lock"))?;
            if file.is_none() {
                *file = Some(create(&self.path)?);
            }
        }
        let at = self.end.fetch_add(bytes.len() as u64, Ordering::AcqRel);
        self.with(|file| {
            all(bytes.len(), |done| {
                write_at(file, &bytes[done..], at + done as u64)
            })
        })?;
        Ok(at)
    }

    /// Read bytes back. After an error they are empty, and `failed` tells.
    pub fn get(&self, at: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        let read = self.with(|file| {
            all(len, |done| {
                read_at(file, &mut out[done..], at + done as u64)
            })
        });
        if read.is_err() {
            self.failed.store(true, Ordering::Release);
            out.clear();
        }
        out
    }

    /// Whether a read failed. Then nothing made from it can be used.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Remove the file. Later reads fail.
    pub fn close(&self) {
        if let Ok(mut file) = self.file.write() {
            *file = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_come_back_until_the_file_is_gone() {
        let path = std::env::temp_dir().join(format!("freecg-spill-{}", std::process::id()));
        let spill = Spill::new(path.clone());
        assert!(!path.exists());
        let parts: Vec<Vec<u8>> = (0..200u8).map(|n| vec![n; usize::from(n) * 40]).collect();
        let places = crate::parallel::map(&parts, |part| spill.put(part).unwrap());
        for (part, at) in parts.iter().zip(places) {
            assert_eq!(spill.get(at, part.len()), *part);
        }
        assert!(!spill.failed());
        spill.close();
        assert!(!path.exists());
        assert!(spill.get(0, 4).is_empty() && spill.failed());
    }
}
