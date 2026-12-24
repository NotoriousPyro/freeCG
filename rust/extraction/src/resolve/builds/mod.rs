// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Links of the builds of Maven and Gradle, between modules, tasks, plugins and catalogs.
//!
//! What a module needs is `imports`, so that its callers are what depends on it. A name that
//! could mean several things, or one outside of the project, is left out.

use crate::files::{FastSet, Files};
use crate::resolve::Link;
use crate::value::{json, Value};

mod gradle;
mod maven;
#[cfg(test)]
mod tests;

fn rows<'a>(facts: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    facts[key].as_array().into_iter().flatten()
}

/// The node at a place that the facts of a file give.
fn node<'a>(file: &'a Value, place: &Value) -> Option<&'a Value> {
    let node = &file["nodes"][place.as_u64()? as usize];
    node.is_object().then_some(node)
}

struct Out {
    links: Vec<Link>,
    seen: FastSet<(String, String, u64)>,
    by: &'static str,
}

impl Out {
    /// Add a link once for each line. The first one stays.
    fn add(&mut self, source: &Value, target: &Value, kind: &str, line: &Value, column: &Value) {
        let id = |node: &Value| node["id"].as_str().map(str::to_owned);
        let (Some(from), Some(to), Some(at)) = (id(source), id(target), line.as_u64()) else {
            return;
        };
        if from != to && self.seen.insert((from, to, at)) {
            self.links.push(Link::from(json!({
                "source": source["id"], "target": target["id"], "kind": kind,
                "line": line, "column": column,
                "metadata": {"confidence": 0.9, "resolvedBy": self.by},
            })));
        }
    }
}

pub fn edges(files: &Files) -> Vec<Link> {
    let out = |by| Out {
        links: Vec::new(),
        seen: FastSet::default(),
        by,
    };
    let (mut poms, mut scripts) = (out("maven"), out("gradle"));
    maven::link(files, &mut poms);
    gradle::link(files, &mut scripts);
    poms.links.append(&mut scripts.links);
    poms.links
}

pub(crate) use maven::libraries as maven_libraries;
