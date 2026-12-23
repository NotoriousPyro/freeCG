// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration of SQL a name means.
//!
//! A project can declare a table once per dialect, per test and per migration. The files
//! nearest to the use count, its own file first. Migrations are run in the order of their
//! numbers, so the declaration that is left at the end counts. Where two are left, there
//! is no link.

use super::{list, Hit};
use crate::files::{FastMap, Files};
use crate::value::Value;
use std::cmp::Ordering;

/// More events of one name than this are test data, and looking through them costs time.
const MANY: usize = 512;
/// The same for functions that share a name.
const OVERLOADS: usize = 64;

/// Something that happens to a name in a file.
struct Event<'a> {
    file: usize,
    /// Its place among all events of the name in the file.
    turn: usize,
    what: &'a str,
    kind: &'a str,
    schema: Option<&'a str>,
    database: Option<&'a str>,
    node: Option<&'a Value>,
    args: Option<(u64, u64)>,
    types: Option<&'a str>,
    undoes: bool,
    soft: bool,
    /// The name before, and how much had happened to it.
    old: Option<(&'a str, usize)>,
}

/// What the site says about a name.
#[derive(Clone, Copy)]
struct Wanted<'s> {
    want: &'s str,
    schema: Option<&'s str>,
    path: Option<&'s str>,
    near: Option<&'s str>,
    args: Option<u64>,
}

pub(super) struct Index<'a> {
    paths: Vec<&'a str>,
    /// By name, in the order of files and places.
    events: FastMap<&'a str, Vec<Event<'a>>>,
}

/// Whether the name means nothing after it.
fn gone(event: &Event) -> bool {
    matches!(event.what, "drop" | "rename")
}

fn everybody(schema: &str) -> bool {
    matches!(schema, "public" | "dbo" | "main")
}

impl Wanted<'_> {
    fn kind(&self, event: &Event) -> bool {
        match self.want {
            "table" => event.kind == "table",
            "call" => event.kind == "call",
            "either" => matches!(event.kind, "table" | "call"),
            "type" => matches!(event.kind, "type" | "table"),
            _ => matches!(event.kind, "sequence" | "table"),
        }
    }

    fn schema(&self, event: &Event) -> bool {
        match (self.schema, event.schema) {
            (Some(own), Some(other)) => own == other,
            (Some(own), None) => everybody(own) || event.database == Some(own),
            (None, _) => true,
        }
    }

    fn fits(&self, event: &Event) -> bool {
        match (self.args, event.args) {
            (Some(n), Some((least, most))) => (least..=most).contains(&n),
            _ => true,
        }
    }
}

/// Text and numbers of a part of a path in turn.
fn compare(a: &str, b: &str) -> Ordering {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let (mut a, mut b) = (a, b);
    loop {
        let (n, m) = (digits(a), digits(b));
        if n > 0 && m > 0 {
            let (x, y) = (
                a[..n].trim_start_matches('0'),
                b[..m].trim_start_matches('0'),
            );
            let order = x.len().cmp(&y.len()).then(x.cmp(y));
            if order.is_ne() {
                return order;
            }
            (a, b) = (&a[n..], &b[m..]);
            continue;
        }
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        if x != y {
            return x.cmp(&y);
        }
        (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
    }
}

/// Whether a file or folder has the number of a migration.
fn numbered(part: &str) -> bool {
    let part = part.strip_prefix(['v', 'V']).unwrap_or(part);
    let rest = part.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < part.len() && !rest.starts_with(char::is_alphabetic)
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let own = files.iter().filter(|(_, file)| file["sql"].is_array());
        let own: Vec<(&'a str, &'a Value)> = own.collect();
        let mut events: FastMap<&'a str, Vec<Event<'a>>> = FastMap::default();
        for (at, (_, file)) in own.iter().enumerate() {
            let mut turns: FastMap<&str, usize> = FastMap::default();
            for event in list(&file["sql"]) {
                let Some(name) = event[3].as_str() else {
                    continue;
                };
                let mut next = |name| {
                    let turn = turns.entry(name).or_default();
                    *turn += 1;
                    *turn - 1
                };
                let new = |what, turn, old| Event {
                    file: at,
                    turn,
                    what,
                    kind: event[1].as_str().unwrap_or_default(),
                    schema: event[2].as_str(),
                    database: event[11].as_str(),
                    node: event[4]
                        .as_u64()
                        .map(|n| &file["nodes"][n as usize])
                        .filter(|_| what == "new"),
                    args: event[5].as_u64().zip(event[6].as_u64()),
                    types: event[7].as_str(),
                    undoes: event[8] == true,
                    soft: event[9] == true,
                    old,
                };
                let what = event[0].as_str().unwrap_or_default();
                let turn = next(name);
                if let Some(to) = event[10].as_str() {
                    let renamed = new("renamed", next(to), Some((name, turn)));
                    events.entry(to).or_default().push(renamed);
                }
                events.entry(name).or_default().push(new(what, turn, None));
            }
        }
        Self {
            paths: own.iter().map(|(path, _)| *path).collect(),
            events,
        }
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let wanted = Wanted {
            want: site["want"].as_str()?,
            schema: site["schema"].as_str(),
            path: site["path"].as_str(),
            near: site["near"].as_str(),
            args: site["args"].as_u64(),
        };
        let name = site["referenceName"].as_str()?;
        let node = self.find(path, name, wanted, site["turn"].as_u64(), 3)?;
        // A file that names its own tables says nothing new.
        let whole = site["fromNodeId"]
            .as_str()
            .is_some_and(|id| id.starts_with("file:"));
        if whole && node["filePath"] == path {
            return None;
        }
        Some(Hit::qualified(node))
    }

    fn find(
        &self,
        path: &str,
        name: &str,
        wanted: Wanted,
        turn: Option<u64>,
        depth: usize,
    ) -> Option<&'a Value> {
        let all = self.events.get(name)?;
        let file = self.paths.partition_point(|p| *p < path);
        let own = self.paths.get(file) == Some(&path);
        let from = all.partition_point(|e| e.file < file);
        if own {
            let to = all.partition_point(|e| e.file <= file);
            if to - from > MANY {
                return None;
            }
            if let Some(found) = self.pick(path, &all[from..to], wanted, turn, depth) {
                return found;
            }
        }
        // Files are in the order of their paths, so those of a folder are neighbours.
        let mut folder = path;
        loop {
            folder = folder.rfind('/').map_or("", |at| &folder[..at]);
            let prefix = if folder.is_empty() {
                String::new()
            } else {
                format!("{folder}/")
            };
            let before = |e: &Event| {
                let path = self.paths[e.file];
                path < prefix.as_str()
            };
            let start = all.partition_point(before);
            let rest = &all[start..];
            let count = rest.partition_point(|e| self.paths[e.file].starts_with(&prefix));
            if count > MANY {
                return None;
            }
            if let Some(found) = self.pick(path, &rest[..count], wanted, None, depth) {
                return found;
            }
            if folder.is_empty() {
                return None;
            }
        }
    }

    /// The declaration that a group of files leaves behind. The outer value is None if the
    /// group does not declare the name.
    fn pick(
        &self,
        path: &str,
        events: &[Event<'a>],
        wanted: Wanted,
        turn: Option<u64>,
        depth: usize,
    ) -> Option<Option<&'a Value>> {
        let known = |e: &&Event<'a>| wanted.kind(e) && wanted.schema(e);
        let declares = |e: &Event| matches!(e.what, "new" | "renamed") && wanted.fits(e);
        let mut own: Vec<&Event<'a>> = events.iter().filter(known).collect();
        if !own.iter().any(|e| declares(e)) {
            return None;
        }
        // What undoes a migration counts only if nothing else declares the name.
        if own.iter().any(|e| declares(e) && !e.undoes) {
            own.retain(|e| !e.undoes);
        }
        if wanted.schema.is_none() {
            self.schemas(&mut own, wanted)?;
        }
        let several = own.windows(2).any(|w| w[0].file != w[1].file);
        if several && !self.order(path, &mut own) {
            let mut files = own.iter().filter(|e| declares(e)).map(|e| e.file);
            let first = files.next()?;
            if files.any(|f| f != first) {
                return Some(None);
            }
            own.retain(|e| e.file == first);
        }
        if let Some(turn) = turn {
            let before = own.partition_point(|e| (e.turn as u64) < turn);
            let left = self.left(&own[..before], wanted);
            if !left.is_empty() {
                return Some(self.only(path, &left, wanted, depth));
            }
            // It is declared below its use.
            if let Some(next) = own[before..].iter().find(|e| declares(e)) {
                return Some(self.only(path, &[next], wanted, depth));
            }
        }
        let mut left = self.left(&own, wanted);
        if left.is_empty() {
            // Removed at the end, but it was there.
            let new = own.iter().copied();
            let new: Vec<_> = new.filter(|e| !gone(e)).collect();
            left = self.left(&new, wanted);
        }
        Some(self.only(path, &left, wanted, depth))
    }

    /// Keep one schema for a name without one.
    fn schemas(&self, own: &mut Vec<&Event<'a>>, wanted: Wanted) -> Option<()> {
        let common = |e: &Event| e.schema.is_none_or(everybody);
        let fits = |own: &[&Event], schema: Option<&str>| {
            own.iter()
                .any(|e| !gone(e) && e.schema == schema && wanted.fits(e))
        };
        if let Some(path) = wanted.path.filter(|path| fits(own, Some(path))) {
            own.retain(|e| e.schema == Some(path));
            return Some(());
        }
        let near = wanted.near.filter(|near| fits(own, Some(near)));
        let usual = own.iter().any(|e| common(e) && !gone(e) && wanted.fits(e));
        match near {
            Some(near) if !usual || everybody(near) => own.retain(|e| e.schema == Some(near)),
            // Both can be meant.
            Some(_) => own.clear(),
            None if usual => own.retain(|e| common(e)),
            None => {
                let mut schemas = own.iter().filter(|e| !gone(e)).map(|e| e.schema);
                let first = schemas.next()?;
                if schemas.any(|s| s != first) {
                    own.clear();
                }
            }
        }
        Some(())
    }

    /// Put events of several files in the order of their numbers, if they have some.
    fn order(&self, path: &str, own: &mut Vec<&Event<'a>>) -> bool {
        let first = self.paths[own[0].file];
        let last = self.paths[own[own.len() - 1].file];
        // Paths are in order, so what the ends share all of them share.
        let shared = first
            .bytes()
            .zip(last.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let shared = first.as_bytes()[..shared]
            .iter()
            .rposition(|c| *c == b'/')
            .map_or(0, |at| at + 1);
        let part = |file: usize| {
            let rest = &self.paths[file][shared..];
            rest.split('/').next().unwrap_or(rest)
        };
        if !own.iter().all(|e| numbered(part(e.file))) {
            // A migration does not mean the schema file beside it.
            let own_part = path
                .get(shared..)
                .filter(|_| path.starts_with(&first[..shared]));
            let own_part = own_part.and_then(|p| p.split('/').next());
            if !own_part.is_some_and(numbered) || !own.iter().any(|e| numbered(part(e.file))) {
                return false;
            }
            own.retain(|e| numbered(part(e.file)));
        }
        own.sort_by(|a, b| {
            compare(&self.paths[a.file][shared..], &self.paths[b.file][shared..])
                .then(a.file.cmp(&b.file))
                .then(a.turn.cmp(&b.turn))
        });
        true
    }

    /// Declarations that are left after all events, one per list of argument types.
    fn left<'e>(&self, own: &[&'e Event<'a>], wanted: Wanted) -> Vec<&'e Event<'a>> {
        let mut left: Vec<&Event<'a>> = Vec::new();
        for event in own {
            match event.what {
                "new" | "renamed" => {
                    let same = left.iter().position(|e| {
                        e.types.is_none() || event.types.is_none() || e.types == event.types
                    });
                    match same {
                        // `IF NOT EXISTS` changes nothing then.
                        Some(_) if event.soft => {}
                        Some(at) => left[at] = event,
                        None if left.len() < OVERLOADS => left.push(event),
                        None => {}
                    }
                }
                "drop" => left.retain(|e| match (event.args, e.args) {
                    (Some((n, _)), Some((_, most))) => n != most,
                    _ => false,
                }),
                "rename" => left.clear(),
                _ => {}
            }
        }
        left.retain(|e| wanted.fits(e));
        left
    }

    fn only(
        &self,
        path: &str,
        left: &[&Event<'a>],
        wanted: Wanted,
        depth: usize,
    ) -> Option<&'a Value> {
        let [only] = left else { return None };
        let Some((old, turn)) = only.old else {
            return only.node;
        };
        // Before it had its new name, it was declared in the same file or an earlier one.
        let path = self.paths.get(only.file).copied().unwrap_or(path);
        let depth = depth.checked_sub(1)?;
        self.find(path, old, wanted, Some(turn as u64), depth)
    }
}

#[cfg(test)]
mod tests;
