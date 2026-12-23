// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What `NAME.cabal` and `package.yaml` say about a package: its name, the source folders
//! of each part and the packages that it uses.
//!
//! `file["cabal"]` is `[name, [[library, folders]], [package]]`.

use crate::value::{json, Value};

#[derive(Default)]
struct Part {
    library: bool,
    folders: Vec<String>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    let split = |c: char| c == ',' || c.is_whitespace();
    text.split(split)
        .map(|w| w.trim_matches(['"', '\'', '[', ']']))
        .filter(|w| !w.is_empty())
}

/// The package names of `aeson >=2 && <3, pkg:{lib, sub}`.
fn packages(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(',').filter_map(|part| {
        let part = part.trim().trim_start_matches(['"', '\'', '[', '-', ' ']);
        let end = part.find(|c: char| !c.is_alphanumeric() && c != '-');
        let name = &part[..end.unwrap_or(part.len())];
        (!name.is_empty()).then(|| name.to_owned())
    })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn cabal(source: &str) -> (String, Vec<Part>, Vec<String>) {
    let (mut name, mut parts, mut uses) = (String::new(), vec![Part::default()], Vec::new());
    let mut key = (String::new(), 0);
    for line in source.lines() {
        let text = line.trim();
        if text.is_empty() || text.starts_with("--") {
            continue;
        }
        let depth = indent(line);
        let field = text.split_once(':').filter(|(k, _)| {
            k.trim_end()
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-')
        });
        let value = match field {
            _ if !key.0.is_empty() && depth > key.1 => text,
            Some((own, value)) => {
                key = (own.trim_end().to_ascii_lowercase(), depth);
                value
            }
            None => {
                key.0.clear();
                let word = text.split_whitespace().next().unwrap_or_default();
                if depth == 0 {
                    parts.push(Part {
                        library: word.eq_ignore_ascii_case("library"),
                        folders: Vec::new(),
                    });
                }
                continue;
            }
        };
        match key.0.as_str() {
            "name" if name.is_empty() && depth == 0 => name = value.trim().to_owned(),
            "hs-source-dirs" => {
                if let Some(part) = parts.last_mut() {
                    part.folders.extend(words(value).map(str::to_owned));
                }
            }
            "build-depends" => uses.extend(packages(value)),
            _ => {}
        }
    }
    (name, parts.split_off(1), uses)
}

fn hpack(source: &str) -> (String, Vec<Part>, Vec<String>) {
    let (mut name, mut parts, mut uses) = (String::new(), Vec::new(), Vec::new());
    let mut key = (String::new(), 0);
    let mut library = false;
    for line in source.lines() {
        let text = line.split(" #").next().unwrap_or_default().trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let depth = indent(line);
        let value = match text.strip_prefix("- ") {
            Some(item) => item,
            None => {
                let Some((own, value)) = text.split_once(':') else {
                    continue;
                };
                key = (own.trim().to_owned(), depth);
                if depth == 0 {
                    library = matches!(own, "library" | "internal-libraries");
                }
                value
            }
        };
        match key.0.as_str() {
            "name" if depth == 0 => {
                name = words(value).next().unwrap_or_default().to_owned();
            }
            "source-dirs" => parts.push(Part {
                library,
                folders: words(value).map(str::to_owned).collect(),
            }),
            "dependencies" => uses.extend(packages(value)),
            _ => {}
        }
    }
    parts.retain(|part| !part.folders.is_empty());
    (name, parts, uses)
}

pub(crate) fn annotate(file: &mut Value, path: &str, source: &str) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let (mut name, parts, mut uses) = match base {
        "package.yaml" => hpack(source),
        _ if base.ends_with(".cabal") => cabal(source),
        _ => return,
    };
    if name.is_empty() {
        name = base.trim_end_matches(".cabal").to_owned();
    }
    uses.sort_unstable();
    uses.dedup();
    let parts = parts
        .into_iter()
        .map(|part| json!([part.library, part.folders]));
    file["cabal"] = json!([name, parts.collect::<Vec<_>>(), uses]);
}
