//! Rust free function calls through same-file declarations and explicit `use`.
//!
//! The kernel emits one full-path `imports` reference per `use` binding, so
//! paths come from those references. The import signature is only consulted at
//! the reference position, to read an optional alias. Module paths follow
//! resolveRustModuleFile in src/resolution/import-resolver.ts.

use super::{nodes, ranking, reachable, unique, Files, Hit, Names};
use serde_json::Value;
use std::cmp::Reverse;

const MAX_REEXPORTS: usize = 8;

/// The name may be bound, but the facts do not identify a single path.
struct Ambiguous;

fn word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn position(node: &Value, line: &str, column: &str) -> Option<(u64, u64)> {
    Some((node[line].as_u64()?, node[column].as_u64()?))
}

/// Byte offset of a zero-based line and UTF-16 column.
fn offset(text: &str, line: u64, column: u64) -> Option<usize> {
    let mut start = 0;
    for _ in 0..line {
        start += text[start..].find('\n')? + 1;
    }
    let mut units = 0;
    for (at, c) in text[start..].char_indices() {
        if units == column {
            return Some(start + at);
        }
        units += c.len_utf16() as u64;
    }
    None
}

/// Local spelling of the binding that `reference` describes within `import`.
fn local_name<'a>(import: &'a Value, reference: &'a Value) -> Option<&'a str> {
    let (first, indent) = position(import, "startLine", "startColumn")?;
    let (line, column) = position(reference, "line", "column")?;
    let row = line.checked_sub(first)?;
    let column = if row == 0 {
        column.checked_sub(indent)?
    } else {
        column
    };
    let signature = import["signature"].as_str()?;
    let rest = &signature[offset(signature, row, column)?..];
    let end = rest.find(|c| !word(c) && c != ':').unwrap_or(rest.len());
    let (written, tail) = rest.split_at(end);
    let full = reference["referenceName"].as_str()?;
    if written.is_empty() || !full.ends_with(written) {
        return None;
    }
    let tail = tail.trim_start();
    if tail.is_empty() || tail.starts_with([',', '}', ';']) {
        return full.rsplit("::").next();
    }
    let alias = tail.strip_prefix("as")?;
    if !alias.starts_with(char::is_whitespace) {
        return None;
    }
    let alias = alias.trim_start();
    let end = alias.find(|c| !word(c)).unwrap_or(alias.len());
    (end != 0).then_some(&alias[..end])
}

fn import_at<'a>(file: &'a Value, reference: &Value) -> Option<&'a Value> {
    let at = position(reference, "line", "column")?;
    unique(nodes(file).filter(|n| {
        n["kind"] == "import"
            && position(n, "startLine", "startColumn").is_some_and(|start| start <= at)
            && position(n, "endLine", "endColumn").is_some_and(|end| at < end)
    }))
}

/// Inline modules have no nodes. An indented `use` may belong to one, where
/// `self`, `super` and bare paths do not start from the file's own module.
fn anchored(import: &Value, full: &str) -> bool {
    import["startColumn"] == 0 || full.starts_with("crate::")
}

/// Full path that an explicit `use` in this file binds to `name`.
fn binding<'a>(file: &'a Value, name: &str) -> Result<Option<&'a str>, Ambiguous> {
    let mut bound = None;
    for reference in file["unresolvedReferences"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if reference["referenceKind"] != "imports" {
            continue;
        }
        // The statement also emits its root segment, which binds nothing.
        let Some(full) = reference["referenceName"]
            .as_str()
            .filter(|path| path.contains("::"))
        else {
            continue;
        };
        let import = import_at(file, reference).ok_or(Ambiguous)?;
        if local_name(import, reference).ok_or(Ambiguous)? != name {
            continue;
        }
        if !anchored(import, full) || bound.is_some_and(|other| other != full) {
            return Err(Ambiguous);
        }
        bound = Some(full);
    }
    Ok(bound)
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

/// Every module on the path needs exactly one `name.rs` or `name/mod.rs`.
fn module_file<'a>(files: &'a Files, root: &str, module: &[&str]) -> Option<(&'a str, &'a Value)> {
    let mut directory = root.to_owned();
    let mut found = None;
    for segment in module {
        directory = join(&directory, segment);
        let candidates = [format!("{directory}.rs"), format!("{directory}/mod.rs")];
        found = Some(unique(
            candidates.iter().filter_map(|c| files.get_key_value(c)),
        )?);
    }
    found.map(|(path, file)| (path.as_str(), file))
}

/// Crate root directory and module segments of a file. Files that the module
/// tree does not reach, such as `src/bin/tool.rs`, have their own crate root.
fn module_of<'p>(files: &Files, path: &'p str) -> Option<(&'p str, Vec<&'p str>)> {
    let parent = |p: &'p str| p.rsplit_once('/').map_or("", |(directory, _)| directory);
    let mut root = parent(path);
    while !["lib.rs", "main.rs"]
        .iter()
        .any(|name| files.contains_key(&join(root, name)))
    {
        if root.is_empty() {
            return None;
        }
        root = parent(root);
    }
    let stem = path[root.len()..]
        .trim_start_matches('/')
        .strip_suffix(".rs")?;
    if matches!(stem, "lib" | "main") {
        return Some((root, Vec::new()));
    }
    let module: Vec<_> = stem
        .strip_suffix("/mod")
        .unwrap_or(stem)
        .split('/')
        .collect();
    (module_file(files, root, &module)?.0 == path).then_some((root, module))
}

/// Split a `use` path into the file of its module and the item name.
fn target<'a, 'p>(
    files: &'a Files,
    path: &str,
    full: &'p str,
) -> Option<(&'a str, &'a Value, &'p str)> {
    let (prefix, item) = full.rsplit_once("::")?;
    let (root, current) = module_of(files, path)?;
    let at_root = current.is_empty();
    let mut module = current;
    let mut parts = prefix.split("::").peekable();
    match parts.peek() {
        Some(&"crate") => {
            module.clear();
            parts.next();
        }
        Some(&"self") => {
            parts.next();
        }
        _ => {}
    }
    while parts.next_if_eq(&"super").is_some() {
        module.pop()?;
    }
    // Any other first segment is a child module or an external crate. The
    // latter has no file below the current module.
    module.extend(parts);
    let (target, file) = if !module.is_empty() {
        module_file(files, root, &module)?
    } else if at_root {
        let (key, file) = files.get_key_value(path)?;
        (key.as_str(), file)
    } else {
        // A library and a binary in one directory both own this module.
        let roots = [join(root, "lib.rs"), join(root, "main.rs")];
        let (key, file) = unique(roots.iter().filter_map(|r| files.get_key_value(r)))?;
        (key.as_str(), file)
    };
    Some((target, file, item))
}

/// Find the only module-level item, following explicit re-exports. Glob
/// imports have no facts, and any explicit binding takes precedence over them.
fn lookup<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    name: &str,
    depth: usize,
) -> Option<&'a Value> {
    if depth > MAX_REEXPORTS {
        return None;
    }
    // Skip variables: `static F: fn() = run;` also mints a variable `run`.
    let mut declared = names
        .get(name)
        .into_iter()
        .flatten()
        .copied()
        .filter(|n| {
            n["filePath"] == path
                && n["qualifiedName"] == name
                && matches!(
                    n["kind"].as_str(),
                    Some("function" | "struct" | "enum" | "trait" | "type_alias")
                )
        })
        .peekable();
    let Some(full) = binding(file, name).ok()? else {
        return unique(declared);
    };
    if declared.peek().is_some() {
        return None;
    }
    let (path, file, item) = target(files, path, full)?;
    lookup(files, names, path, file, item, depth + 1)
}

fn called<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    name: &str,
    line: u64,
) -> Option<&'a Value> {
    let pool = names.get(name).map(Vec::as_slice).unwrap_or_default();
    // The kernel reduces self.name() and a.b.name() to a bare name. Any known
    // method with this name means the site does not prove a free function.
    if pool.iter().any(|n| n["kind"] == "method") {
        return None;
    }
    let covers = |node: &Value, line: u64| {
        node["startLine"].as_u64().is_some_and(|l| l <= line)
            && node["endLine"].as_u64().is_some_and(|l| l >= line)
    };
    let mut scopes: Vec<_> = nodes(file)
        .filter(|n| matches!(n["kind"].as_str(), Some("function" | "method")) && covers(n, line))
        .collect();
    scopes.sort_by_key(|n| Reverse(n["qualifiedName"].as_str().map_or(0, str::len)));
    for scope in scopes {
        // Any mention in the signature could be a parameter of that name.
        if scope["signature"]
            .as_str()
            .is_some_and(|s| s.split(|c| !word(c)).any(|token| token == name))
        {
            return None;
        }
        let nested = format!("{}::{name}", scope["qualifiedName"].as_str()?);
        let mut inner = pool
            .iter()
            .copied()
            .filter(|n| {
                n["kind"] == "function"
                    && n["filePath"] == path
                    && n["qualifiedName"] == nested
                    && n["startLine"].as_u64().is_some_and(|l| covers(scope, l))
            })
            .peekable();
        if inner.peek().is_some() {
            return unique(inner);
        }
    }
    lookup(files, names, path, file, name, 0).filter(|n| n["kind"] == "function")
}

pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    match site["referenceKind"].as_str()? {
        "imports" => {
            if !anchored(import_at(file, site)?, name) {
                return None;
            }
            let (module, target, item) = target(files, path, name)?;
            let node = lookup(files, names, module, target, item, 0)?;
            (node["filePath"] != path).then(|| Hit::imported(node))
        }
        "calls" if !name.is_empty() && name.chars().all(word) => {
            let node = called(files, names, path, file, name, site["line"].as_u64()?)?;
            // Scope and imports select the target. Ranking supplies the
            // reference resolver's metadata when it agrees.
            let candidates: Vec<_> = names
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|n| reachable(files, path, site, n))
                .collect();
            match ranking::choose(path, "rust", site, &candidates) {
                Some((best, confidence)) if best["id"] == node["id"] => Some(Hit {
                    node,
                    strategy: "exact-match",
                    confidence,
                }),
                _ if node["filePath"] != path => Some(Hit::imported(node)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const USE: &str = "use crate::math::twice;";

    fn node(path: &str, kind: &str, qualified: &str, start: u64, end: u64) -> Value {
        json!({"id":format!("{path}:{qualified}:{start}"), "kind":kind, "language":"rust",
               "name":qualified.rsplit("::").next(), "qualifiedName":qualified,
               "filePath":path, "startLine":start, "endLine":end,
               "startColumn":0, "endColumn":1})
    }

    fn function(path: &str, name: &str) -> Value {
        node(path, "function", name, 10, 12)
    }

    fn file(nodes: Vec<Value>) -> Value {
        json!({"nodes":nodes, "unresolvedReferences":[]})
    }

    /// Add a `use` node and one reference per (full path, text at its position).
    fn add_use(file: &mut Value, line: u64, column: u64, text: &str, paths: &[(&str, &str)]) {
        let place = |at: usize| {
            let before = &text[..at];
            let row = before.matches('\n').count() as u64;
            let start = before.rfind('\n').map_or(0, |n| n + 1);
            let units = before[start..].encode_utf16().count() as u64;
            (line + row, if row == 0 { column + units } else { units })
        };
        let (end_line, end_column) = place(text.len());
        file["nodes"].as_array_mut().unwrap().push(json!({
            "id":format!("use:{line}:{column}"), "kind":"import", "name":"crate",
            "qualifiedName":"crate", "signature":text, "startLine":line, "startColumn":column,
            "endLine":end_line, "endColumn":end_column
        }));
        let references = file["unresolvedReferences"].as_array_mut().unwrap();
        references.push(json!({"referenceKind":"imports", "referenceName":"crate",
                               "line":line, "column":column}));
        for (full, written) in paths {
            let (line, column) = place(text.find(written).unwrap());
            references.push(json!({"referenceKind":"imports", "referenceName":full,
                                   "line":line, "column":column}));
        }
    }

    fn with_use(text: &str, paths: &[(&str, &str)]) -> Value {
        let mut result = file(vec![]);
        add_use(&mut result, 1, 0, text, paths);
        result
    }

    fn simple_use(full: &str) -> Value {
        with_use(&format!("use {full};"), &[(full, full)])
    }

    fn project(entries: Vec<(&str, Value)>) -> Files {
        entries
            .into_iter()
            .map(|(path, file)| (path.to_owned(), file))
            .collect()
    }

    fn index(files: &Files) -> Names<'_> {
        let mut names = Names::new();
        for node in files.values().flat_map(nodes) {
            if node["kind"] != "import" {
                let name = node["name"].as_str().unwrap();
                names.entry(name).or_default().push(node);
            }
        }
        names
    }

    fn at(files: &Files, path: &str, site: &Value) -> Option<Value> {
        resolve(files, &index(files), path, &files[path], site)
            .map(|hit| json!([hit.node["id"], hit.strategy, hit.confidence]))
    }

    fn call(files: &Files, path: &str, name: &str, line: u64) -> Option<Value> {
        let site = json!({"fromNodeId":"caller", "referenceKind":"calls",
                          "referenceName":name, "line":line, "column":4});
        at(files, path, &site)
    }

    /// Outcomes of every import reference in a file, in order.
    fn imports(files: &Files, path: &str) -> Vec<Option<Value>> {
        files[path]["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| at(files, path, site))
            .collect()
    }

    #[test]
    fn explicit_use_links_the_import_and_the_call() {
        let mut files = project(vec![
            (
                "src/lib.rs",
                with_use(USE, &[("crate::math::twice", "crate::math")]),
            ),
            ("src/math.rs", file(vec![function("src/math.rs", "twice")])),
        ]);
        let id = "src/math.rs:twice:10";
        assert_eq!(
            call(&files, "src/lib.rs", "twice", 4),
            Some(json!([id, "exact-match", 0.9]))
        );
        let linked = Some(json!([id, "import", 0.9]));
        assert_eq!(imports(&files, "src/lib.rs"), [None, linked]);
        // An unrelated declaration must not take over a missing module.
        let math = files.remove("src/math.rs").unwrap();
        files.insert("src/other.rs".into(), math);
        assert_eq!(call(&files, "src/lib.rs", "twice", 4), None);
        assert_eq!(imports(&files, "src/lib.rs"), [None, None]);
    }

    #[test]
    fn use_selects_the_module_over_name_ranking() {
        let files = project(vec![
            ("lib.rs", simple_use("crate::math::twice")),
            ("alpha.rs", file(vec![function("alpha.rs", "twice")])),
            ("math.rs", file(vec![function("math.rs", "twice")])),
        ]);
        assert_eq!(
            call(&files, "lib.rs", "twice", 4),
            Some(json!(["math.rs:twice:10", "import", 0.9]))
        );
        // Without a binding, two or even one candidate elsewhere prove nothing.
        assert_eq!(call(&files, "alpha.rs", "missing", 4), None);
        let unbound = project(vec![
            ("lib.rs", file(vec![])),
            ("math.rs", file(vec![function("math.rs", "twice")])),
        ]);
        assert_eq!(call(&unbound, "lib.rs", "twice", 4), None);
    }

    #[test]
    fn local_calls_need_one_free_function() {
        let base = vec![function("lib.rs", "twice")];
        let files = project(vec![("lib.rs", file(base.clone()))]);
        assert_eq!(
            call(&files, "lib.rs", "twice", 20),
            Some(json!(["lib.rs:twice:10", "exact-match", 0.9]))
        );
        for name in ["x.twice", "math::twice", "twice::<u8>", "missing", ""] {
            assert_eq!(call(&files, "lib.rs", name, 20), None, "{name}");
        }
        for (kind, qualified, resolves) in [
            ("function", "twice", false),
            ("method", "Number::twice", false),
            ("variable", "twice", true),
        ] {
            let mut nodes = base.clone();
            nodes.push(node("lib.rs", kind, qualified, 30, 31));
            let files = project(vec![("lib.rs", file(nodes))]);
            assert_eq!(
                call(&files, "lib.rs", "twice", 20).is_some(),
                resolves,
                "{kind}"
            );
        }
        // self.twice() can name a method implemented in another file.
        let files = project(vec![
            ("lib.rs", file(base)),
            (
                "number.rs",
                file(vec![node("number.rs", "method", "Number::twice", 1, 2)]),
            ),
        ]);
        assert_eq!(call(&files, "lib.rs", "twice", 20), None);
    }

    #[test]
    fn nested_functions_and_parameters_shadow_the_module() {
        let mut outer = node("lib.rs", "function", "outer", 20, 30);
        outer["signature"] = "(value: u8) -> u8".into();
        let nested = node("lib.rs", "function", "outer::twice", 21, 22);
        let mut files = project(vec![(
            "lib.rs",
            file(vec![function("lib.rs", "twice"), outer, nested]),
        )]);
        let id = |files: &Files, line| call(files, "lib.rs", "twice", line).map(|v| v[0].clone());
        assert_eq!(id(&files, 25), Some(json!("lib.rs:outer::twice:21")));
        assert_eq!(id(&files, 40), Some(json!("lib.rs:twice:10")));
        files.get_mut("lib.rs").unwrap()["nodes"][1]["signature"] =
            "(twice: fn(u8) -> u8) -> u8".into();
        assert_eq!(id(&files, 25), None);
        assert_eq!(id(&files, 40), Some(json!("lib.rs:twice:10")));
    }

    #[test]
    fn use_lists_bind_aliases_by_position() {
        let text = "pub use crate::{\n    /* é */ math::{twice as double, half},\n};";
        let paths = [
            ("crate::math::twice", "twice"),
            ("crate::math::half", "half"),
        ];
        let files = project(vec![
            ("lib.rs", with_use(text, &paths)),
            (
                "math.rs",
                file(vec![
                    function("math.rs", "twice"),
                    function("math.rs", "half"),
                ]),
            ),
        ]);
        assert_eq!(
            call(&files, "lib.rs", "double", 8),
            Some(json!(["math.rs:twice:10", "import", 0.9]))
        );
        assert_eq!(
            call(&files, "lib.rs", "half", 8),
            Some(json!(["math.rs:half:10", "exact-match", 0.9]))
        );
        assert_eq!(call(&files, "lib.rs", "twice", 8), None);
        assert!(imports(&files, "lib.rs")[1..].iter().all(Option::is_some));
    }

    #[test]
    fn competing_or_unreadable_bindings_are_ambiguous() {
        let first = [("crate::math::twice", "crate::math")];
        let run = |second: &str, paths: &[(&str, &str)], column: u64| {
            let mut root = with_use(USE, &first);
            add_use(&mut root, 3, column, second, paths);
            let files = project(vec![
                ("lib.rs", root),
                ("alt.rs", file(vec![function("alt.rs", "twice")])),
                ("math.rs", file(vec![function("math.rs", "twice")])),
            ]);
            call(&files, "lib.rs", "twice", 8).is_some()
        };
        assert!(run(USE, &first, 4));
        assert!(!run(
            "use crate::alt::twice;",
            &[("crate::alt::twice", "crate::alt")],
            0
        ));
        assert!(!run(
            "use super::math::twice;",
            &[("super::math::twice", "super")],
            4
        ));
        assert!(!run(
            "use crate::alt::{r#fn};",
            &[("crate::alt::r#fn", "r#fn")],
            0
        ));
        // A declaration and an import of one name imply an inline module.
        let mut root = with_use(USE, &first);
        root["nodes"]
            .as_array_mut()
            .unwrap()
            .push(function("lib.rs", "twice"));
        let files = project(vec![
            ("lib.rs", root),
            ("math.rs", file(vec![function("math.rs", "twice")])),
        ]);
        assert_eq!(call(&files, "lib.rs", "twice", 8), None);
    }

    #[test]
    fn module_paths_follow_the_file_tree() {
        let files = project(
            [
                "a/src/lib.rs",
                "a/src/math.rs",
                "a/src/net/mod.rs",
                "a/src/net/tcp.rs",
                "a/src/dup.rs",
                "a/src/dup/mod.rs",
                "a/src/bin/tool.rs",
                "b/src/lib.rs",
                "b/src/main.rs",
                "b/src/math.rs",
                "loose.rs",
            ]
            .into_iter()
            .map(|path| (path, Value::Null))
            .collect(),
        );
        for (path, full, expected) in [
            ("a/src/lib.rs", "crate::math::f", Some("a/src/math.rs")),
            ("a/src/lib.rs", "math::f", Some("a/src/math.rs")),
            (
                "a/src/lib.rs",
                "self::net::tcp::f",
                Some("a/src/net/tcp.rs"),
            ),
            ("a/src/net/tcp.rs", "crate::math::f", Some("a/src/math.rs")),
            ("a/src/net/tcp.rs", "super::f", Some("a/src/net/mod.rs")),
            (
                "a/src/net/tcp.rs",
                "super::super::math::f",
                Some("a/src/math.rs"),
            ),
            ("a/src/net/mod.rs", "tcp::f", Some("a/src/net/tcp.rs")),
            ("a/src/math.rs", "crate::f", Some("a/src/lib.rs")),
            ("b/src/main.rs", "crate::f", Some("b/src/main.rs")),
            ("b/src/math.rs", "crate::f", None),
            ("a/src/lib.rs", "super::f", None),
            ("a/src/lib.rs", "crate::dup::f", None),
            ("a/src/lib.rs", "serde::f", None),
            ("a/src/lib.rs", "::math::f", None),
            ("a/src/lib.rs", "crate::math::Kind::f", None),
            ("a/src/math.rs", "net::f", None),
            ("a/src/bin/tool.rs", "crate::math::f", None),
            ("loose.rs", "crate::math::f", None),
        ] {
            assert_eq!(
                target(&files, path, full).map(|(found, _, _)| found),
                expected,
                "{path} {full}"
            );
        }
    }

    #[test]
    fn explicit_reexports_are_followed_and_cycles_stop() {
        let mut files = project(vec![
            ("lib.rs", simple_use("crate::math::twice")),
            ("math.rs", simple_use("crate::ops::twice")),
            ("ops.rs", file(vec![function("ops.rs", "twice")])),
        ]);
        let expected = Some(json!(["ops.rs:twice:10", "import", 0.9]));
        assert!(call(&files, "lib.rs", "twice", 8).is_some());
        assert_eq!(imports(&files, "lib.rs")[1], expected);
        files.insert("ops.rs".into(), simple_use("crate::math::twice"));
        assert_eq!(call(&files, "lib.rs", "twice", 8), None);
    }

    #[test]
    fn only_functions_are_call_targets() {
        let files = project(vec![
            ("lib.rs", simple_use("crate::shape::Circle")),
            (
                "shape.rs",
                file(vec![node("shape.rs", "struct", "Circle", 1, 3)]),
            ),
        ]);
        assert!(imports(&files, "lib.rs")[1].is_some());
        assert_eq!(call(&files, "lib.rs", "Circle", 8), None);
        let mut site = json!({"referenceKind":"function_ref", "referenceName":"Circle",
                              "line":8, "column":4});
        assert_eq!(at(&files, "lib.rs", &site), None);
        site["referenceKind"] = "instantiates".into();
        assert_eq!(at(&files, "lib.rs", &site), None);
    }
}
