// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::local::Extractor;

fn edges(files: &[(&str, &str)]) -> Vec<crate::resolve::Link> {
    let files = files.iter().map(|(path, source)| {
        let data = Extractor::Native.extract_for_resolution(path, "rust", source);
        ((*path).to_owned(), data.unwrap())
    });
    let files: super::Files = files.collect();
    let ids: std::collections::HashMap<_, _> = files
        .iter()
        .flat_map(|(path, file)| super::nodes(file).map(move |node| (path, node)))
        .map(|(path, node)| (node["id"].clone(), (path, node["qualifiedName"].clone())))
        .collect();
    let mut edges = super::super::resolve(&files).edges;
    for edge in &mut edges {
        let (path, name) = &ids[&edge.target];
        edge.target = format!("{path} {}", name.as_str().unwrap()).into();
    }
    edges
}

/// Every resolved site of a kind as "written name > file declaration".
fn links(kind: &str, files: &[(&str, &str)]) -> Vec<String> {
    let mut found: Vec<_> = edges(files)
        .iter()
        .filter(|edge| edge["kind"] == kind)
        // Uses without a site of the kernel have no name, see `resolve/uses/tests.rs`.
        .filter_map(|edge| {
            let name = edge["metadata"]["refName"].as_str()?;
            Some(format!("{name} > {}", edge["target"].as_str()?))
        })
        .collect();
    found.sort();
    found
}

fn calls(source: &str) -> Vec<String> {
    let found = links("calls", &[("src/lib.rs", source)]);
    found
        .iter()
        .map(|link| link.replace("src/lib.rs ", ""))
        .collect()
}

const NONE: [&str; 0] = [];

#[test]
fn types_link_by_scope() {
    let files = [
        (
            "src/lib.rs",
            "mod shape; mod other;
             use shape::{Circle, Draw as Paint};
             struct Local { x: u8 }
             struct Vec { x: u8 }
             fn area(c: &Circle, l: Local, s: shape::Square) -> std::vec::Vec<other::Missing> { todo!() }
             fn generic<Local>(l: Local) {}
             impl Paint for Local {}
             impl Iterator for Vec {}",
        ),
        (
            "src/shape.rs",
            "pub struct Circle { pub r: u8 } pub struct Square { a: u8 } pub trait Draw {}
             pub trait Fill: Draw {}
             impl Circle { fn new() -> Self { Self { r: 1 } } fn two() -> Circle { Circle { r: 2 } } }
             fn text(s: String) {}",
        ),
        ("src/other.rs", "pub struct String { x: u8 } pub trait Iterator {}"),
    ];
    assert_eq!(
        links("references", &files),
        [
            "Circle > src/shape.rs Circle",
            "Circle > src/shape.rs Circle",
            "Local > src/lib.rs Local",
            "Self > src/shape.rs Circle",
            "Square > src/shape.rs Square",
        ]
    );
    assert_eq!(links("implements", &files), ["Paint > src/shape.rs Draw"]);
    assert_eq!(links("extends", &files), ["Draw > src/shape.rs Draw"]);
    let made = links("instantiates", &files);
    assert!(
        made.contains(&"Circle > src/shape.rs Circle".into()),
        "{made:?}"
    );
    assert!(
        made.iter()
            .all(|link| link.ends_with("src/shape.rs Circle")),
        "{made:?}"
    );
}

#[test]
fn qualified_calls_follow_modules_and_types() {
    let files = [
        (
            "src/lib.rs",
            "mod math; mod net;
             use math::Number; use net::tcp as wire;
             fn main() {
                 math::twice(); crate::math::twice(); self::net::tcp::open(); wire::open();
                 Number::new(); math::Number::new(); Number::missing(); Number::default();
                 math::missing(); std::math::twice(); serde::twice(); String::new();
             }",
        ),
        (
            "src/math.rs",
            "#[derive(Default)] pub struct Number; pub fn twice() { super::net::tcp::open(); }
             impl Number { pub fn new() -> Self { Self::make() } fn make() -> Self { Self } }",
        ),
        ("src/net/mod.rs", "pub mod tcp;"),
        (
            "src/net/tcp.rs",
            "pub fn open() { super::super::math::twice(); super::open(); }",
        ),
    ];
    assert_eq!(
        links("calls", &files),
        [
            "Number::new > src/math.rs Number::new",
            "Self::make > src/math.rs Number::make",
            "crate::math::twice > src/math.rs twice",
            "math::Number::new > src/math.rs Number::new",
            "math::twice > src/math.rs twice",
            "self::net::tcp::open > src/net/tcp.rs open",
            "super::net::tcp::open > src/net/tcp.rs open",
            "super::super::math::twice > src/math.rs twice",
            "wire::open > src/net/tcp.rs open",
        ]
    );
}

#[test]
fn receivers_need_a_known_type() {
    let found = calls(
        "use std::{rc::Rc, sync::Arc, collections::HashMap};
         struct A { b: B, all: Vec<B>, map: HashMap<String, Box<B>> } struct B;
         impl A {
             fn new() -> A { todo!() }
             fn one(&self) { self.two(); self.b.go(); self.all[0].go(); self.len(); }
             fn two(&self) -> Option<&B> { None }
         }
         impl B { fn go(&self) {} fn len(&self) {} fn clone(&self) {} }
         fn parameter(a: &mut A, b: Arc<B>, c: Box<Rc<B>>) { a.one(); b.go(); c.go(); b.clone(); }
         fn locals(raw: *const B) {
             let a = A::new(); a.one(); a.two().unwrap().go();
             let b: B = make(); b.go();
             let c = B {}; c.go();
             if let Some(d) = a.two() { d.go(); }
             for e in &a.all { e.go(); }
             a.all.iter().for_each(|f| f.go());
             a.all.len(); raw.go(); unknown().go(); a.map.get(\"x\").go();
         }",
    );
    let count = |link: &str| found.iter().filter(|f| *f == link).count();
    for link in [
        "a.one > A::one",
        "b.go > B::go",
        "c.go > B::go",
        "d.go > B::go",
        "e.go > B::go",
        "f.go > B::go",
        "A::new > A::new",
    ] {
        assert!(count(link) > 0, "{link} in {found:?}");
    }
    assert_eq!((count("a.one > A::one"), count("b.go > B::go")), (2, 2));
    assert!(
        !found
            .iter()
            .any(|f| f.contains("len") || f.contains("clone") || f.contains("raw")),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|f| f.starts_with("unknown") || f.contains("map")),
        "{found:?}"
    );
}

#[test]
fn shadowing_and_reassignment_follow_scopes() {
    let found = calls(
        "struct A; struct B; impl A { fn a(&self) {} fn both(&self) {} }
         impl B { fn both(&self) {} }
         fn run(x: A) { x.both(); { let x = B; x.both(); x.a(); } x.a(); }
         fn helper() {} fn bare() { helper(); }
         fn shadow(helper: fn()) { helper(); }
         fn nested() { fn helper() {} helper(); }",
    );
    assert_eq!(
        found,
        [
            "helper > helper",
            "helper > nested::helper",
            "x.a > A::a",
            "x.both > A::both",
            "x.both > B::both",
        ]
    );
}

#[test]
fn std_names_stay_external() {
    assert_eq!(
        calls(
            "struct Row; impl Row { fn push(&self) {} fn map(&self) {} fn to_bits(&self) {} }
             trait Bits { fn to_bits(self) -> u64; } impl Bits for f64 { fn to_bits(self) -> u64 { 0 } }
             fn run(mut v: Vec<Row>, o: Option<Row>, s: &str, f: f64) {
                 v.push(Row); o.map(|r| 1); s.len(); f.to_bits(); drop(v); Some(1); Ok(2);
             }"
        ),
        NONE
    );
    // An extension trait on a foreign type is still found. Extraction names
    // the method after the trait when the type is a primitive.
    assert_eq!(
        calls(
            "trait Loud { fn loud(&self); }
               impl Loud for str { fn loud(&self) {} }
               fn run(s: &str) { s.loud(); }"
        ),
        ["s.loud > Loud::loud"]
    );
}

#[test]
fn a_method_name_elsewhere_does_not_block_a_function() {
    assert_eq!(
        calls("struct N; impl N { fn twice(&self) { twice(); self.twice(); } } fn twice() {}"),
        ["twice > N::twice", "twice > twice"]
    );
    assert_eq!(
        calls("struct N; impl N { fn twice(&self) {} } fn run(n: X) { twice(); n.twice(); }"),
        NONE
    );
}

#[test]
fn generics_use_their_bounds() {
    assert_eq!(
        calls(
            "trait Store { fn load(&self); fn twin(&self); } trait Other { fn twin(&self); }
             struct Disk; impl Store for Disk { fn load(&self) {} fn twin(&self) {} }
             fn bound<S: Store>(s: &S) { s.load(); }
             fn clause<S>(s: S) where S: Store + Other { s.twin(); s.load(); }
             fn object(s: &dyn Store, d: &Disk) { s.load(); d.load(); }
             fn free<T>(t: T) { t.load(); }"
        ),
        [
            "d.load > Disk::load",
            "s.load > Store::load",
            "s.load > Store::load",
            "s.load > Store::load"
        ]
    );
}

#[test]
fn function_values_are_references() {
    let found: Vec<_> = edges(&[(
        "src/lib.rs",
        "fn twice(x: u8) -> u8 { x } struct Unit;
         fn run(v: Vec<u8>, other: u8) { v.into_iter().map(twice); let f = twice; apply(other); }
         fn hidden(twice: u8) { apply(twice); }",
    )])
    .into_iter()
    .filter(|e| e["metadata"]["resolvedBy"] == "function-ref")
    .map(|e| e["target"].clone())
    .collect();
    assert!(
        !found.is_empty() && found.iter().all(|to| to == "src/lib.rs twice"),
        "{found:?}"
    );
    assert!(found.len() <= 2, "{found:?}");
}

#[test]
fn workspace_crates_resolve_by_name() {
    let user = "use acme_contracts::Edge; use acme_store::open; use serde::Edge as Foreign;
                fn run(e: Edge, f: Foreign) { open(); acme_store::open(); e.flip(); f.flip(); tokio::open(); }";
    let contracts = "pub struct Edge { x: u8 } impl Edge { pub fn flip(&self) {} }";
    let files = [
        ("rust/cli/src/main.rs", user),
        ("rust/contracts/src/lib.rs", contracts),
        ("rust/store/src/lib.rs", "pub fn open() {}"),
    ];
    assert_eq!(
        links("calls", &files),
        [
            "acme_store::open > rust/store/src/lib.rs open",
            "e.flip > rust/contracts/src/lib.rs Edge::flip",
            "open > rust/store/src/lib.rs open",
        ]
    );
    assert_eq!(
        links("references", &files),
        ["Edge > rust/contracts/src/lib.rs Edge"]
    );
    // One matching directory proves no family of crate names.
    let single = [files[0], files[1]];
    assert_eq!(links("references", &single), NONE);
    // A directory named like an external crate is not that crate.
    let postgres = [
        (
            "rust/postgres/src/lib.rs",
            "use postgres::Client; pub struct Client { x: u8 } fn run(c: postgres::Client) {}",
        ),
        ("rust/cli/src/main.rs", "fn run() { postgres::connect(); }"),
    ];
    assert_eq!(links("references", &postgres), NONE);
}

#[test]
fn imports_follow_reexports_aliases_and_globs() {
    let mut files = vec![
        (
            "src/lib.rs",
            "mod math; mod ops; mod deep; use math::{half, twice as double}; use deep::*;
             fn run() { double(); half(); twice(); far(); hidden(); }",
        ),
        (
            "src/math.rs",
            "pub use crate::ops::twice; pub use crate::ops::half;",
        ),
        ("src/ops.rs", "pub fn twice() {} pub fn half() {}"),
        ("src/deep.rs", "pub fn far() {} fn hidden() {}"),
    ];
    let found = links("calls", &files);
    assert_eq!(
        found,
        [
            "double > src/ops.rs twice",
            "far > src/deep.rs far",
            "half > src/ops.rs half"
        ]
    );
    let imports = links("imports", &files);
    assert!(
        imports.iter().any(|i| i.ends_with("src/ops.rs twice")),
        "{imports:?}"
    );
    // A cycle of re-exports stops, and a missing module is not replaced.
    files[2].1 = "pub use crate::math::twice; pub fn half() {}";
    assert_eq!(
        links("calls", &files),
        ["far > src/deep.rs far", "half > src/ops.rs half"]
    );
    files[2] = ("src/unrelated.rs", "pub fn twice() {} pub fn half() {}");
    assert_eq!(links("calls", &files), ["far > src/deep.rs far"]);
}

#[test]
fn ambiguity_stays_unresolved() {
    // Alternatives under different `cfg` attributes.
    assert_eq!(
        calls("#[cfg(unix)] fn open() {} #[cfg(windows)] fn open() {} fn run() { open(); }"),
        NONE
    );
    let files = [
        (
            "src/lib.rs",
            "mod a; mod b; use a::*; use b::*; fn run() { go(); }",
        ),
        ("src/a.rs", "pub fn go() {}"),
        ("src/b.rs", "pub fn go() {}"),
    ];
    assert_eq!(links("calls", &files), NONE);
    // Both files could hold the module.
    let files = [
        ("src/lib.rs", "mod a; fn run() { a::go(); }"),
        ("src/a.rs", "pub fn go() {}"),
        ("src/a/mod.rs", "pub fn go() {}"),
    ];
    assert_eq!(links("calls", &files), NONE);
    // `cfg_attr` picks one of two files, `path` exactly one.
    for (attribute, expected) in [
        ("cfg_attr(windows, path = \"b.rs\")", vec![]),
        ("path = \"b.rs\"", vec!["a::go > src/b.rs go".to_owned()]),
    ] {
        let root = format!("#[{attribute}] mod a; fn run() {{ a::go(); }}");
        let files = [
            ("src/lib.rs", root.as_str()),
            ("src/a.rs", "pub fn go() {}"),
            ("src/b.rs", "pub fn go() {}"),
        ];
        assert_eq!(links("calls", &files), expected, "{attribute}");
    }
    // Aliases for different platforms name different types.
    assert_eq!(
        calls(
            "struct A; struct B; impl A { fn go(&self) {} } impl B { fn go(&self) {} }
             #[cfg(unix)] type Os = A; #[cfg(windows)] type Os = B;
             fn run(os: Os) { os.go(); Os::go(&os); }"
        ),
        NONE
    );
}

#[test]
fn separate_targets_do_not_share_a_crate() {
    let files = [
        ("src/lib.rs", "pub mod math; "),
        ("src/math.rs", "pub fn twice() {}"),
        (
            "src/bin/tool.rs",
            "fn main() { crate::math::twice(); math::twice(); }",
        ),
    ];
    assert_eq!(links("calls", &files), NONE);
}

#[test]
fn only_callables_are_call_targets() {
    // A local value with the name of a function, and a macro of that name.
    assert_eq!(
        calls("fn go() {} const LIMIT: u8 = 1; fn run() { let go = || 1; go(); LIMIT(); go!(); }"),
        NONE
    );
}

#[test]
fn files_without_facts_resolve_nothing() {
    let data = Extractor::Native.extract("src/lib.rs", "rust", "fn a() {} fn b() { a(); }");
    let files = super::Files::from([("src/lib.rs".to_owned(), data.unwrap())]);
    assert!(super::super::resolve(&files)
        .edges
        .iter()
        .all(|e| e["kind"] != "calls"));
}

#[test]
fn traits_apply_only_where_they_are_in_scope() {
    let more = "pub struct N; pub trait More { fn next(&self); fn unwrap(&self) {} }
                impl<T: More + ?Sized> More for &mut T { fn next(&self) {} }
                impl More for N { fn next(&self) {} }";
    let user = |import: &str| {
        let user = format!(
            "mod more; {import} fn run(n: more::N, o: Option<u8>) {{ n.next(); n.unwrap(); o.unwrap(); }}"
        );
        links(
            "calls",
            &[("src/lib.rs", user.as_str()), ("src/more.rs", more)],
        )
    };
    assert_eq!(user(""), NONE);
    // The bound of the blanket impl does not hold for Option.
    for import in ["use more::More;", "use more::More as _;", "use more::*;"] {
        assert_eq!(
            user(import),
            [
                "n.next > src/more.rs N::next",
                "n.unwrap > src/more.rs More::unwrap"
            ],
            "{import}"
        );
    }
}

#[test]
fn an_impl_for_references_can_take_the_call() {
    assert_eq!(
        calls(
            "trait Buf { fn left(&self); fn eat(&mut self); fn all(&mut self) { self.left(); self.eat(); }
                         fn look(&self) { self.left(); } }
             impl<T: Buf> Buf for &mut T { fn left(&self) {} fn eat(&mut self) {} }
             fn run(a: &mut dyn Buf, b: &dyn Buf) { a.left(); a.eat(); b.left(); }"
        ),
        ["a.eat > Buf::eat", "b.left > Buf::left", "eat > Buf::eat", "left > Buf::left"]
    );
}

#[test]
fn a_type_and_an_import_of_one_name_are_alternatives() {
    assert_eq!(
        calls(
            "#[cfg(a)] use std::sync::atomic::AtomicUsize;
             #[cfg(not(a))] struct AtomicUsize; impl AtomicUsize { fn load(&self) {} }
             fn run(a: &AtomicUsize) { a.load(); }"
        ),
        NONE
    );
}

#[test]
fn const_parameters_match_any_argument() {
    assert_eq!(
        calls(
            "struct Bump<const N: usize>; impl<const N: usize> Bump<N> { fn a(&self) { self.b(); Self::c(); }
             fn b(&self) {} fn c() {} } fn run(b: Bump<4>) { b.a(); }"
        ),
        ["Self::c > Bump::c", "b > Bump::b", "b.a > Bump::a"]
    );
}

/// The first use of a type in a cycle decides what the others find, and a deep
/// type is found only if its parts were known before.
#[test]
fn threads_find_the_types_of_one_thread() {
    use crate::resolve::{engine_in_order, Files};
    let start = "use crate::types::*;\n";
    let mut cycle = String::from("pub struct S;\nimpl S { pub fn step(&self) {} }\n");
    let mut deep = cycle.clone();
    let mut cyclic = Vec::new();
    let mut nested = Vec::new();
    for i in 0..60 {
        cycle += &format!("pub type A{i} = (B{i}, S);\npub type B{i} = (A{i}, S);\n");
        let name = ["A", "B"][i % 2];
        cyclic.push(format!(
            "{start}pub fn a(x: {name}{i}) {{ x.0.1.step(); }}\n"
        ));
        let part = if i == 0 {
            "S".into()
        } else {
            format!("T{}", i - 1)
        };
        deep += &format!("pub type T{i} = ({part}, S);\n");
        let path = ".0".repeat(i + 1);
        nested.push(format!("{start}pub fn a(x: T{i}) {{ x{path}.step(); }}\n"));
    }
    // The other name of each cycle comes later, for some thread without the first.
    for i in 0..60 {
        let name = ["B", "A"][i % 2];
        cyclic.push(format!(
            "{start}pub fn a(x: {name}{i}) {{ x.0.1.step(); }}\n"
        ));
    }
    for (types, uses) in [(cycle, cyclic), (deep, nested)] {
        let mut files = vec![("src/types.rs".to_owned(), types)];
        let name = |i: usize| format!("m{i:03}");
        let modules = (0..uses.len()).map(|i| format!("mod {};\n", name(i)));
        files.push((
            "src/lib.rs".into(),
            modules.collect::<String>() + "mod types;\n",
        ));
        let uses = uses.into_iter().enumerate();
        files.extend(uses.map(|(i, text)| (format!("src/{}.rs", name(i)), text)));
        let files: Files = files
            .iter()
            .map(|(path, source)| {
                let data = Extractor::Native.extract_for_resolution(path, "rust", source);
                (path.clone(), data.unwrap())
            })
            .collect();
        let (threads, order) = engine_in_order(&files);
        assert!(order.iter().map(Vec::len).sum::<usize>() > 60);
        assert_eq!(threads, order);
    }
}
