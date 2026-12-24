// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
//! What was read from jars, kept in a directory so that no run reads a jar again. A file
//! has the name of a jar at one path with one size and time. It holds the lines of the jar
//! or says that there are none.

use super::{Jar, MAX_TEXT};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Changes with the lines that a class gives.
const FORM: &str = "freecg-jar-1";
/// Files that no project used for so long are removed.
const UNUSED: Duration = Duration::from_secs(60 * 24 * 3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Bytes of the form, the hash and two spaces.
const HEAD: usize = FORM.len() + 66;

/// Size and time in nanoseconds of a jar.
pub type Stamp = (u64, u128);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let time = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH);
    Some((meta.len(), time.unwrap_or_default().as_nanos()))
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

#[derive(Clone)]
pub struct Store(PathBuf);

impl Store {
    pub fn new(directory: PathBuf) -> Self {
        Self(directory)
    }

    fn place(&self, path: &Path, stamp: Stamp) -> PathBuf {
        let name = hash(&format!("{FORM} {} {stamp:?}", path.display()));
        self.0.join(format!("{name}.sig"))
    }

    /// Hash of what a jar declares. `None` if it cannot be used. Reads the jar once.
    pub fn hash(&self, path: &Path, stamp: Stamp) -> Option<String> {
        let place = self.place(path, stamp);
        if let Some(found) = head(&place) {
            // The time says when it was used last.
            let old = fs::metadata(&place).and_then(|m| m.modified()).ok();
            if old
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > DAY)
            {
                let file = fs::File::options().append(true).open(&place);
                let _ = file.and_then(|file| file.set_modified(SystemTime::now()));
            }
            return Some(found).filter(|found| !found.starts_with('-'));
        }
        let jar = Jar::read(path);
        let found = jar.as_ref().map(|jar| hash(jar.text()));
        let mut data = match &found {
            Some(found) => format!("{FORM} {found} "),
            None => format!("{FORM} {} ", "-".repeat(64)),
        }
        .into_bytes();
        if let Some(jar) = &jar {
            data.extend(miniz_oxide::deflate::compress_to_vec(
                jar.text().as_bytes(),
                1,
            ));
        }
        // Without it only the jar has to be read again.
        let part = place.with_extension(format!("{}.part", std::process::id()));
        let _ = fs::create_dir_all(&self.0);
        if fs::write(&part, data).is_err() || fs::rename(&part, &place).is_err() {
            let _ = fs::remove_file(part);
        }
        found
    }

    /// The jar that has this hash.
    pub fn load(&self, path: &Path, stamp: Stamp, wanted: &str) -> Option<Jar> {
        let kept = || {
            let data = fs::read(self.place(path, stamp)).ok()?;
            let data = data.get(HEAD..)?;
            let text = miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_TEXT).ok()?;
            String::from_utf8(text)
                .ok()
                .filter(|text| hash(text) == wanted)
        };
        if let Some(text) = kept() {
            return Some(Jar::of(text));
        }
        Jar::read(path).filter(|jar| hash(jar.text()) == wanted)
    }

    /// Remove what no project has used for long.
    pub fn tidy(&self) {
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let time = entry.metadata().and_then(|m| m.modified()).ok();
            if time
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > UNUSED)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn head(place: &Path) -> Option<String> {
    let mut data = [0; HEAD];
    fs::File::open(place).ok()?.read_exact(&mut data).ok()?;
    let head = std::str::from_utf8(&data).ok()?;
    let found = head.strip_prefix(FORM)?.trim();
    (found.len() == 64).then(|| found.to_owned())
}
