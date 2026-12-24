// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the links of other files can depend on in a script. An edit that leaves it as it
//! is changes only links of its own file, and ids in those of others.
use super::reader::{decl_links, links};
use crate::value::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};

/// References that no other file asks for.
const OWN: &[&str] = &["calls", "instantiates", "function_ref"];
/// Facts that only the file itself needs, or nobody.
const APART: &[&str] = &[
    "uses",
    "edges",
    "durationMs",
    "nodes",
    "script",
    "unresolvedReferences",
];

/// Changes numbers and names to what stays when lines move.
struct Order {
    lines: BTreeSet<u64>,
    keys: HashMap<String, String>,
}

impl Order {
    fn line(&self, value: &mut Value) {
        if let Some(line) = value.as_u64() {
            *value = self.lines.range(..line).count().into();
        }
    }

    /// Declarations are named by their line.
    fn rename(&self, value: &mut Value) {
        if let Some(new) = value.as_str().and_then(|name| self.keys.get(name)) {
            *value = new.as_str().into();
        } else if let Some(list) = value.as_array_mut() {
            list.iter_mut().for_each(|value| self.rename(value));
        } else if let Some(map) = value.as_object() {
            let new = map.iter().map(|(key, value)| {
                let mut value = value.clone();
                self.rename(&mut value);
                (key.to_owned(), value)
            });
            let new: Map = new.collect();
            *value = new.into();
        }
    }
}

/// Where a row or declaration has lines.
fn lines_of(row: &mut Value, each: &mut impl FnMut(&mut Value)) {
    let mut members = |list: &mut Value| {
        for item in list.as_array_mut().into_iter().flatten() {
            if item.as_array().is_some_and(|item| item.len() > 3) {
                each(&mut item[3]);
            }
        }
    };
    match row[0].as_str() {
        Some("o") => members(&mut row[1]),
        Some("i") => members(&mut row[3]),
        Some("c") => members(&mut row[5]),
        // A declaration with this tag is shorter.
        Some("f" | "nf") if row.as_array().is_some_and(|row| row.len() > 4) => each(&mut row[4]),
        _ => (),
    }
}

fn row(cells: &[Value], at: usize) -> Value {
    let len = cells.get(at).and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut row = cells.get(at + 1..at + 1 + len).unwrap_or_default().to_vec();
    // Here the place of a row, unlike where `links` comes from.
    if matches!(row.first().and_then(Value::as_str), Some("l")) {
        row[0] = "cm".into();
        row.push("l".into());
    }
    row.into()
}

fn decl_of(decl: &Value) -> Value {
    let mut decl = decl.clone();
    if decl[0] == "v" {
        decl = json!(["f", decl[1].clone(), "v"]);
    }
    decl
}

/// `None` if the file is no script.
pub fn face(file: &Value) -> Option<Value> {
    let nodes = file["nodes"].as_array()?;
    let language = nodes.first()?["language"].as_str()?;
    if !matches!(language, "typescript" | "tsx" | "javascript" | "jsx") {
        return None;
    }
    let script = &file["script"];
    let cells = script["cells"].as_array().unwrap_or_default();
    let decls = &script["decls"];
    let all = || decls.as_object().into_iter().flat_map(|decls| decls.iter());
    let mut names: Vec<(u64, &str)> = all()
        .filter_map(|(key, _)| Some((key.rsplit_once('@')?.1.parse().ok()?, key)))
        .collect();
    names.sort_unstable();
    if names.len() != all().count() {
        return None;
    }

    // Rows in the order in which the declarations reach them.
    let mut place: HashMap<usize, usize> = HashMap::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut pending = Vec::new();
    let mut lines: BTreeSet<u64> = names.iter().map(|(line, _)| *line).collect();
    for (_, name) in &names {
        let mut decl = decl_of(&decls[*name]);
        decl_links(&decl, &mut pending, None);
        lines_of(&mut decl, &mut |line| lines.extend(line.as_u64()));
        pending.reverse();
        while let Some(at) = pending.pop() {
            if place.contains_key(&at) {
                continue;
            }
            place.insert(at, rows.len());
            let mut row = row(cells, at);
            links(&row, &mut pending, None);
            lines_of(&mut row, &mut |line| lines.extend(line.as_u64()));
            rows.push(row);
        }
    }
    for node in nodes {
        lines.extend(
            ["startLine", "endLine"]
                .iter()
                .filter_map(|key| node[*key].as_u64()),
        );
    }
    let short = |i: usize, name: &str| {
        let name = name.rsplit_once('@').map_or(name, |(name, _)| name);
        format!("{name}@#{i}")
    };
    let keys = names.iter().enumerate();
    let keys = keys.map(|(i, (_, name))| (name.to_string(), short(i, name)));
    let order = Order {
        lines,
        keys: keys.collect(),
    };

    let mut sink = Vec::new();
    let mut seen = Vec::new();
    for (_, name) in &names {
        let mut decl = decl_links(&decl_of(&decls[*name]), &mut sink, Some(&place));
        lines_of(&mut decl, &mut |line| order.line(line));
        order.rename(&mut decl);
        seen.push(json!([order.keys[*name].as_str(), decl]));
    }
    for row in &mut rows {
        *row = links(row, &mut sink, Some(&place));
        lines_of(row, &mut |line| order.line(line));
        order.rename(row);
    }
    let mut top = script["top"].clone();
    order.rename(&mut top);

    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut shown = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        ids.insert(node["id"].as_str().unwrap_or_default(), i);
        let mut node = node.clone();
        ["startLine", "endLine"]
            .iter()
            .for_each(|key| order.line(&mut node[*key]));
        let map = node.as_object_mut()?;
        ["id", "updatedAt", "endColumn"]
            .iter()
            .for_each(|key| drop(map.remove(key)));
        shown.push(node);
    }
    let sites = file["unresolvedReferences"]
        .as_array()
        .into_iter()
        .flatten();
    let sites = sites.filter(|site| {
        !site["referenceKind"]
            .as_str()
            .is_some_and(|k| OWN.contains(&k))
    });
    let sites: Vec<Value> = sites
        .map(|site| {
            let from = site["fromNodeId"]
                .as_str()
                .and_then(|id| ids.get(id).copied());
            json!([
                from.unwrap_or(usize::MAX >> 1),
                site["referenceKind"].clone(),
                site["referenceName"].clone(),
                site["shape"].clone()
            ])
        })
        .collect();
    let rest = file
        .as_object()?
        .iter()
        .filter(|(key, _)| !APART.contains(key));
    let rest: Map = rest.map(|(key, value)| (key, value.clone())).collect();
    Some(
        json!({"nodes": shown, "sites": sites, "decls": seen, "rows": rows, "top": top, "rest": Value::from(rest)}),
    )
}
