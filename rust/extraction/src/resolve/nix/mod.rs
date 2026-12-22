// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Nix resolution, following `src/resolution`: static path imports name files,
//! and a call only links to a binding in its own file. Nix has no ambient
//! cross-file namespace, but the reference ranks every declaration first and
//! then rejects a foreign winner, so a miss never retries within the file.
use super::{nodes, ranking, Files, Hit};
use crate::value::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Index<'a> {
    /// Non-import declarations by name, in path then extraction order.
    names: BTreeMap<&'a str, Vec<&'a Value>>,
    /// Functions by lowercased name, for the last-resort fuzzy match.
    lower: BTreeMap<String, Vec<&'a Value>>,
    file_names: BTreeSet<&'a str>,
}

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let mut index = Self {
            names: BTreeMap::new(),
            lower: BTreeMap::new(),
            file_names: BTreeSet::new(),
        };
        for node in files.values().flat_map(nodes) {
            let Some(name) = node["name"].as_str() else {
                continue;
            };
            if node["kind"] == "file" {
                index.file_names.insert(name);
            }
            if node["language"] != "nix" || node["kind"] == "import" {
                continue;
            }
            index.names.entry(name).or_default().push(node);
            if node["kind"] == "function" {
                index
                    .lower
                    .entry(name.to_lowercase())
                    .or_default()
                    .push(node);
            }
        }
        index
    }

    /// `path` is the reference site's repository-relative file.
    pub(super) fn resolve(&self, files: &'a Files, path: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        match site["referenceKind"].as_str()? {
            "imports" => import(files, path, name),
            "calls" => self.call(files, path, site, name),
            _ => None,
        }
    }

    fn call(&self, files: &Files, path: &str, site: &Value, name: &str) -> Option<Hit<'a>> {
        // `lib.nix` is also a file name. The reference's path matcher claims
        // it before any symbol, and a file is never a callee here.
        if self.file_names.contains(name) {
            return None;
        }
        let local = |node: &&Value| node["filePath"] == path;
        let pool = self.names.get(name).map_or(&[][..], Vec::as_slice);

        if name.contains('.') {
            let mut qualified = pool
                .iter()
                .copied()
                .filter(|n| n["qualifiedName"] == name)
                .peekable();
            if let Some(&first) = qualified.peek() {
                let node = match qualified.clone().nth(1) {
                    None => Some(first).filter(local),
                    Some(_) => qualified.find(local),
                };
                return node.map(Hit::qualified);
            }
        }

        let candidates: Vec<_> = pool
            .iter()
            .copied()
            .filter(|n| super::reachable(files, path, site, n))
            .collect();
        if let Some((node, confidence)) = ranking::choose(path, "nix", site, &candidates) {
            return Some(node).filter(local).map(|node| Hit {
                node,
                strategy: "exact-match",
                confidence,
            });
        }

        let node = super::unique(self.lower.get(&name.to_lowercase())?.iter().copied())?;
        Some(node).filter(local).map(|node| Hit {
            node,
            strategy: "fuzzy",
            confidence: 0.5,
        })
    }
}

/// `import ./x`, `callPackage ./x { }` and literal `imports` / `modules` entries.
/// Anything else (channels, variables, interpolation) is dynamic.
fn import<'a>(files: &'a Files, path: &str, spec: &str) -> Option<Hit<'a>> {
    let dynamic = |c: char| c.is_whitespace() || "{}()[];\"'<>$".contains(c);
    if !(spec.starts_with("./") || spec.starts_with("../")) || spec.contains(dynamic) {
        return None;
    }
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop();
    for part in spec.split('/') {
        match part {
            "" | "." => (),
            // A source escaping the repository matches no project file.
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    let base = parts.join("/");
    if base.is_empty() {
        // The reference builds "/default.nix" for the root, which matches nothing.
        return None;
    }
    // EXTENSION_RESOLUTION.nix first, then the path as written.
    let target = [".nix", "/default.nix", ""]
        .iter()
        .find_map(|suffix| files.get(&format!("{base}{suffix}")))?;
    nodes(target)
        .find(|n| n["kind"] == "file")
        .map(Hit::imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    fn file(path: &str, decls: &[(&str, &str)]) -> (String, Value) {
        let name = path.rsplit('/').next().unwrap();
        let mut list = vec![
            json!({"id":format!("file:{path}"),"kind":"file","name":name,
                "language":"nix","filePath":path}),
        ];
        list.extend(decls.iter().map(|(kind, qualified)| {
            let name = qualified.rsplit("::").next().unwrap();
            json!({"id":format!("{path}:{qualified}"),"kind":kind,"name":name,
                "qualifiedName":qualified,"language":"nix","filePath":path,
                "startLine":1,"endLine":9})
        }));
        (path.into(), json!({ "nodes": list }))
    }

    fn target(files: &Files, path: &str, kind: &str, name: &str) -> Option<(String, f64)> {
        let site = json!({"referenceKind":kind,"referenceName":name,"line":2});
        let hit = Index::new(files).resolve(files, path, &site)?;
        Some((hit.node["id"].as_str()?.to_owned(), hit.confidence))
    }

    #[test]
    fn static_imports_name_files() {
        let files: Files = [
            file("a/main.nix", &[]),
            file("a/x.nix", &[]),
            file("a/x/default.nix", &[]),
            file("a/dir/default.nix", &[]),
            file("b.json", &[]),
            file("default.nix", &[]),
        ]
        .into_iter()
        .collect();
        let get = |spec| target(&files, "a/main.nix", "imports", spec).map(|t| t.0);
        assert_eq!(get("./x").as_deref(), Some("file:a/x.nix"));
        assert_eq!(get("./x.nix").as_deref(), Some("file:a/x.nix"));
        assert_eq!(get("./dir").as_deref(), Some("file:a/dir/default.nix"));
        assert_eq!(get("./dir/").as_deref(), Some("file:a/dir/default.nix"));
        assert_eq!(get("../b.json").as_deref(), Some("file:b.json"));
        for spec in [
            "..",
            "../.",
            "../../b.json",
            "<nixpkgs>",
            "./${x}",
            "./none",
        ] {
            assert_eq!(get(spec), None, "{spec}");
        }
    }

    #[test]
    fn calls_stay_in_their_file() {
        let mut files: Files = [
            file(
                "a.nix",
                &[
                    ("function", "f"),
                    ("function", "lib.g"),
                    ("function", "outer"),
                    ("function", "outer::inner"),
                ],
            ),
            file("b.nix", &[("function", "far")]),
        ]
        .into_iter()
        .collect();
        let get = |files: &Files, name| target(files, "a.nix", "calls", name);
        assert_eq!(get(&files, "f"), Some(("a.nix:f".into(), 0.9)));
        assert_eq!(get(&files, "lib.g"), Some(("a.nix:lib.g".into(), 0.95)));
        assert_eq!(get(&files, "far"), None);
        // Line 2 is inside `outer`; from another file the nested name is
        // lexically unreachable.
        assert_eq!(
            get(&files, "inner"),
            Some(("a.nix:outer::inner".into(), 0.9))
        );
        assert_eq!(get(&files, "F"), Some(("a.nix:f".into(), 0.5)));
        assert_eq!(target(&files, "b.nix", "calls", "f"), None);
        files.extend([file("c.nix", &[("function", "f")])]);
        assert_eq!(get(&files, "f"), Some(("a.nix:f".into(), 0.4)));
    }
}
