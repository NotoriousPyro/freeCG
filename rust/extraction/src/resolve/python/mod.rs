// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Python calls to same-file declarations and explicit `from` imports.
//!
//! The reference resolver never marks Python nodes as exported, so its import
//! strategy cannot reach an imported symbol. Unaliased names are linked by
//! exact-name ranking and aliases stay unresolved. Here the import statement
//! selects the target. Ranking only supplies metadata when it agrees.

use super::{identifier, nodes, ranking, reachable, unique, Files, Hit};
use serde_json::Value;
use std::cmp::Reverse;

const MAX_REEXPORTS: usize = 8;

// PYTHON_BUILT_INS in src/resolution/index.ts.
fn builtin(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "len"
            | "range"
            | "str"
            | "int"
            | "float"
            | "list"
            | "dict"
            | "set"
            | "tuple"
            | "open"
            | "input"
            | "type"
            | "isinstance"
            | "hasattr"
            | "getattr"
            | "setattr"
            | "super"
            | "self"
            | "cls"
            | "None"
            | "True"
            | "False"
    )
}

// isExternalImport in src/resolution/import-resolver.ts.
fn external(module: &str) -> bool {
    matches!(
        module.split('.').next(),
        Some(
            "os" | "sys"
                | "json"
                | "re"
                | "math"
                | "datetime"
                | "collections"
                | "typing"
                | "pathlib"
                | "logging"
        )
    )
}

fn covers(node: &Value, line: u64) -> bool {
    node["startLine"].as_u64().is_some_and(|l| l <= line)
        && node["endLine"].as_u64().is_some_and(|l| l >= line)
}

fn callable(node: &Value) -> bool {
    matches!(node["kind"].as_str(), Some("function" | "class"))
}

fn declarations<'a>(file: &'a Value, name: &str) -> Vec<&'a Value> {
    nodes(file)
        .filter(|n| n["kind"] != "import" && n["name"] == name && n["qualifiedName"] == name)
        .collect()
}

// Imports in a class body do not bind names for the module or its methods.
fn imports(file: &Value) -> impl Iterator<Item = &Value> {
    nodes(file).filter(|n| n["kind"] == "import" && n["qualifiedName"] == n["name"])
}

/// Pairs of original and local names. A star is `*`, and a plain module
/// import has an empty original because it does not bind a symbol.
fn clause(import: &Value) -> Option<Vec<(String, String)>> {
    let text = import["signature"]
        .as_str()?
        .lines()
        .map(|line| {
            let code = line.split('#').next().unwrap_or_default();
            code.trim_end().trim_end_matches('\\')
        })
        .collect::<Vec<_>>()
        .join(" ");
    let (plain, list) = match text.strip_prefix("from") {
        Some(rest) => {
            let tail = rest.trim_start().strip_prefix(import["name"].as_str()?)?;
            (false, tail.trim_start().strip_prefix("import")?.trim())
        }
        None => (true, text.strip_prefix("import")?.trim()),
    };
    let list = match list.strip_prefix('(') {
        Some(inner) => inner.strip_suffix(')')?.trim(),
        None => list,
    };
    if !plain && list == "*" {
        return Some(vec![("*".into(), "*".into())]);
    }
    list.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            let words: Vec<_> = item.split_whitespace().collect();
            let (original, local) = match words.as_slice() {
                [name] if plain => ("", name.split('.').next()?),
                [name] => (*name, *name),
                [_, "as", alias] if plain => ("", *alias),
                [name, "as", alias] => (*name, *alias),
                _ => return None,
            };
            Some((original.to_owned(), local.to_owned()))
        })
        .collect()
}

/// Absolute imports search the repository root and the importing script's
/// directory. More than one matching file is ambiguous.
fn module_file<'a>(files: &'a Files, path: &str, module: &str) -> Option<(&'a str, &'a Value)> {
    let rest = module.trim_start_matches('.');
    let dots = module.len() - rest.len();
    if !(rest.split('.').all(identifier) || rest.is_empty() && dots > 0) {
        return None;
    }
    let mut directory: Vec<_> = path.split('/').collect();
    directory.pop();
    for _ in 1..dots {
        directory.pop()?;
    }
    let mut bases = vec![directory];
    if dots == 0 {
        if external(module) {
            return None;
        }
        bases.push(Vec::new());
    }
    let mut found: Option<(&str, &Value)> = None;
    for mut base in bases {
        base.extend(rest.split('.').filter(|part| !part.is_empty()));
        let package = base.iter().copied().chain(["__init__.py"]);
        let mut candidates = vec![package.collect::<Vec<_>>().join("/")];
        if !rest.is_empty() {
            candidates.push(format!("{}.py", base.join("/")));
        }
        for candidate in candidates {
            let Some((key, file)) = files.get_key_value(&candidate) else {
                continue;
            };
            if found.is_some_and(|(previous, _)| previous != key.as_str()) {
                return None;
            }
            found = Some((key.as_str(), file));
        }
    }
    found.filter(|(target, _)| *target != path)
}

// Unreadable import clauses might bind the name, so count them as bindings.
fn binds(file: &Value, name: &str) -> bool {
    !declarations(file, name).is_empty()
        || imports(file).any(|import| {
            clause(import).is_none_or(|names| names.iter().any(|(_, local)| local == name))
        })
}

/// Find the only possible module-level binding, following explicit re-exports.
fn lookup<'a>(
    files: &'a Files,
    path: &str,
    file: &'a Value,
    name: &str,
    depth: usize,
) -> Option<&'a Value> {
    if depth > MAX_REEXPORTS {
        return None;
    }
    let mut bound: Option<(&str, String)> = None;
    for import in imports(file) {
        let module = import["name"].as_str()?;
        for (original, local) in clause(import)? {
            if original == "*" {
                if module_file(files, path, module).is_some_and(|(_, target)| binds(target, name)) {
                    return None;
                }
            } else if local == name {
                let next = (module, original);
                if next.1.is_empty() || bound.as_ref().is_some_and(|b| *b != next) {
                    return None;
                }
                bound = Some(next);
            }
        }
    }
    let declared = declarations(file, name);
    let Some((module, original)) = bound else {
        return unique(declared.into_iter()).filter(|n| callable(n));
    };
    if !declared.is_empty() {
        return None;
    }
    let (target_path, target) = module_file(files, path, module)?;
    lookup(files, target_path, target, &original, depth + 1)
}

fn has_parameter(signature: &str, name: &str) -> bool {
    let mut chars = signature.chars();
    let mut quote = None;
    let mut depth = 0;
    let mut token = String::new();
    let mut in_name = false;
    while let Some(c) = chars.next() {
        if let Some(end) = quote {
            if c == '\\' {
                chars.next();
            } else if c == end {
                quote = None;
            }
            continue;
        }
        match c {
            '#' => while chars.next().is_some_and(|c| c != '\n') {},
            '\'' | '"' => quote = Some(c),
            '(' | '[' | '{' => {
                depth += 1;
                in_name = depth == 1;
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return in_name && token == name;
                }
            }
            ',' | ':' | '=' if depth == 1 => {
                if in_name && token == name {
                    return true;
                }
                token.clear();
                in_name = c == ',';
            }
            _ if in_name && c != '*' && !c.is_whitespace() => token.push(c),
            _ => {}
        }
    }
    false
}

fn called<'a>(
    files: &'a Files,
    path: &str,
    file: &'a Value,
    name: &str,
    line: u64,
) -> Option<&'a Value> {
    // The kernel reduces self.name() and factory().name() to a bare name.
    // A method here means the site does not prove a module-level callee.
    if nodes(file).any(|n| n["kind"] == "method" && n["name"] == name) {
        return None;
    }
    let mut scopes: Vec<_> = nodes(file)
        .filter(|n| matches!(n["kind"].as_str(), Some("function" | "method")) && covers(n, line))
        .collect();
    scopes.sort_by_key(|n| Reverse(n["qualifiedName"].as_str().map_or(0, str::len)));
    for scope in scopes {
        if scope["signature"]
            .as_str()
            .is_some_and(|s| has_parameter(s, name))
        {
            return None;
        }
        let nested = format!("{}::{name}", scope["qualifiedName"].as_str()?);
        let mut inner = nodes(file)
            .filter(|n| {
                n["kind"] != "import"
                    && n["qualifiedName"] == nested
                    && n["startLine"].as_u64().is_some_and(|l| covers(scope, l))
            })
            .peekable();
        if inner.peek().is_some() {
            return unique(inner).filter(|n| callable(n));
        }
    }
    lookup(files, path, file, name, 0)
}

fn imported<'a>(
    files: &'a Files,
    path: &str,
    file: &'a Value,
    name: &str,
    site: &Value,
) -> Option<&'a Value> {
    let line = site["line"].as_u64()?;
    let (import, original) = unique(imports(file).filter(|n| covers(n, line)).filter_map(|n| {
        let (original, _) = clause(n)?.into_iter().find(|(_, local)| local == name)?;
        Some((n, original))
    }))?;
    // `from tool import tool` also emits a module reference at the statement.
    if import["startLine"] == site["line"] && import["startColumn"] == site["column"] {
        return None;
    }
    let module = import["name"].as_str()?;
    let dot = if module.ends_with('.') { "" } else { "." };
    // The reference resolver links a submodule file before any symbol.
    if module_file(files, path, &format!("{module}{dot}{original}")).is_some() {
        return None;
    }
    lookup(files, path, file, name, 0)
}

pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &super::Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"]
        .as_str()
        .filter(|n| identifier(n) && !builtin(n))?;
    let node = match site["referenceKind"].as_str()? {
        "calls" => called(files, path, file, name, site["line"].as_u64()?)?,
        "imports" => imported(files, path, file, name, site)?,
        _ => return None,
    };
    let candidates: Vec<_> = names
        .get(name)
        .into_iter()
        .flatten()
        .copied()
        .filter(|n| reachable(files, path, site, n))
        .collect();
    match ranking::choose(path, "python", site, &candidates) {
        Some((best, confidence)) if best["id"] == node["id"] => Some(Hit {
            node,
            strategy: "exact-match",
            confidence,
        }),
        _ if node["filePath"] != path => Some(Hit::imported(node)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str, start: u64, end: u64) -> Value {
        json!({"id":format!("{path}:{qualified}:{start}"), "kind":kind, "language":"python",
               "name":qualified.rsplit("::").next(), "qualifiedName":qualified,
               "filePath":path, "startLine":start, "endLine":end, "startColumn":0})
    }

    fn import(path: &str, module: &str, line: u64, signature: &str) -> Value {
        let end = line + signature.matches('\n').count() as u64;
        let mut result = node(path, "import", module, line, end);
        result["signature"] = signature.into();
        result
    }

    fn files(list: Vec<(&str, Vec<Value>)>) -> Files {
        list.into_iter()
            .map(|(path, nodes)| (path.to_owned(), json!({"nodes":nodes})))
            .collect()
    }

    fn at(files: &Files, path: &str, kind: &str, name: &str, line: u64) -> Option<Value> {
        let site = json!({"fromNodeId":"caller", "referenceKind":kind,
                          "referenceName":name, "line":line, "column":4});
        resolve(
            files,
            &super::super::language_indexes(files)
                .remove("python")
                .unwrap_or_default(),
            path,
            &files[path],
            &site,
        )
        .map(|hit| json!([hit.node["id"], hit.strategy, hit.confidence]))
    }

    fn call(files: &Files, name: &str) -> Option<Value> {
        at(files, "main.py", "calls", name, 20)
    }

    #[test]
    fn same_file_calls_require_one_callable_declaration() {
        let run = node("main.py", "function", "run", 1, 2);
        let class = node("main.py", "class", "Thing", 4, 5);
        let mut all = files(vec![("main.py", vec![run, class])]);
        assert_eq!(
            call(&all, "run"),
            Some(json!(["main.py:run:1", "exact-match", 0.9]))
        );
        assert_eq!(
            call(&all, "Thing"),
            Some(json!(["main.py:Thing:4", "exact-match", 0.9]))
        );
        for name in ["missing", "main.run", "print"] {
            assert_eq!(call(&all, name), None);
        }
        assert_eq!(at(&all, "main.py", "function_ref", "run", 20), None);
        for (kind, qualified) in [
            ("function", "run"),
            ("variable", "run"),
            ("method", "Thing::run"),
        ] {
            let mut changed = all.clone();
            changed.get_mut("main.py").unwrap()["nodes"]
                .as_array_mut()
                .unwrap()
                .push(node("main.py", kind, qualified, 8, 9));
            assert_eq!(call(&changed, "run"), None, "{kind}");
        }
        // Another file does not make the lexical binding ambiguous.
        all.extend(files(vec![(
            "other.py",
            vec![node("other.py", "function", "run", 1, 2)],
        )]));
        assert_eq!(
            call(&all, "run"),
            Some(json!(["main.py:run:1", "exact-match", 0.4]))
        );
    }

    #[test]
    fn nested_functions_and_parameters_shadow_the_module() {
        let mut outer = node("main.py", "function", "outer", 5, 12);
        outer["signature"] = "(value, *, other: int = f(1, run)) -> run".into();
        let nested = node("main.py", "function", "outer::inner", 6, 7);
        let run = node("main.py", "function", "run", 1, 2);
        let mut all = files(vec![("main.py", vec![run, outer, nested])]);
        assert_eq!(
            at(&all, "main.py", "calls", "inner", 10).unwrap()[0],
            "main.py:outer::inner:6"
        );
        assert_eq!(call(&all, "inner"), None);
        assert_eq!(
            at(&all, "main.py", "calls", "run", 10).unwrap()[0],
            "main.py:run:1"
        );
        all.get_mut("main.py").unwrap()["nodes"][1]["signature"] = "(value, run=None)".into();
        assert_eq!(at(&all, "main.py", "calls", "run", 10), None);
        assert!(call(&all, "run").is_some());
    }

    #[test]
    fn parameter_names_exclude_defaults_annotations_and_returns() {
        let signature = "(a, *args, b: T[x, y] = \"q, r\", # c, d\n **options) -> z";
        for name in ["a", "args", "b", "options"] {
            assert!(has_parameter(signature, name), "{name}");
        }
        for name in ["T", "x", "y", "q", "r", "c", "d", "z"] {
            assert!(!has_parameter(signature, name), "{name}");
        }
        assert!(!has_parameter("()", "a"));
    }

    #[test]
    fn explicit_module_wins_over_name_ranking() {
        let source = |module: &str| {
            let signature = format!("from {module} import run");
            import("main.py", module, 1, &signature)
        };
        let target = |path: &str| node(path, "function", "run", 1, 2);
        let mut all = files(vec![
            ("main.py", vec![source("beta")]),
            ("alpha.py", vec![target("alpha.py")]),
            ("beta.py", vec![target("beta.py")]),
        ]);
        // The oracle's first equal score is alpha, which was not imported.
        for kind in ["calls", "imports"] {
            assert_eq!(
                at(&all, "main.py", kind, "run", 1),
                Some(json!(["beta.py:run:1", "import", 0.9]))
            );
        }
        all.insert("main.py".into(), json!({"nodes":[source("alpha")]}));
        assert_eq!(
            call(&all, "run"),
            Some(json!(["alpha.py:run:1", "exact-match", 0.4]))
        );
        all.remove("beta.py");
        assert_eq!(
            call(&all, "run"),
            Some(json!(["alpha.py:run:1", "exact-match", 0.9]))
        );
        // Never fall back to an unrelated declaration when the module is gone.
        all.insert("main.py".into(), json!({"nodes":[source("beta")]}));
        assert_eq!(call(&all, "run"), None);
        all.insert("main.py".into(), json!({"nodes":[]}));
        assert_eq!(call(&all, "run"), None);
    }

    #[test]
    fn aliases_bind_only_the_local_spelling() {
        for signature in [
            "from lib import run as start",
            "from lib import (\n    other,  # first, second\n    run as start,\n)",
            "from lib import other, \\\n    run as start",
        ] {
            let all = files(vec![
                ("main.py", vec![import("main.py", "lib", 1, signature)]),
                ("lib.py", vec![node("lib.py", "function", "run", 3, 4)]),
                (
                    "noise.py",
                    vec![node("noise.py", "function", "start", 1, 2)],
                ),
            ]);
            let expected = Some(json!(["lib.py:run:3", "import", 0.9]));
            assert_eq!(call(&all, "start"), expected);
            assert_eq!(at(&all, "main.py", "imports", "start", 1), expected);
            assert_eq!(call(&all, "run"), None);
            assert_eq!(call(&all, "other"), None);
        }
    }

    #[test]
    fn competing_bindings_are_ambiguous() {
        let first = import("main.py", "lib", 1, "from lib import run");
        let target = |path: &str| node(path, "function", "run", 1, 2);
        for (second, resolves) in [
            (import("main.py", "lib", 3, "from lib import run"), true),
            (import("main.py", "alt", 3, "from alt import run"), false),
            (import("main.py", "alt", 3, "from alt import *"), false),
            (import("main.py", "gone", 3, "from gone import *"), true),
            (import("main.py", "run", 3, "import run"), false),
            (import("main.py", "alt", 3, "import alt as run"), false),
            (node("main.py", "function", "run", 3, 4), false),
            (node("main.py", "variable", "run", 3, 3), false),
        ] {
            let all = files(vec![
                ("main.py", vec![first.clone(), second.clone()]),
                ("lib.py", vec![target("lib.py")]),
                ("alt.py", vec![target("alt.py")]),
            ]);
            assert_eq!(call(&all, "run").is_some(), resolves, "{second}");
        }
    }

    #[test]
    fn module_paths_decline_collisions_external_and_escaping_names() {
        let paths = |list: &[&str]| -> Files {
            list.iter()
                .map(|p| ((*p).to_owned(), Value::Null))
                .collect()
        };
        let find = |files: &Files, path: &str, module: &str| {
            module_file(files, path, module).map(|(target, _)| target.to_owned())
        };
        let all = paths(&[
            "lib.py",
            "json.py",
            "both.py",
            "both/__init__.py",
            "app/lib.py",
            "app/local.py",
            "app/__init__.py",
            "app/sub/tool.py",
        ]);
        for (path, module, expected) in [
            ("main.py", "lib", Some("lib.py")),
            ("main.py", "app.local", Some("app/local.py")),
            ("main.py", "app", Some("app/__init__.py")),
            ("app/main.py", "local", Some("app/local.py")),
            ("app/main.py", ".lib", Some("app/lib.py")),
            ("app/main.py", "..lib", Some("lib.py")),
            ("app/main.py", ".", Some("app/__init__.py")),
            ("app/sub/x.py", "..local", Some("app/local.py")),
            ("app/main.py", "lib", None),
            ("main.py", "both", None),
            ("main.py", "json", None),
            ("main.py", "tool", None),
            ("main.py", "..lib", None),
            ("main.py", "", None),
            ("lib.py", "lib", None),
        ] {
            assert_eq!(
                find(&all, path, module).as_deref(),
                expected,
                "{path} {module}"
            );
        }
    }

    #[test]
    fn explicit_reexports_are_followed_and_cycles_stop() {
        let mut all = files(vec![
            (
                "main.py",
                vec![import("main.py", "pkg", 1, "from pkg import run")],
            ),
            (
                "pkg/__init__.py",
                vec![import(
                    "pkg/__init__.py",
                    ".impl",
                    1,
                    "from .impl import start as run",
                )],
            ),
            (
                "pkg/impl.py",
                vec![node("pkg/impl.py", "function", "start", 1, 2)],
            ),
        ]);
        assert_eq!(
            call(&all, "run"),
            Some(json!(["pkg/impl.py:start:1", "import", 0.9]))
        );
        all.insert(
            "pkg/impl.py".into(),
            json!({"nodes":[import("pkg/impl.py", ".", 1, "from . import run as start")]}),
        );
        assert_eq!(call(&all, "run"), None);
    }

    #[test]
    fn import_sites_leave_modules_to_the_module_resolver() {
        let mut all = files(vec![
            (
                "main.py",
                vec![import("main.py", "run", 1, "from run import run")],
            ),
            ("run.py", vec![node("run.py", "function", "run", 1, 2)]),
        ]);
        assert!(at(&all, "main.py", "imports", "run", 1).is_some());
        let module = json!({"referenceKind":"imports", "referenceName":"run",
                            "line":1, "column":0});
        assert!(resolve(
            &all,
            &super::super::language_indexes(&all)
                .remove("python")
                .unwrap_or_default(),
            "main.py",
            &all["main.py"],
            &module
        )
        .is_none());
        all = files(vec![
            (
                "main.py",
                vec![import("main.py", "pkg", 1, "from pkg import run")],
            ),
            (
                "pkg/__init__.py",
                vec![node("pkg/__init__.py", "function", "run", 1, 2)],
            ),
            ("pkg/run.py", vec![]),
        ]);
        assert_eq!(at(&all, "main.py", "imports", "run", 1), None);
        assert!(call(&all, "run").is_some());
    }
}
