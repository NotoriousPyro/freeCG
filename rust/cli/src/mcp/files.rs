// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! File listing, ported from handleFiles in SpannerCG's src/mcp/tools.ts.
use freecg_overlay::catalog::FileInfo;
use regex::Regex;
use serde_json::Value;
use std::{cmp::Ordering, collections::BTreeMap};

/// `localeCompare` for paths: punctuation, digits, then letters without case.
/// Case decides only between otherwise equal names, lowercase first.
fn compare(a: &str, b: &str) -> Ordering {
    const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let key = |s: &str| -> Vec<(u8, u32)> {
        s.chars()
            .flat_map(char::to_lowercase)
            .map(|c| match PUNCTUATION.find(c) {
                Some(i) => (0, i as u32),
                None if c.is_ascii_digit() => (1, c as u32),
                None => (2, c as u32),
            })
            .collect()
    };
    key(a).cmp(&key(b)).then_with(|| b.cmp(a))
}

/// Drop `./`, `/` and backslash variants of a path inside the project.
pub fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut rest = path.as_str();
    while let Some(next) = rest.strip_prefix("./").or(rest.strip_prefix('/')) {
        rest = next;
    }
    let rest = rest.trim_end_matches('/');
    if rest == "." { "" } else { rest }.into()
}

fn glob(pattern: &str) -> Option<Regex> {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => out += ".*",
            '*' => out += "[^/]*",
            '?' => out += "[^/]",
            c => out += &regex::escape(c.encode_utf8(&mut [0; 4])),
        }
    }
    Regex::new(&out).ok()
}

#[derive(Default)]
struct Tree<'a> {
    children: BTreeMap<&'a str, Tree<'a>>,
    file: Option<&'a FileInfo>,
}

fn render(tree: &Tree<'_>, prefix: &str, depth: usize, max: usize, meta: bool, out: &mut String) {
    if depth > max {
        return;
    }
    let mut children: Vec<_> = tree.children.iter().collect();
    children.sort_by(|(a, x), (b, y)| {
        (x.file.is_some())
            .cmp(&y.file.is_some())
            .then_with(|| compare(a, b))
    });
    let last = children.len().saturating_sub(1);
    for (i, (name, child)) in children.into_iter().enumerate() {
        let (branch, indent) = if i == last {
            ("└── ", "    ")
        } else {
            ("├── ", "│   ")
        };
        *out += &format!("\n{prefix}{branch}{name}");
        if let Some(f) = child.file.filter(|_| meta) {
            *out += &format!(" ({}, {} symbols)", f.language, f.nodes);
        }
        render(
            child,
            &format!("{prefix}{indent}"),
            depth + 1,
            max,
            meta,
            out,
        );
    }
}

pub fn list(all: &[FileInfo], args: &Value) -> String {
    if all.is_empty() {
        return "No files indexed.".into();
    }
    let under = normalize(args["path"].as_str().unwrap_or(""));
    let pattern = args["pattern"].as_str().filter(|p| !p.is_empty());
    let regex = pattern.and_then(glob);
    let mut files: Vec<&FileInfo> = all
        .iter()
        .filter(|f| {
            let rest = f.path.strip_prefix(under.as_str());
            (under.is_empty() || rest.is_some_and(|r| r.is_empty() || r.starts_with('/')))
                && (pattern.is_none() || regex.as_ref().is_some_and(|r| r.is_match(&f.path)))
        })
        .collect();
    if files.is_empty() {
        return "No files found matching the criteria.".into();
    }
    let meta = args["includeMetadata"] != Value::Bool(false);
    match args["format"].as_str() {
        Some("flat") => {
            files.sort_by(|a, b| compare(&a.path, &b.path));
            let mut out = format!("**Files ({})**\n", files.len());
            for f in files {
                out += &format!("\n- {}", f.path);
                if meta {
                    out += &format!(" ({}, {} symbols)", f.language, f.nodes);
                }
            }
            out
        }
        Some("grouped") => {
            let mut groups: Vec<(&str, Vec<&FileInfo>)> = Vec::new();
            for f in &files {
                match groups.iter_mut().find(|(l, _)| *l == f.language) {
                    Some((_, g)) => g.push(f),
                    None => groups.push((&f.language, vec![f])),
                }
            }
            groups.sort_by_key(|(_, g)| std::cmp::Reverse(g.len()));
            let mut out = format!("**Files by Language ({} total)**\n", files.len());
            for (language, mut group) in groups {
                group.sort_by(|a, b| compare(&a.path, &b.path));
                out += &format!("\n**{language} ({})**", group.len());
                for f in group {
                    out += &format!("\n- {}", f.path);
                    if meta {
                        out += &format!(" ({} symbols)", f.nodes);
                    }
                }
                out += "\n";
            }
            out
        }
        _ => {
            let max = args["maxDepth"]
                .as_f64()
                .map_or(usize::MAX, |d| d.clamp(1.0, 20.0) as usize);
            let mut root = Tree::default();
            for f in &files {
                let mut at = &mut root;
                for part in f.path.split('/') {
                    at = at.children.entry(part).or_default();
                }
                at.file = Some(f);
            }
            let mut out = format!("**Project Structure ({} files)**\n", files.len());
            render(&root, "", 1, max, meta, &mut out);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_and_filters_like_the_reference() {
        let mut names = ["b.ts", "B.ts", "_a.ts", "a-b.ts", "a.ts", "1.ts", "Ab.ts"];
        names.sort_by(|a, b| compare(a, b));
        assert_eq!(
            names,
            ["_a.ts", "1.ts", "a-b.ts", "a.ts", "Ab.ts", "b.ts", "B.ts"]
        );
        for path in ["src\\a", "./src/a/", "/src/a"] {
            assert_eq!(normalize(path), "src/a");
        }
        assert_eq!(normalize("./"), "");
        assert_eq!(normalize("."), "");
        let r = glob("src/**/*.t?").unwrap();
        assert!(r.is_match("src/a/b.ts") && !r.is_match("src/a/b.js"));
    }
}
