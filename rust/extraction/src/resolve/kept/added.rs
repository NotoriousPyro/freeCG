// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! An edit that only adds declarations whose names nothing else mentions. Links are found
//! by names, so those of other files stay as they are.
use crate::{
    files::Doc,
    resolve::{go, php, script::face::shown},
    value::Value,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Reads the present text of a file after a change to it, as if it had been saved so.
pub type Again<'a> = dyn Fn(&str, &dyn Fn(&str) -> Option<String>) -> Option<Doc> + Sync + 'a;

/// Members that code can use without their name.
fn unnamed(name: &str, language: &str) -> bool {
    if matches!(name, "main" | "default") {
        return true;
    }
    match language {
        "typescript" | "tsx" | "javascript" | "jsx" | "python" | "go" | "c" => false,
        "cpp" => matches!(name, "begin" | "end"),
        "rust" => matches!(name, "next" | "into_iter" | "deref" | "deref_mut" | "index"),
        "csharp" => matches!(
            name,
            "Add"
                | "Current"
                | "Deconstruct"
                | "Dispose"
                | "DisposeAsync"
                | "GetAsyncEnumerator"
                | "GetAwaiter"
                | "GetEnumerator"
                | "Invoke"
                | "MoveNext"
        ),
        "dart" => matches!(name, "call" | "current" | "iterator" | "moveNext"),
        "swift" => matches!(
            name,
            "callAsFunction"
                | "dynamicMember"
                | "makeIterator"
                | "next"
                | "subscript"
                | "wrappedValue"
        ),
        _ => matches!(
            name,
            "apply"
                | "call"
                | "close"
                | "compareTo"
                | "contains"
                | "equals"
                | "flatMap"
                | "foreach"
                | "get"
                | "getValue"
                | "hasNext"
                | "invoke"
                | "iterator"
                | "map"
                | "next"
                | "provideDelegate"
                | "rangeTo"
                | "set"
                | "setValue"
                | "unapply"
                | "unapplySeq"
                | "update"
                | "withFilter"
        ),
    }
}

/// Constructors. Code names the type.
const MAKES: &[&str] = &["constructor", "__construct", "__init__", "init"];

pub(super) type Lines = (usize, usize);

/// What an edit added.
#[derive(Debug, Default, PartialEq)]
struct Added {
    names: BTreeSet<String>,
    lines: Vec<Lines>,
}

pub(super) fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node[key].as_str().unwrap_or_default()
}

pub(super) fn lines(node: &Value) -> Option<Lines> {
    let line = |key: &str| usize::try_from(node[key].as_u64()?).ok();
    Some((line("startLine")?, line("endLine")?))
}

/// The names that lead to a declaration.
fn names(name: &str, language: &str, into: &mut BTreeSet<String>) -> Option<()> {
    if language == "php" {
        let name = name.trim_start_matches('$');
        let magic = name.starts_with("__") && !MAKES.contains(&name);
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let known = !magic && !name.is_empty() && name.chars().all(word);
        return known.then(|| into.extend([name.to_owned(), name.to_lowercase()]));
    }
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    if unnamed(name, language)
        || MAKES.contains(&name)
        || name.is_empty()
        || name.starts_with("__")
        || !name.chars().all(word)
        || name.starts_with("component")
    {
        return None;
    }
    into.insert(name.to_owned());
    if matches!(language, "java" | "kotlin" | "scala" | "swift") {
        // A property and its methods.
        let upper = |s: &&str| s.starts_with(|c: char| !c.is_lowercase());
        let mut parts = ["get", "set", "is"].iter();
        let rest = parts.find_map(|start| name.strip_prefix(start).filter(upper));
        let rest = rest.filter(|rest| !rest.is_empty()).unwrap_or(name);
        let mut chars = rest.chars();
        let (first, rest) = (chars.next()?, chars.as_str());
        into.insert(first.to_lowercase().chain(rest.chars()).collect());
        let first: String = first.to_uppercase().collect();
        into.extend(["get", "set", "is"].map(|start| format!("{start}{first}{rest}")));
    }
    if language == "csharp" {
        let short = name.strip_suffix("Attribute");
        into.extend(short.filter(|s| !s.is_empty()).map(str::to_owned));
    }
    Some(())
}

/// Adds the names that lead to a node. `None` if code can use it without one.
pub(super) fn name_of(node: &Value, language: &str, into: &mut BTreeSet<String>) -> Option<()> {
    let name = text(node, "name");
    if text(node, "kind") == "parameter" || name.starts_with(['<', '~']) {
        return Some(());
    }
    if MAKES.contains(&name) {
        let whole = text(node, "qualifiedName");
        let of = whole.strip_suffix(name)?.trim_end_matches([':', '.', '#']);
        return names(of.rsplit([':', '.', '#']).next()?, language, into);
    }
    names(name, language, into)
}

/// The declarations that only the new file has. `None` if they can have links that need no name.
fn added(old: &Value, new: &Value) -> Option<Added> {
    let key = |node| (text(node, "kind"), text(node, "qualifiedName"));
    let known: HashSet<_> = shown(old).map(key).collect();
    let mut fresh = Vec::new();
    for node in shown(new).filter(|node| !known.contains(&key(node))) {
        fresh.push((lines(node)?, node));
    }
    // The outer ones first.
    fresh.sort_by_key(|((start, end), _)| (*start, usize::MAX - end));
    let mut all = Added::default();
    for ((start, end), node) in fresh {
        let (kind, name) = (text(node, "kind"), text(node, "name"));
        let language = text(node, "language");
        if matches!(kind, "file" | "import" | "export" | "route") || language == "vbnet" {
            return None;
        }
        let inside = (all.lines.last()).is_some_and(|last| last.0 <= start && end <= last.1);
        if !inside {
            all.lines.push((start, end));
        }
        // The first export makes a module of a script.
        let exports = |node: &Value| node["isExported"] == true;
        let script = matches!(language, "typescript" | "tsx" | "javascript" | "jsx");
        if script && exports(node) && !shown(old).any(exports) {
            return None;
        }
        if kind != "parameter" && !(inside && MAKES.contains(&name)) {
            names(name, language, &mut all.names)?;
        }
    }
    // Members and types can come from code and comments, and a trait can use what the
    // class that has it adds.
    if !new["php"].is_null() {
        php::face::missing(&new["php"], &old["php"], &mut all.names)?;
    }
    // What a type extends can be asked for its subtypes.
    let within = |line: usize| all.lines.iter().any(|(a, b)| (*a..=*b).contains(&line));
    let mut sites = new["unresolvedReferences"].as_array().into_iter().flatten();
    let extends = sites.any(|site| {
        matches!(text(site, "referenceKind"), "extends" | "implements")
            && (site["line"].as_u64()).is_none_or(|line| within(line as usize))
    });
    (!extends && !all.lines.is_empty()).then_some(all)
}

/// The text without these lines, and without the comments and attributes above them. The
/// others keep their numbers.
pub(super) fn without(source: &str, gone: &[Lines], language: &str) -> Option<String> {
    let mut all: Vec<&str> = source.split_inclusive('\n').collect();
    let marks: &[&str] = match language {
        "python" => &["#", "@"],
        "rust" => &["//", "/*", "*", "#["],
        "php" => &["//", "/*", "*", "#"],
        "csharp" => &["//", "/*", "*", "["],
        "c" | "cpp" => &["//", "/*", "*", "template", "[["],
        _ => &["//", "/*", "*", "@"],
    };
    let blank = |line: &str| if line.ends_with('\n') { "\n" } else { "" };
    for (start, end) in gone {
        let own = all.get(start.checked_sub(1)?..*end)?;
        let whole = |line: &&str| {
            let line = line.trim_start();
            line.starts_with("export default") || line.starts_with("export =")
        };
        // Other files give such an export a name of their own. Directives reach further.
        let c = matches!(language, "c" | "cpp" | "csharp");
        if own.iter().any(whole) || c && own.iter().any(|l| l.trim_start().starts_with('#')) {
            return None;
        }
        let mut from = start - 1;
        while from > 0
            && marks
                .iter()
                .any(|m| all[from - 1].trim_start().starts_with(m))
        {
            from -= 1;
        }
        all[from..*end]
            .iter_mut()
            .for_each(|line| *line = blank(line));
    }
    Some(all.concat())
}

/// The new file as it would be without the declarations that the edit added, and the names
/// that lead to them.
pub fn less(
    path: &str,
    (old, new): (&Doc, &Doc),
    again: &Again<'_>,
) -> Option<(Doc, BTreeSet<String>)> {
    let added = added(old.value(), new.value())?;
    let language = text(shown(new.value()).next()?, "language");
    let doc = again(path, &|source| without(source, &added.lines, language))?;
    // The same nodes at the same places.
    let ids: HashSet<_> = shown(new.value()).map(|node| text(node, "id")).collect();
    let same = shown(doc.value()).all(|node| ids.contains(text(node, "id")));
    same.then_some((doc, added.names))
}

/// Whether the imports of Go files mean the same, see `go::face`.
pub(super) fn same_imports(old: &Doc, new: &Doc, names: &HashMap<String, String>) -> bool {
    go::face::same_imports(&old.value()["go"], &new.value()["go"], names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::Files, local::Extractor, resolve::script::face::same};

    fn read(path: &str, language: &str, text: &str) -> Doc {
        let file = Extractor::Native.extract_for_resolution(path, language, text);
        file.unwrap().into()
    }

    /// Whether the links of a file that has `other` as its text stay.
    fn stays(path: &str, language: &str, [old, new, other]: [&str; 3]) -> bool {
        let docs = [("other", other), (path, old)]
            .map(|(name, text)| (name.to_owned(), read(path, language, text).value().clone()));
        let files: Files = docs.into_iter().collect();
        let (old, next) = (read(path, language, old), read(path, language, new));
        assert!(!same(&old, &next), "{new}");
        let again = |path: &str, edit: &dyn Fn(&str) -> Option<String>| {
            Some(read(path, language, &edit(new)?))
        };
        less(path, (&old, &next), &again).is_some_and(|(doc, names)| {
            let names = names.iter().map(String::as_str).collect();
            let mut all = (0..files.len()).map(|i| files.doc(i));
            same(&old, &doc) && !all.any(|doc| doc.names_any(&names))
        })
    }

    #[test]
    fn a_new_name_changes_no_link_of_other_files() {
        let cases = [
            (
                "a.ts",
                "typescript",
                "export function a(): number { return 1; }\n",
                "/** New. */\nexport function fresh(x: number) { return a(); }\n",
            ),
            (
                "a.py",
                "python",
                "def a():\n    return 1\n",
                "# New.\n@wraps\ndef fresh(x):\n    return a()\n",
            ),
            (
                "a.go",
                "go",
                "package p\n\nfunc A() int { return 1 }\n",
                "// New.\nfunc Fresh() int { return A() }\n",
            ),
            (
                "a.rs",
                "rust",
                "pub fn a() -> u8 { 1 }\n",
                "/// New.\n#[inline]\npub fn fresh() -> u8 { a() }\n",
            ),
            (
                "a.c",
                "c",
                "int a(void) { return 1; }\n",
                "/* New. */\nint fresh(void) { return a(); }\n",
            ),
            (
                "a.cpp",
                "cpp",
                "int a() { return 1; }\n",
                "// New.\nint fresh() { return a(); }\n",
            ),
            (
                "A.java",
                "java",
                "class A { int a() { return 1; } }\n",
                "// New.\nclass Fresh { int more() { return 1; } }\n",
            ),
            (
                "A.kt",
                "kotlin",
                "fun a(): Int { return 1 }\n",
                "// New.\nfun fresh(): Int { return a() }\n",
            ),
            (
                "A.scala",
                "scala",
                "class A { def a(): Int = 1 }\n",
                "// New.\nclass Fresh { def more(): Int = 1 }\n",
            ),
            (
                "A.cs",
                "csharp",
                "class A { int M() { return 1; } }\n",
                "// New.\n[Fine]\nclass Fresh { int More() { return 1; } }\n",
            ),
            (
                "a.dart",
                "dart",
                "int a() { return 1; }\n",
                "/// New.\nint fresh() { return a(); }\n",
            ),
            (
                "a.swift",
                "swift",
                "func a() -> Int { return 1 }\n",
                "/// New.\nfunc fresh() -> Int { return a() }\n",
            ),
            (
                "a.php",
                "php",
                "<?php\nfunction a(): int { return 1; }\n",
                "/** New. */\nfunction fresh(): int { return a(); }\n",
            ),
        ];
        for (path, language, old, more) in cases {
            for new in [format!("{old}{more}"), format!("{old}\n{more}\n")] {
                assert!(stays(path, language, [old, &new, old]), "{path}");
                // Another file waits for this name.
                assert!(!stays(path, language, [old, &new, &new]), "{path}");
            }
        }
    }

    #[test]
    fn other_changes_can_change_links() {
        let old = "export class A {\n  run() { return 1; }\n}\n";
        let ts = |new: &str| stays("a.ts", "typescript", [old, new, old]);
        assert!(ts(
            "export class A {\n  more() { return 1; }\n  run() { return 1; }\n}\n"
        ));
        assert!(ts(&format!("{old}class B {{\n  constructor() {{}}\n}}\n")));
        for new in [
            "export class A {\n  run(x: number) { return 1; }\n  more() {}\n}\n".to_owned(),
            "export class A {\n  constructor() {}\n  run() { return 1; }\n}\n".to_owned(),
            format!("{old}export default function more() {{}}\n"),
            format!("{old}class B extends A {{}}\n"),
            format!("{old}import {{ more }} from './more';\n"),
        ] {
            assert!(!ts(&new), "{new}");
        }
        let script = "function a() { return 1; }\n";
        let module = format!("{script}export function more() {{}}\n");
        assert!(!stays("a.ts", "typescript", [script, &module, script]));
        // The old text already waits for the name.
        let waits = "export const a = more();\n";
        let has = format!("{waits}function more() {{ return 1; }}\n");
        assert!(!stays("a.ts", "typescript", [waits, &has, old]));
    }

    #[test]
    fn a_property_has_the_names_of_its_methods() {
        let of = |name: &str, language: &str| {
            let mut all = BTreeSet::new();
            names(name, language, &mut all).map(|()| all.into_iter().collect::<Vec<_>>())
        };
        let all = ["getSize", "isSize", "setSize", "size"].map(str::to_owned);
        assert_eq!(of("getSize", "java").unwrap(), all);
        assert_eq!(of("size", "kotlin").unwrap(), all);
        let short = ["Old", "OldAttribute"].map(str::to_owned);
        assert_eq!(of("OldAttribute", "csharp").unwrap(), short);
        assert_eq!(of("__call__", "python"), None);
        assert_eq!(of("operator+", "cpp"), None);
    }
}
