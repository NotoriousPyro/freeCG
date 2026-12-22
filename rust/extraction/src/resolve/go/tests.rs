// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::local::Extractor;

/// Every resolved site as "line name > file:line of the declaration".
fn links(files: &[(&str, &str)]) -> Vec<String> {
    let files = files.iter().map(|(path, source)| {
        let data = Extractor::Native.extract_for_resolution(path, "go", source);
        ((*path).to_owned(), data.unwrap())
    });
    let files: super::Files = files.collect();
    let places: std::collections::HashMap<_, _> = files
        .values()
        .flat_map(super::nodes)
        .map(|n| {
            let place = format!("{}:{}", n["filePath"].as_str().unwrap(), n["startLine"]);
            (n["id"].clone(), place)
        })
        .collect();
    let found = super::super::resolve(&files).edges;
    let found = found
        .iter()
        .filter(|e| e["metadata"]["refName"].is_string());
    let mut found: Vec<_> = found
        .map(|e| {
            let name = e["metadata"]["refName"].as_str().unwrap();
            (
                e["line"].as_u64(),
                format!("{} {name} > {}", e["line"], places[&e["target"]]),
            )
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, link)| link).collect()
}

/// Links inside one file, without its name.
fn one(source: &str) -> Vec<String> {
    let found = links(&[("a.go", source)]);
    found.iter().map(|l| l.replace("a.go:", "")).collect()
}

const NONE: [&str; 0] = [];

#[test]
fn package_scope_spans_files_but_not_packages_or_tests() {
    let found = links(&[
        (
            "a/a.go",
            "package a\nfunc run() {}\nfunc main() { run(); other(); helper(); lonely() }",
        ),
        ("a/b.go", "package a\nfunc other() {}"),
        (
            "a/b_test.go",
            "package a\nfunc helper() {}\nfunc TestX() { other() }",
        ),
        ("a/c_test.go", "package a_test\nfunc f() { run() }"),
        ("b/b.go", "package b\nfunc run() {}\nfunc lonely() {}"),
    ]);
    // Only tests see `helper`, and an external test package sees neither.
    assert_eq!(
        found,
        [
            "3 other > a/b.go:2",
            "3 other > a/b.go:2",
            "3 run > a/a.go:2"
        ]
    );
}

#[test]
fn shadowed_and_builtin_names_stay_unresolved() {
    let source = "package a
func run() {}
type item struct{}
func f(run func(), item int) { run() }
func g() { run := func() {}; run() }
func h() { len(nil); append(nil); println(); { run := 1; _ = run }; run() }
func i() { type item struct{}; _ = item{} }";
    assert_eq!(one(source), ["6 run > 2"]);
}

#[test]
fn methods_follow_the_type_of_the_receiver() {
    let source = "package a
type Base struct{}
func (b *Base) Close() {}
type Conn struct { *Base; next *Conn }
func (c Conn) Send() *Conn { return c.next }
type Other struct{}
func (o Other) Send() {}
func New() (*Conn, error) { return nil, nil }
func f(c *Conn, m map[string]Other, any interface{}) {
\tc.Send().Close()
\tc.next.next.Send()
\tx, _ := New()
\tx.Send()
\tfor _, o := range m { o.Send() }
\tany.Send()
\tunknown.Send()
}";
    let found = one(source);
    for link in ["10 Close > 3", "11 Send > 5", "12 New > 8", "14 o.Send > 7"] {
        assert!(found.iter().any(|l| l == link), "{link} in {found:?}");
    }
    assert!(found.contains(&"13 x.Send > 5".into()), "{found:?}");
    assert!(!found
        .iter()
        .any(|l| l.starts_with("15") || l.starts_with("16")));
}

#[test]
fn interfaces_and_type_parameters_select_their_own_methods() {
    let source = "package a
type Reader interface {
\tRead() int
}
type Both interface { Reader }
type File struct{}
func (f File) Read() int { return 0 }
func f(r Both) { r.Read() }
func g[T Reader](t T) { t.Read() }
func first[T any](list []T) T { return list[0] }
func h(files []File) { first(files).Read() }";
    let found = one(source);
    for link in ["8 r.Read > 3", "9 t.Read > 3", "11 first().Read > 7"] {
        assert!(found.iter().any(|l| l == link), "{link} in {found:?}");
    }
}

#[test]
fn imports_need_a_module_path_that_the_packages_confirm() {
    let lib = "package lib\nfunc Run() {}\nfunc hidden() {}\ntype T struct{}\nfunc (T) Do() {}";
    let user = "package main
import \"example.com/app/lib\"
import other \"example.com/app/lib\"
func main() { lib.Run(); var t other.T; t.Do() }";
    let found = links(&[("lib/lib.go", lib), ("cmd/main.go", user)]);
    let calls: Vec<_> = found.iter().filter(|l| l.starts_with('4')).collect();
    assert!(
        calls.contains(&&"4 lib.Run > lib/lib.go:2".to_owned()),
        "{found:?}"
    );
    assert!(
        calls.contains(&&"4 t.Do > lib/lib.go:5".to_owned()),
        "{found:?}"
    );
    // Names that the package lacks or hides speak against the path.
    let other = user.replace("lib.Run()", "lib.hidden(); lib.Missing()");
    let found = links(&[("lib/lib.go", lib), ("cmd/main.go", &other)]);
    assert_eq!(found, NONE);
}

#[test]
fn library_and_foreign_packages_never_link_here() {
    let found = links(&[
        ("errors/errors.go", "package errors\nfunc New() {}"),
        ("yaml/yaml.go", "package yaml\nfunc Marshal() {}"),
        (
            "main.go",
            "package main
import (\"errors\"; \"gopkg.in/yaml\"; \"other.org/x/yaml\")
func main() { errors.New(); yaml.Unmarshal(); yaml.Decode(); yaml.Encode() }",
        ),
    ]);
    assert_eq!(found, NONE);
}

#[test]
fn an_embedded_foreign_type_hides_promoted_methods() {
    let source = "package a
import \"sync\"
type Own struct{}
func (Own) Lock() {}
func (Own) Name() {}
type Middle struct { Own }
type Box struct { sync.Mutex; Middle }
func f(b Box) { b.Lock(); b.Middle.Name() }";
    let found = one(source);
    assert!(found.contains(&"8 b.Middle.Name > 5".into()), "{found:?}");
    assert!(!found.iter().any(|l| l.contains("b.Lock")), "{found:?}");
}

#[test]
fn variants_for_several_platforms_are_ambiguous() {
    let files = [
        (
            "open_linux.go",
            "package a\nfunc open() {}\nfunc f() { open() }",
        ),
        ("open_windows.go", "package a\nfunc open() {}"),
        ("main.go", "package a\nfunc g() { open(); only() }"),
        ("on.go", "//go:build !custom\n\npackage a\nfunc only() {}"),
        ("off.go", "//go:build custom\n\npackage a\nfunc only() {}"),
    ];
    // The file for one system sees its own variant. A custom tag is not set.
    assert_eq!(
        links(&files),
        ["2 only > on.go:4", "3 open > open_linux.go:2"]
    );
}

#[test]
fn function_values_name_functions_and_not_variables() {
    let source = "package a
func handler() {}
func use(f func()) {}
func f() { local := handler; use(handler); use(local); local() }";
    let found = one(source);
    assert!(found.contains(&"4 handler > 2".into()), "{found:?}");
    assert!(!found.iter().any(|l| l.contains("local")), "{found:?}");
}
