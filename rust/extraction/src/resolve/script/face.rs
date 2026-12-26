// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the links of other files can depend on in a script, a Python file or one of
//! Java, Kotlin or Scala. An edit that leaves it as it
//! is changes only links of its own file, and ids in those of others.
use super::reader::{decl_links, links};
use crate::{
    files::Doc,
    value::{json, Map, Value},
};
use std::collections::{BTreeSet, HashMap};

/// References that no other file asks for.
const OWN: &[&str] = &["calls", "instantiates", "function_ref"];
/// In Java, Kotlin and Scala, whose tables tell what a declaration refers to.
const OWN_JVM: &[&str] = &["references", "decorates"];
/// In Go. Imports are compared apart (`go::face::same_imports`).
const OWN_GO: &[&str] = &["references", "imports"];
/// In Rust, C, C++, C#, Dart, Swift, Visual Basic and PHP, whose tables tell what a declaration refers to.
const OWN_RUST: &[&str] = &["references", "imports"];
/// Facts that only the file itself needs, or that steps read which run for all files.
const APART: &[&str] = &[
    "uses",
    "edges",
    "durationMs",
    "nodes",
    "script",
    "python",
    "jvm",
    "go",
    "rust",
    "cc",
    "nominal",
    "php",
    "unresolvedReferences",
    "synth",
    "dom",
    "forwarded",
];

/// Changes numbers and names to what stays when lines move.
struct Order {
    lines: BTreeSet<u64>,
    keys: HashMap<String, String>,
}

impl Order {
    fn line(&self, value: &mut Value) {
        if let Some(line) = value.as_u64() {
            *value = self.lines.range(..line).count().into();
        }
    }

    /// Declarations are named by their line.
    fn rename(&self, value: &mut Value) {
        if let Some(new) = value.as_str().and_then(|name| self.keys.get(name)) {
            *value = new.as_str().into();
        } else if let Some(list) = value.as_array_mut() {
            list.iter_mut().for_each(|value| self.rename(value));
        } else if let Some(map) = value.as_object() {
            let new = map.iter().map(|(key, value)| {
                let mut value = value.clone();
                self.rename(&mut value);
                (key.to_owned(), value)
            });
            let new: Map = new.collect();
            *value = new.into();
        }
    }
}

/// Where a row or declaration has lines.
fn lines_of(row: &mut Value, each: &mut impl FnMut(&mut Value)) {
    let mut members = |list: &mut Value| {
        for item in list.as_array_mut().into_iter().flatten() {
            if item.as_array().is_some_and(|item| item.len() > 3) {
                each(&mut item[3]);
            }
        }
    };
    match row[0].as_str() {
        Some("o") => members(&mut row[1]),
        Some("i") => members(&mut row[3]),
        Some("c") => members(&mut row[5]),
        // A declaration with this tag is shorter.
        Some("f" | "nf") if row.as_array().is_some_and(|row| row.len() > 4) => each(&mut row[4]),
        _ => (),
    }
}

/// The lines of declarations in a shape, as in `["f", name, line]`.
fn shape_lines(shape: &mut Value, each: &mut impl FnMut(&mut Value)) {
    let Some(list) = shape.as_array_mut() else {
        return;
    };
    let tag = list.first().and_then(Value::as_str);
    let placed = matches!(tag, Some("f" | "c" | "i")) && list.len() == 3;
    if placed && list[1].as_str().is_some() {
        each(&mut list[2]);
    } else {
        list.iter_mut().for_each(|item| shape_lines(item, each));
    }
}

/// The lines of an export that hands on a name.
fn forwarded(file: &Value) -> Vec<Value> {
    let list = file["forwarded"].as_array();
    list.unwrap_or_default().to_vec()
}

fn row(cells: &[Value], at: usize) -> Value {
    let len = cells.get(at).and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut row = cells.get(at + 1..at + 1 + len).unwrap_or_default().to_vec();
    // Here the place of a row, unlike where `links` comes from.
    if matches!(row.first().and_then(Value::as_str), Some("l")) {
        row[0] = "cm".into();
        row.push("l".into());
    }
    row.into()
}

fn decl_of(decl: &Value) -> Value {
    let mut decl = decl.clone();
    if decl[0] == "v" {
        decl = json!(["f", decl[1].clone(), "v"]);
    }
    decl
}

/// The nodes that other files can link to. In Go and PHP, nothing leads to an import.
pub fn shown(file: &Value) -> impl Iterator<Item = &Value> {
    let nodes = || file["nodes"].as_array().into_iter().flatten();
    let first = nodes().next().and_then(|node| node["language"].as_str());
    let apart = matches!(first, Some("go" | "php"));
    nodes().filter(move |node| !apart || node["kind"] != "import")
}

/// Whether other files see the same in two versions of a file, but for imports of Go.
pub fn same(old: &Doc, new: &Doc) -> bool {
    let equal = |plain| face(old, plain).is_some_and(|old| face(new, plain) == Some(old));
    // Git can store other line ends than it writes to the disk.
    equal(false) || (returns(old) != returns(new) && equal(true))
}

/// Whether texts of the file have line ends of Windows.
fn returns(doc: &Doc) -> bool {
    let file = doc.value();
    let nodes = file["nodes"].as_array().into_iter().flatten();
    let texts = nodes.flat_map(|node| ["signature", "docstring"].map(|key| &node[key]));
    let types = file["types"].as_object().into_iter();
    let types = types.flat_map(|types| types.iter().map(|(_, text)| text));
    let mut all = texts.chain(types).filter_map(Value::as_str);
    all.any(|text| text.contains('\r'))
}

/// Give all texts in a value the same line ends.
fn all_ends(value: &mut Value) {
    if let Some(text) = value.as_str() {
        *value = ends(text).into();
    } else if let Some(list) = value.as_array_mut() {
        list.iter_mut().for_each(all_ends);
    } else if let Some(map) = value.as_object() {
        let new = map.iter().map(|(key, value)| {
            let mut value = value.clone();
            all_ends(&mut value);
            (key.to_owned(), value)
        });
        *value = new.collect::<Map>().into();
    }
}

/// A text as it is with either line ends. One that was cut has room for less of a text
/// with those of Windows, and that part is what stays.
fn ends(text: &str) -> String {
    let plain = text.replace("\r\n", "\n").replace('\r', "\n");
    if !text.ends_with("...") {
        return plain;
    }
    let mut room = text.chars().count() - 3;
    let mut fits = |c: &char| {
        let size = if *c == '\n' { 2 } else { 1 };
        room.checked_sub(size).map(|left| room = left).is_some()
    };
    plain
        .trim_end_matches("...")
        .chars()
        .take_while(|c| fits(c))
        .collect()
}

/// `None` if the file is in another language. `plain` is for texts with other line ends.
pub fn face(doc: &Doc, plain: bool) -> Option<Value> {
    let file = doc.value();
    let nodes: Vec<&Value> = shown(file).collect();
    let language = nodes.first()?["language"].as_str()?;
    let (mut python, mut jvm, mut go) = (Value::Null, Value::Null, Value::Null);
    let (mut rust, mut cc, mut nominal) = (Value::Null, Value::Null, Value::Null);
    let mut php = Value::Null;
    match language {
        "typescript" | "tsx" | "javascript" | "jsx" => {}
        "python" => python = crate::resolve::python::face::face(&file["python"])?,
        "java" | "kotlin" | "scala" => jvm = crate::resolve::java::face::face(&file["jvm"])?,
        "go" => go = crate::resolve::go::face::face(&file["go"])?,
        "rust" => rust = crate::resolve::rustlang::face::face(&file["rust"])?,
        "c" | "cpp" => cc = crate::resolve::ccpp::face::face(&file["cc"])?,
        "csharp" | "dart" | "swift" | "vbnet" => {
            nominal = crate::resolve::csharp::nominal::face::face(&file["nominal"], language)?;
        }
        "php" => php = crate::resolve::php::face::face(&file["php"])?,
        _ => return None,
    }
    let script = doc
        .script()
        .map_or(Value::Null, |script| script.root().value());
    let cells = script["cells"].as_array().unwrap_or_default();
    let decls = &script["decls"];
    let all = || decls.as_object().into_iter().flat_map(|decls| decls.iter());
    let mut names: Vec<(u64, &str)> = all()
        .filter_map(|(key, _)| Some((key.rsplit_once('@')?.1.parse().ok()?, key)))
        .collect();
    names.sort_unstable();
    if names.len() != all().count() {
        return None;
    }

    // Rows in the order in which the declarations reach them.
    let mut place: HashMap<usize, usize> = HashMap::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut pending = Vec::new();
    let mut lines: BTreeSet<u64> = names.iter().map(|(line, _)| *line).collect();
    for (_, name) in &names {
        let mut decl = decl_of(&decls[*name]);
        decl_links(&decl, &mut pending, None);
        lines_of(&mut decl, &mut |line| lines.extend(line.as_u64()));
        pending.reverse();
        while let Some(at) = pending.pop() {
            if place.contains_key(&at) {
                continue;
            }
            place.insert(at, rows.len());
            let mut row = row(cells, at);
            links(&row, &mut pending, None);
            lines_of(&mut row, &mut |line| lines.extend(line.as_u64()));
            rows.push(row);
        }
    }
    // Where the file ends says nothing.
    for node in nodes.iter().filter(|node| node["kind"] != "file") {
        lines.extend(
            ["startLine", "endLine"]
                .iter()
                .filter_map(|key| node[*key].as_u64()),
        );
    }
    let mut placed = |list: &str, key: &dyn Fn(&Value) -> Option<u64>| {
        lines.extend(
            python[list]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(key),
        );
    };
    placed("defs", &|def| def["l"].as_u64());
    placed("stars", &|star| star[1].as_u64());
    // Types and members.
    for table in [2, 3] {
        let list = jvm[table].as_array().into_iter().flatten();
        lines.extend(list.filter_map(|entry| entry[2].as_u64()));
    }
    crate::resolve::go::face::lines(&mut go, &mut |line| lines.extend(line.as_u64()));
    crate::resolve::rustlang::face::lines(&mut rust, &mut |line| lines.extend(line.as_u64()));
    crate::resolve::ccpp::face::lines(&mut cc, &mut |line| lines.extend(line.as_u64()));
    crate::resolve::csharp::nominal::face::lines(&mut nominal, &mut |line| {
        lines.extend(line.as_u64());
    });
    crate::resolve::php::face::lines(&mut php, &mut |line| lines.extend(line.as_u64()));
    let mut exports = forwarded(file);
    for export in &exports {
        lines.extend(
            ["line", "end"]
                .iter()
                .filter_map(|key| export[*key].as_u64()),
        );
    }
    let sites = file["unresolvedReferences"]
        .as_array()
        .into_iter()
        .flatten();
    let sites = sites.filter(|site| {
        !site["referenceKind"].as_str().is_some_and(|k| {
            OWN.contains(&k)
                || !jvm.is_null() && OWN_JVM.contains(&k)
                || !go.is_null() && OWN_GO.contains(&k)
                || [&rust, &cc, &nominal, &php]
                    .iter()
                    .any(|own| !own.is_null())
                    && OWN_RUST.contains(&k)
        })
    });
    let mut shapes = Vec::new();
    for site in sites.clone() {
        let shape = site["shape"].as_str().map(serde_json::from_str::<Value>);
        let mut shape = shape.map_or(Some(Value::Null), Result::ok)?;
        shape_lines(&mut shape, &mut |line| lines.extend(line.as_u64()));
        shapes.push(shape);
    }
    let short = |i: usize, name: &str| {
        let name = name.rsplit_once('@').map_or(name, |(name, _)| name);
        format!("{name}@#{i}")
    };
    let keys = names.iter().enumerate();
    let keys = keys.map(|(i, (_, name))| (name.to_string(), short(i, name)));
    let order = Order {
        lines,
        keys: keys.collect(),
    };

    let mut sink = Vec::new();
    let mut seen = Vec::new();
    for (_, name) in &names {
        let mut decl = decl_links(&decl_of(&decls[*name]), &mut sink, Some(&place));
        lines_of(&mut decl, &mut |line| order.line(line));
        order.rename(&mut decl);
        seen.push(json!([order.keys[*name].as_str(), decl]));
    }
    for row in &mut rows {
        *row = links(row, &mut sink, Some(&place));
        lines_of(row, &mut |line| order.line(line));
        order.rename(row);
    }
    let mut top = script["top"].clone();
    order.rename(&mut top);

    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut own = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        ids.insert(node["id"].as_str().unwrap_or_default(), i);
        let mut node = Value::clone(node);
        ["startLine", "endLine"]
            .iter()
            .for_each(|key| order.line(&mut node[*key]));
        if let Some(text) = node["signature"].as_str().filter(|_| plain).map(ends) {
            node["signature"] = text.into();
        }
        let file = node["kind"] == "file";
        let map = node.as_object_mut()?;
        if file {
            map.remove("endLine");
        }
        // No link depends on a comment.
        ["id", "updatedAt", "endColumn", "docstring"]
            .iter()
            .for_each(|key| drop(map.remove(key)));
        own.push(node);
    }
    for shape in &mut shapes {
        shape_lines(shape, &mut |line| order.line(line));
    }
    let sites = sites.zip(shapes).map(|(site, shape)| {
        let from = site["fromNodeId"].as_str().and_then(|id| ids.get(id));
        let from = from.map_or(Value::Null, |from| (*from).into());
        let [kind, name] = ["referenceKind", "referenceName"].map(|key| site[key].clone());
        json!([from, kind, name, shape])
    });
    let sites: Vec<Value> = sites.collect();
    if let Some(map) = python.as_object_mut() {
        for def in map.get_mut("defs")?.as_array_mut()? {
            order.line(def.get_mut("l")?);
        }
        for star in map.get_mut("stars")?.as_array_mut()? {
            order.line(star.as_array_mut()?.get_mut(1)?);
        }
    }
    for table in [2, 3] {
        let list = jvm.as_array_mut().and_then(|jvm| jvm[table].as_array_mut());
        for entry in list.into_iter().flatten() {
            order.line(&mut entry[2]);
        }
    }
    crate::resolve::go::face::lines(&mut go, &mut |line| order.line(line));
    crate::resolve::rustlang::face::lines(&mut rust, &mut |line| order.line(line));
    crate::resolve::ccpp::face::lines(&mut cc, &mut |line| order.line(line));
    crate::resolve::csharp::nominal::face::lines(&mut nominal, &mut |line| order.line(line));
    crate::resolve::php::face::lines(&mut php, &mut |line| order.line(line));
    for export in &mut exports {
        for key in ["line", "end"] {
            if export[key].as_u64().is_some() {
                order.line(&mut export[key]);
            }
        }
    }
    let rest = file
        .as_object()?
        .iter()
        .filter(|(key, _)| !APART.contains(key));
    let rest: Map = rest.map(|(key, value)| (key, value.clone())).collect();
    let mut rest = Value::from(rest);
    if plain {
        all_ends(&mut rest);
    }
    Some(
        json!({"nodes": own, "sites": sites, "decls": seen, "rows": rows, "python": python, "jvm": jvm, "go": go, "rust": rust, "cc": cc, "nominal": nominal, "php": php, "top": top, "exports": exports, "rest": rest}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Extractor;

    const FILE: &str = "import { Base } from './base';\n/** A tool.\n * It runs. */\nexport class Tool extends Base {\n  run(x: string): number {\n    return 1;\n  }\n}\nexport const all = make({\n  one: 'a long text that is cut',\n  two: 'another long text that is cut at some place',\n  three: 'the rest of it',\n});\nexport function guess(tool: Tool) {\n  return tool.run('a');\n}\n";

    fn read(text: &str) -> Doc {
        let file = Extractor::Native.extract_for_resolution("a.ts", "typescript", text);
        file.unwrap().into()
    }

    #[test]
    fn other_files_see_declarations_and_not_bodies() {
        let old = read(FILE);
        for (from, to) in [
            ("return 1;", "log(x);\n    new Other().go();\n    return 1;"),
            ("import", "\n\nimport"),
            ("\n", "\r\n"),
            ("A tool.", "Another tool.\n * It has a longer comment."),
            ("/** A tool.\n * It runs. */\n", ""),
            ("export const all", "/** All. */\nexport const all"),
        ] {
            assert!(same(&old, &read(&FILE.replace(from, to))), "{to:?}");
        }
        for (from, to) in [
            ("extends Base", "extends Other"),
            ("): number", "): string"),
            ("run(x", "go(x"),
            // Its type follows from what it gives back.
            ("return tool.run('a')", "return tool"),
            ("export class", "class"),
            ("one:", "uno:"),
            ("export function", "export class More {}\nexport function"),
        ] {
            assert!(
                FILE.contains(from) && !same(&old, &read(&FILE.replace(from, to))),
                "{to:?}"
            );
        }
        assert!(!same(
            &old,
            &read(&FILE.replace("one:", "uno:").replace('\n', "\r\n"))
        ));
    }
    const PYTHON: &str = "from base import Base\nfrom kinds import *\nLIMIT = 3\n\nclass Tool(Base):\n    size: int = 2\n    def __init__(self, part):\n        self.part = Part()\n    def run(self, x: str):\n        y = x.strip()\n        return Other()\n\ndef guess(tool: Tool):\n    def inner():\n        return 1\n    return tool.run('a')\n";

    #[test]
    fn other_files_see_what_python_gives_back_and_not_how() {
        let read = |text: &str| -> Doc {
            let file = Extractor::Native.extract_for_resolution("a.py", "python", text);
            file.unwrap().into()
        };
        let old = read(PYTHON);
        for (from, to) in [
            (
                "y = x.strip()",
                "y = x.strip()\n        print(LIMIT, y)\n        Third().go(y)",
            ),
            ("y = x.strip()", "y = Fourth(x)"),
            ("return 1", "return Third().go()"),
            ("from base", "# A note.\n\nfrom base"),
            ("\n", "\r\n"),
        ] {
            assert!(
                PYTHON.contains(from) && same(&old, &read(&PYTHON.replace(from, to))),
                "{to:?}"
            );
        }
        for (from, to) in [
            ("(Base)", "(Third)"),
            ("return Other()", "return Third()"),
            ("return tool.run('a')", "return tool"),
            ("self.part = Part()", "self.part = Third()"),
            ("self.part", "self.piece"),
            ("x: str", "x: int"),
            ("size: int", "size: str"),
            ("def run", "@property\n    def run"),
            ("def run", "async def run"),
            ("LIMIT = 3", "LIMIT = Third()"),
            ("LIMIT = 3", "LIMIT = 3\nMORE = 4"),
            ("LIMIT = 3", "__all__ = ['guess']"),
            ("from kinds", "from others"),
        ] {
            assert!(
                PYTHON.contains(from) && !same(&old, &read(&PYTHON.replace(from, to))),
                "{to:?}"
            );
        }
    }

    /// Hidden and visible edits, each as what is replaced and with what.
    fn check(path: &str, text: &str, hidden: &[(&str, &str)], visible: &[(&str, &str)]) {
        let language = path.rsplit_once('.').unwrap().1;
        let language = match language {
            "kt" => "kotlin",
            "rs" => "rust",
            "cs" => "csharp",
            "vb" => "vbnet",
            "h" => "cpp",
            language => language,
        };
        let read = |text: &str| -> Doc {
            let file = Extractor::Native.extract_for_resolution(path, language, text);
            file.unwrap().into()
        };
        let old = read(text);
        let edits = hidden.iter().map(|edit| (edit, true));
        for ((from, to), expected) in edits.chain(visible.iter().map(|edit| (edit, false))) {
            assert!(text.contains(from), "{from:?}");
            let new = read(&text.replace(from, to));
            assert_eq!(same(&old, &new), expected, "{path}: {to:?}");
        }
    }

    #[test]
    fn other_files_see_what_java_declares() {
        check(
            "a/Tool.java",
            "package a;\n\nimport b.Base;\n\npublic class Tool extends Base {\n  private final Part part = new Part();\n  public Part run(String x) {\n    int size = x.length();\n    return part.go(size);\n  }\n  Tool() { super(1); }\n}\n",
            &[
                ("int size = x.length();", "helper.call(x);\n    int size = 4;"),
                ("int size = x.length();", "Third size = null;"),
                ("part.go(size)", "null"),
                ("super(1);", "this.run(null);"),
                ("package a;", "// A note.\npackage a;"),
                ("\n", "\r\n"),
            ],
            &[
                ("extends Base", "extends Other"),
                ("import b.Base", "import c.Base"),
                ("Part run", "Other run"),
                ("String x", "int x"),
                ("run(", "go("),
                ("package a;", "package b;"),
                ("Tool() {", "Tool(int a) {"),
                ("public Part", "public static Part"),
                ("  Tool()", "  void more() {}\n  Tool()"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_rust_declares() {
        check(
            "src/tool.rs",
            "use crate::base::*;\n\npub struct Tool<T: Part> {\n    size: T,\n}\npub enum Kind { One(Tool<u8>), Two }\nimpl<T: Part> Tool<T> {\n    pub fn run(&self, x: &str) -> Kind {\n        let y = x.len();\n        self.size.go(y)\n    }\n}\npub fn guess(tool: &Tool<u8>) {\n    struct Inner;\n    impl Base for Inner { type Item = Kind; }\n    tool.run(\"a\");\n}\nmod deep {\n    pub fn far() {}\n}\n",
            &[
                ("let y = x.len();", "let y: Third = helper(x);\n        y.more();"),
                ("let y = x.len();", "use crate::third::Third;\n        let y = 4;"),
                ("self.size.go(y)", "Kind::Two"),
                ("use crate", "// A note.\nuse crate"),
                ("pub fn far() {}", "pub fn far() { println!(\"a\"); }"),
                ("\n", "\r\n"),
            ],
            &[
                ("let y = x.len();", "struct Hidden(u8);\n        let y = Hidden(4).0;"),
                ("use crate::base::*;", "use crate::other::*;"),
                ("use crate::base::*;", "use crate::base::*;\nuse crate::third::Third;"),
                ("<T: Part>", "<T: Other>"),
                ("size: T", "size: u8"),
                ("size: T", "wide: T"),
                ("One(Tool<u8>)", "One(Tool<u16>)"),
                (", Two", ", Three"),
                ("x: &str", "x: u8"),
                ("-> Kind", "-> Tool<T>"),
                ("&self, x", "x"),
                ("run(&self", "go(&self"),
                ("impl Base for Inner", "impl Other for Inner"),
                ("type Item = Kind", "type Item = u8"),
                ("mod deep", "mod other"),
                ("pub fn far() {}", "fn far() {}"),
                ("mod deep", "mod file;\nmod deep"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_c_and_cpp_declare() {
        check(
            "a/tool.c",
            "#include \"base.h\"\n#define SIZE 4\n\nstruct tool { struct part *part; int size; };\ntypedef struct tool tool_t;\nstatic int count;\n\nint run(struct tool *tool, int x) {\n    int y = go(tool->part);\n    return y + x;\n}\n\nstruct part *next(tool_t *tool) {\n    return tool->part;\n}\n",
            &[
                ("int y = go(tool->part);", "char *y = other(x);\n    count++;"),
                ("return tool->part;", "return 0;"),
                ("struct tool {", "\n\nstruct tool {"),
                ("int run", "/* Runs a tool. */\nint run"),
                ("\n", "\r\n"),
            ],
            &[
                ("base.h", "other.h"),
                ("#define SIZE", "#define WIDE"),
                ("int y = go(tool->part);", "int y = 4;\n#define MORE run"),
                ("int y = go(tool->part);", "struct own { int z; } y;"),
                ("int size;", "long size;"),
                ("int size;", "int wide;"),
                ("struct tool tool_t", "struct part tool_t"),
                ("static int count", "static long count"),
                ("static int count", "int count"),
                ("int run", "static int run"),
                ("int x)", "long x)"),
                ("int x)", "int x, int z)"),
                ("struct part *next", "struct tool *next"),
            ],
        );
        check(
            "a/tool.h",
            "#pragma once\nnamespace a {\ntemplate <typename T> class Box : public Base<T> {\npublic:\n  T get() const { return value; }\n  static int make(int x) { auto y = Part(x); return y.go(); }\nprivate:\n  T value;\n};\nauto guess(Box<int> &box) { return box.get(); }\ninline Part part = Part(1);\n}\nusing namespace a;\nint Tool::run(Kind kind) {\n  return kind.go();\n}\n",
            &[
                ("auto y = Part(x); return y.go();", "Other z(x); return z.more(4, 'a');"),
                ("return kind.go();", "helper(kind);\n  return 1;"),
                ("namespace a {\n", "\n\nnamespace a {\n"),
                ("\n", "\r\n"),
            ],
            &[
                ("namespace a {", "namespace b {"),
                ("Base<T>", "Other<T>"),
                ("typename T", "typename T, typename U"),
                ("get() const", "get()"),
                ("static int make", "int make"),
                ("T value;", "int value;"),
                ("Box<int> &box", "Box<long> &box"),
                ("Part part", "Other part"),
                ("using namespace a;", ""),
                ("Tool::run", "Other::run"),
                ("Kind kind)", "int kind)"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_csharp_declares() {
        check(
            "a/Tool.cs",
            "using B;\n\nnamespace A;\n\npublic delegate int Way(Part part);\n\npublic class Tool<T> : Base<T> where T : Kind {\n    public Part part = new Part();\n    public int Size { get; set; }\n    public Part Run(string x, int y = 1) {\n        var z = part.Go(x);\n        return z.Next(y);\n    }\n    public static void Start(this Part own) => own.Go(null);\n}\n\nenum Color { Red, Green }\n",
            &[
                ("var z = part.Go(x);", "Third a = Help(x);\n        var z = a.B<Part>();"),
                ("var z = part.Go(x);", "int[] z = { 1, 2 };"),
                ("return z.Next(y);", "return null;"),
                ("own.Go(null)", "own.Stop()"),
                ("using B;", "// A note.\nusing B;"),
                ("\n", "\r\n"),
            ],
            &[
                ("using B;", "using C;"),
                ("using B;", "using Part = C.Part;"),
                ("namespace A", "namespace C"),
                ("int Way(Part part)", "int Way(Tool part)"),
                ("Base<T>", "Base<int>"),
                ("T : Kind", "T : Other"),
                ("Part part =", "Other part ="),
                ("int Size", "long Size"),
                ("Part Run", "Other Run"),
                ("string x", "int x"),
                ("int y = 1", "int y"),
                ("static void", "void"),
                ("this Part", "Part"),
                ("Red, Green", "Red, Blue"),
                ("    public static", "    void More() { }\n    public static"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_dart_declares() {
        check(
            "a/tool.dart",
            "import 'base.dart' show Base;\n\nclass Tool<T extends Kind> extends Base<T> with Mixed {\n  final part = Part();\n  int size = 1;\n  Part run(String x, {int? y}) {\n    var z = part.go(x);\n    return z.next(y);\n  }\n  Tool.named(this.size);\n}\n\nfinal all = make().first;\n\nextension More on Part {\n  void more() {}\n}\n",
            &[
                ("var z = part.go(x);", "Third a = help(x);\n    var z = a.b<Part>();"),
                ("return z.next(y);", "return Part();"),
                ("import 'base", "// A note.\nimport 'base"),
                ("\n", "\r\n"),
            ],
            &[
                ("show Base", "show Kind"),
                ("base.dart", "other.dart"),
                ("extends Kind", "extends Other"),
                ("extends Base<T>", "extends Base<int>"),
                ("with Mixed", "with Other"),
                ("part = Part()", "part = Other()"),
                ("int size", "double size"),
                ("Part run", "Other run"),
                ("String x", "int x"),
                ("make().first", "make().last"),
                ("on Part", "on Other"),
                ("void more() {}", "void less() {}"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_swift_declares() {
        check(
            "a/Tool.swift",
            "import Base\n\nclass Tool<T: Kind>: Parent {\n    let part = Part()\n    var size: Int\n    func run(_ x: String, by y: Int = 1) -> Part {\n        let z = part.go(x)\n        return z.next(y)\n    }\n    init(size: Int) { self.size = size }\n}\n\nenum Color { case red(Part), green }\n\nextension Part where Self: Kind {\n    func more() {}\n}\n",
            &[
                ("let z = part.go(x)", "let a: Third = help(x)\n        let z = a.b()"),
                ("return z.next(y)", "return Part()"),
                ("self.size = size", "self.size = 4"),
                ("import Base", "// A note.\nimport Base"),
                ("\n", "\r\n"),
            ],
            &[
                ("import Base", "import Other"),
                ("T: Kind", "T: Other"),
                (": Parent", ": Other"),
                ("part = Part()", "part = Other()"),
                ("size: Int\n", "size: String\n"),
                ("-> Part", "-> Tool"),
                ("_ x: String", "x: String"),
                ("by y: Int = 1", "by y: Int"),
                ("init(size: Int)", "init(size: String)"),
                ("red(Part)", "red(Tool)"),
                ("green", "blue"),
                ("func more", "func less"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_visual_basic_declares() {
        check(
            "a/Tool.vb",
            "Imports B\n\nNamespace A\n    Public Class Tool(Of T As Kind)\n        Inherits Base(Of T)\n        Public part As New Part()\n        Public Property Size As Integer\n        Public Function Run(x As String, Optional y As Integer = 1) As Part\n            Dim z = part.Go(x)\n            Return z.Next(y)\n        End Function\n        Public Shared Sub Start()\n        End Sub\n    End Class\nEnd Namespace\n",
            &[
                ("Dim z = part.Go(x)", "Dim a As Third = Help(x)\n            Dim z = a.B()"),
                ("Return z.Next(y)", "Return Nothing"),
                ("        Public Shared", "\n\n        Public Shared"),
                ("\n", "\r\n"),
            ],
            &[
                ("Imports B", "Imports C"),
                ("Namespace A", "Namespace C"),
                ("As Kind", "As Other"),
                ("Base(Of T)", "Base(Of Integer)"),
                ("New Part()", "New Other()"),
                ("Size As Integer", "Size As Long"),
                ("As Part\n", "As Tool\n"),
                ("x As String", "x As Integer"),
                ("Optional y As Integer = 1", "y As Integer"),
                ("Shared Sub Start", "Shared Sub Halt"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_kotlin_infers() {
        check(
            "a/Tool.kt",
            "package a\n\nimport b.Base\n\nclass Tool(val size: Int) : Base() {\n  val part = Part()\n  fun run(x: String): Int {\n    val y = x.length\n    return part.go(y)\n  }\n  fun next() = part.next()\n}\n\nfun guess(tool: Tool) = tool.run(\"a\")\n",
            &[
                ("val y = x.length", "val y = 4\n    helper(y)"),
                ("return part.go(y)", "return 1"),
                ("package a", "// A note.\npackage a"),
            ],
            &[
                ("= part.next()", "= part.last()"),
                ("= Part()", "= Other()"),
                ("tool.run(", "tool.next("),
                ("x: String", "x: Int"),
                ("size: Int", "size: Long"),
                (": Base()", ": Other()"),
            ],
        );
    }

    #[test]
    fn other_files_see_what_scala_infers() {
        check(
            "a/Tool.scala",
            "package a\n\nimport b.Base\n\nclass Tool(val size: Int) extends Base {\n  val part = new Part()\n  def run(x: String): Int = {\n    val y = x.length\n    part.go(y)\n  }\n  def next() = part.next()\n}\n",
            &[
                ("val y = x.length", "val y = 4\n    helper(y)"),
                ("part.go(y)", "1"),
                ("package a", "// A note.\npackage a"),
            ],
            &[
                ("= part.next()", "= part.last()"),
                ("new Part()", "new Other()"),
                ("x: String", "x: Int"),
                ("extends Base", "extends Other"),
                ("import b.Base", "import c.Base"),
            ],
        );
    }

    const GO: &str = "package a\n\nimport \"fmt\"\n\ntype Part[T any] struct {\n\tsize T\n\tBase\n}\n\ntype Goer interface {\n\tGo(x int) string\n}\n\nvar limit = make([]int, 3)\n\nfunc (p *Part[T]) Run(x string) *Tool {\n\ty := len(x)\n\tfmt.Println(y)\n\treturn helper(y)\n}\n\nfunc init() {\n\tstart()\n}\n";

    #[test]
    fn other_files_see_what_go_declares() {
        check(
            "a/part.go",
            GO,
            &[
                ("y := len(x)", "y := 4\n\tother.Call(y)"),
                ("return helper(y)", "return nil"),
                ("\tstart()", "\tvar t Third\n\tt.Go()"),
                ("package a", "// A note.\npackage a"),
                ("import \"fmt\"", "import (\n\t\"fmt\"\n\t\"os\"\n)"),
                ("\n", "\r\n"),
            ],
            &[
                ("size T", "size int"),
                ("\tBase\n", "\tOther\n"),
                ("Go(x int)", "Go(x string)"),
                ("Go(x int)", "Stop(x int)"),
                ("[]int", "[]string"),
                ("(x string)", "(x int)"),
                ("*Tool", "*Third"),
                ("package a", "package b"),
                ("package a", "//go:build linux\n\npackage a"),
                ("T any", "T Goer"),
                ("func init", "func more() {}\n\nfunc init"),
            ],
        );
    }

    #[test]
    fn imports_of_go_are_seen_by_names_in_declarations() {
        let read = |text: &str| {
            let file = Extractor::Native.extract_for_resolution("a/a.go", "go", text);
            file.unwrap()["go"].clone()
        };
        let known = [("x/odd-name", "odd"), ("x/two", "two")];
        let known = known
            .map(|(path, name)| (path.to_owned(), name.to_owned()))
            .into();
        let text = |imports: &str| {
            format!("package a\n\nimport (\n{imports}\n)\n\nfunc Run(x odd.T) {{\n\ttwo.Go()\n}}\n")
        };
        let same = |a: &str, b: &str| {
            crate::resolve::go::face::same_imports(&read(&text(a)), &read(&text(b)), &known)
        };
        assert!(same("\"x/odd-name\"", "\"x/odd-name\"\n\"x/two\"\n\"os\""));
        assert!(same(
            "\"x/odd-name\"\n\"x/two\"",
            "\"x/odd-name\"\nthree \"x/new\""
        ));
        // The declaration uses it, or could.
        assert!(!same("\"x/two\"", "\"x/two\"\n\"x/odd-name\""));
        assert!(!same("\"x/odd-name\"", "odd \"x/two\""));
        assert!(!same("\"x/two\"", "\"x/two\"\n\"x/new\""));
        assert!(!same("\"x/two\"", "\"x/two\"\n. \"x/odd-name\""));
    }
}
