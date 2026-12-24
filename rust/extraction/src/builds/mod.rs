// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The builds of Maven and Gradle: modules, what they depend on, tasks and version catalogs.
//!
//! `pom.xml` and `.gradle.kts` keep the nodes that their languages have. The nodes of a build
//! are added to them, with the language `maven` or `gradle`. What the resolver reads is in
//! `file["maven"]` and `file["gradle"]`, where a node is given by its place in the file.

mod gradle;
mod maven;
mod tokens;
mod toml;

use crate::sheet::Sheet;
use crate::value::{json, Map, Value};

/// Rows of facts by their name, and where the nodes of the sheet are in the file.
struct Facts {
    rows: Map,
    file: usize,
    shift: usize,
}

impl Facts {
    /// The place in the file of a node of the sheet.
    fn node(&self, node: usize) -> usize {
        if node == 0 {
            self.file
        } else {
            node + self.shift
        }
    }

    fn add(&mut self, key: &str, row: Value) {
        if self.rows.get(key).is_none() {
            self.rows.insert(key.into(), json!([]));
        }
        if let Some(rows) = self.rows.get_mut(key).and_then(Value::as_array_mut) {
            rows.push(row);
        }
    }
}

type Read = fn(&mut Sheet, &mut Facts);

/// What to read in a file, and the language of the nodes.
fn reader(path: &str, language: &str, source: &str) -> Option<(&'static str, Read)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    Some(match language {
        "xml" if maven::is_pom(name, source) => ("maven", maven::read),
        "gradle" if name.ends_with(".toml") => ("gradle", toml::read),
        "gradle" => ("gradle", gradle::read),
        "kotlin" if name.ends_with(".gradle.kts") => ("gradle", gradle::read),
        // The language that hides values, since these files can have secrets.
        "properties" if name == "gradle.properties" => ("properties", toml::properties),
        "properties" if path.contains("META-INF/gradle-plugins/") => ("properties", toml::plugin),
        _ => return None,
    })
}

/// Add the nodes of a build to those of the file.
pub fn add(
    data: &mut Value,
    path: &str,
    language: &str,
    source: &str,
    hints: bool,
) -> Result<(), String> {
    let Some((own, read)) = reader(path, language, source) else {
        return Ok(());
    };
    let nodes = data["nodes"].as_array();
    let file = nodes.and_then(|nodes| nodes.iter().position(|n| n["kind"] == "file"));
    let count = nodes.map_or(0, <[Value]>::len);
    let mut sheet = Sheet::new(path, source, own)?;
    if let Some(file) = file {
        sheet.nodes[0]["id"] = data["nodes"][file]["id"].clone();
    }
    let mut facts = Facts {
        rows: Map::new(),
        file: file.unwrap_or(0),
        shift: if file.is_some() { count - 1 } else { count },
    };
    read(&mut sheet, &mut facts);
    let count = sheet.nodes.len();
    let mut made = sheet.finish(false, Map::new());
    // A file that had no node and has only facts stays without one.
    let keys: &[&str] = if language == "properties" && count == 1 {
        &[]
    } else {
        &["nodes", "edges"]
    };
    for key in keys.iter().copied() {
        let Value::Array(rows) = made[key].take() else {
            continue;
        };
        let known = usize::from(key == "nodes" && file.is_some());
        if let Some(all) = data[key].as_array_mut() {
            all.extend(rows.into_iter().skip(known));
        }
    }
    if hints && !facts.rows.is_empty() {
        let key = if own == "maven" { "maven" } else { "gradle" };
        data[key] = facts.rows.into();
    }
    Ok(())
}
