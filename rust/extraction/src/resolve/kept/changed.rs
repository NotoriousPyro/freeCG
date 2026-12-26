// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! An edit that changes, adds or removes some declarations. Links are found by names, so
//! only files that mention these can get other links, and those that mention what depends
//! on them.
use super::added::{lines, name_of, text, without, Lines};
use crate::{
    files::{Doc, Files},
    parallel,
    resolve::{
        php,
        script::face::{face, shown},
    },
    value::Value,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
};

/// The texts of files, and what is in a text.
pub trait Texts: Sync {
    /// The text of a file before the edit, if it is known. Also of one without an edit.
    fn old(&self, path: &str) -> Option<String>;
    /// The present text of a file.
    fn now(&self, path: &str) -> Option<String>;
    /// Reads a text as if it had been saved in this file.
    fn read(&self, path: &str, text: &str) -> Option<Doc>;
}

/// What stays of a file, before and after an edit, and the names of the rest.
pub struct Rest {
    pub old: Doc,
    pub new: Doc,
    pub names: BTreeSet<String>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
        .filter(|word| !word.is_empty())
}

/// Their members are declarations of their own.
const TYPES: &[&str] = &[
    "class",
    "enum",
    "extension",
    "impl",
    "interface",
    "mixin",
    "module",
    "namespace",
    "object",
    "protocol",
    "record",
    "struct",
    "trait",
    "union",
];

/// Declarations with their lines and their text. That of a type is without its members.
fn own<'d>(doc: &'d Doc, source: &str) -> Option<Vec<(&'d Value, Lines, String)>> {
    let all: Vec<&str> = source.lines().collect();
    let mut nodes = Vec::new();
    for node in shown(doc.value()) {
        if !matches!(text(node, "kind"), "file" | "import" | "export") {
            nodes.push((node, lines(node)?));
        }
    }
    // Comments of PHP give types.
    let php = nodes
        .first()
        .is_some_and(|(node, _)| text(node, "language") == "php");
    for (_, (start, _)) in nodes.iter_mut().filter(|_| php) {
        let marks = ["/*", "*", "//", "#"];
        let above = |line: usize| marks.iter().any(|m| all[line].trim_start().starts_with(m));
        while *start > 1 && *start <= all.len() && above(*start - 2) {
            *start -= 1;
        }
    }
    let own = nodes.iter().map(|(node, (start, end))| {
        let inner = |(a, b): &Lines| (a, b) != (start, end) && a >= start && b <= end;
        let inside: Vec<Lines> = match TYPES.contains(&text(node, "kind")) {
            true => nodes.iter().map(|n| n.1).filter(inner).collect(),
            false => Vec::new(),
        };
        let free = |line: &usize| !inside.iter().any(|(a, b)| (a..=b).contains(&line));
        let text = (*start..=*end)
            .filter(free)
            .filter_map(|line| all.get(line - 1));
        let text: Vec<&str> = text.map(|line| line.trim_end()).collect();
        (*node, (*start, *end), text.join("\n"))
    });
    Some(own.collect())
}

type Key<'d> = (&'d str, &'d str);

/// The lines of declarations whose own text differs from that in the other version.
fn differing(old: &[(&Value, Lines, String)], new: &[(&Value, Lines, String)]) -> Vec<Lines> {
    fn by_key<'d>(all: &'d [(&Value, Lines, String)]) -> BTreeMap<Key<'d>, Vec<&'d str>> {
        let mut map: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (node, _, own) in all {
            let key = (text(node, "kind"), text(node, "qualifiedName"));
            map.entry(key).or_default().push(own.as_str());
        }
        map
    }
    let other = by_key(new);
    let same = by_key(old);
    let changed = old.iter().filter(|(node, ..)| {
        let key = (text(node, "kind"), text(node, "qualifiedName"));
        other.get(&key) != same.get(&key)
    });
    let mut all: Vec<Lines> = changed.map(|(_, lines, _)| *lines).collect();
    // The outer ones first.
    all.sort_by_key(|(start, end)| (*start, usize::MAX - end));
    let mut outer: Vec<Lines> = Vec::new();
    for (start, end) in all {
        if !(outer.last()).is_some_and(|last| last.0 <= start && end <= last.1) {
            outer.push((start, end));
        }
    }
    outer
}

/// A file without these lines, and the names that only the whole one has.
fn cut(
    path: &str,
    (doc, source): (&Doc, &str),
    gone: &[Lines],
    texts: &dyn Texts,
    names: &mut BTreeSet<String>,
) -> Option<Doc> {
    let language = text(shown(doc.value()).next()?, "language");
    if language == "vbnet" {
        return None;
    }
    let rest = texts.read(path, &without(source, gone, language)?)?;
    let id = |node| text(node, "id");
    let stays: HashSet<_> = shown(rest.value()).map(id).collect();
    let known: HashSet<_> = shown(doc.value()).map(id).collect();
    // The same nodes at the same places.
    if !stays.is_subset(&known) {
        return None;
    }
    for node in shown(doc.value()).filter(|node| !stays.contains(id(node))) {
        name_of(node, language, names)?;
    }
    if language == "php" {
        php::face::missing(&doc.value()["php"], &rest.value()["php"], names)?;
    }
    Some(rest)
}

/// What two versions of a file have in common. `None` if the edit can reach files that do
/// not mention its names.
pub fn rest(path: &str, (old, new): (&Doc, &Doc), texts: &dyn Texts) -> Option<Rest> {
    let (before, after) = (texts.old(path)?, texts.now(path)?);
    let gone = {
        let (a, b) = (own(old, &before)?, own(new, &after)?);
        [differing(&a, &b), differing(&b, &a)]
    };
    let mut names = BTreeSet::new();
    let old = cut(path, (old, &before), &gone[0], texts, &mut names)?;
    let new = cut(path, (new, &after), &gone[1], texts, &mut names)?;
    (!names.is_empty()).then_some(Rest { old, new, names })
}

/// The part of a declaration that says what others get from it.
fn head<'t>(own: &'t str, kind: &str, language: &str) -> &'t str {
    // The others can leave out a type, which then follows from the body.
    let written = matches!(
        language,
        "c" | "cpp" | "csharp" | "dart" | "go" | "java" | "rust" | "swift"
    );
    if !written || !matches!(kind, "function" | "method" | "constructor") {
        return own;
    }
    let mut end = 0;
    for line in own.split_inclusive('\n') {
        end += line.len();
        if line.trim_end().ends_with('{') {
            break;
        }
    }
    let head = &own[..end];
    match words(head).any(|word| matches!(word, "auto" | "decltype")) {
        true => own,
        false => head,
    }
}

/// Words that are no name of a declaration.
const KEYWORDS: &[&str] = &[
    "abstract",
    "async",
    "auto",
    "bool",
    "char",
    "class",
    "const",
    "constexpr",
    "covariant",
    "crate",
    "declare",
    "def",
    "double",
    "dynamic",
    "enum",
    "export",
    "extends",
    "extern",
    "external",
    "final",
    "float",
    "from",
    "func",
    "global",
    "implements",
    "import",
    "inline",
    "int",
    "interface",
    "internal",
    "large",
    "late",
    "lateinit",
    "lazy",
    "let",
    "long",
    "mut",
    "mutable",
    "new",
    "number",
    "object",
    "open",
    "override",
    "private",
    "protected",
    "pub",
    "public",
    "readonly",
    "ref",
    "required",
    "return",
    "self",
    "short",
    "signed",
    "static",
    "string",
    "struct",
    "super",
    "this",
    "type",
    "typedef",
    "unsafe",
    "unsigned",
    "use",
    "using",
    "val",
    "var",
    "virtual",
    "void",
    "volatile",
    "weak",
    "where",
    "with",
];

fn comment(line: &str, language: &str) -> bool {
    let line = line.trim_start();
    let hash = matches!(language, "python" | "ruby" | "gdscript");
    ["//", "/*", "* ", "*/"]
        .iter()
        .any(|mark| line.starts_with(mark))
        || line == "*"
        || hash && line.starts_with('#')
}

/// A line without its texts, except where a text can name a type.
fn code<'l>(line: &'l str, language: &str) -> Cow<'l, str> {
    if !line.contains(['"', '\'']) || matches!(language, "python" | "rust" | "scala") {
        return line.into();
    }
    let mut out = String::with_capacity(line.len());
    let mut within = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match within {
            Some(_) if c == '\\' => drop(chars.next()),
            Some(end) if c == end => within = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'') => within = Some(c),
            None => out.push(c),
        }
    }
    out.into()
}

/// The names that a line without a declaration of its own can give to what has one of
/// these: a field, an alias or a macro. `None` if others choose the name.
fn given(line: &str, names: &BTreeSet<&str>, into: &mut BTreeSet<String>) -> Option<()> {
    let has = |word: &str| words(line).any(|own| own == word);
    if !words(line).any(|word| names.contains(word)) {
        return Some(());
    }
    if has("export") && (has("default") || line.contains("export =")) || has("module") {
        return None;
    }
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('#') {
        let macro_name = words(rest)
            .nth(1)
            .filter(|_| rest.trim_start().starts_with("define"));
        into.extend(macro_name.map(str::to_owned));
        return Some(());
    }
    let mut last = "";
    for word in words(line) {
        if last == "as" {
            into.insert(word.to_owned());
        }
        last = word;
    }
    // Other names stand on the left, next to a type.
    let import = ["import", "from", "use", "pub use", "export", "package"];
    if import.iter().any(|word| trimmed.starts_with(word)) && !line.contains('=') {
        return Some(());
    }
    let left = line.split('=').next().unwrap_or_default();
    let own = words(left).filter(|word| {
        !(names.contains(word)
            || KEYWORDS.contains(word)
            || *word == "_"
            || word.starts_with(|c: char| c.is_ascii_digit()))
    });
    into.extend(own.map(str::to_owned));
    Some(())
}

/// Languages whose code can use the types of each other.
pub(super) fn family(language: &str) -> &str {
    match language {
        "java" | "kotlin" | "scala" | "groovy" => "jvm",
        "typescript" | "tsx" | "javascript" | "jsx" | "vue" | "svelte" | "astro" => "script",
        "c" | "cpp" | "objc" | "swift" => "c",
        "csharp" | "razor" | "vbnet" => "net",
        other => other,
    }
}

/// Names in a file whose meaning can follow from these names.
fn follow(
    (path, doc): (&str, &Doc),
    (names, families): (&BTreeSet<&str>, &BTreeSet<&str>),
    texts: &dyn Texts,
) -> Option<BTreeSet<String>> {
    let mut all = BTreeSet::new();
    let language = shown(doc.value()).next().map(|node| text(node, "language"));
    if language.is_none_or(|language| !families.contains(family(language))) {
        return Some(all);
    }
    // Its links are never kept.
    if doc.value()["lean"].is_object() {
        return Some(all);
    }
    if doc.value()["php"].is_object() {
        return php::face::follow(&doc.value()["php"], names);
    }
    // What other files see does not depend on the names.
    let seen = face(doc, false).map(Doc::from);
    if seen.is_some_and(|seen| !seen.names_any(names)) {
        return Some(all);
    }
    let source = texts.old(path)?;
    let language = text(shown(doc.value()).next()?, "language");
    let all_own = own(doc, &source)?;
    let within = |line: usize| {
        let mut all = all_own
            .iter()
            .filter(|own| !matches!(text(own.0, "kind"), "namespace" | "module"));
        all.any(|(_, (start, end), _)| (*start..=*end).contains(&line))
    };
    for (i, line) in source.lines().enumerate() {
        if !within(i + 1) && !comment(line, language) {
            given(&code(line, language), names, &mut all)?;
        }
    }
    for (node, _, own) in &all_own {
        // Nothing gets its type from one.
        if text(node, "kind") == "namespace" {
            continue;
        }
        let name = text(node, "name");
        // The declaration of a name does not follow from another with the same name.
        let own = own.lines().filter(|line| !comment(line, language));
        let own: Vec<_> = own.map(|line| code(line, language)).collect();
        let own = match TYPES.contains(&text(node, "kind")) {
            true => {
                let end = own
                    .iter()
                    .position(|line| line.trim_end().ends_with(['{', ':']));
                let (head, body) = own.split_at(end.map_or(own.len(), |end| end + 1));
                for line in body {
                    given(line, names, &mut all)?;
                }
                head.join("\n")
            }
            false => head(&own.join("\n"), text(node, "kind"), language).to_owned(),
        };
        let by = words(&own).find(|word| *word != name && names.contains(word));
        if by.is_some() {
            // Code cannot write such a name.
            if name.contains([' ', ':', '?', '\'']) {
                continue;
            }
            name_of(node, language, &mut all)?;
        }
    }
    Some(all)
}

/// Files whose links can change with these names. `None` if they are too many.
pub(super) fn reached(
    files: &Files,
    names: BTreeSet<String>,
    families: &BTreeSet<&str>,
    texts: &dyn Texts,
) -> Option<HashSet<usize>> {
    let most = files.len() / 10;
    let mut known = names.clone();
    let mut found: HashSet<usize> = HashSet::new();
    let mut next = names;
    let all: Vec<usize> = (0..files.len()).collect();
    while !next.is_empty() {
        let names: BTreeSet<&str> = next.iter().map(String::as_str).collect();
        // PHP does not look at the case.
        let lower: BTreeSet<String> = next.iter().map(|name| name.to_lowercase()).collect();
        let lower: BTreeSet<&str> = lower.iter().map(String::as_str).collect();
        let in_php = |doc: &Doc| {
            let facts = &doc.value()["php"];
            facts.is_object()
                && (doc.names_any_case(&lower) || php::face::calls_unnamed(facts, &lower))
        };
        let more = parallel::map(&all, |position| {
            let doc = files.doc(*position);
            let mentions = doc.names_any(&names) || in_php(doc);
            mentions.then_some(*position)
        });
        let more: Vec<usize> = more.into_iter().flatten().collect();
        found.extend(&more);
        // Linking all files takes hardly longer then.
        if found.len() > most {
            return None;
        }
        let more = parallel::map(&more, |position| {
            let (path, _) = files.at(*position);
            follow((path, files.doc(*position)), (&names, families), texts)
        });
        let mut then = BTreeSet::new();
        for names in more {
            then.extend(names?);
        }
        then.retain(|name| known.insert(name.clone()));
        next = then;
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        local::Extractor,
        resolve::{links_of, Hooks, Kept, Link},
    };
    use std::sync::{Arc, Mutex};

    struct Disk<'t> {
        old: &'t [(&'t str, &'t str)],
        path: &'t str,
        now: &'t str,
        language: &'t str,
    }

    impl Texts for Disk<'_> {
        fn old(&self, path: &str) -> Option<String> {
            let file = self.old.iter().find(|(own, _)| *own == path)?;
            Some(file.1.to_owned())
        }

        fn now(&self, path: &str) -> Option<String> {
            match path == self.path {
                true => Some(self.now.to_owned()),
                false => self.old(path),
            }
        }

        fn read(&self, path: &str, text: &str) -> Option<Doc> {
            let file = Extractor::Native.extract_for_resolution(path, self.language, text);
            Some(file.ok()?.into())
        }
    }

    /// Files whose links are made again after an edit of the first one, and all links are
    /// as in a project that is read as a whole.
    fn again(language: &str, old: &[(&str, &str)], (from, to): (&str, &str)) -> Option<usize> {
        let (path, text) = old[0];
        assert!(text.contains(from), "{from}");
        let now = text.replacen(from, to, 1);
        let disk = Disk {
            old,
            path,
            now: &now,
            language,
        };
        // Enough others that the reached files are few.
        let more = (0..80).map(|i| {
            (
                format!("other/n{i}.{}", path.rsplit('.').next().unwrap()),
                "",
            )
        });
        let read = |now: bool| -> Files {
            let own = old.iter().map(|(path, _)| {
                let text = if now { disk.now(path) } else { disk.old(path) };
                let doc = disk.read(path, &text.unwrap()).unwrap();
                (path.to_string(), doc.value().clone())
            });
            let more = more.clone().map(|(path, text)| {
                let doc = disk.read(&path, text).unwrap();
                (path, doc.value().clone())
            });
            own.chain(more).collect()
        };
        let (before, after) = (read(false), read(true));
        let kept = Mutex::new(Kept::default());
        let hooks = Hooks {
            kept: Some(&kept),
            ..Hooks::default()
        };
        let first = links_of(&before, None, &hooks).0;
        let doc = Arc::new(disk.read(path, &now).unwrap());
        (kept.lock().unwrap()).change(&before, &[(path.to_owned(), Some(doc))], &disk);
        let known = {
            let kept = kept.lock().unwrap();
            (0..before.len()).filter(|i| kept.get(*i).is_some()).count()
        };
        let part = links_of(&after, None, &hooks).0;
        let all = links_of(&after, None, &Hooks::default()).0;
        assert_eq!(part.edges, all.edges, "{from} to {to}");
        assert_eq!(part.unresolved, all.unresolved, "{from} to {to}");
        assert!(first.edges != all.edges, "{to} changes nothing");
        (known > 0).then(|| before.len() - known)
    }

    #[test]
    fn links_follow_a_changed_name() {
        let ts = [
            (
                "a.ts",
                "export function make() { return 1; }\nexport function stay() { return 2; }\n",
            ),
            (
                "b.ts",
                "import { make } from './a';\nexport function use() { return make(); }\n",
            ),
            (
                "c.ts",
                "import { stay } from './a';\nexport function more() { return stay(); }\n",
            ),
        ];
        assert_eq!(again("typescript", &ts, ("make", "build")), Some(2));
        let cs = [
            ("A.cs", "namespace N;\npublic class A {\n    public int Go() { return 1; }\n    public int Stay() { return 2; }\n}\n"),
            ("B.cs", "namespace N;\npublic class B {\n    public int Use(A a) { return a.Go(); }\n}\n"),
            ("C.cs", "namespace N;\npublic class C {\n    public int Use(A a) { return a.Stay(); }\n}\n"),
        ];
        assert_eq!(again("csharp", &cs, ("Go()", "Run()")), Some(2));
        assert_eq!(
            again("csharp", &cs, ("    public int Go() { return 1; }\n", "")),
            Some(2)
        );
    }

    #[test]
    fn links_follow_what_depends_on_a_name() {
        // The last file never mentions what changes.
        let part = |language: &str, files: &[(&str, &str)], edit: (&str, &str)| {
            let count = again(language, files, edit);
            assert!(
                count.is_some_and(|count| count < 9),
                "{language} {edit:?}: {count:?}"
            );
        };
        let alias = [
            ("a.ts", "export function make() { return 1; }\n"),
            ("b.ts", "export { make as build } from './a';\n"),
            (
                "c.ts",
                "import { build } from './b';\nexport function use() { return build(); }\n",
            ),
        ];
        part("typescript", &alias, ("make", "produce"));
        let inferred = [
            ("a.ts", "export class One { go() { return 1; } }\nexport class Two { go() { return 2; } }\nexport function make() { return new One(); }\n"),
            ("b.ts", "import { make } from './a';\nexport function get() { return make(); }\n"),
            ("c.ts", "import { get } from './b';\nexport function use() { return get().go(); }\n"),
        ];
        part("typescript", &inferred, ("new One()", "new Two()"));
        let field = [
            ("a.dart", "class One { void go() {} }\nclass Two { void go() {} }\ntypedef Part = One;\n"),
            ("b.dart", "import 'a.dart';\nclass Box {\n  final Part inner;\n}\nBox box() {\n  return Box();\n}\n"),
            ("c.dart", "import 'b.dart';\nvoid use() {\n  box().inner.go();\n}\n"),
        ];
        part("dart", &field, ("Part = One", "Part = Two"));
        let python = [
            ("a.py", "class One:\n    def go(self):\n        return 1\n\nclass Two:\n    def go(self):\n        return 2\n\ndef make():\n    return One()\n"),
            ("b.py", "from a import make as build\n"),
            ("c.py", "from b import build\n\ndef use():\n    return build().go()\n"),
        ];
        part("python", &python, ("return One()", "return Two()"));
        let cpp = [
            ("a.h", "#pragma once\nstruct One { void go() {} };\nstruct Two { void go() {} };\ntypedef One Part;\n"),
            ("b.h", "#pragma once\n#include \"a.h\"\nstruct Box {\n  Part inner;\n};\nBox box();\n"),
            ("c.cpp", "#include \"b.h\"\nvoid use() {\n  box().inner.go();\n}\n"),
        ];
        part("cpp", &cpp, ("typedef One", "typedef Two"));
        let go = [
            ("a.go", "package p\n\ntype One struct{}\n\nfunc (o One) Go() {}\n\ntype Two struct{}\n\nfunc (t Two) Go() {}\n\ntype Part = One\n"),
            ("b.go", "package p\n\ntype Box struct {\n\tInner Part\n}\n\nfunc box() Box { return Box{} }\n"),
            ("c.go", "package p\n\nfunc use() {\n\tbox().Inner.Go()\n}\n"),
        ];
        // Nothing stands for such an alias, so this links all files.
        again("go", &go, ("Part = One", "Part = Two"));
        let kotlin = [
            (
                "a.kt",
                "class One { fun go() {} }\nclass Two { fun go() {} }\nfun make() = One()\n",
            ),
            ("b.kt", "fun build() = make()\n"),
            ("c.kt", "fun use() {\n  build().go()\n}\n"),
        ];
        part("kotlin", &kotlin, ("= One()", "= Two()"));
        let java = [
            ("A.java", "class A { One make() { return null; } }\nclass One { void go() {} }\nclass Two { void go() {} }\n"),
            ("B.java", "class B { void use(A a) { a.make().go(); } }\n"),
        ];
        part("java", &java, ("One make()", "Two make()"));
        let base = [
            ("A.cs", "namespace N;\npublic class One { public void Go() {} }\npublic class Two { public void Go() {} }\npublic class A : One { }\n"),
            ("B.cs", "namespace N;\npublic class B : A { }\n"),
            ("C.cs", "namespace N;\npublic class C {\n    public B Get() { return null; }\n}\n"),
            ("D.cs", "namespace N;\npublic class D {\n    public void Use(C c) { c.Get().Go(); }\n}\n"),
        ];
        part("csharp", &base, ("A : One", "A : Two"));
    }

    /// Whether the edit of the first file changes the links of the last one.
    fn changes_last(language: &str, files: &[(&str, &str)], (from, to): (&str, &str)) -> bool {
        let last = files.last().unwrap().0;
        let links = |edited: bool| {
            let read = |(i, (path, text)): (usize, &(&str, &str))| {
                let text = match edited && i == 0 {
                    true => text.replacen(from, to, 1),
                    false => (*text).to_owned(),
                };
                let file = Extractor::Native.extract_for_resolution(path, language, &text);
                (path.to_string(), file.unwrap())
            };
            let files: Files = files.iter().enumerate().map(read).collect();
            let place = files.position(last).unwrap();
            let link = |link: &Link| (link.line.to_string(), link.target.to_string());
            let all = links_of(&files, None, &Hooks::default()).0;
            all.edges[place].iter().map(link).collect::<Vec<_>>()
        };
        links(false) != links(true)
    }

    #[test]
    fn links_of_php_follow_types_in_code_and_comments() {
        let part = |files: &[(&str, &str)], edit: (&str, &str), most: usize| {
            assert!(changes_last("php", files, edit), "{edit:?}");
            let count = again("php", files, edit);
            assert!(count.is_some_and(|n| n <= most), "{edit:?}: {count:?}");
        };
        let types = "class One { function go() {} }\nclass Two { function go() {} }\n";
        let user = (
            "c.php",
            "<?php\nfunction run(Box $box) {\n  $box->part->go();\n}\n",
        );
        // The type of a property comes from the constructor or from a comment.
        let made = format!("<?php\n{types}class Box {{\n  private $part;\n  function __construct() {{\n    $this->part = new One();\n  }}\n}}\n");
        part(&[("a.php", &made), user], ("new One", "new Two"), 2);
        let said = format!("<?php\n{types}class Box {{\n  /** @var One */\n  private $part;\n}}\n");
        part(&[("a.php", &said), user], ("@var One", "@var Two"), 2);
        let returned = format!("<?php\n{types}/** @return One */\nfunction make() {{}}\n");
        let call = ("b.php", "<?php\nfunction run() {\n  MAKE()->go();\n}\n");
        let files = [("a.php", returned.as_str()), call];
        part(&files, ("@return One", "@return Two"), 2);
        // A property, a base class and an alias in other files.
        let base = format!("<?php\n{types}class Base extends One {{}}\n");
        let next = ("b.php", "<?php\nclass Next extends Base {}\n");
        let get = (
            "d.php",
            "<?php\nclass Shop {\n  function next(): Next {}\n}\n",
        );
        let far = (
            "e.php",
            "<?php\nfunction run(Shop $shop) {\n  $shop->next()->go();\n}\n",
        );
        let files = [("a.php", base.as_str()), next, get, far];
        part(&files, ("extends One", "extends Two"), 4);
        let alias = ("b.php", "<?php\nclass_alias(Base::class, 'Old');\n");
        let old = (
            "c.php",
            "<?php\nfunction run(Old $old) {\n  $old->go();\n}\n",
        );
        let files = [("a.php", base.as_str()), alias, old];
        part(&files, ("extends One", "extends Two"), 3);
        // Code can call this method without its name.
        let list = format!("<?php\n{types}class All {{\n  function offsetGet($i): One {{}}\n}}\n");
        let first = (
            "b.php",
            "<?php\nfunction run(All $all) {\n  $all[0]->go();\n}\n",
        );
        let files = [("a.php", list.as_str()), first];
        part(&files, ("$i): One", "$i): Two"), 2);
    }

    #[test]
    fn links_of_a_php_trait_follow_the_classes_that_use_it() {
        let shout = (
            "b.php",
            "<?php\ntrait Loud {\n  function shout() {\n    $this->go();\n  }\n}\n",
        );
        let types = "class One { function go() {} }\nclass Two { function go() {} }\n";
        for (rest, from, to) in [
            (
                "class A extends One { use Loud; }\n",
                "extends One",
                "extends Two",
            ),
            ("class A extends One {}\n", "One {}", "One { use Loud; }"),
            ("class A extends One { use Loud; }\n", " use Loud;", ""),
            ("", "<?php\n", "<?php\nclass A extends One { use Loud; }\n"),
        ] {
            let text = format!("<?php\n{types}{rest}");
            let count = again("php", &[("a.php", &text), shout], (from, to));
            assert!(count.is_some_and(|n| n <= 2), "{from} to {to}: {count:?}");
        }
        // A base class in another file.
        let base = format!("<?php\n{types}class Base extends One {{}}\n");
        let user = ("c.php", "<?php\nclass A extends Base { use Loud; }\n");
        let files = [("a.php", base.as_str()), shout, user];
        let count = again("php", &files, ("Base extends One", "Base extends Two"));
        assert!(count.is_some_and(|n| n <= 3), "{count:?}");
    }

    #[test]
    fn an_import_of_php_changes_only_its_file() {
        let files = [
            (
                "a.php",
                "<?php\nnamespace A;\nfunction run() { new One(); }\n",
            ),
            ("b.php", "<?php\nnamespace B;\nclass One {}\n"),
            ("c.php", "<?php\nnamespace A;\nfunction more() { run(); }\n"),
        ];
        let edit = ("namespace A;\n", "namespace A;\nuse B\\One;\n");
        assert_eq!(again("php", &files, edit), Some(1));
    }
}
