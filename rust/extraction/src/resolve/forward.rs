// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::{identifier, nodes, script_module, unique};
use regex::Regex;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::LazyLock};

static FORWARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^[\t ]*export\s+(?:type\s+)?\{([^{};]+)\}\s*from\s*['"](\.\.?/[^'"\r\n]+)['"]"#,
    )
    .unwrap()
});

/// The decoder represents re-exports as import sites without a corresponding
/// declaration. Keep the destination separately, corroborated by source lines.
pub fn annotate_exports(file: &mut Value, source: &str) {
    if !source.contains("export") {
        return;
    }
    let imports: BTreeSet<_> = file["unresolvedReferences"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["referenceKind"] == "imports")
        .filter_map(|r| Some((r["line"].as_u64()?, r["referenceName"].as_str()?)))
        .collect();
    let mut offset = 0;
    let mut line = 1;
    let mut exports = Vec::new();
    for m in FORWARD.captures_iter(source) {
        let body = m.get(1).unwrap();
        line += source[offset..body.start()].matches('\n').count() as u64;
        offset = body.start();
        let end = line + body.as_str().matches('\n').count() as u64;
        for spec in body.as_str().split(',') {
            let words: Vec<_> = spec.split_whitespace().collect();
            let (name, alias) = match words.as_slice() {
                [name] | ["type", name] => (*name, *name),
                [name, "as", alias] | ["type", name, "as", alias] => (*name, *alias),
                _ => continue,
            };
            if identifier(name)
                && identifier(alias)
                && imports
                    .range((line, "")..(end + 1, ""))
                    .any(|(_, n)| *n == name || *n == alias)
            {
                exports
                    .push(json!({"name":name,"alias":alias,"module":&m[2],"line":line,"end":end}));
            }
        }
    }
    if !exports.is_empty() {
        file["forwarded"] = exports.into();
    }
}

pub(super) fn lookup<'a>(
    files: &'a super::Files,
    file: &'a Value,
    name: &'a str,
    language: &str,
) -> Option<(&'a Value, &'a Value)> {
    // A diamond can expose the same declaration twice. Two distinct
    // declarations are ambiguous even when one path is shorter.
    let origin = file;
    let mut pending = vec![(file, name)];
    let mut visited = BTreeSet::new();
    let mut found: Option<(&Value, &Value)> = None;
    let mut remaining = 32;
    while let Some((file, name)) = pending.pop() {
        if !visited.insert((std::ptr::from_ref(file), name)) {
            continue;
        }
        let mut direct = nodes(file)
            .filter(|n| n["qualifiedName"] == name && n["kind"] != "import")
            .peekable();
        if direct.peek().is_some() {
            let node = unique(direct)?;
            // An inline default class name is local to its declaring
            // module. A star never exposes that name by itself.
            if !std::ptr::eq(file, origin)
                && file["inlineDefault"] == true
                && file["defaultExport"] == name
                && !file["localExports"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|n| n == name))
            {
                continue;
            }
            if node["isExported"] == true {
                if found.is_some_and(|(_, prev)| !std::ptr::eq(prev, node)) {
                    return None;
                }
                found = Some((file, node));
                continue;
            }
        }
        let path = nodes(file).find(|n| n["kind"] == "file")?["filePath"].as_str()?;
        let mut links = file["forwarded"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["alias"] == name)
            .peekable();
        if links.peek().is_some() {
            let link = unique(links)?;
            let next = script_module(files, path, link["module"].as_str()?, language)?;
            pending.push((next, link["name"].as_str()?));
        } else if name != "default" {
            for spec in file["stars"].as_array().into_iter().flatten() {
                if pending.len() >= remaining {
                    return None;
                }
                pending.push((script_module(files, path, spec.as_str()?, language)?, name));
            }
        }
        remaining -= 1;
        if pending.len() > remaining {
            return None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    fn barrel(path: &str, source: &str, name: &str) -> Value {
        let mut file = json!({"nodes":[{"kind":"file","filePath":path}],"unresolvedReferences":[{"line":1,"referenceKind":"imports","referenceName":name}]});
        annotate_exports(&mut file, source);
        file
    }
    #[test]
    fn star_diamonds_cycles_ambiguity_and_precedence() {
        let bridge = |path: &str, stars: Vec<&str>| json!({"nodes":[{"kind":"file","filePath":path}],"stars":stars});
        let leaf = |path: &str| json!({"nodes":[{"kind":"file","filePath":path},{"kind":"class","qualifiedName":"X","filePath":path,"isExported":true}]});
        let mut files = super::super::Files::from([
            ("root.ts".into(), bridge("root.ts", vec!["./a", "./b"])),
            ("a.ts".into(), bridge("a.ts", vec!["./root", "./leaf"])),
            ("b.ts".into(), bridge("b.ts", vec!["./leaf"])),
            ("leaf.ts".into(), leaf("leaf.ts")),
        ]);
        let resolve = |files: &super::super::Files| {
            lookup(files, &files["root.ts"], "X", "typescript")
                .map(|(_, node)| node["filePath"].clone())
        };
        assert_eq!(resolve(&files), Some(json!("leaf.ts")));
        files.get_mut("leaf.ts").unwrap()["inlineDefault"] = true.into();
        files.get_mut("leaf.ts").unwrap()["defaultExport"] = "X".into();
        assert!(resolve(&files).is_none());
        files.insert("leaf.ts".into(), leaf("leaf.ts"));
        files.insert("b.ts".into(), leaf("b.ts"));
        assert!(resolve(&files).is_none());
        files.get_mut("root.ts").unwrap()["forwarded"] =
            json!([{"alias":"X","name":"X","module":"./b"}]);
        assert_eq!(resolve(&files), Some(json!("b.ts")));
        files.insert("root.ts".into(), bridge("root.ts", vec!["./leaf"; 33]));
        assert!(resolve(&files).is_none());
    }

    #[test]
    fn handles_renames_and_stops_on_cycles() {
        let a = barrel("a.ts", "export { x as y } from './b';", "x");
        let b = barrel("b.ts", "export { y as x } from './a';", "y");
        let mut files = super::super::Files::from([("a.ts".into(), a), ("b.ts".into(), b)]);
        assert!(lookup(&files, &files["a.ts"], "y", "typescript").is_none());
        files.insert(
            "b.ts".into(),
            json!({"nodes":[{"kind":"class","qualifiedName":"x","isExported":true}]}),
        );
        assert_eq!(
            lookup(&files, &files["a.ts"], "y", "typescript").unwrap().1["qualifiedName"],
            "x"
        );
    }
}
