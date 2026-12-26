// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! How often each word stem is in the text of each file. It is counted while
//! files are indexed. The baseline keeps a list of files for each stem, and the
//! private database of a checkout keeps the stems of each changed file.
use super::words::stem;
use freecg_extraction::{files::FastMap, notebook};
use rusqlite::{params, Connection, OptionalExtension, Result};

/// Larger files are data or generated, and longer words no words.
const MAX_FILE: usize = 1_000_000;
const MAX_WORD: usize = 32;

/// The row without a stem holds the number of words in each file.
const LISTS: &str =
    "CREATE TABLE body_words(stem TEXT PRIMARY KEY, files BLOB NOT NULL) WITHOUT ROWID";
const OWN: &str = "CREATE TABLE IF NOT EXISTS body_words(path TEXT PRIMARY KEY, content TEXT NOT NULL, words BLOB NOT NULL) WITHOUT ROWID";

fn put(out: &mut Vec<u8>, mut n: u32) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// `None` at the end, also of a damaged list.
fn take(bytes: &mut &[u8]) -> Option<u32> {
    let mut n = 0;
    for shift in [0, 7, 14, 21, 28] {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        n |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(n);
        }
    }
    None
}

/// As `split`, but several times faster for ASCII.
fn each_word(text: &str, mut add: impl FnMut(&str)) {
    let mut word = String::new();
    let mut before = ' ';
    let mut at = 0;
    while let Some(byte) = text.as_bytes().get(at).copied() {
        let c = match byte {
            0..0x80 => byte as char,
            _ => text[at..].chars().next().unwrap_or(' '),
        };
        at += c.len_utf8();
        let next = || text[at..].chars().next().is_some_and(char::is_lowercase);
        let start = !c.is_alphanumeric()
            || (c.is_uppercase()
                && (before.is_lowercase()
                    || before.is_numeric()
                    || (before.is_uppercase() && next())));
        if start {
            if word.len() >= 2 {
                add(&word);
            }
            word.clear();
        }
        if c.is_alphabetic() || (c.is_numeric() && !word.is_empty()) {
            match c.is_ascii() {
                true => word.push(c.to_ascii_lowercase()),
                false => word.extend(c.to_lowercase()),
            }
        }
        before = c;
    }
    if word.len() >= 2 {
        add(&word);
    }
}

/// The stems of one file: each with its length, its bytes and its uses.
pub(crate) fn count(path: &str, language: Option<&str>, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // Values of a configuration are often secrets, and seldom an answer.
    if bytes.len() > MAX_FILE || matches!(language, Some("yaml" | "properties" | "json")) {
        return out;
    }
    let text = String::from_utf8_lossy(bytes);
    let text = notebook::code(path, &text);
    let mut words: FastMap<String, u32> = FastMap::default();
    each_word(&text, |word| match words.get_mut(word) {
        Some(n) => *n += 1,
        None if word.len() <= MAX_WORD => {
            words.insert(word.to_owned(), 1);
        }
        None => {}
    });
    let mut stems: FastMap<String, u32> = FastMap::default();
    for (word, n) in words {
        *stems.entry(stem(&word)).or_default() += n;
    }
    let mut stems: Vec<_> = stems.into_iter().collect();
    stems.sort_unstable();
    for (stem, n) in stems {
        put(&mut out, stem.len() as u32);
        out.extend(stem.as_bytes());
        put(&mut out, n);
    }
    out
}

/// The stems that `count` wrote.
pub(super) fn stems(mut bytes: &[u8], mut add: impl FnMut(&str, u32)) {
    while let Some(length) = take(&mut bytes) {
        let Some((word, rest)) = bytes.split_at_checked(length as usize) else {
            return;
        };
        bytes = rest;
        let (Ok(word), Some(n)) = (std::str::from_utf8(word), take(&mut bytes)) else {
            return;
        };
        add(word, n);
    }
}

/// Lists of files for a baseline.
#[derive(Default)]
pub(crate) struct Lists {
    at: FastMap<String, u32>,
    /// The last file of each list, and pairs of the distance to the next file and
    /// the uses there.
    lists: Vec<(u32, Vec<u8>)>,
    lengths: Vec<u8>,
    files: u32,
}

impl Lists {
    /// Add the words of the next file. The first has number 1, as rows have.
    pub fn add(&mut self, words: &[u8]) {
        self.files += 1;
        let mut length = 0;
        stems(words, |stem, n| {
            length += n;
            let at = match self.at.get(stem) {
                Some(at) => *at as usize,
                None => {
                    self.at.insert(stem.to_owned(), self.lists.len() as u32);
                    self.lists.push((0, Vec::new()));
                    self.lists.len() - 1
                }
            };
            let (last, list) = &mut self.lists[at];
            put(list, self.files - *last);
            put(list, n);
            *last = self.files;
        });
        put(&mut self.lengths, length);
    }

    pub fn write(self, db: &Connection) -> Result<()> {
        db.execute_batch(LISTS)?;
        let mut insert = db.prepare("INSERT INTO body_words VALUES(?,?)")?;
        insert.execute(params!["", self.lengths])?;
        let mut stems: Vec<_> = self.at.into_iter().collect();
        stems.sort_unstable();
        for (stem, at) in stems {
            insert.execute(params![stem, self.lists[at as usize].1])?;
        }
        Ok(())
    }
}

/// The number of words in each file by its row. `None` for a graph that came
/// without words of bodies.
pub(super) fn lengths(db: &Connection) -> Result<Option<Vec<u32>>> {
    let known = "SELECT 1 FROM sqlite_master WHERE type='table' AND name='body_words'";
    if db.query_row(known, [], |_| Ok(())).optional()?.is_none() {
        return Ok(None);
    }
    let list = |r: &rusqlite::Row<'_>| {
        let mut bytes = r.get_ref(0)?.as_blob()?;
        Ok(std::iter::from_fn(|| take(&mut bytes)).collect())
    };
    db.query_row("SELECT files FROM body_words WHERE stem=''", [], list)
        .optional()
}

/// Rows of the files with this stem and how often each has it.
pub(super) fn files(db: &Connection, stem: &str) -> Result<Vec<(u32, u32)>> {
    let list = |r: &rusqlite::Row<'_>| {
        let mut bytes = r.get_ref(0)?.as_blob()?;
        let mut file = 0u32;
        let mut next = || {
            file = file.checked_add(take(&mut bytes)?)?;
            Some((file, take(&mut bytes)?))
        };
        Ok(std::iter::from_fn(&mut next).collect())
    };
    let found = db
        .prepare_cached("SELECT files FROM body_words WHERE stem=?")?
        .query_row([stem], list)
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// Changed files whose words a private database does not have yet, or has from
/// another content. Rows of files that are not changed any more go.
pub(crate) fn missing<'f>(
    db: &Connection,
    files: impl Iterator<Item = (&'f str, &'f str)>,
) -> Result<Vec<(&'f str, &'f str)>> {
    db.execute_batch(OWN)?;
    let mut old: FastMap<String, String> = db
        .prepare("SELECT path,content FROM body_words")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    let mut out = Vec::new();
    for (path, content) in files {
        if old.remove(path).as_deref() != Some(content) {
            out.push((path, content));
        }
    }
    let mut delete = db.prepare("DELETE FROM body_words WHERE path=?")?;
    for path in old.keys() {
        delete.execute([path])?;
    }
    Ok(out)
}

pub(crate) fn keep(db: &Connection, path: &str, content: &str, words: &[u8]) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO body_words VALUES(?,?,?)")?
        .execute(params![path, content, words])?;
    Ok(())
}

/// The words of a changed file.
pub(super) fn own(db: &Connection, path: &str) -> Result<Option<Vec<u8>>> {
    db.prepare_cached("SELECT words FROM body_words WHERE path=?")?
        .query_row([path], |r| r.get(0))
        .optional()
}

#[cfg(test)]
mod tests {
    use super::super::words::split;
    use super::*;

    fn list(words: &[u8]) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        stems(words, |stem, n| out.push((stem.to_owned(), n)));
        out
    }

    #[test]
    fn counts_stems_of_code_strings_and_comments() {
        let text = "// Waits for a lock.\nfn lockAll() { fail(\"größe locked\") }\n";
        let count = |path, language| list(&count(path, Some(language), text.as_bytes()));
        let found = count("a.rs", "rust");
        for (stem, n) in [
            ("lock", 3),
            ("wait", 1),
            ("fail", 1),
            ("größ", 1),
            ("al", 0),
        ] {
            let uses = found.iter().find(|f| f.0 == stem).map_or(0, |f| f.1);
            assert_eq!(uses, n, "{stem} in {found:?}");
        }
        // They can hold secrets.
        assert!(count("a.yaml", "yaml").is_empty());
    }

    #[test]
    fn fast_words_are_the_same_words() {
        for text in [
            "getHTTPServer2_url x9 2fa ABc aB1C",
            "HTML5Parser",
            "",
            "A",
            "a1B2 IDs",
            "∀ xÄrger ÉTÉs fooΣbar, ℝ≥0∞ → αβ₁Γx ﬁx İx x²y\nHTTPÉa\r\nNext ß",
        ] {
            let (mut fast, mut slow) = (Vec::new(), Vec::new());
            each_word(text, |w| fast.push(w.to_owned()));
            split(text, |w| slow.push(w.to_owned()));
            assert_eq!(fast, slow);
        }
    }

    #[test]
    fn lists_come_back() {
        let db = Connection::open_in_memory().unwrap();
        assert_eq!(lengths(&db).unwrap(), None);
        let mut lists = Lists::default();
        for text in ["lock lock wait", "", "wait lock"] {
            lists.add(&count("a.rs", None, text.as_bytes()));
        }
        lists.write(&db).unwrap();
        assert_eq!(lengths(&db).unwrap(), Some(vec![3, 0, 2]));
        assert_eq!(files(&db, "lock").unwrap(), [(1, 2), (3, 1)]);
        assert_eq!(files(&db, "none").unwrap(), []);
        // A damaged list ends early.
        let mut cut: &[u8] = &[0x80];
        assert_eq!(take(&mut cut), None);
        assert!(list(&[9, b'a']).is_empty());
        let mut bytes = Vec::new();
        for n in [0, 127, 128, u32::MAX] {
            put(&mut bytes, n);
        }
        let mut bytes = bytes.as_slice();
        assert_eq!(
            [(); 4].map(|()| take(&mut bytes)),
            [0, 127, 128, u32::MAX].map(Some)
        );
    }

    #[test]
    fn only_new_content_is_counted_again() {
        let db = Connection::open_in_memory().unwrap();
        let ask =
            |files: &[(&'static str, &'static str)]| missing(&db, files.iter().copied()).unwrap();
        assert_eq!(ask(&[("a", "1"), ("b", "1")]).len(), 2);
        keep(&db, "a", "1", &count("a", None, b"lock")).unwrap();
        keep(&db, "b", "1", &[]).unwrap();
        assert_eq!(ask(&[("a", "2"), ("b", "1")]), [("a", "2")]);
        assert!(ask(&[("b", "1")]).is_empty());
        assert_eq!(own(&db, "a").unwrap(), None);
        assert_eq!(own(&db, "b").unwrap(), Some(vec![]));
    }
}
