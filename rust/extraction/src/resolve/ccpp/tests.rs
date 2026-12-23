// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::dynamic::testing::{links, NONE};
use crate::local::Extractor;
use crate::value::Value;

#[test]
fn a_prototype_leads_to_its_one_definition() {
    let header = ("lib/calc.h", "int twice(int x);\n");
    let body = (
        "lib/calc.c",
        "#include \"calc.h\"\nint twice(int x) { return 2 * x; }\n",
    );
    let user = (
        "main.c",
        "#include \"lib/calc.h\"\nint run(void) {\n  return twice(1);\n}\n",
    );
    assert_eq!(
        links("calls", &[header, body, user]),
        ["main.c:3 twice > lib/calc.c twice"]
    );
    assert_eq!(
        links("imports", &[header, body, user]),
        [
            "lib/calc.c:1 calc.h > lib/calc.h",
            "main.c:1 lib/calc.h > lib/calc.h"
        ]
    );
    // Another program can define the name again, but not behind the same header.
    let other = ("other.c", "int twice(int x) { return x + x; }\n");
    assert_eq!(links("calls", &[header, body, other, user]).len(), 1);
    let again = (
        "other.c",
        "#include \"lib/calc.h\"\nint twice(int x) { return x + x; }\n",
    );
    assert_eq!(links("calls", &[header, body, again, user]), NONE);
    let stray = ("lib/calc.c", "int twice(int x) { return 2 * x; }\n");
    assert_eq!(links("calls", &[header, stray, other, user]), NONE);
    let hidden = ("lib/calc.c", "static int twice(int x) { return 2 * x; }\n");
    assert_eq!(links("calls", &[header, hidden, user]), NONE);
}

#[test]
fn a_name_without_a_visible_declaration_stays_open() {
    let body = ("calc.c", "int twice(int x) { return 2 * x; }\n");
    let user = ("main.cpp", "int run() {\n  return twice(1);\n}\n");
    assert_eq!(links("calls", &[body, user]), NONE);
}

#[test]
fn own_static_function_parameter_and_library_names() {
    let source = "#include <string.h>\nstatic int size(int x) { return x; }\n        int run(int (*size)(int)) { return size(1); }\n        int go(const char *s) { return size(2) + (int)strlen(s); }\n";
    let copy = ("copy.c", "int strlen(const char *s) { return 0; }\n");
    assert_eq!(
        links("calls", &[("a.c", source), copy]),
        ["a.c:4 size > a.c size"]
    );
}

#[test]
fn types_and_function_references() {
    let source = "typedef struct point { int x; } point_t;\nenum color { RED };\n        static int less(point_t *a) { return a->x; }\n        void sort(int (*by)(point_t *));\n        void run(struct point *p, enum color c) { sort(less); }\n";
    let found = links("references", &[("a.c", source)]);
    for link in [
        "a.c:3 point_t > a.c ",
        "a.c:5 point > a.c point",
        "a.c:5 color > a.c color",
        "a.c:5 less > a.c less",
    ] {
        assert!(
            found.iter().any(|l| l.starts_with(link)),
            "{link}: {found:?}"
        );
    }
}

#[test]
fn methods_through_typed_receivers() {
    let header = (
        "shape.hpp",
        "#pragma once\nnamespace geo {\nclass Shape {\npublic:\n  Shape(int n);\n  int area() const;\n  int area(int scale) const;\n  Shape *next() { return next_; }\nprivate:\n  Shape *next_;\n};\nclass Box : public Shape {\npublic:\n  Box() : Shape(4) {}\n};\n}\n",
    );
    let body = (
        "shape.cpp",
        "#include \"shape.hpp\"\nnamespace geo {\nShape::Shape(int n) {}\nint Shape::area() const { return 1; }\nint Shape::area(int scale) const { return scale; }\n}\n",
    );
    let user = (
        "main.cpp",
        "#include \"shape.hpp\"\nusing namespace geo;\nint run(Box &b) {\n  auto n = b.next();\n  return n->area() + b.area(3);\n}\nstruct Other { int area(); };\nint no(Other o) { return o.area(); }\n",
    );
    let found = links("calls", &[header, body, user]);
    let found: Vec<_> = found.iter().filter(|l| l.starts_with("main")).collect();
    assert_eq!(
        found,
        [
            "main.cpp:4 b.next > shape.hpp geo::Shape::next",
            "main.cpp:5 b.area > shape.cpp geo::Shape::area",
            "main.cpp:5 n.area > shape.cpp geo::Shape::area",
        ]
    );
    let bases = links("extends", &[header, body, user]);
    assert_eq!(bases, ["shape.hpp:12 Shape > shape.hpp geo::Shape"]);
}

#[test]
fn standard_names_never_link_to_the_project() {
    let source = "#include <vector>\n#include <string>\nstruct vector { void push_back(int); };\n        void vector::push_back(int) {}\n        void run(std::vector<int> &v, std::string s) {\n  v.push_back(1);\n  std::vector<int> w;\n  s.size();\n}\n        int size() { return 0; }\n";
    assert_eq!(links("calls", &[("a.cpp", source)]), NONE);
}

/// Calls as "file:line > target", with operators.
fn calls(sources: &[(&str, &str)]) -> Vec<String> {
    let extract = |&(path, source): &(&str, &str)| {
        let data = Extractor::Native.extract_for_resolution(path, "cpp", source);
        (path.to_owned(), data.unwrap())
    };
    let files: super::Files = sources.iter().map(extract).collect();
    let name = |id: &Value| {
        let node = files
            .values()
            .flat_map(super::nodes)
            .find(|n| n["id"] == *id);
        let node = node.unwrap();
        let path = node["filePath"].as_str().unwrap();
        (path, node["qualifiedName"].as_str().unwrap().to_owned())
    };
    let edges = super::super::resolve(&files).edges;
    let calls = edges.iter().filter(|edge| edge["kind"] == "calls");
    let shown = calls.map(|edge| {
        let (from, _) = name(&edge["source"]);
        format!("{from}:{} > {}", edge["line"], name(&edge["target"]).1)
    });
    let mut found: Vec<_> = shown.collect();
    found.sort();
    found
}

#[test]
fn a_unary_operator_of_an_enum_takes_only_its_own_function() {
    let other = "enum E { A };\nstruct Big { Big(int n); };\n\
        Big operator~(Big b) { return b; }\nint plain(E e) {\nreturn ~e;\n}\n";
    assert_eq!(calls(&[("a.cpp", other)]), NONE);
    let own = "enum F { B };\nF operator~(F f) { return f; }\nF run(F f) {\nreturn ~f;\n}\n";
    assert_eq!(calls(&[("a.cpp", own)]), ["a.cpp:4 > operator~"]);
}

#[test]
fn a_chain_of_operators_selects_each_overload() {
    let source = "#include <vector>\n#include <string>\nenum Mode { Begin };\nstruct Out {};\n\
        Out& operator<<(Out& o, int v) { return o; }\n\
        Out& operator<<(Out& o, const char* v) { return o; }\n\
        Out& operator<<(Out& o, Mode v) { return o; }\n\
        template <typename T> Out& operator<<(Out& o, const std::vector<T>& v) { return o; }\n\
        void run(Out& out, std::vector<int> list) {\n\
        out << Begin;\nout << \"a\"\n<< 3\n<< list;\nout << other(1)\n<< 4;\n}\n";
    let found = calls(&[("a.cpp", source)]);
    let nodes: Vec<_> = found.iter().map(|l| l.split(' ').next().unwrap()).collect();
    // `other` is unknown, but every overload gives the same type.
    assert_eq!(
        nodes,
        ["a.cpp:10", "a.cpp:11", "a.cpp:12", "a.cpp:13", "a.cpp:15"],
        "{found:?}"
    );
}

#[test]
fn library_streams_reach_an_own_operator_behind_other_values() {
    let source = "#include <ostream>\nenum class Color { Red };\n\
        std::ostream& operator<<(std::ostream& s, Color c) { return s; }\n\
        void run(std::ostream& s) {\ns << \"x\" << 3\n<< Color::Red;\n}\n";
    assert_eq!(calls(&[("a.cpp", source)]), ["a.cpp:6 > operator<<"]);
}

#[test]
fn a_unary_operator_gives_its_own_type() {
    let source = "struct Vec {\nVec operator-() const { return *this; }\n\
        float size() const { return 1; }\n};\n\
        float run(Vec a) {\nreturn (-a).size();\n}\n\
        enum E { A };\nstruct Big { Big(int n); };\nBig operator~(Big b) { return b; }\n\
        int plain(E e) {\nreturn ~e;\n}\n";
    let found = calls(&[("a.cpp", source)]);
    assert!(found.iter().any(|l| l.ends_with("Vec::size")), "{found:?}");
    // The built-in operator is better than a conversion.
    assert!(
        !found.iter().any(|l| l.starts_with("a.cpp:12")),
        "{found:?}"
    );
}

#[test]
fn explicit_template_arguments_select_the_template() {
    let source = "struct Reader {\n\
        template <class Flags> bool parse(const char* s) { return true; }\n\
        bool parse(const char* s) { return true; }\n};\n\
        bool one(Reader& r) { return r.parse(\"a\"); }\n\
        bool two(Reader& r) { return r.parse<int>(\"a\"); }\n";
    assert_eq!(
        calls(&[("a.cpp", source)]),
        ["a.cpp:5 > Reader::parse", "a.cpp:6 > Reader::parse"]
    );
}

#[test]
fn a_macro_can_open_a_namespace() {
    let config = (
        "config.h",
        "#define LIB lib\n#define LIB_BEGIN_NAMESPACE namespace LIB { inline namespace v1 {\n\
         #define LIB_END_NAMESPACE } }\n",
    );
    let library = (
        "lib.h",
        "#include \"config.h\"\nLIB_BEGIN_NAMESPACE\nclass Box {\npublic:\n\
         int size() { return 1; }\n};\nLIB_END_NAMESPACE\n",
    );
    let user = (
        "a.cpp",
        "#include \"lib.h\"\nint run(lib::Box& b) { return b.size(); }\n",
    );
    let found = calls(&[config, library, user]);
    assert_eq!(found.len(), 1, "{found:?}");
    // Without a definition, the macro opens nothing.
    let user = (
        "a.cpp",
        "#include \"lib.h\"\nint run(lib::Box& b) { return b.size(); }\n",
    );
    let library = (
        "lib.h",
        library.1.trim_start_matches("#include \"config.h\"\n"),
    );
    assert_eq!(calls(&[library, user]), NONE);
}

#[test]
fn lock_annotations_keep_the_type_of_a_member() {
    let source = "struct Set { int size() { return 1; } };\nclass Db {\n\
        Set* const all_ GUARDED_BY(mutex_);\nSet other_ GUARDED_BY(mutex_);\n\
        int run() { return all_->size(); }\nint go() { return other_.size(); }\n};\n";
    assert_eq!(calls(&[("a.cpp", source)]).len(), 2);
}

#[test]
fn a_variable_with_a_rival_in_another_branch_stays_open() {
    let value = |source: &str| {
        let data = Extractor::Native.extract_for_resolution("a.c", "c", source);
        let data = data.unwrap();
        let edges = data["edges"].as_array().unwrap().iter();
        edges
            .filter(|edge| edge["metadata"]["valueRef"] == true)
            .count()
    };
    let table = "static const int lengths_table[2] = { 1, 2 };\n";
    let user = "int run(int n) { return lengths_table[n]; }\n";
    assert_eq!(value(&format!("{table}{user}")), 1);
    let rival = format!("#ifdef OWN\n{table}#else\n#include \"tables.h\"\n#endif\n{user}");
    assert_eq!(value(&rival), 0);
    let alone = format!("#ifdef OWN\n{table}#endif\n{user}");
    assert_eq!(value(&alone), 1);
}
