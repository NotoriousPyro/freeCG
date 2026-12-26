// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files a question is about. Each file is a bag of word stems from its
//! path, the names it defines and their comments. A word counts by its rarity,
//! and several different words in one file count more than one word many times.
use super::{bodies, rank, storage, Catalog, History, Symbol};
use crate::check;
use freecg_contracts::Result;
use freecg_extraction::files::FastMap;
use freecg_sqlite::SqliteReader;
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    sync::{atomic::AtomicBool, Arc, Mutex, Weak},
};

/// Weights of a word in a file. A comment has many words, so each says less.
const COMMENT: f32 = 0.5;
/// A schema has most words of any question about storage among its columns.
const COLUMN: f32 = 0.25;
const FILE_NAME: f32 = 4.0;
const DIRECTORY: f32 = 2.0;
/// Where more occurrences of one word stop to matter.
const SATURATION: f64 = 2.0;
/// How much a long file has to repeat a word, from 0 to 1.
const LENGTH: f64 = 0.5;
/// What the words of the whole text count next to those of names, comments and
/// path, and the same two rules for them.
const BODY: f64 = 2.0;
const BODY_SATURATION: f64 = 2.0;
const BODY_LENGTH: f64 = 0.75;
const LONE: f64 = 0.6;
/// Lines of a symbol after which the words in it count half.
const INSIDE: f64 = 60.0;
const TEST: f64 = 0.4;
/// What the best file of earlier commits gets, where the best by its words has 1.
const HISTORY: f64 = 0.35;
/// Files outside a folder that the question names, in the same part of the
/// repository and elsewhere.
const NEAR_FOLDER: f64 = 0.7;
const FAR_FOLDER: f64 = 0.35;

/// Words of a question that say nothing about its subject.
const FILLER: &str =
    "there their them these those while during after before again once both between
same other another because about get gets got go goes going being were one two many much any
without well whole several multiple already always never still again ever actually really
automatically exactly instead different various certain like even though whether since until upon
yes three first second last next";

struct Posting {
    file: u32,
    /// Weighted uses in names and comments.
    uses: f32,
    /// Weight of the word in the path.
    path: f32,
}

/// Words of some files of one graph.
#[derive(Default)]
pub(super) struct Words {
    files: Vec<(String, f32)>,
    postings: HashMap<String, Vec<Posting>>,
    length: f64,
    bodies: Bodies,
}

/// The words in the text of the files, apart from the words of names.
#[derive(Default)]
struct Bodies {
    /// Path and number of words by row in the graph, or by number here.
    files: Vec<(String, u32)>,
    length: f64,
    /// Only for changed files. The baseline has them in its database.
    uses: HashMap<String, Vec<(u32, u32)>>,
}

impl Bodies {
    /// Those of a baseline. The first row has number 1.
    fn read(db: &Connection) -> rusqlite::Result<Self> {
        let mut out = Self::default();
        let Some(lengths) = bodies::lengths(db)? else {
            return Ok(out);
        };
        out.files = vec![Default::default(); lengths.len() + 1];
        let mut stmt = db.prepare("SELECT rowid,path FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let row: usize = r.get(0)?;
            if let Some(length) = row.checked_sub(1).and_then(|at| lengths.get(at)) {
                out.files[row] = (r.get(1)?, *length);
                out.length += f64::from(*length);
            }
        }
        Ok(out)
    }

    fn add(&mut self, path: &str, words: &[u8]) {
        let file = self.files.len() as u32;
        let mut length = 0;
        bodies::stems(words, |stem, n| {
            length += n;
            match self.uses.get_mut(stem) {
                Some(list) => list.push((file, n)),
                None => {
                    self.uses.insert(stem.to_owned(), vec![(file, n)]);
                }
            }
        });
        self.length += f64::from(length);
        self.files.push((path.to_owned(), length));
    }
}

fn rarity(total: f64, hits: usize) -> f64 {
    let hits = hits as f64;
    (1.0 + (total - hits + 0.5).max(0.5) / (hits + 0.5)).ln()
}

/// One stem for the usual forms of an English word. Both sides are reduced the
/// same way, so a stem need not be a word.
pub fn stem(word: &str) -> String {
    let mut w = word.to_owned();
    if w.ends_with("ies") && w.len() > 4 {
        w.truncate(w.len() - 3);
        w.push('y');
    } else if w.ends_with("sses") {
        w.truncate(w.len() - 2);
    } else if w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && w.len() > 3 {
        w.pop();
    }
    let vowel = |s: &str| s.contains(['a', 'e', 'i', 'o', 'u', 'y']);
    let past = (w.strip_suffix("ing"))
        .or_else(|| w.strip_suffix("ed").filter(|_| !w.ends_with("eed")))
        .filter(|base| base.len() >= 3 && vowel(base))
        .map(str::len);
    if let Some(n) = past {
        w.truncate(n);
        let b = w.as_bytes();
        if n > 3 && b[n - 1] == b[n - 2] && !matches!(b[n - 1], b'l' | b's' | b'z') {
            w.pop();
        }
    }
    let noun = ["ation", "ion", "ment", "er", "or"]
        .iter()
        .find_map(|s| w.strip_suffix(s).filter(|base| base.len() >= 4))
        .map(str::len);
    if let Some(n) = noun {
        w.truncate(n);
    }
    if w.ends_with('e') && w.len() > 3 {
        w.pop();
    }
    if w.ends_with('y') && w.len() > 3 {
        w.pop();
        w.push('i');
    }
    w
}

/// Words of a text in lower case, split inside compound names.
pub(super) fn split(text: &str, mut add: impl FnMut(&str)) {
    let mut word = String::new();
    let mut before = ' ';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let after = chars.peek().copied().unwrap_or(' ');
        let start = !c.is_alphanumeric()
            || (c.is_uppercase()
                && (before.is_lowercase()
                    || before.is_numeric()
                    || (before.is_uppercase() && after.is_lowercase())));
        if start {
            if word.len() >= 2 {
                add(&word);
            }
            word.clear();
        }
        // A digit can follow a letter but not start a word.
        if c.is_alphabetic() || (c.is_numeric() && !word.is_empty()) {
            word.extend(c.to_lowercase());
        }
        before = c;
    }
    if word.len() >= 2 {
        add(&word);
    }
}

/// A question without words such as "doesn't" and the ends of "we'll" and "it's",
/// which `split` would cut into words that no other text has.
fn without_contractions(query: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '\'' || c == '’';
    let mut out = String::new();
    for part in query.split_inclusive(|c| !word(c)) {
        let text = part.trim_end_matches(|c| !word(c));
        let kept = match text.rsplit_once(['\'', '’']) {
            Some((start, end)) if !start.is_empty() => match end.to_ascii_lowercase().as_str() {
                "t" if start.ends_with(['n', 'N']) => "",
                "s" | "d" | "m" | "ll" | "re" | "ve" => start,
                _ => text,
            },
            _ => text,
        };
        out.push_str(kept);
        out.push_str(&part[text.len()..]);
    }
    out
}

/// Stems of the words that carry the meaning of a question.
pub fn subject(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    split(&without_contractions(query), |word| {
        if !rank::stop_word(word) && !FILLER.split_whitespace().any(|f| f == word) {
            let stem = stem(word);
            if !out.contains(&stem) {
                out.push(stem);
            }
        }
    });
    out
}

/// Stems of a name, for comparing it with a question.
pub fn stems_of(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    split(text, |w| {
        out.insert(stem(w));
    });
    out
}

fn is_sql(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, end)| end.eq_ignore_ascii_case("sql"))
}

/// Collects the words of one graph side.
#[derive(Default)]
struct Builder {
    out: Words,
    at: FastMap<String, u32>,
    /// Stems by word. The same words come again and again.
    known: FastMap<String, u32>,
    stems: Vec<String>,
    uses: FastMap<(u32, u32), (f32, f32)>,
}

impl Builder {
    fn add(&mut self, file: u32, text: &str, uses: f32, path: f32) {
        split(text, |word| {
            let id = match self.known.get(word) {
                Some(id) => *id,
                None => {
                    let stem = stem(word);
                    // Two words can share a stem.
                    let id = self.known.get(&format!("\0{stem}")).copied();
                    let id = id.unwrap_or_else(|| {
                        let id = self.stems.len() as u32;
                        self.known.insert(format!("\0{stem}"), id);
                        self.stems.push(stem);
                        id
                    });
                    self.known.insert(word.to_owned(), id);
                    id
                }
            };
            let slot = self.uses.entry((id, file)).or_default();
            slot.0 += uses;
            slot.1 = slot.1.max(path);
            self.out.files[file as usize].1 += uses;
        });
    }

    fn file(&mut self, path: &str) -> u32 {
        if let Some(id) = self.at.get(path) {
            return *id;
        }
        let id = self.out.files.len() as u32;
        self.at.insert(path.to_owned(), id);
        self.out.files.push((path.to_owned(), 0.0));
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let name = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        self.add(id, dir, 0.0, DIRECTORY);
        self.add(id, name, 0.0, FILE_NAME);
        if is_sql(path) {
            self.add(id, "sql", 0.0, DIRECTORY);
        }
        // `reg-exp-router` is also the `regexp` router.
        for part in path.split('/') {
            let mut last = String::new();
            let mut joined = String::new();
            split(part, |word| {
                if !last.is_empty() {
                    joined += &format!(" {last}{word}");
                }
                last = word.to_owned();
            });
            self.add(id, &joined, 0.0, DIRECTORY);
        }
        id
    }

    fn symbol(
        &mut self,
        path: &str,
        kind: &str,
        name: &str,
        comment: Option<&str>,
        signature: Option<&str>,
    ) {
        if matches!(kind, "file" | "import" | "export" | "parameter") {
            return;
        }
        let file = self.file(path);
        let column = matches!(kind, "field" | "property") && is_sql(path);
        self.add(file, name, if column { COLUMN } else { 1.0 }, 0.0);
        if let Some(comment) = comment {
            self.add(file, comment, COMMENT, 0.0);
        }
        // `CREATE TABLE`: a question asks for tables and views, not for their kind.
        let creates =
            |s: &&str| (s.get(..7)).is_some_and(|start| start.eq_ignore_ascii_case("create "));
        let head = signature.filter(|_| is_sql(path)).filter(creates);
        if let Some(end) = head.and_then(|s| s.find(name).map(|end| &s[..end])) {
            self.add(file, end, COMMENT, 0.0);
        }
    }

    fn finish(self) -> Words {
        let mut out = self.out;
        for ((stem, file), (uses, path)) in self.uses {
            (out.postings
                .entry(self.stems[stem as usize].clone())
                .or_default())
            .push(Posting { file, uses, path });
        }
        out.length = out.files.iter().map(|f| f64::from(f.1)).sum();
        out
    }
}

/// The words of all nodes from those of each part. Most files are in one part only.
fn merge(parts: Vec<Words>) -> Words {
    let mut parts = parts.into_iter();
    let mut out = parts.next().unwrap_or_default();
    let path = |(i, file): (usize, &(String, f32))| (file.0.clone(), i as u32);
    let mut at: FastMap<String, u32> = out.files.iter().enumerate().map(path).collect();
    for part in parts {
        let before = out.files.len() as u32;
        let mut ids = Vec::with_capacity(part.files.len());
        for (path, length) in part.files {
            let next = out.files.len() as u32;
            let id = *at.entry(path.clone()).or_insert(next);
            match id == next {
                true => out.files.push((path, length)),
                false => out.files[id as usize].1 += length,
            }
            ids.push(id);
        }
        for (stem, postings) in part.postings {
            let own = out.postings.entry(stem).or_default();
            for p in postings {
                let file = ids[p.file as usize];
                let mut before = own.iter_mut().filter(|_| file < before);
                match before.find(|known| known.file == file) {
                    Some(own) => {
                        own.uses += p.uses;
                        own.path = own.path.max(p.path);
                    }
                    None => own.push(Posting { file, ..p }),
                }
            }
        }
        out.length += part.length;
    }
    out
}

/// Words of a baseline. Every view of one baseline shares them, since an edit
/// makes a new catalog but keeps the baseline.
fn baseline(base: &Arc<SqliteReader>, cancel: &AtomicBool) -> Result<Arc<Words>> {
    type Known = Vec<(Weak<SqliteReader>, Arc<Words>)>;
    static KNOWN: Mutex<Known> = Mutex::new(Vec::new());
    let find = |known: &mut Known| {
        known.retain(|(reader, _)| reader.strong_count() > 0);
        known
            .iter()
            .find(|(reader, _)| reader.as_ptr() == Arc::as_ptr(base))
            .map(|(_, words)| words.clone())
    };
    if let Some(words) = find(&mut *KNOWN.lock().map_err(storage)?) {
        return Ok(words);
    }
    let mut parts = base.scan(|db: &Connection, rowids| {
        let mut builder = Builder::default();
        let mut stmt = db.prepare(
            "SELECT file_path,kind,name,docstring,signature FROM nodes WHERE rowid BETWEEN ? AND ?",
        )?;
        let mut rows = stmt.query([rowids.start(), rowids.end()])?;
        let mut count = 0u32;
        while let Some(r) = rows.next()? {
            count += 1;
            if count.is_multiple_of(256) && check(cancel).is_err() {
                break;
            }
            let comment = r.get_ref(3)?.as_str_or_null()?;
            builder.symbol(
                r.get_ref(0)?.as_str()?,
                r.get_ref(1)?.as_str()?,
                r.get_ref(2)?.as_str()?,
                comment,
                r.get_ref(4)?.as_str_or_null()?,
            );
        }
        Ok(builder.finish())
    })?;
    check(cancel)?;
    // Files can have no nodes that count.
    let mut builder = Builder::default();
    let known = parts.iter().flat_map(|part| &part.files);
    let known: HashSet<String> = known.map(|(path, _)| path.clone()).collect();
    base.query(|db: &Connection| {
        let mut stmt = db.prepare("SELECT path FROM files")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let path = r.get_ref(0)?.as_str()?;
            if !known.contains(path) {
                builder.file(path);
            }
        }
        Ok(())
    })?;
    parts.push(builder.finish());
    let mut words = merge(parts);
    words.bodies = base.query(Bodies::read)?;
    let words = Arc::new(words);
    let mut known = KNOWN.lock().map_err(storage)?;
    if let Some(words) = find(&mut known) {
        return Ok(words);
    }
    known.push((Arc::downgrade(base), words.clone()));
    Ok(words)
}

/// How well files answer one question.
#[derive(Default)]
pub struct Topic {
    /// Stems of the question with their rarity in the graph.
    pub words: Vec<(String, f64)>,
    /// Files by score, best first. The best by its words has 1, and earlier commits can
    /// add to it.
    pub files: Vec<(String, f64)>,
    scores: HashMap<String, f64>,
}

/// Folders that a question names by a path from the root, such as `rust/overlay`,
/// or by a file in them. Other text with a slash, such as `and/or`, names none.
fn folders<'a>(query: &str, paths: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
    let mut found = Vec::new();
    for word in query.split(|c: char| c.is_whitespace() || "`'\"(),;".contains(c)) {
        let word = word.replace('\\', "/");
        let path = word
            .trim_start_matches("./")
            .trim_end_matches(['.', ':', '?', '!']);
        if !path.contains('/') {
            continue;
        }
        let folder = format!("{}/", path.trim_end_matches('/'));
        if paths.clone().any(|p| p.starts_with(&folder)) {
            found.push(folder);
        } else if paths.clone().any(|p| p == path) {
            let end = path.rfind('/').unwrap_or_default();
            found.push(path[..=end].to_owned());
        }
    }
    found
}

/// Share of its score that a file keeps next to the named folders.
fn nearness(path: &str, folders: &[String]) -> f64 {
    let top = |p: &str| p.split_once('/').map(|(top, _)| top.to_owned());
    if folders.is_empty() || folders.iter().any(|f| path.starts_with(f.as_str())) {
        1.0
    } else if folders.iter().any(|f| top(f) == top(path)) {
        NEAR_FOLDER
    } else {
        FAR_FOLDER
    }
}

impl Topic {
    pub fn score(&self, file: &str) -> f64 {
        self.scores.get(file).copied().unwrap_or(0.0)
    }

    /// For each line of a text, which words of the question it has. A number says
    /// which of `words` it is.
    pub fn lines(&self, text: &str) -> Vec<(u32, usize)> {
        let mut known: HashMap<String, Option<usize>> = HashMap::new();
        let mut out = Vec::new();
        for (line, text) in (1..).zip(text.lines()) {
            split(text, |word| {
                let at = known.get(word).copied().unwrap_or_else(|| {
                    let stem = stem(word);
                    let at = self.words.iter().position(|(known, _)| *known == stem);
                    known.insert(word.to_owned(), at);
                    at
                });
                out.extend(at.map(|at| (line, at)));
            });
        }
        out
    }

    /// How much of the question the text of a symbol covers. `lines` are those of
    /// its file. A class of a thousand lines has every word, so length costs.
    pub fn covers_inside(&self, n: &Symbol, lines: &[(u32, usize)]) -> f64 {
        let end = n.detail.end_line;
        let from = lines.partition_point(|(line, _)| *line < n.line);
        let mut has = vec![false; self.words.len()];
        for (_, word) in lines[from..].iter().take_while(|(line, _)| *line <= end) {
            has[*word] = true;
        }
        let found = self.words.iter().zip(has).filter(|(_, has)| *has);
        let sum: f64 = found.map(|((_, rarity), _)| rarity).sum();
        let length = f64::from(end.saturating_sub(n.line) + 1);
        sum / (1.0 + length / INSIDE)
    }

    /// How much of the question a symbol covers with its name and comment.
    pub fn covers(&self, n: &Symbol) -> f64 {
        let name = stems_of(&n.name);
        let comment = n.detail.docstring.as_deref().map(stems_of);
        self.words
            .iter()
            .map(|(word, rarity)| {
                if name.contains(word) {
                    *rarity
                } else if comment.as_ref().is_some_and(|c| c.contains(word)) {
                    *rarity * 0.4
                } else {
                    0.0
                }
            })
            .sum()
    }
}

impl Catalog {
    /// Rank all files for a question by the words they share with it, and by the commits
    /// that share words with it.
    pub fn topic(
        &self,
        query: &str,
        history: Option<&History>,
        cancel: &AtomicBool,
    ) -> Result<Topic> {
        let stems = subject(query);
        if stems.is_empty() {
            return Ok(Topic::default());
        }
        let base = baseline(&self.snapshot.base, cancel)?;
        let own = match self.own_words.get() {
            Some(own) => own,
            None => {
                let mut builder = Builder::default();
                for path in &self.snapshot.replaced {
                    check(cancel)?;
                    if self.snapshot.files.contains_key(path) {
                        builder.file(path);
                        for n in self.in_file(path)? {
                            let comment = n.detail.docstring.as_deref();
                            let signature = n.detail.signature.as_deref();
                            builder.symbol(path, &n.kind, &n.name, comment, signature);
                        }
                    }
                }
                let mut words = builder.finish();
                if let Some(overlay) = &self.snapshot.overlay {
                    let db = overlay.db.lock().map_err(storage)?;
                    for path in &self.snapshot.replaced {
                        check(cancel)?;
                        // Only a file that is there has words.
                        if let Some(found) = bodies::own(&db, path).map_err(storage)? {
                            words.bodies.add(path, &found);
                        }
                    }
                }
                self.own_words.get_or_init(|| words)
            }
        };
        let changed: HashSet<&str> = self.snapshot.replaced.iter().map(String::as_str).collect();
        let total = self.files.len().max(1) as f64;
        let average = ((base.length + own.length) / total).max(1.0);
        let wide = ((base.bodies.length + own.bodies.length) / total).max(1.0);
        let mut sums: HashMap<&str, (f64, usize)> = HashMap::new();
        let mut words = Vec::new();
        for stem in &stems {
            let mut found: Vec<(&str, f64)> = Vec::new();
            for (side, masked) in [(&*base, true), (own, false)] {
                for p in side.postings.get(stem).into_iter().flatten() {
                    let (path, length) = &side.files[p.file as usize];
                    if masked && changed.contains(path.as_str()) {
                        continue;
                    }
                    let norm = 1.0 - LENGTH + LENGTH * f64::from(*length) / average;
                    let uses = f64::from(p.uses) / norm + f64::from(p.path);
                    found.push((path, uses / (uses + SATURATION)));
                }
            }
            let rare = rarity(total, found.len());
            let mut known = HashSet::new();
            for (path, uses) in found {
                let sum = sums.entry(path).or_default();
                sum.0 += rare * uses;
                sum.1 += 1;
                known.insert(path);
            }
            words.push((stem.clone(), rare));

            // Error messages, literals and comments inside of functions.
            let listed = match base.bodies.files.is_empty() {
                true => vec![],
                false => (self.snapshot.base).query(|db| bodies::files(db, stem))?,
            };
            let edited = own.bodies.uses.get(stem).map_or(&[][..], Vec::as_slice);
            let mut found: Vec<(&str, f64)> = Vec::new();
            for (side, list, masked) in [
                (&base.bodies, &listed[..], true),
                (&own.bodies, edited, false),
            ] {
                for (file, n) in list {
                    let Some((path, length)) = side.files.get(*file as usize) else {
                        continue;
                    };
                    if path.is_empty() || (masked && changed.contains(path.as_str())) {
                        continue;
                    }
                    let norm = 1.0 - BODY_LENGTH + BODY_LENGTH * f64::from(*length) / wide;
                    let uses = f64::from(*n) / norm;
                    found.push((path, uses / (uses + BODY_SATURATION)));
                }
            }
            let rare = rarity(total, found.len());
            for (path, uses) in found {
                let sum = sums.entry(path).or_default();
                sum.0 += BODY * rare * uses;
                sum.1 += usize::from(!known.contains(path));
            }
        }
        let tests = rank::words_about_tests(query);
        let aside = self.asks_for_aside(query);
        let folders = folders(query, self.files.iter().map(|f| f.path.as_str()));
        let place = |path: &str| {
            let mut share = nearness(path, &folders);
            if !tests && rank::is_test_file(path) {
                share *= TEST;
            }
            if !aside && self.aside.holds(path) {
                share *= TEST;
            }
            share
        };
        let mut scores: HashMap<&str, f64> = (sums.into_iter())
            .map(|(path, (score, count))| {
                let lone = count == 1 && stems.len() > 2;
                (path, score * if lone { LONE } else { 1.0 } * place(path))
            })
            .collect();
        let most = |scores: &mut dyn Iterator<Item = f64>| scores.fold(0.0, f64::max);
        let mut best = most(&mut scores.values().copied());
        if let Some(history) = history {
            let known: HashMap<&str, &str> = (self.files.iter())
                .filter(|f| !matches!(f.language.as_str(), "yaml" | "properties"))
                .map(|f| (f.path.as_str(), f.path.as_str()))
                .collect();
            let found: Vec<(&str, f64)> = (history.files(&stems).into_iter())
                .filter_map(|(path, score)| Some((*known.get(path)?, score * place(path))))
                .collect();
            let closest = most(&mut found.iter().map(|f| f.1));
            if closest > 0.0 {
                // Without a word in the code, the commits alone decide.
                let share = if best > 0.0 { HISTORY * best } else { 1.0 };
                best = best.max(share);
                for (path, score) in found {
                    *scores.entry(path).or_default() += share * score / closest;
                }
            }
        }
        let mut files: Vec<(String, f64)> = (scores.into_iter())
            .map(|(path, score)| (path.to_owned(), score))
            .collect();
        files.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        files.iter_mut().for_each(|f| f.1 /= best);
        Ok(Topic {
            scores: files.iter().cloned().collect(),
            words,
            files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_stem_per_word_family() {
        for family in [
            &["route", "routes", "router", "routing", "routed"][..],
            &["cookie", "cookies"],
            &["compile", "compiled", "compiler", "compiling"],
            &["verify", "verified", "verifies"],
            &["cache", "cached", "caches", "caching"],
            &["publish", "published", "publisher"],
            &["map", "mapped", "maps"][..2],
        ] {
            let first = stem(family[0]);
            for word in family {
                assert_eq!(stem(word), first, "{word}");
            }
        }
        assert_ne!(stem("speed"), stem("spe"));
        assert_eq!(stem("status"), "status");
        assert_eq!(stem("class"), "class");
    }

    #[test]
    fn columns_say_less_than_tables_and_fields_of_code() {
        let mut builder = Builder::default();
        for (path, kind) in [("a.sql", "struct"), ("b.sql", "field"), ("c.rs", "field")] {
            builder.symbol(path, kind, "invoice", None, None);
        }
        let words = builder.finish();
        let uses = |path: &str| {
            let file = words.files.iter().position(|f| f.0 == path).unwrap();
            let mut found = words.postings[&stem("invoice")].iter();
            found.find(|p| p.file as usize == file).unwrap().uses
        };
        assert_eq!(
            [uses("a.sql"), uses("b.sql"), uses("c.rs")],
            [1.0, COLUMN, 1.0]
        );
    }

    #[test]
    fn words_inside_of_a_symbol_count_by_its_length() {
        let topic = Topic {
            words: vec![("lock".into(), 2.0), ("wait".into(), 1.0)],
            ..Topic::default()
        };
        let lines = topic.lines("fn a() {\n  // waiting for locks\n}\nfn b() { lock() }\n");
        assert_eq!(lines, [(2, 1), (2, 0), (4, 0)]);
        let covers = |line, end_line| {
            let detail = super::super::Detail {
                end_line,
                ..Default::default()
            };
            let symbol = Symbol {
                id: String::new(),
                kind: "function".into(),
                name: "a".into(),
                file: "a.rs".into(),
                line,
                column: 0,
                detail,
            };
            topic.covers_inside(&symbol, &lines)
        };
        assert!(covers(1, 3) > covers(4, 4) && covers(4, 4) > 1.9);
        assert_eq!(covers(3, 3), 0.0);
        assert!(covers(1, 600) < 0.3);
    }

    #[test]
    fn splits_names_and_questions() {
        let mut words = Vec::new();
        split("getHTTPServer2_url größe x9 2fa", |w| {
            words.push(w.to_owned())
        });
        assert_eq!(
            words,
            ["get", "http", "server2", "url", "größe", "x9", "fa"]
        );
        assert_eq!(
            subject("How does the Router compile its routes?"),
            ["rout", "compil"]
        );
        assert!(subject("how does it work").is_empty());
        assert_eq!(
            subject("Don't we'll it’s the user's cache, isn’t 'don' a name?"),
            [stem("user"), stem("cache"), stem("don"), stem("name")]
        );
    }

    #[test]
    fn a_path_in_a_question_favours_its_folder() {
        let paths = [
            "old/watcher.ts",
            "new/watch/mod.rs",
            "new/view.rs",
            "top.rs",
        ];
        let named = |query: &str| folders(query, paths.into_iter());
        assert_eq!(named("how does `new/watch` notice edits?"), ["new/watch/"]);
        assert_eq!(named("who watches in new/?"), ["new/"]);
        assert_eq!(named("what does .\\new\\view.rs do"), ["new/"]);
        assert!(named("read and/or write the new watcher in top.rs").is_empty());
        let folders = named("how does new/watch notice edits");
        let near: Vec<_> = paths.iter().map(|p| nearness(p, &folders)).collect();
        assert_eq!(near, [FAR_FOLDER, 1.0, NEAR_FOLDER, FAR_FOLDER]);
        assert_eq!(nearness("old/watcher.ts", &[]), 1.0);
    }

    #[test]
    fn path_words_and_rare_words_count() {
        let mut b = Builder::default();
        b.symbol("server/main.rs", "function", "serve", None, None);
        b.symbol(
            "cli/list.rs",
            "function",
            "server",
            Some("Lists servers."),
            None,
        );
        b.symbol("cli/list.rs", "import", "ignored", None, None);
        let words = b.finish();
        let hits = &words.postings["serv"];
        assert_eq!(hits.len(), 2);
        let main = hits
            .iter()
            .find(|p| words.files[p.file as usize].0 == "server/main.rs");
        assert_eq!(main.map(|p| (p.uses, p.path)), Some((1.0, 2.0)));
        assert!(!words.postings.contains_key("ignor"));
    }

    #[test]
    fn parts_give_the_words_of_the_whole() {
        let nodes = [
            ("a/one.rs", "parse", Some("Reads a file.")),
            ("a/two.rs", "write", None),
            ("a/two.rs", "write_file", Some("Writes a file.")),
            ("b/three.rs", "parser", None),
        ];
        let words = |nodes: &[(&str, &str, Option<&str>)]| {
            let mut b = Builder::default();
            for (path, name, comment) in nodes {
                b.symbol(path, "function", name, *comment, None);
            }
            b.finish()
        };
        let list = |words: Words| {
            let file = |p: &Posting| (words.files[p.file as usize].clone(), p.uses, p.path);
            let mut all: Vec<_> = (words.postings.iter())
                .map(|(stem, list)| {
                    let mut list: Vec<_> = list.iter().map(file).collect();
                    list.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    (stem.clone(), list)
                })
                .collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            (all, words.length)
        };
        // The second file is in two parts.
        let parts = vec![words(&nodes[..2]), words(&nodes[2..]), words(&[])];
        assert_eq!(list(merge(parts)), list(words(&nodes)));
    }

    #[test]
    fn heads_of_sql_statements_count() {
        let mut b = Builder::default();
        let head = Some("create table orders");
        b.symbol("schema/001.sql", "struct", "orders", None, head);
        b.symbol("schema/001.sql", "field", "price", None, Some("price int"));
        b.symbol("src/a.rs", "struct", "orders", None, head);
        let words = b.finish();
        assert_eq!(words.postings["tabl"].len(), 1);
        assert_eq!(words.postings["creat"].len(), 1);
        assert_eq!(words.postings["sql"].len(), 1);
        assert!(!words.postings.contains_key("int"));
    }
}
