// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Resolves sources in memory for the unit tests.

use crate::local::Extractor;
use std::collections::HashMap;

/// Every resolved site of a kind as "file:line written name > target file name".
pub fn links(kind: &str, files: &[(&str, &str)]) -> Vec<String> {
    let language = |path: &str| match path.rsplit('.').next() {
        Some("c" | "h") => "c",
        Some("m") => "objc",
        Some("php") => "php",
        Some("rb") => "ruby",
        _ => "cpp",
    };
    let extract = |&(path, source): &(&str, &str)| {
        let data = Extractor::Native.extract_for_resolution(path, language(path), source);
        (path.to_owned(), data.unwrap())
    };
    let files: super::super::Files = files.iter().map(extract).collect();
    let ids: HashMap<_, _> = files
        .iter()
        .flat_map(|(path, file)| super::super::nodes(file).map(move |node| (path, node)))
        .map(|(path, node)| {
            (
                node["id"].clone(),
                (path, node["qualifiedName"].as_str().unwrap()),
            )
        })
        .collect();
    let edges = super::super::resolve(&files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .filter(|edge| edge["kind"] == kind && edge["metadata"]["refName"].is_string())
        .map(|edge| {
            let (path, name) = ids[&edge["target"]];
            let from = ids[&edge["source"]].0;
            let written = edge["metadata"]["refName"].as_str().unwrap();
            if path == name {
                format!("{from}:{} {written} > {path}", edge["line"])
            } else {
                format!("{from}:{} {written} > {path} {name}", edge["line"])
            }
        })
        .collect();
    found.sort();
    found
}

pub const NONE: [&str; 0] = [];
