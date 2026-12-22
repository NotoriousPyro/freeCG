// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Uses of names in JavaScript and TypeScript that have no reference, see `uses`. The
//! kernel gives each one a shape, which `methods::Shapes` evaluates.

use super::{list, methods::Shapes, modules::Modules, nodes, runtime, uses::Uses, Hit};
use serde_json::Value;
use std::collections::HashSet;

pub(crate) fn annotate(file: &mut Value, found: Vec<codegraph_kernel::Use>) {
    if found.is_empty() {
        return;
    }
    let mut uses = Uses::new(file);
    let known: HashSet<_> = list(&file["unresolvedReferences"])
        .filter(|r| r["referenceKind"] != "imports")
        .filter_map(|r| {
            Some((
                r["line"].as_u64()?,
                r["column"].as_u64()?,
                r["referenceName"].as_str()?,
            ))
        })
        .collect();
    let mut unknown = Vec::new();
    for (line, column, name, kind, shape) in &found {
        let place = (u64::from(*line), u64::from(*column));
        if *kind == runtime::KIND {
            let call = if name == "require" {
                "require"
            } else {
                "import"
            };
            unknown.push((place.0, place.1, call));
            continue;
        }
        if !known.contains(&(place.0, place.1, name.as_str())) {
            uses.add(kind, name, &[("shape", shape.as_str().into())], place);
        }
    }
    uses.finish(file);
    runtime::record(file, unknown);
}

pub(super) fn resolve<'a>(
    shapes: &mut Shapes<'_, 'a>,
    modules: &'a Modules<'a>,
    file: &'a Value,
    path: &str,
    language: &str,
    site: &'a Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] == "imports" {
        let module = modules.find(path, site["referenceName"].as_str()?, language)?;
        return nodes(module)
            .find(|n| n["kind"] == "file")
            .map(Hit::imported);
    }
    let node = shapes.target(file, site["shape"].as_str()?)?.node;
    if node["filePath"] != path {
        return Some(Hit::imported(node));
    }
    Some(Hit {
        node,
        strategy: "exact-match",
        confidence: 0.9,
    })
}
