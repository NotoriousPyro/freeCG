// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::{identifier, list, modules::Modules, nodes, unique, Imported};
use crate::value::{json, Value};
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};

/// Modules that one lookup can visit. Large barrels list a hundred files.
const LIMIT: usize = 256;

static FORWARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[\t ]*export\s+(?:type\s+)?\{([^{};]+)\}\s*from\s*['"]([^'"\r\n]+)['"]"#)
        .unwrap()
});

/// `export { a as b };` for names of this file.
static RENAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[\t ]*export\s+(?:type\s+)?\{([^{};]+)\}[\t ]*(?:;|\r?$)"#).unwrap()
});

/// `module.exports = { a, b: c };` and `module.exports.a = b;`.
static COMMONJS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^(?:module\.exports\s*=\s*\{([^{}]*)\}|(?:module\.)?exports\.([\w$]+)\s*=\s*([\w$]+)[\t ]*(?:;|\r?$))",
    )
    .unwrap()
});

static REPLACED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bmodule\.exports\s*=[^=]").unwrap());

/// CommonJS exports of names of this file. Conflicts and dynamic additions
/// leave nothing.
fn commonjs(source: &str) -> crate::value::Map {
    let mut found = crate::value::Map::new();
    if !source.contains("exports.") && !source.contains("module.exports")
        || source.contains("Object.assign(module.exports")
        || source.contains("exports[")
        || REPLACED.find_iter(source).nth(1).is_some()
    {
        return found;
    }
    let mut add = |alias: &str, name: &str| {
        if !identifier(alias) || !identifier(name) {
            return;
        }
        match found.get(alias) {
            Some(old) if old != name => found.insert(alias.to_owned(), Value::Null),
            _ => found.insert(alias.to_owned(), name.into()),
        };
    };
    for m in COMMONJS.captures_iter(source) {
        if let Some(body) = m.get(1) {
            for item in body.as_str().split(',') {
                let (alias, name) = item.split_once(':').unwrap_or((item, item));
                add(alias.trim(), name.trim());
            }
        } else {
            add(&m[2], &m[3]);
        }
    }
    found
}

/// The decoder represents re-exports as import sites without a corresponding
/// declaration. Keep the destination separately, corroborated by source lines.
pub fn annotate_exports(file: &mut Value, source: &str) {
    if !source.contains("export") {
        return;
    }
    let commonjs = commonjs(source);
    if !commonjs.is_empty() {
        file["commonjs"] = commonjs.into();
    }
    let mut renamed = crate::value::Map::new();
    for m in RENAMED.captures_iter(source) {
        for item in m[1].split(',') {
            let words: Vec<_> = item.split_whitespace().collect();
            if let [name, "as", alias] | ["type", name, "as", alias] = words.as_slice() {
                if identifier(name) && identifier(alias) {
                    renamed.insert((*alias).to_owned(), (*name).into());
                }
            }
        }
    }
    if !renamed.is_empty() {
        file["renamed"] = renamed.into();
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
    // `script` finds `export { default }`, which has no reference.
    exports.extend(list(&file["defaults"]).cloned());
    if !exports.is_empty() {
        file["forwarded"] = exports.into();
    }
}

/// Whether a name stands for a type or for a value. A type and a value can share one.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Want {
    Type,
    Value,
    /// The first of all, such as one of several overloads.
    Any,
}

/// Whether a declaration is inside a namespace.
fn in_space(file: &Value, node: &Value) -> bool {
    let spaces = file["spaces"]
        .as_object()
        .into_iter()
        .flat_map(|s| s.values());
    spaces.flat_map(list).any(|s| {
        node["startLine"].as_u64() >= s[0].as_u64() && node["endLine"].as_u64() <= s[1].as_u64()
    })
}

/// The declaration that a name means among those of one file. Members of a namespace
/// have no owner in their name, so the ones outside are preferred.
pub(super) fn pick<'a>(
    file: &Value,
    found: impl Iterator<Item = &'a Value>,
    want: Want,
) -> Option<&'a Value> {
    let mut found: Vec<_> = found.collect();
    if let [only] = found[..] {
        return Some(only);
    }
    let outside = |n: &&Value| !in_space(file, n);
    if found.iter().any(outside) {
        found.retain(outside);
    }
    let kind = |n: &Value, kinds: &[&str]| n["kind"].as_str().is_some_and(|k| kinds.contains(&k));
    let of = |wanted: &dyn Fn(&Value) -> bool| {
        let fits: Vec<_> = found.iter().copied().filter(|n| wanted(n)).collect();
        match fits[..] {
            [only] => Some(only),
            // Declarations of one interface.
            [first, ..] if fits.iter().all(|n| n["kind"] == "interface") => Some(first),
            _ => None,
        }
    };
    match want {
        Want::Type => of(&|n| kind(n, &["class", "interface", "type_alias", "enum"])),
        Want::Value if found.iter().any(|n| !kind(n, &["interface", "type_alias"])) => {
            of(&|n| !kind(n, &["interface", "type_alias"]))
        }
        Want::Value => of(&|_| true),
        Want::Any => found.first().copied(),
    }
}

/// The file whose namespace a module offers under this name. Namespaces have no node.
pub(super) fn space<'a>(
    files: &Modules<'a>,
    file: &'a Value,
    name: &'a str,
    language: &str,
) -> Option<(&'a Value, &'a str)> {
    let mut pending = vec![(file, name)];
    let mut visited = BTreeSet::new();
    let mut found = None;
    while let Some((file, name)) = pending.pop() {
        if !visited.insert((std::ptr::from_ref(file), name)) || visited.len() > LIMIT {
            continue;
        }
        if !file["spaces"][name].is_null() || !file["starSpaces"][name].is_null() {
            if found.replace((file, name)).is_some() {
                return None;
            }
            continue;
        }
        let path = nodes(file).find(|n| n["kind"] == "file")?["filePath"].as_str()?;
        // `export { A }` of an imported namespace.
        let listed = match file["renamed"][name].as_str() {
            Some(local) => Some(local),
            None => list(&file["localExports"])
                .any(|n| n == name)
                .then_some(name),
        };
        let mut bound = listed
            .into_iter()
            .flat_map(|n| files.outline(file).bound(file, n));
        if let Some((import, original, mode)) = bound.next() {
            match Imported::new(original, mode) {
                Imported::Named(original) => {
                    let next = files.find(path, import["name"].as_str()?, language)?;
                    pending.push((next, original));
                }
                // `import * as a from 'a'; export { a };`
                Imported::Namespace => {
                    if found.replace((file, listed?)).is_some() {
                        return None;
                    }
                }
                Imported::Default => (),
            }
            continue;
        }
        let mut links = list(&file["forwarded"])
            .filter(|e| e["alias"] == name)
            .peekable();
        if links.peek().is_some() {
            let link = unique(links)?;
            let next = files.find(path, link["module"].as_str()?, language)?;
            pending.push((next, link["name"].as_str()?));
            continue;
        }
        for spec in list(&file["stars"]).filter_map(Value::as_str) {
            pending.extend(files.find(path, spec, language).map(|next| (next, name)));
        }
    }
    found
}

pub(super) fn lookup<'a: 'q, 'q>(
    files: &Modules<'a>,
    file: &'a Value,
    name: &'q str,
    language: &str,
) -> Option<(&'a Value, &'a Value)> {
    find(files, file, name, language, Want::Value)
}

pub(super) fn find<'a: 'q, 'q>(
    files: &Modules<'a>,
    file: &'a Value,
    name: &'q str,
    language: &str,
    want: Want,
) -> Option<(&'a Value, &'a Value)> {
    // A diamond can expose the same declaration twice. Two distinct
    // declarations are ambiguous even when one path is shorter.
    let origin = file;
    let mut pending = vec![(file, name)];
    let mut visited = BTreeSet::new();
    let mut found: Option<(&Value, &Value)> = None;
    let mut remaining = LIMIT;
    while let Some((file, name)) = pending.pop() {
        if !visited.insert((std::ptr::from_ref(file), name)) {
            continue;
        }
        let outline = files.outline(file);
        let mut direct = outline
            .declared(file, name)
            .filter(|n| !in_space(file, n))
            .peekable();
        if direct.peek().is_some() {
            let node = pick(file, direct, want)?;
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
        let path = outline.file(file)?["filePath"].as_str()?;
        // The default export and a separate export list name a declaration or
        // an import of this file.
        let listed = if let Some(local) = file["renamed"][name].as_str() {
            Some(local)
        } else if let Some(local) = file["commonjs"][name].as_str() {
            Some(local)
        } else if name == "default" {
            file["defaultExport"].as_str()
        } else {
            file["localExports"]
                .as_array()
                .is_some_and(|list| list.iter().any(|n| n == name))
                .then_some(name)
        };
        if let Some(local) = listed {
            let mut own = outline.declared(file, local).peekable();
            if own.peek().is_some() {
                let node = pick(file, own, want)?;
                if found.is_some_and(|(_, prev)| !std::ptr::eq(prev, node)) {
                    return None;
                }
                found = Some((file, node));
                continue;
            }
            let (import, original, mode) = unique(outline.bound(file, local))?;
            let next = files.find(path, import["name"].as_str()?, language)?;
            match Imported::new(original, mode) {
                Imported::Named(original) => pending.push((next, original)),
                Imported::Default => pending.push((next, "default")),
                Imported::Namespace => return None,
            }
            continue;
        }
        let mut links = file["forwarded"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["alias"] == name)
            .peekable();
        if links.peek().is_some() {
            let link = unique(links)?;
            let next = files.find(path, link["module"].as_str()?, language)?;
            pending.push((next, link["name"].as_str()?));
        } else if name != "default" {
            for spec in file["stars"].as_array().into_iter().flatten() {
                if pending.len() >= remaining {
                    return None;
                }
                pending.push((files.find(path, spec.as_str()?, language)?, name));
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
    use super::super::modules::Modules;
    use super::*;

    #[test]
    fn commonjs_exports_name_local_declarations() {
        let map = |source: &str| Value::from(commonjs(source));
        assert_eq!(
            map("module.exports = {\n  tool,\n  other: inner,\n  n: 1,\n};"),
            json!({"tool":"tool","other":"inner"})
        );
        assert_eq!(
            map("module.exports = function x() {};\nmodule.exports.a = b;\r\nexports.c = d"),
            json!({"a":"b","c":"d"})
        );
        for source in [
            "module.exports = { a };\nmodule.exports = { b };",
            "module.exports = { a };\nObject.assign(module.exports, more);",
            "module.exports = { a };\nmodule.exports[key] = b;",
            "exports.a = make();",
            "  exports.a = b;",
        ] {
            assert_eq!(map(source), json!({}), "{source}");
        }
        assert_eq!(map("exports.a = b;\nexports.a = c;"), json!({"a":null}));
    }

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
            lookup(&Modules::new(files), &files["root.ts"], "X", "typescript")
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
        files.insert(
            "root.ts".into(),
            bridge("root.ts", vec!["./leaf"; LIMIT + 1]),
        );
        assert!(resolve(&files).is_none());
    }

    #[test]
    fn handles_renames_and_stops_on_cycles() {
        let a = barrel("a.ts", "export { x as y } from './b';", "x");
        let b = barrel("b.ts", "export { y as x } from './a';", "y");
        let mut files = super::super::Files::from([("a.ts".into(), a), ("b.ts".into(), b)]);
        assert!(lookup(&Modules::new(&files), &files["a.ts"], "y", "typescript").is_none());
        files.insert(
            "b.ts".into(),
            json!({"nodes":[{"kind":"class","qualifiedName":"x","isExported":true}]}),
        );
        assert_eq!(
            lookup(&Modules::new(&files), &files["a.ts"], "y", "typescript")
                .unwrap()
                .1["qualifiedName"],
            "x"
        );
    }
}
