// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which definition a name of Emacs Lisp means.
//!
//! Emacs has one table for the functions of all files and one for the variables. A name means
//! the definition of the same file, of the file that `declare-function` or `autoload` names,
//! or of a file that this one requires. After that it means one of the project if only one
//! file has it and the name begins like that file, as names of a package do. Where two fit in
//! one place there is no link.

use super::{list, loads::Loads, unique, Hit};
use crate::elisp::{prefixed, stem};
use crate::files::{FastMap, Files};
use crate::value::Value;

/// What `functions` rows say in third place.
const GENERIC: u64 = 1;
const METHOD: u64 = 2;
const MACRO: u64 = 3;

struct Row<'a> {
    file: usize,
    node: &'a Value,
    what: u64,
    /// For a macro which arguments it evaluates, for a function which ones are functions.
    takes: &'a Value,
}

type Table<'a> = FastMap<&'a str, Vec<Row<'a>>>;

#[derive(Default)]
pub(super) struct Index<'a> {
    at: FastMap<&'a str, usize>,
    files: Vec<(&'a str, &'a Value, &'a Value)>,
    functions: Table<'a>,
    variables: Table<'a>,
    types: Table<'a>,
    faces: Table<'a>,
    groups: Table<'a>,
    features: FastMap<&'a str, Vec<usize>>,
    loads: Loads,
}

fn test(path: &str) -> bool {
    let words = |part: &str| part.split(['-', '_']).any(|w| w == "test" || w == "tests");
    path.split('/')
        .any(|part| words(part.trim_end_matches(".el")))
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self::default();
        let mut facts = Vec::new();
        for (path, file) in files.iter() {
            let own = &file["elisp"];
            if !own.is_object() {
                continue;
            }
            let at = index.files.len();
            index.at.insert(path, at);
            index.files.push((path, &file["nodes"][0], own));
            facts.push(own);
            let tables = [
                ("functions", &mut index.functions),
                ("variables", &mut index.variables),
                ("types", &mut index.types),
                ("faces", &mut index.faces),
                ("groups", &mut index.groups),
            ];
            for (key, table) in tables {
                for row in list(&own[key]) {
                    if let (Some(name), Some(node)) = (row[0].as_str(), row[1].as_u64()) {
                        table.entry(name).or_default().push(Row {
                            file: at,
                            node: &file["nodes"][node as usize],
                            what: row[2].as_u64().unwrap_or_default(),
                            takes: &row[3],
                        });
                    }
                }
            }
            let provided = list(&own["provides"]).filter_map(Value::as_str);
            let mut named: Vec<_> = provided.chain([stem(path)]).collect();
            named.sort_unstable();
            named.dedup();
            for feature in named {
                index.features.entry(feature).or_default().push(at);
            }
        }
        index.loads = Loads::new(index.files.len());
        for (at, own) in facts.iter().enumerate() {
            for feature in list(&own["loads"]).filter_map(Value::as_str) {
                if let Some(found) = index.feature(at, feature) {
                    index.loads.add(at, found);
                }
            }
        }
        index
    }

    /// The file that provides a feature. One in the same folder comes first.
    fn feature(&self, from: usize, name: &str) -> Option<usize> {
        let name = name.rsplit('/').next()?;
        let name = name.strip_suffix(".el").unwrap_or(name);
        let all = self.features.get(name)?;
        let folder = |at: usize| crate::sheet::folder(self.files[at].0);
        unique(all.iter().copied())
            .or_else(|| unique(all.iter().copied().filter(|f| folder(*f) == folder(from))))
            .or_else(|| {
                unique(
                    all.iter()
                        .copied()
                        .filter(|f| stem(self.files[*f].0) == name),
                )
            })
    }

    /// The one definition of rows in one file. A generic function stands for its methods,
    /// and without it the first method does.
    fn one<'r>(rows: &[&'r Row<'a>]) -> Option<&'r Row<'a>> {
        let generic = unique(rows.iter().copied().filter(|r| r.what == GENERIC));
        let methods = rows.iter().all(|r| r.what == METHOD);
        generic
            .or_else(|| unique(rows.iter().copied().filter(|r| r.what != METHOD)))
            .or_else(|| rows.first().copied().filter(|_| methods))
    }

    fn find<'r>(
        &'r self,
        table: &'r Table<'a>,
        from: usize,
        name: &str,
        bound: bool,
    ) -> Option<&'r Row<'a>> {
        let mut all = &table.get(name)?[..];
        // Methods alone can belong to a generic function of a library.
        let outside = |r: &Row| r.what == METHOD && !prefixed(name, self.files[r.file].0);
        if all.iter().all(outside) {
            all = &[];
        }
        let own: Vec<_> = all.iter().filter(|r| r.file == from).collect();
        // A method can belong to a generic function that a loaded file has.
        let methods = all.iter().all(|r| r.what == METHOD);
        if !own.is_empty() && (methods || own.iter().any(|r| r.what != METHOD)) {
            return Self::one(&own);
        }
        let facts = self.files[from].2;
        let declared = list(&facts["declared"]).filter(|d| d[0] == name);
        let declared: Vec<_> = declared
            .filter_map(|d| self.feature(from, d[1].as_str()?))
            .collect();
        for file in declared {
            let rows: Vec<_> = all.iter().filter(|r| r.file == file).collect();
            if let Some(found) = Self::one(&rows) {
                return Some(found);
            }
        }
        let loaded = self.loads.loaded(from);
        let near: Vec<_> = all.iter().filter(|r| loaded.contains(&r.file)).collect();
        let alone = |rows: &[&'r Row<'a>]| {
            let first = rows
                .iter()
                .find(|r| r.what != METHOD)
                .or(rows.first())?
                .file;
            let same = rows
                .iter()
                .filter(|r| r.what != METHOD)
                .all(|r| r.file == first);
            let rows: Vec<_> = rows.iter().copied().filter(|r| r.file == first).collect();
            Self::one(&rows).filter(|_| same)
        };
        if !near.is_empty() {
            return alone(&near);
        }
        // A name that `let` binds is only the global one if Emacs knows that by then.
        if bound && list(&facts["special"]).all(|s| s != name) {
            return None;
        }
        let fits = |r: &&Row| {
            let path = self.files[r.file].0;
            prefixed(name, path) && !test(path)
        };
        alone(&all.iter().filter(fits).collect::<Vec<_>>())
    }

    /// Whether the macros around a use evaluate the argument in which it stands.
    fn evaluated(&self, from: usize, context: u64) -> bool {
        let contexts = &self.files[from].2["contexts"];
        let (mut chain, mut at) = (Vec::new(), context);
        while at > 0 {
            let row = &contexts[at as usize - 1];
            chain.push(row);
            at = row[2].as_u64().unwrap_or_default();
        }
        // The shape of the list around, if it is no code.
        let mut shape: Option<&Value> = None;
        let nothing = Value::from(0u64);
        for row in chain.into_iter().rev() {
            let (Some(name), Some(at)) = (row[0].as_str(), row[1].as_u64()) else {
                return false;
            };
            let (rows, at) = match shape {
                // The head of a list that is no call is its first part.
                Some(rows) => (rows, at as usize + 1),
                None => match self.find(&self.functions, from, name, false) {
                    Some(row) if row.what == MACRO => (row.takes, at as usize),
                    _ => continue,
                },
            };
            let Some((more, parts)) = rows.as_array().and_then(|r| r.split_last()) else {
                return false;
            };
            let last = parts.last().filter(|_| *more == true);
            let part = parts.get(at).or(last).unwrap_or(&nothing);
            if part.is_array() {
                shape = Some(part);
            } else if *part == 1 {
                shape = None;
            } else {
                return false;
            }
        }
        shape.is_none()
    }

    /// Whether a function of the project takes a function as this argument.
    fn takes(&self, from: usize, name: &str, at: u64) -> bool {
        let Some(row) = self.find(&self.functions, from, name, false) else {
            return false;
        };
        let at = at as i64;
        row.what != MACRO
            && list(row.takes).filter_map(Value::as_i64).any(|p| {
                if p < 0 {
                    at >= -1 - p
                } else {
                    at == p
                }
            })
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let from = *self.at.get(path)?;
        let name = site["referenceName"].as_str()?;
        let bound = site["let"] == true;
        let want = site["want"].as_str()?;
        let node = match want {
            "function" => self.find(&self.functions, from, name, bound)?.node,
            "variable" => self.find(&self.variables, from, name, bound)?.node,
            "type" => self.find(&self.types, from, name, bound)?.node,
            "face" => self.find(&self.faces, from, name, bound)?.node,
            "group" => self.find(&self.groups, from, name, bound)?.node,
            "generic" => {
                let row = self.find(&self.functions, from, name, bound)?;
                (row.what == GENERIC).then_some(row.node)?
            }
            _ => {
                let found = self.feature(from, name)?;
                self.files.get(found).filter(|_| found != from)?.1
            }
        };
        if let Some(context) = site["in"].as_u64() {
            if !self.evaluated(from, context) {
                return None;
            }
        }
        let asks = &site["takes"];
        if asks.is_array() && !self.takes(from, asks[0].as_str()?, asks[1].as_u64()?) {
            return None;
        }
        Some(Hit::qualified(node))
    }
}

#[cfg(test)]
mod tests;
