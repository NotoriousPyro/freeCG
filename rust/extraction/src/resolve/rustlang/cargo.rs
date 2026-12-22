// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What `Cargo.toml` says about crates: their names, root files and dependencies.
//!
//! `file["cargo"]` has `name`, `lib` as (name, path), `roots` with the paths of other
//! targets, and `deps` and `shared` (those of a workspace) as rows of (name in the code,
//! package, path, taken from the workspace).

use super::{directory, join, rows, text, Files};
use crate::value::{json, Value};
use std::collections::HashMap;

pub(super) fn is_manifest(path: &str) -> bool {
    path == "Cargo.toml" || path.ends_with("/Cargo.toml")
}

/// A line without its comment.
fn code(line: &str) -> &str {
    let mut quote = None;
    for (at, c) in line.char_indices() {
        match (quote, c) {
            (None, '#') => return line[..at].trim(),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
    }
    line.trim()
}

fn quoted(value: &str) -> Option<&str> {
    let value = value.trim();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    value[1..].split(quote).next()
}

/// `key = value`, where a dotted key can be quoted.
fn pair(line: &str) -> Option<(Vec<String>, &str)> {
    let (key, value) = line.split_once('=')?;
    let key = key.split('.').map(|k| k.trim().trim_matches(['"', '\'']));
    Some((key.map(str::to_owned).collect(), value.trim()))
}

/// Entries of an inline table that do not hold commas themselves.
fn inline(value: &str) -> Vec<(String, &str)> {
    let inner = value.strip_prefix('{').and_then(|v| v.strip_suffix('}'));
    let parts = inner.into_iter().flat_map(|v| v.split(','));
    let pairs = parts.filter_map(pair);
    pairs.map(|(key, value)| (key.join("."), value)).collect()
}

pub(crate) fn annotate(file: &mut Value, path: &str, source: &str) {
    if !is_manifest(path) {
        return;
    }
    let mut table: Vec<String> = Vec::new();
    let mut cargo = json!({"roots":[]});
    let mut lib = (None, None);
    let mut all: HashMap<(bool, String), [Option<String>; 3]> = HashMap::new();
    for line in source.trim_start_matches('\u{feff}').lines().map(code) {
        if line.starts_with('[') && line.ends_with(']') && !line.contains('=') {
            let name = line.trim_start_matches('[').trim_end_matches(']');
            table = name
                .split('.')
                .map(|p| p.trim().trim_matches(['"', '\'']).to_owned())
                .collect();
            continue;
        }
        let Some((mut key, value)) = pair(line) else {
            continue;
        };
        let mut full = table.clone();
        full.append(&mut key);
        let names: Vec<_> = full.iter().map(String::as_str).collect();
        let string = quoted(value).map(str::to_owned);
        match names[..] {
            ["package", "name"] => cargo["name"] = json!(string),
            ["lib", "name"] => lib.0 = string,
            ["lib", "path"] => lib.1 = string,
            ["bin" | "test" | "bench" | "example", "path"] => {
                if let (Some(list), Some(path)) = (cargo["roots"].as_array_mut(), string) {
                    list.push(path.into());
                }
            }
            _ => {
                // Also `target."cfg(unix)".dependencies`, whose key can hold dots.
                let Some(at) = names.iter().position(|n| {
                    matches!(
                        *n,
                        "dependencies" | "dev-dependencies" | "build-dependencies"
                    )
                }) else {
                    continue;
                };
                let (Some(name), rest) = (names.get(at + 1), names.get(at + 2..)) else {
                    continue;
                };
                let shared = names[0] == "workspace";
                let entry = all.entry((shared, (*name).to_owned())).or_default();
                let mut set = |key: &str, value: &str| {
                    let text = quoted(value).map(str::to_owned);
                    match key {
                        "package" => entry[0] = text,
                        "path" => entry[1] = text,
                        "workspace" if value == "true" => entry[2] = Some(String::new()),
                        _ => {}
                    }
                };
                match rest.unwrap_or_default() {
                    [] => inline(value).iter().for_each(|(k, v)| set(k, v)),
                    [key] => set(key, value),
                    _ => {}
                }
            }
        }
    }
    let list = |shared: bool| -> Vec<Value> {
        let own = all.iter().filter(|(key, _)| key.0 == shared);
        let mut own: Vec<_> = own
            .map(|((_, name), [package, path, workspace])| {
                json!([name, package, path, workspace.is_some()])
            })
            .collect();
        own.sort_by_key(Value::to_string);
        own
    };
    (cargo["deps"], cargo["shared"]) = (list(false).into(), list(true).into());
    cargo["lib"] = json!([lib.0, lib.1]);
    file["cargo"] = cargo;
}

/// A package of the repository.
pub(super) struct Package<'a> {
    facts: &'a Value,
    folder: &'a str,
}

#[derive(Default)]
pub(super) struct Packages<'a> {
    by_folder: HashMap<&'a str, Package<'a>>,
}

fn normal(name: &str) -> String {
    name.replace('-', "_")
}

impl<'a> Package<'a> {
    /// Path of the library and the name that other crates have for it.
    pub fn library(&self) -> (String, String) {
        let lib = &self.facts["lib"];
        let name = lib[0].as_str().or(self.facts["name"].as_str());
        let path = lib[1].as_str().unwrap_or("src/lib.rs");
        (
            join(self.folder, path.trim_start_matches("./")),
            normal(name.unwrap_or_default()),
        )
    }

    pub fn roots(&self) -> impl Iterator<Item = String> + use<'_, 'a> {
        let roots = rows(&self.facts["roots"]).map(text);
        roots.map(|p| join(self.folder, p.trim_start_matches("./")))
    }
}

impl<'a> Packages<'a> {
    pub fn new(files: &'a Files) -> Self {
        let own = files.iter().filter(|(_, f)| f["cargo"].is_object());
        Self {
            by_folder: own
                .map(|(path, file)| {
                    let folder = directory(path);
                    let facts = &file["cargo"];
                    (folder, Package { facts, folder })
                })
                .collect(),
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Package<'a>> {
        self.by_folder.values()
    }

    /// The package that a source file belongs to.
    pub fn of(&self, path: &str) -> Option<&Package<'a>> {
        let mut above = std::iter::successors(Some(directory(path)), |f| {
            (!f.is_empty()).then(|| directory(f))
        });
        let found = above.find_map(|f| self.by_folder.get(f))?;
        found.facts["name"].is_string().then_some(found)
    }

    /// Libraries of the repository that a package names, by their name in its code.
    pub fn visible(&self, package: &Package<'a>) -> Vec<(String, String)> {
        let (path, name) = package.library();
        let mut found = vec![(name, path)];
        for own in rows(&package.facts["deps"]) {
            let (mut row, mut folder) = (own, package.folder);
            if own[3] == true {
                let above =
                    std::iter::successors(Some(folder), |f| (!f.is_empty()).then(|| directory(f)));
                let shared = above.filter_map(|f| self.by_folder.get(f)).find_map(|p| {
                    let row = rows(&p.facts["shared"]).find(|r| r[0] == own[0])?;
                    Some((row, p.folder))
                });
                let Some(shared) = shared else { continue };
                (row, folder) = shared;
            }
            let Some(path) = row[2].as_str() else {
                continue; // From a registry.
            };
            let target = join(folder, path.trim_start_matches("./").trim_end_matches('/'));
            let Some(target) = self.by_folder.get(target.as_str()) else {
                continue;
            };
            let (path, name) = target.library();
            // `other = { package = "name" }` renames the crate.
            let renamed = [&row[1], &own[1]].iter().any(|p| p.is_string());
            let name = if renamed { normal(text(&own[0])) } else { name };
            found.push((name, path));
        }
        found
    }
}
