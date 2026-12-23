// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Names that links were missing for, by language, with what must stay open.

use super::nodes;
use super::tests::{all, index};

/// Links of the function `run`.
fn of_run(sources: &[(&str, &str)], from: &str) -> Vec<String> {
    let mut found = all(sources, from);
    found.retain(|l| l.contains(" run > "));
    found
}

/// Links of a file to functions and methods as (line, line of the target).
fn lines(sources: &[(&str, &str)]) -> Vec<(u64, u64)> {
    let files = index(sources);
    let edges = super::super::resolve(&files).edges;
    let calls = edges.iter().filter(|e| e["kind"] == "calls");
    let mut found: Vec<_> = calls
        .filter_map(|e| {
            let mut all = files.values().flat_map(nodes);
            let target = all.find(|n| n["id"] == e["target"])?;
            Some((e["line"].as_u64()?, target["startLine"].as_u64()?))
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

#[test]
fn csharp_attributes() {
    let sources = [
        (
            "A.cs",
            r"namespace N;
public class MarkAttribute : System.Attribute { public MarkAttribute(int x) {} public int Size { get; set; } }
",
        ),
        (
            "B.cs",
            r"namespace N;
[Mark(1, Size = 2)]
class Main {
  [MarkAttribute(2)]
  void Run() {}
  [System.Obsolete]
  void Old() {}
}
",
        ),
    ];
    assert_eq!(
        all(&sources, "B.cs"),
        [
            "2 Main > A.cs:N::MarkAttribute",
            "4 Run > A.cs:N::MarkAttribute",
        ]
    );
}

#[test]
fn csharp_usings_of_a_project() {
    let shape = "namespace Shapes; public class Shape { public static void Draw() {} }\n";
    let main = "class Main {\n  void Run() { Shape.Draw(); }\n}\n";
    let run = |project: &str| {
        let sources = [
            ("lib/Shape.cs", shape),
            ("app/Main.cs", main),
            ("app/App.csproj", project),
            (
                "Directory.Build.props",
                "<Project><PropertyGroup><Kind>app</Kind></PropertyGroup></Project>",
            ),
        ];
        all(&sources, "app/Main.cs")
    };
    let using = |condition: &str| {
        format!("<Project><ItemGroup><Using Include=\"Shapes\" {condition}/></ItemGroup></Project>")
    };
    let found = [
        "2 Run > lib/Shape.cs:Shapes::Shape",
        "2 Run > lib/Shape.cs:Shapes::Shape::Draw",
    ];
    assert_eq!(run(&using("")), found);
    assert_eq!(run(&using("Condition=\"'$(Kind)' == 'app'\"")), found);
    // Another value, a property that nothing here sets to a known value, and no directive.
    assert!(run(&using("Condition=\"'$(Kind)' == 'test'\"")).is_empty());
    assert!(run(&using("Condition=\"$(Kind.Contains('a'))\"")).is_empty());
    assert!(run("<Project></Project>").is_empty());
}

#[test]
fn rust_crates_of_a_workspace() {
    let sources = [
        (
            "Cargo.toml",
            r#"[workspace]
members = ["a", "b"]
[workspace.dependencies]
a-lib = { path = "a" }
"#,
        ),
        ("a/Cargo.toml", "[package]\nname = \"a-lib\"\n"),
        (
            "a/src/lib.rs",
            "pub struct Unit;\npub union Both { a: u8, b: i8 }\npub fn go() {}\n",
        ),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\n[dependencies]\na-lib.workspace = true\n",
        ),
        (
            "b/src/lib.rs",
            r"use a_lib::Unit;
pub fn run(b: a_lib::Both) {
    a_lib::go();
    let u = Unit;
    c_lib::go();
}
",
        ),
        ("c/Cargo.toml", "[package]\nname = \"c-lib\"\n"),
        ("c/src/lib.rs", "pub fn go() {}\n"),
    ];
    assert_eq!(
        all(&sources, "b/src/lib.rs"),
        [
            "1 lib.rs > a/src/lib.rs:Unit",
            "2 run > a/src/lib.rs:Both",
            "3 run > a/src/lib.rs:go",
            "4 run > a/src/lib.rs:Unit",
        ]
    );
}

#[test]
fn typescript_interface_members() {
    let sources = [
        (
            "a.ts",
            r"export interface Base { close(): void; size: number; done: () => void }
export interface Door extends Base { open(): Door }
export abstract class Wall { abstract paint(): void; private hide() {} }
",
        ),
        (
            "b.ts",
            r"import { Door, Wall } from './a';
function run(d: Door, w: Wall, u: any) {
  d.open().close();
  d.done();
  w.paint();
  u.open();
  d.missing();
  d.size;
}
",
        ),
    ];
    assert_eq!(
        all(&sources, "b.ts"),
        [
            "1 b.ts > a.ts:Door",
            "1 b.ts > a.ts:Wall",
            "1 b.ts > b.ts:./a",
            "2 run > a.ts:Door",
            "2 run > a.ts:Wall",
            "3 run > a.ts:Base::close",
            "3 run > a.ts:Door::open",
            "4 run > a.ts:Base::done",
            "5 run > a.ts:Wall::paint",
        ]
    );
}

#[test]
fn typescript_overloads_and_bare_names() {
    // The arguments tell the overloads of `on` apart. `open()` is the function.
    let source =
        "interface Door {\n  on(a: number): void;\n  on(a: string): void;\n  open(): void;\n}\n\
                  function open() {}\n\
                  function run(d: Door) { d.on(1); d.open(); }\n\
                  function other() { open(); }\n";
    assert_eq!(lines(&[("a.ts", source)]), [(7, 2), (7, 4), (8, 6)]);
}

#[test]
fn typescript_members_of_a_nested_object_type() {
    // `close` belongs to `d.lock`, not to `d`.
    let source = "interface Door {\n  lock: { close(): void };\n  open(): void;\n}\n\
                  function run(d: Door) { d.open(); d.close(); d.lock.close(); }\n";
    let found = of_run(&[("a.ts", source)], "a.ts");
    assert_eq!(found, ["5 run > a.ts:Door", "5 run > a.ts:Door::open"]);
}

#[test]
fn typescript_interfaces_of_other_files_are_private() {
    // Nothing imports `Door`, so an equal name in another file is not that interface.
    let user = ("b.ts", "function run(d: Door) { d.open(); }\n");
    let hidden = ("a.ts", "export {};\ninterface Door { open(): void }\n");
    let found = all(&[hidden, user], "b.ts");
    assert!(
        !found.iter().any(|l| l.ends_with("Door::open")),
        "{found:?}"
    );
}

#[test]
fn typescript_ambient_modules() {
    let sources = [
        (
            "types.d.ts",
            "declare module 'tool' {\n  export class Go { run(): void }\n}\n",
        ),
        (
            "tool/package.json",
            "{\"name\":\"tool\",\"main\":\"index.ts\"}",
        ),
        ("tool/index.ts", "export class Go { stop() {} }\n"),
        (
            "main.ts",
            "import { Go } from 'tool';\nfunction run(g: Go) { new Go(); }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "main.ts"),
        ["1 main.ts > types.d.ts:Go", "2 run > types.d.ts:Go"]
    );
}

#[test]
fn cpp_operators() {
    let sources = [(
        "a.cpp",
        r"struct Vec {
  Vec operator+(const Vec& o) const { return o; }
  bool operator==(const Vec& o) const { return true; }
  int operator[](int i) { return i; }
  friend void mix(Vec& a, Vec& b) {}
};
struct Plain { int x; };
Vec operator-(const Vec& a, const Vec& b) { return a; }
void run(Vec a, Vec b, Plain p, Plain q) {
  a + b;
  a - b;
  a == b;
  a[1];
  p = q;
  1 + 2;
  mix(a, b);
}
",
    )];
    let found = of_run(&sources, "a.cpp");
    assert_eq!(
        found,
        [
            "10 run > a.cpp:Vec::operator+",
            "11 run > a.cpp:operator-",
            "12 run > a.cpp:Vec::operator==",
            "13 run > a.cpp:Vec::operator[]",
            "14 run > a.cpp:Plain",
            "16 run > a.cpp:Vec::mix",
            "9 run > a.cpp:Plain",
            "9 run > a.cpp:Vec",
        ]
    );
}

#[test]
fn cpp_overloads_by_reference_and_other_systems() {
    let sources = [(
        "a.cpp",
        r"struct A {};
A make();
void take(const A& a) {}
void take(A&& a) {}
#ifdef _WIN32
void system() {}
#else
void system() {}
#endif
void run(A a) {
  take(a);
  take(make());
  system();
}
",
    )];
    let found = lines(&sources);
    assert_eq!(found, [(11, 3), (12, 4), (13, 8)]);
}

#[test]
fn ruby_blocks_operators_and_elements() {
    let sources = [(
        "a.rb",
        r"class Pen
  def +(other) end
  def [](i) end
  def draw; end
end
class Main
  def run(list)
    pen = Pen.new
    pen + 1
    pen[2]
    list.each { |x| pen.draw }
    list.each { |pen| pen.draw }
    a, b = pen, 1
    a.draw
    b.draw
    1 + 2
  end
end
",
    )];
    let found = of_run(&sources, "a.rb");
    assert_eq!(
        found,
        [
            "10 run > a.rb:Pen::[]",
            "11 run > a.rb:Pen::draw",
            "14 run > a.rb:Pen::draw",
            "8 run > a.rb:Pen",
            "9 run > a.rb:Pen::+",
        ]
    );
}

#[test]
fn ruby_subclasses_tell_the_superclass() {
    let sources = [(
        "a.rb",
        "class Base\n  def self.inherited(k); end\nend\nclass Own < Base\nend\nclass Other\nend\n",
    )];
    assert_eq!(
        all(&sources, "a.rb"),
        ["4 Own > a.rb:Base", "4 Own > a.rb:Base::inherited",]
    );
}

#[test]
fn scala_names_paths_and_imports() {
    let sources = [
        (
            "a.scala",
            r"package shapes
object Tool {
  case class Pen(size: Int)
  def make: Pen = Pen(1)
  def as[T]: T = ???
}
",
        ),
        (
            "b.scala",
            r"package app
import shapes.Tool
import shapes.Tool.Pen
class Main {
  def run(p: Tool.Pen, Hidden: Int) = {
    val a = Tool
    val b = Tool.make
    Tool.as[Pen]
    p match { case Tool.Pen(x) => x }
    Hidden
  }
}
object Hidden
",
        ),
    ];
    assert_eq!(
        all(&sources, "b.scala"),
        [
            "2 b.scala > a.scala:Tool",
            "3 b.scala > a.scala:Tool",
            "3 b.scala > a.scala:Tool::Pen",
            "5 run > a.scala:Tool",
            "5 run > a.scala:Tool::Pen",
            "6 run > a.scala:Tool",
            "7 run > a.scala:Tool",
            "7 run > a.scala:Tool::make",
            "8 run > a.scala:Tool",
            "8 run > a.scala:Tool::Pen",
            "8 run > a.scala:Tool::as",
            "9 run > a.scala:Tool",
            "9 run > a.scala:Tool::Pen",
        ]
    );
}

#[test]
fn objc_accessors_and_conditional_members() {
    let sources = [(
        "a.m",
        r"@interface Pen : NSObject
@property (nonatomic) int size;
@property (nonatomic) int width;
@end
@implementation Pen
- (void)setWidth:(int)w {}
#if DEBUG
- (void)check {}
#endif
@end
void run(Pen *p) {
  p.size = 1;
  p.width = 2;
  [p setWidth:3];
  [p check];
  void (^b)(Pen *) = ^(Pen *q) { [q check]; };
}
",
    )];
    let found = of_run(&sources, "a.m");
    assert_eq!(
        found,
        [
            "11 run > a.m:Pen",
            "13 run > a.m:Pen::width",
            "14 run > a.m:Pen::setWidth:",
            "15 run > a.m:Pen::check",
            "16 run > a.m:Pen",
            "16 run > a.m:Pen::check",
        ]
    );
}

#[test]
fn dart_new_forms() {
    let sources = [
        (
            "a.dart",
            r"extension type Id(int value) { int twice() => value * 2; }
class Pen {
  final int size;
  const Pen(this.size);
  const Pen.thin() : size = 1;
  factory Pen.other() = Pen.thin;
  static Pen wide() => Pen(9);
}
enum Kind { one, two }
",
        ),
        (
            "b.dart",
            r"import 'a.dart';
void take(Pen p) {}
void run(Id id) {
  id.twice();
  Pen p = .wide();
  take(.thin());
  const Pen.thin();
  Pen.other();
  Id(3);
}
",
        ),
    ];
    assert_eq!(
        all(&sources, "b.dart"),
        [
            "2 take > a.dart:Pen",
            "3 run > a.dart:Id",
            "4 run > a.dart:Id::twice",
            "5 run > a.dart:Pen",
            "5 run > a.dart:Pen::wide",
            "6 run > a.dart:Pen::thin",
            "6 run > b.dart:take",
            "7 run > a.dart:Pen",
            "7 run > a.dart:Pen::thin",
            "8 run > a.dart:Pen",
            "8 run > a.dart:Pen::other",
            "9 run > a.dart:Id",
        ]
    );
}
