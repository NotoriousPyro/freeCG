// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C#, Dart and Swift sites from source to edge.

use super::super::super::{nodes, resolve, Files};
use crate::local::Extractor;
use std::collections::HashMap;

/// Sites as "line name > file:line of the declaration", without imports.
fn links(files: &[(&str, &str)]) -> Vec<String> {
    let read = |(path, source): &(&str, &str)| {
        let language = match path.rsplit('.').next() {
            Some("cs") => "csharp",
            Some("yaml") => "yaml",
            other => other.unwrap(),
        };
        let data = Extractor::Native.extract_for_resolution(path, language, source);
        ((*path).to_owned(), data.unwrap())
    };
    let run = |files: Files| {
        let places: HashMap<_, _> = files
            .iter()
            .flat_map(|(path, file)| nodes(file).map(move |node| (path, node)))
            .map(|(path, node)| (node["id"].clone(), format!("{path}:{}", node["startLine"])))
            .collect();
        let mut found: Vec<_> = resolve(&files)
            .edges
            .iter()
            .filter(|edge| edge["kind"] != "imports" && edge["metadata"]["refName"].is_string())
            .map(|edge| {
                let name = edge["metadata"]["refName"].as_str().unwrap();
                format!("{} {name} > {}", edge["line"], places[&edge["target"]])
            })
            .collect();
        found.sort();
        found.dedup();
        found
    };
    let found = run(files.iter().map(read).collect());
    // The order of extraction does not matter.
    assert_eq!(found, run(files.iter().rev().map(read).collect()));
    found
}

/// Links of one file to itself, without its name.
fn own(path: &str, source: &str) -> Vec<String> {
    links(&[(path, source)])
        .iter()
        .map(|l| l.replace(&format!("{path}:"), ""))
        .collect()
}

#[test]
fn stubs_have_no_syntax_errors() {
    for (language, source) in [
        ("csharp", include_str!("../stubs.cs")),
        ("dart", include_str!("../../dart/stubs.dart")),
        ("swift", include_str!("../../swift/stubs.swift")),
    ] {
        let tree = super::build::parse(language, source).unwrap();
        assert!(!tree.root_node().has_error(), "{language}");
    }
}

#[test]
fn csharp_names_need_a_visible_namespace() {
    let files = [
        (
            "a.cs",
            "namespace App.Data { public class Row {} public class Hidden {} }",
        ),
        (
            "b.cs",
            "namespace Other { public class Row {} public class List<T> {} }",
        ),
        (
            "c.cs",
            "using System.Collections.Generic;
using App.Data;
using Short = Other.Row;
namespace App {
  class Use {
    Row one;
    object Two() => new Short();
    List<Row> many;
    Missing none;
    Other.List<int> full;
  }
}",
        ),
        ("d.cs", "namespace Far {\n class Use { Row one; }\n}"),
    ];
    assert_eq!(
        links(&files),
        [
            "10 List<int> > b.cs:1",
            "6 Row > a.cs:1",
            "7 Short > b.cs:1",
            "8 Row > a.cs:1"
        ]
    );
}

#[test]
fn csharp_calls_follow_the_declared_type() {
    let source = "using System;
class Base { public virtual int Run(int a) => 1; public string Name; protected Base Up() => this; }
partial class Derived : Base {
  public void Run(string a) {}
}
partial class Derived { public Derived(int a) {} internal static Derived Make() => new(1); }
class Other { public int Run(int a) => 1; }
class Use {
  Derived field;
  void Go(Derived d, dynamic open, Unknown far, Action act) {
    d.Run(1);
    d.Run(\"\");
    var made = Derived.Make();
    made.Run(2);
    field.Run(3, 4);
    open.Run(1);
    far.Run(1);
    act.Run(1);
    new Derived(1).Run(5);
    foreach (var item in new Derived[1]) item.Run(6);
  }
}";
    let found = own("a.cs", source);
    let calls: Vec<_> = found
        .iter()
        .filter(|l| l.contains("Run") || l.contains("Make"))
        .collect();
    assert_eq!(
        calls,
        [
            "11 d.Run > 2",
            "12 d.Run > 4",
            "13 Derived.Make > 6",
            "14 made.Run > 2",
            "19 new Derived(1).Run > 2",
            "20 item.Run > 2",
        ]
    );
}

#[test]
fn csharp_overloads_generics_and_extensions() {
    let source = "using System;
using System.Collections.Generic;
using System.Linq;
class Item { public void Touch() {} public int Size; }
static class Tools {
  public static T Pick<T>(this IEnumerable<T> all, Func<T, bool> test) where T : class => null;
  public static void Print(this Item item) {}
}
class Use {
  void Take(object o) {}
  void Take(string s) {}
  void Take(string s, int n) {}
  void Go(List<Item> items, string text) {
    Take(text);
    Take(1);
    Take(text, 1);
    items.Where(i => i.Size > 1).ToList()[0].Touch();
    items.Pick(i => i.Size > 1).Print();
    text.Print();
  }
}";
    let found = own("a.cs", source);
    let calls: Vec<_> = found
        .iter()
        .filter(|l| {
            ["Take", "Touch", "Print", "Pick"]
                .iter()
                .any(|n| l.contains(n))
        })
        .collect();
    assert_eq!(
        calls,
        [
            "14 Take > 11",
            "15 Take > 10",
            "16 Take > 12",
            "17 items.Where(i => i.Size > 1).ToList()[0].Touch > 4",
            "18 items.Pick > 6",
            "18 items.Pick().Print > 7",
        ]
    );
}

#[test]
fn a_csharp_delegate_can_take_itself() {
    let source = "delegate int Step(int at, Step next);
delegate T Loop<T>(Loop<T> next, T value);
delegate T Ping<T>(Pong<T> next, T value);
delegate T Pong<T>(Ping<T> next, T value);
class Item { public void Touch() {} }
class Use {
  static int Run(Step step) => 1;
  static T Same<T>(Loop<T> a) => default;
  static T Other<T>(Ping<T> a) => default;
  void Go(Step step, Loop<Item> loop, Pong<Item> pong) {
    Run(step);
    Same(loop).Touch();
    Other(pong);
  }
}";
    let calls = [
        "11 Run > 7",
        "12 Same > 8",
        "12 Same().Touch > 5",
        "13 Other > 9",
    ];
    let mut found = own("a.cs", source);
    found.retain(|link| calls.iter().any(|call| link == call));
    assert_eq!(found, calls);
}

#[test]
fn dart_scope_comes_from_imports() {
    let files = [
        ("pubspec.yaml", "name: app\n"),
        (
            "lib/a.dart",
            "export 'src/b.dart' show Shown;\nclass Row { void go() {} }\nclass _Own {}\n",
        ),
        (
            "lib/src/b.dart",
            "part 'c.dart';\nclass Shown { Shown.named(); }\nclass Hidden {}\n",
        ),
        (
            "lib/src/c.dart",
            "part of 'b.dart';\nHidden make() => Hidden();\n",
        ),
        (
            "lib/use.dart",
            "import 'package:app/a.dart' as a;
import 'package:far/far.dart';
void run(a.Row row, Row bare, List<a.Shown> all) {
  row.go();
  bare.go();
  a.Shown.named();
  a.Hidden();
  make();
  all.add(a.Shown.named());
}
",
        ),
    ];
    assert_eq!(
        links(&files),
        [
            "2 Hidden > lib/src/b.dart:3",
            "3 Row > lib/a.dart:2",
            "3 Shown > lib/src/b.dart:2",
            "4 row.go > lib/a.dart:2",
            "6 named > lib/src/b.dart:2",
            "9 named > lib/src/b.dart:2",
        ]
    );
}

#[test]
fn dart_members_types_and_tear_offs() {
    let source = "abstract class Shape { int get size; void draw() {} }
mixin Loud { void shout() {} }
class Box extends Shape with Loud {
  Box({this.next});
  final Box? next;
  @override
  int get size => 1;
  void draw() => super.draw();
}
extension Extra on Shape { void extra() {} }
extension on String { void extra() {} }
void each(void Function(Box) f) {}
void run(Shape shape, dynamic open) {
  final box = Box(next: Box());
  box.next!.shout();
  box..draw()..extra();
  each((b) => b.next?.shout());
  shape.shout();
  open.draw();
  ''.extra();
  if (shape is Box) shape.shout();
  [box].map((b) => b.next).first?.draw();
  final f = shape.draw;
}
";
    assert_eq!(
        own("a.dart", source),
        [
            "12 Box > 3",
            "13 Shape > 1",
            "14 Box > 3",
            "15 shout > 2",
            "17 each > 12",
            "17 shout > 2",
            "20 extra > 11",
            "21 shape.shout > 2",
            "22 draw > 8",
            "3 Loud > 2",
            "3 Shape > 1",
            "8 draw > 1",
        ]
    );
}

#[test]
fn swift_modules_and_private_declarations() {
    let files = [
        (
            "Package.swift",
            "let package = Package(name: \"P\", targets: [
  .target(name: \"Core\"),
  .target(name: \"App\", dependencies: [\"Core\"]),
  .target(name: \"Far\"),
])",
        ),
        ("Sources/Core/a.swift", "public struct Row { public init() {}\n public func go() {} }\nfunc inner() {}\nprivate func hidden() {}"),
        ("Sources/Far/a.swift", "public struct Data {}\npublic struct Lone {}\npublic func far() {}"),
        (
            "Sources/App/a.swift",
            "import Core
import Foundation
func run(d: Data, l: Lone) {
  let row = Row()
  row.go()
  inner()
  hidden()
  far()
  peer()
}",
        ),
        ("Sources/App/b.swift", "func peer() {}\nprivate func hidden() {}"),
    ];
    assert_eq!(
        links(&files),
        [
            "4 Row > Sources/Core/a.swift:1",
            "5 row.go > Sources/Core/a.swift:2",
            "6 inner > Sources/Core/a.swift:3",
            "9 peer > Sources/App/b.swift:1",
        ]
    );
}

#[test]
fn swift_overloads_and_implicit_members() {
    let source = "protocol Shape {
  func draw() -> Self
}
extension Shape { func twice() -> Self { draw().draw() } }
enum Color { case red
  case rgb(Int); static let base = Color.red }
struct Dot: Shape {
  var color: Color
  func draw() -> Dot { self }
  func move(to x: Int) {}
  func move(to x: String) {}
  func move(by x: Int, then: (() -> Void)? = nil) {}
}
func paint(_ c: Color?, at p: Int = #line) {}
func load() -> [Dot] { [] }
func load() async -> [Dot] { [] }
func visit(_ all: [Dot], _ f: (Dot) -> Void) {}
func run(any: Any) async {
  let dot = Dot(color: .rgb(1))
  dot.move(to: 1)
  dot.move(to: \"a\")
  dot.move(by: 1) { dot.twice().move(by: 2) }
  dot.move(from: 1)
  paint(.red)
  paint(.blue)
  await load().first?.move(to: 2)
  visit(load()) { $0.move(to: 3) }
  any.move(to: 1)
  let f = dot.move(to:)
}";
    assert_eq!(
        own("a.swift", source),
        [
            "15 Dot > 7",
            "16 Dot > 7",
            "19 .rgb > 6",
            "19 Dot > 7",
            "20 dot.move > 10",
            "21 dot.move > 11",
            "22 dot.move > 12",
            "22 dot.twice > 4",
            "22 move > 12",
            "24 paint > 14",
            "25 paint > 14",
            "26 load > 16",
            "26 move > 10",
            "27 $0.move > 10",
            "27 load > 15",
            "27 visit > 17",
            "4 Self > 1",
            "7 Shape > 1",
            "8 Color > 5",
            "9 Dot > 7",
        ]
    );
}
