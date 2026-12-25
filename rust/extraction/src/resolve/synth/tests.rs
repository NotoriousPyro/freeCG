// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::files::Files;
use crate::local::Extractor;
use crate::value::{json, Value};

fn snapshot(sources: &[(&str, &str, &str)]) -> Files {
    let extract = |&(path, language, text): &(&str, &str, &str)| {
        let file = Extractor::Native.extract_for_resolution(path, language, text);
        (path.to_owned(), file.unwrap())
    };
    sources.iter().map(extract).collect()
}

/// `synthesizer source -> target`, by qualified name.
fn linked(files: &Files) -> Vec<String> {
    let name = |id: &Value| {
        let mut nodes = files.values().flat_map(super::super::nodes);
        let node = nodes.find(|n| n["id"] == *id).unwrap();
        let file = node["filePath"].as_str().unwrap();
        format!("{file}:{}", node["name"].as_str().unwrap())
    };
    let mut found: Vec<_> = super::super::resolve(files)
        .edges
        .iter()
        .filter_map(|e| {
            let by = e["metadata"]["synthesizedBy"].as_str()?;
            Some(format!(
                "{by} {} -> {}",
                name(&e["source"]),
                name(&e["target"])
            ))
        })
        .collect();
    found.sort();
    found
}

fn edges(sources: &[(&str, &str, &str)]) -> Vec<String> {
    linked(&snapshot(sources))
}

#[test]
fn emitters_need_a_matching_event_and_a_known_handler() {
    let on = "import { ship } from './mail';\nexport function wire(bus: any) {\n  bus.on('paid', ship);\n}\n";
    let mail = "export function ship() {}\n";
    let pay = "export function pay(bus: any) {\n  bus.emit('paid');\n}\n";
    let expected = ["event-emitter pay.ts:pay -> mail.ts:ship"];
    let run = |on: &str, pay: &str| {
        edges(&[
            ("mail.ts", "typescript", mail),
            ("on.ts", "typescript", on),
            ("pay.ts", "typescript", pay),
        ])
    };
    assert_eq!(run(on, pay), expected);
    assert!(run(on, &pay.replace("'paid'", "'refunded'")).is_empty());
    assert!(run(on, &pay.replace("bus.emit", "// bus.emit")).is_empty());
    // The same name from a package, and a parameter of that name.
    assert!(run(&on.replace("./mail", "mailer"), pay).is_empty());
    assert!(run(
        "export function wire(bus: any, ship: any) {\n  bus.on('paid', ship);\n}\n",
        pay
    )
    .is_empty());
}

#[test]
fn jsx_renders_what_the_file_imports() {
    let card = "export function Card() {\n  return null;\n}\n";
    let board =
        "import { Card } from './card';\nexport function Board() {\n  return <Card />;\n}\n";
    let run = |board: &str| edges(&[("board.tsx", "tsx", board), ("card.tsx", "tsx", card)]);
    assert_eq!(run(board), ["jsx-render board.tsx:Board -> card.tsx:Card"]);
    assert!(run(&board.replace("./card", "antd")).is_empty());
    assert!(run(&board.replace("<Card />", "useState<Card>(null)")).is_empty());
}

#[test]
fn a_state_change_renders_its_own_class() {
    let view = "class View extends React.Component {\n  load() {\n    this.setState({ a: 1 });\n  }\n  idle() {}\n  render() {\n    return null;\n  }\n}\nclass Other {\n  render() {}\n}\n";
    let found = edges(&[("view.jsx", "jsx", view)]);
    assert_eq!(found, ["react-render view.jsx:load -> view.jsx:render"]);
}

#[test]
fn interfaces_dispatch_to_overrides_of_the_same_shape() {
    let base = "package a;\npublic interface Repo {\n  int find(int id);\n}\n";
    let run = |class: &str| edges(&[("a/Repo.java", "java", base), ("b/Db.java", "java", class)]);
    let class = "package b;\nimport a.Repo;\npublic class Db implements Repo {\n  public int find(int id) { return id; }\n}\n";
    assert_eq!(
        run(class),
        ["interface-impl a/Repo.java:find -> b/Db.java:find"]
    );
    assert!(run(&class.replace("(int id)", "(int id, int n)")).is_empty());
    // Another package's Repo, and no relation at all.
    assert!(run(&class.replace("import a.Repo", "import c.Repo")).is_empty());
    assert!(run(&class.replace("implements Repo ", "")).is_empty());
}

#[test]
fn members_of_a_csharp_interface_are_not_private() {
    let clock = "namespace A;\npublic interface IClock { int Now(); }\npublic class Clock : IClock { public int Now() { return 1; } }\n";
    let found = edges(&[("Clock.cs", "csharp", clock)]);
    assert_eq!(found, ["interface-impl Clock.cs:Now -> Clock.cs:Now"]);
}

#[test]
fn a_static_cpp_method_overrides_nothing() {
    let shape = "class Shape {\npublic:\n  virtual int area() { return 0; }\n};\nclass Box : public Shape {\npublic:\n  int area() { return 1; }\n};\n";
    let found = edges(&[("shape.cpp", "cpp", shape)]);
    assert_eq!(found, ["cpp-override shape.cpp:area -> shape.cpp:area"]);
    let fixed = shape.replace("  int area() { return 1", "  static int area() { return 1");
    assert!(edges(&[("shape.cpp", "cpp", &fixed)]).is_empty());
}

#[test]
fn go_types_implement_by_their_whole_method_set() {
    let store = "package s\n\ntype Store interface {\n\tLoad(id string) error\n\tClose()\n}\n";
    let disk =
        "package s\n\ntype Disk struct{}\n\nfunc (d *Disk) Load(id string) error { return nil }\n";
    let run = |disk: &str| edges(&[("s/disk.go", "go", disk), ("s/store.go", "go", store)]);
    assert!(run(disk).is_empty());
    assert_eq!(
        run(&format!("{disk}func (d *Disk) Close() {{}}\n")),
        [
            "go-implements s/disk.go:Disk -> s/store.go:Store",
            "interface-impl s/store.go:Close -> s/disk.go:Close",
            "interface-impl s/store.go:Load -> s/disk.go:Load",
        ]
    );
    assert!(run(&format!("{disk}func (d *Disk) Close(force bool) {{}}\n")).is_empty());
}

#[test]
fn c_pointers_dispatch_by_struct_and_field() {
    let ops = "struct ops { int (*open)(int); int (*shut)(int); };\nstatic int dev_open(int a) { return a; }\nstatic int dev_shut(int a) { return a; }\nstatic struct ops dev = { .open = dev_open, .shut = dev_shut };\nint run(struct ops *o) { return o->open(1); }\n";
    let found = edges(&[("ops.c", "c", ops)]);
    assert_eq!(found, ["fn-pointer-dispatch ops.c:run -> ops.c:dev_open"]);
    // Without a known receiver, only a field of a single struct is evidence.
    let unknown = ops.replace("struct ops *o", "struct missing *o");
    assert_eq!(edges(&[("ops.c", "c", &unknown)]), found);
    let shared = format!("struct file {{ int (*open)(int); }};\n{unknown}");
    assert!(edges(&[("ops.c", "c", &shared)]).is_empty());
    let other = ops.replace("struct ops *o", "struct file *o");
    let other = format!("struct file {{ int size; }};\n{other}");
    assert!(edges(&[("ops.c", "c", &other)]).is_empty());
}

/// Macros, aliases and switches come from the files that a table sees.
#[test]
fn c_tables_read_what_their_file_includes() {
    let run = "int run(struct ops *o) { return o->open(1); }\nint go(int a) { return a; }\n";
    let head = "struct ops { int (*open)(int); };\n#define ops_t ops\n#define OPS(f) { .open = f }\n#define SKIP(f) { .open = f }\n";
    let table =
        "#include \"mid.h\"\nstatic ops_t dev = OPS(go);\nstatic struct ops two[] = { OPS(go) };\n";
    let mid = "#include \"ops.h\"\n";
    let use_ops = format!("#include \"ops.h\"\n{run}");
    let files = [
        ("a.c", "c", table),
        ("mid.h", "c", mid),
        ("ops.h", "c", head),
        ("use.c", "c", use_ops.as_str()),
    ];
    let call = "fn-pointer-dispatch use.c:run -> use.c:go";
    assert_eq!(edges(&files), [call]);
    // Without the include the macro has no meaning here.
    let mut apart = files;
    apart[0].2 = &table[table.find("static").unwrap()..];
    assert!(edges(&apart).is_empty());

    // A struct in the declaration of a variable counts for the tables after it.
    let inline =
        "struct late { int (*open)(int); } first = { stop };\nint stop(int a) { return a; }\n";
    let later = "static struct late dev = { go };\nint go(int a) { return a; }\nint run(struct late *o) { return o->open(1); }\n";
    let found = edges(&[("a.c", "c", inline), ("b.c", "c", later)]);
    let both = ["b.c:run -> a.c:stop", "b.c:run -> b.c:go"];
    assert_eq!(found, both.map(|end| format!("fn-pointer-dispatch {end}")));

    // The switch of the including file selects the table.
    let guarded = "struct ops { int (*open)(int); };\n#ifdef WITH\nstatic struct ops all[] = { { go } };\n#endif\n";
    let with = format!("#define WITH\n#include \"all.h\"\n{run}");
    let found = edges(&[("all.h", "c", guarded), ("a.c", "c", &with)]);
    assert_eq!(found, ["fn-pointer-dispatch a.c:run -> a.c:go"]);
}

fn method(id: &str, name: &str, path: &str, language: &str) -> Value {
    json!({"id":id, "kind":"method", "name":name, "qualifiedName":format!("Geo::{name}"),
           "filePath":path, "language":language, "startLine":3, "endLine":3})
}

/// Nodes that the bridge extractors will add, one file for each.
fn platform(nodes: Vec<Value>) -> Files {
    let file = |node: Value| {
        let path = node["filePath"].as_str().unwrap().to_owned();
        (
            path,
            json!({"nodes":[node], "edges":[], "unresolvedReferences":[]}),
        )
    };
    nodes.into_iter().map(file).collect()
}

fn across(files: &Files, resolved: &[Value]) -> Vec<String> {
    let resolved: Vec<_> = resolved.iter().cloned().map(Into::into).collect();
    let mut parts = vec![super::Part::default(); files.len()];
    parts.push(resolved.into());
    let mut found: Vec<_> = super::edges(files, &super::Ids::new(files), &parts)
        .iter()
        .map(|e| {
            let part = |v: &Value| v.as_str().unwrap().to_owned();
            format!(
                "{} {} -> {}",
                part(&e["metadata"]["synthesizedBy"]),
                part(&e["source"]),
                part(&e["target"])
            )
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_bridge_method_reaches_its_only_sibling() {
    let script = json!({"id":"js", "kind":"function", "name":"where", "filePath":"a.ts",
                        "language":"typescript", "startLine":1, "endLine":2});
    let mut nodes = vec![
        script,
        method("java", "locate", "Geo.java", "java"),
        method("objc", "locate:rejecter:", "Geo.m", "objc"),
    ];
    let bridge = [json!({"source":"js", "target":"java", "kind":"calls"})];
    let expected = [
        "rn-cross-platform java -> objc",
        "rn-cross-platform objc -> java",
    ];
    assert_eq!(across(&platform(nodes.clone()), &bridge), expected);
    assert!(across(&platform(nodes.clone()), &[]).is_empty());
    nodes.push(method("other", "locate", "Other.m", "objc"));
    assert!(across(&platform(nodes), &bridge).is_empty());
}

#[test]
fn expo_and_fabric_link_by_module_and_component_name() {
    let class = |id: &str, name: &str, language: &str| {
        json!({"id":id, "kind":"class", "name":name, "qualifiedName":name, "filePath":id,
               "language":language, "startLine":1, "endLine":2})
    };
    let mut component = class("fabric-component:Map", "Map", "typescript");
    component["kind"] = "component".into();
    let mut kotlin = method("expo-module:a", "now", "a.kt", "kotlin");
    kotlin["qualifiedName"] = "a.kt::Clock.now".into();
    let mut swift = method("expo-module:b", "now", "b.swift", "swift");
    swift["qualifiedName"] = "b.swift::Clock.now".into();
    let mut other = method("expo-module:c", "now", "c.swift", "swift");
    other["qualifiedName"] = "c.swift::Timer.now".into();
    let files = platform(vec![
        component,
        class("v", "MapView", "objc"),
        class("w", "MapThing", "objc"),
        kotlin,
        swift,
        other,
    ]);
    assert_eq!(
        across(&files, &[]),
        [
            "expo-cross-platform expo-module:a -> expo-module:b",
            "expo-cross-platform expo-module:b -> expo-module:a",
            "fabric-native-impl fabric-component:Map -> v",
        ]
    );
}

#[test]
fn an_edit_and_its_rollback_leave_no_history() {
    let on =
        "export function ship() {}\nexport function wire(bus: any) {\n  bus.on('paid', ship);\n}\n";
    let pay = "export function pay(bus: any) {\n  bus.emit('paid');\n}\n";
    let mut files = snapshot(&[("on.ts", "typescript", on), ("pay.ts", "typescript", pay)]);
    let before = linked(&files);
    assert_eq!(before.len(), 1);
    let old = files["pay.ts"].clone();
    files.insert(
        "pay.ts".into(),
        json!({"nodes":[], "edges":[], "unresolvedReferences":[]}),
    );
    assert!(linked(&files).is_empty());
    files.insert("pay.ts".into(), old);
    assert_eq!(linked(&files), before);
}
