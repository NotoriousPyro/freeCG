// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! COBOL program and paragraph calls, and COPY / EXEC SQL INCLUDE members.
use super::{ranking, Hit, Names};
use crate::value::Value;
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(super) struct Copybooks<'a>(BTreeMap<String, Vec<&'a Value>>);

impl<'a> Copybooks<'a> {
    pub(super) fn new(names: &Names<'a>) -> Self {
        let mut index = Self::default();
        let copies = names.values().flatten().copied();
        let mut copies: Vec<_> = copies.filter(|n| n["kind"] == "file").collect();
        // Equal ranks keep the order of the spelling.
        copies.sort_by_key(|n| n["name"].as_str());
        for node in copies {
            let Some(path) = node["filePath"].as_str() else {
                continue;
            };
            let Some(stem) = Path::new(path).file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            index
                .0
                .entry(stem.to_ascii_lowercase())
                .or_default()
                .push(node);
        }
        index
    }

    fn member(&self, from: &str, name: &str) -> Option<Hit<'a>> {
        let candidates = self.0.get(&name.to_ascii_lowercase())?;
        let dir = Path::new(from).parent();
        let mut best = None;
        let mut score = 0;
        for &node in candidates {
            let path = Path::new(node["filePath"].as_str()?);
            let ext = path.extension()?.to_str()?;
            let priority = if ext.eq_ignore_ascii_case("cpy") {
                4
            } else {
                2
            };
            let rank = priority + usize::from(path.parent() == dir);
            if rank > score {
                best = Some(node);
                score = rank
            }
        }
        best.map(Hit::imported)
    }

    pub(super) fn resolve(&self, names: &Names<'a>, path: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        match site["referenceKind"].as_str()? {
            "imports" => self.member(path, name),
            "calls" | "references" => {
                let candidates = names.get(name)?;
                let (node, confidence) = ranking::choose(path, "cobol", site, candidates)?;
                Some(Hit {
                    node,
                    confidence,
                    strategy: "exact-match",
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;
    #[test]
    fn copy_prefers_copybooks_then_the_same_directory() {
        let program = json!({"kind":"file","filePath":"app/item.cbl"});
        let other = json!({"kind":"file","filePath":"lib/item.cpy"});
        let local = json!({"kind":"file","filePath":"app/ITEM.CPY"});
        let mut files =
            Names::from_iter([("item.cbl", vec![&program]), ("item.cpy", vec![&other])]);
        let index = Copybooks::new(&files);
        assert_eq!(index.member("app/main.cbl", "ITEM").unwrap().node, &other);
        files.slot("ITEM.CPY").push(&local);
        let index = Copybooks::new(&files);
        assert_eq!(index.member("app/main.cbl", "Item").unwrap().node, &local);
        assert!(index.member("app/main.cbl", "other").is_none());
    }
}
