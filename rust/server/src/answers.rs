// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Answers of published generations, to give again to the same question.
//!
//! An answer is never out of date. A published generation does not change, and
//! the caller has just checked access and that this generation is the visible
//! one. The time of publication is part of the key, because a restored database
//! can publish other content under the same number.
//!
//! Answers are kept in two halves. A full new half replaces the old one, and a
//! used answer moves to the new half, so rarely used ones are dropped.
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

/// Megabytes, unless `FREECG_ANSWERS_MB` has another number. 0 turns it off.
const DEFAULT_MB: usize = 64;
/// Rough cost of an entry besides its text.
const ENTRY: usize = 128;

static ANSWERS: LazyLock<Answers> = LazyLock::new(|| {
    let set = std::env::var("FREECG_ANSWERS_MB").ok();
    let megabytes = set.map_or(Some(DEFAULT_MB), |v| v.parse().ok());
    // A value that is not a number turns it off instead of using memory.
    Answers::new(megabytes.unwrap_or(0).saturating_mul(1 << 20))
});

/// Published at, and the whole request with its repository and generation.
type Key = (i64, Box<[u8]>);

#[derive(Default)]
struct Halves {
    new: HashMap<Key, Arc<str>>,
    old: HashMap<Key, Arc<str>>,
    /// Bytes in `new`.
    size: usize,
}

struct Answers {
    halves: Mutex<Halves>,
    limit: usize,
}

impl Answers {
    fn new(limit: usize) -> Self {
        Self {
            halves: Mutex::default(),
            limit,
        }
    }

    fn get(&self, published: i64, request: &[u8]) -> Option<Arc<str>> {
        if self.limit == 0 {
            return None;
        }
        let key = (published, request.into());
        let mut halves = self.halves.lock().ok()?;
        if let Some(answer) = halves.new.get(&key) {
            return Some(answer.clone());
        }
        let answer = halves.old.remove(&key)?;
        self.insert(&mut halves, key, answer.clone());
        Some(answer)
    }

    fn put(&self, published: i64, request: &[u8], answer: &str) {
        if let Ok(mut halves) = self.halves.lock() {
            let key = (published, request.into());
            if !halves.new.contains_key(&key) {
                self.insert(&mut halves, key, answer.into());
            }
        }
    }

    fn insert(&self, halves: &mut Halves, key: Key, answer: Arc<str>) {
        let size = ENTRY + key.1.len() + answer.len();
        if size > self.limit / 2 {
            return;
        }
        if halves.size + size > self.limit / 2 {
            halves.old = std::mem::take(&mut halves.new);
            halves.size = 0;
        }
        halves.size += size;
        halves.new.insert(key, answer);
    }
}

pub fn get(published: i64, request: &[u8]) -> Option<Arc<str>> {
    ANSWERS.get(published, request)
}

pub fn put(published: i64, request: &[u8], answer: &str) {
    ANSWERS.put(published, request, answer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_question_about_the_same_publication_is_answered() {
        let answers = Answers::new(1 << 20);
        let ask = br#"{"generation":1,"op":"nodes","repository":"a"}"#;
        assert!(answers.get(5, ask).is_none());
        answers.put(5, ask, "one");
        assert_eq!(answers.get(5, ask).as_deref(), Some("one"));
        // The same number after a restore, another generation, another repository.
        assert!(answers.get(6, ask).is_none());
        for (from, to) in [("1", "2"), ("\"a\"", "\"b\"")] {
            let other = String::from_utf8_lossy(ask).replace(from, to);
            assert!(answers.get(5, other.as_bytes()).is_none());
        }
        let off = Answers::new(0);
        off.put(5, ask, "one");
        assert!(off.get(5, ask).is_none());
    }

    #[test]
    fn memory_is_bounded_and_used_answers_stay() {
        let limit = 100 * (ENTRY + 104);
        let answers = Answers::new(limit);
        let text = "x".repeat(100);
        answers.put(0, b"kept", &text);
        for n in 0..1000u32 {
            answers.put(1, &n.to_le_bytes(), &text);
            assert!(answers.get(0, b"kept").is_some(), "{n}");
            let halves = answers.halves.lock().unwrap();
            let count = halves.new.len() + halves.old.len();
            assert!(count * (ENTRY + 104) <= limit);
        }
        assert!(answers.get(1, &0u32.to_le_bytes()).is_none());
        assert!(answers.get(1, &999u32.to_le_bytes()).is_some());
        // One that needs more than a half is not kept.
        answers.put(2, b"big", &"x".repeat(limit));
        assert!(answers.get(2, b"big").is_none());
        assert!(answers.get(0, b"kept").is_some());
    }
}
