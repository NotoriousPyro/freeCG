// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Uses of names in JavaScript and TypeScript that have no reference, see `uses`. The
//! kernel gives each one a shape, which `methods::Shapes` evaluates.

use super::{list, methods::Shapes, modules::Modules, nodes, runtime, uses::Uses, Hit};
use crate::value::Value;
use std::collections::{HashMap, HashSet};

mod check;
mod reader;
pub(super) use check::Memo;

/// Whether the kernel's shape has nothing that `check` would read better.
fn plain(shape: &str) -> bool {
    [
        "[\"m\",[\"i\"",
        "[\"m\",[\"c\"",
        "[\"f\"",
        "[\"c\"",
        "[\"y\"",
        "[\"q\"",
    ]
    .iter()
    .any(|start| shape.starts_with(start))
}

pub(crate) fn annotate(
    file: &mut Value,
    found: Vec<codegraph_kernel::Use>,
    language: &str,
    source: &str,
) {
    let settled: HashSet<(u64, u64, &str)> = found
        .iter()
        .filter(|(.., shape)| plain(shape))
        .map(|(l, c, name, ..)| {
            (
                u64::from(*l),
                u64::from(*c),
                name.rsplit('.').next().unwrap_or(name),
            )
        })
        .collect();
    let read = reader::read(language, source, &|site: &reader::Site| {
        !settled.contains(&(site.0, site.1, site.2.as_str()))
    });
    let mut rows: HashMap<(u64, u64, String, bool), Option<usize>> = HashMap::new();
    if let Some(read) = read {
        for (line, column, name, kind, row) in read.sites {
            // One place can hold two calls of one name, as in a.f().f().
            rows.entry((line, column, name, kind != "references"))
                .and_modify(|known| *known = known.filter(|k| *k == row))
                .or_insert(Some(row));
        }
        if !read.defaults.is_empty() {
            file["defaults"] = read.defaults.into();
        }
        let spaces = !read.spaces.is_empty();
        if spaces {
            file["starSpaces"] = read.spaces.into();
        }
        if spaces || !rows.is_empty() || list(&read.facts["cells"]).nth(2).is_some() {
            file["script"] = read.facts;
        }
    }
    if found.is_empty() && rows.is_empty() {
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
        let tail = name.rsplit('.').next().unwrap_or(name);
        let key = (place.0, place.1, tail.to_owned(), *kind != "references");
        let row = rows.remove(&key).flatten();
        if let Some(row) = row {
            let facts = [("row", row.into()), ("shape", shape.as_str().into())];
            // The shape of a call with a reference does not know the checks around it.
            let shaped = !known.contains(&(place.0, place.1, name.as_str()));
            uses.add(kind, name, &facts[..1 + usize::from(shaped)], place);
        } else if !known.contains(&(place.0, place.1, name.as_str())) {
            uses.add(kind, name, &[("shape", shape.as_str().into())], place);
        }
    }
    let mut rest: Vec<_> = rows.into_iter().collect();
    rest.sort_unstable();
    for ((line, column, name, call), row) in rest {
        if let Some(row) = row {
            let kind = if call { "calls" } else { "references" };
            uses.add(kind, &name, &[("row", row.into())], (line, column));
        }
    }
    uses.finish(file);
    runtime::record(file, unknown);
}

/// `checker` lives for a part of the files only, `shapes` for all of them.
pub(super) fn resolve<'a>(
    shapes: &mut Shapes<'_, 'a>,
    checker: &mut Shapes<'_, '_>,
    modules: &Modules<'a>,
    file: &'a Value,
    path: &str,
    language: &str,
    site: &Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] == "imports" {
        let module = modules.find(path, site["referenceName"].as_str()?, language)?;
        return nodes(module)
            .find(|n| n["kind"] == "file")
            .map(Hit::imported);
    }
    let target = site["shape"].as_str().and_then(|s| shapes.target(file, s));
    let node = match target {
        Some(target) => target.node,
        None => {
            let own = checker.files.all().get(path)?;
            let node = checker.checked(own, site["row"].as_u64()? as usize)?;
            let path = node["filePath"].as_str()?;
            let same = shapes.names.within(node["name"].as_str()?, path);
            same.iter().copied().find(|n| std::ptr::eq(*n, node))?
        }
    };
    if node["filePath"] != path {
        return Some(Hit::imported(node));
    }
    Some(Hit {
        node,
        strategy: "exact-match",
        confidence: 0.9,
    })
}
