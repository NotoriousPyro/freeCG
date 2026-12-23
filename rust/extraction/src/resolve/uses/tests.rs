// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::{resolve, Files};
use super::nodes;
use crate::local::Extractor;

pub(in crate::resolve) fn index(sources: &[(&str, &str)]) -> Files {
    let language = |path: &str| match path.rsplit('.').next().unwrap() {
        "ts" => "typescript",
        "tsx" => "tsx",
        "js" => "javascript",
        "py" => "python",
        "rs" => "rust",
        "cs" => "csharp",
        "kt" => "kotlin",
        "rb" => "ruby",
        "m" => "objc",
        "h" => "c",
        "hpp" => "cpp",
        "json" => "json",
        "vb" => "vbnet",
        "csproj" | "vbproj" | "props" => "xml",
        "toml" => "properties",
        other => Box::leak(other.to_owned().into_boxed_str()),
    };
    let extract = |path: &str, source: &str| {
        if path.ends_with(".lean") {
            return lean(path, source);
        }
        if path.ends_with("go.mod") {
            return crate::value::json!({"nodes":[], "module":"x"});
        }
        let mut data = Extractor::Recovering
            .extract_for_resolution(path, language(path), source)
            .unwrap();
        super::super::forward::annotate_exports(&mut data, source);
        data
    };
    let files = sources.iter();
    files
        .map(|(path, source)| ((*path).to_owned(), extract(path, source)))
        .collect()
}

/// A file as the extractor gives it, before it is stored.
pub(in crate::resolve) fn lean(path: &str, source: &str) -> crate::value::Value {
    let file = Extractor::Recovering.extract_for_resolution(path, "lean", source);
    file.unwrap()
}

/// Links as `line source > target`, with those of the kernel's own sites.
pub(in crate::resolve) fn all(sources: &[(&str, &str)], from: &str) -> Vec<String> {
    links(&index(sources), from)
}

pub(in crate::resolve) fn links(files: &Files, from: &str) -> Vec<String> {
    let node = |id: &crate::value::Value| files.values().flat_map(nodes).find(|n| n["id"] == *id);
    let mut found: Vec<_> = resolve(files)
        .edges
        .iter()
        .filter_map(|edge| {
            let (source, target) = (node(&edge["source"])?, node(&edge["target"])?);
            let own = source["filePath"] == from && target["kind"] != "file";
            let name = |node: &crate::value::Value| {
                let name = &node["qualifiedName"];
                name.as_str().or(node["name"].as_str()).map(str::to_owned)
            };
            own.then_some(())?;
            Some(format!(
                "{} {} > {}:{}",
                edge["line"],
                source["name"].as_str()?,
                target["filePath"].as_str()?,
                name(target)?
            ))
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

#[test]
fn python_annotations_tests_and_values() {
    let sources = [
        (
            "shape.py",
            "class Shape:\n\
              \x20   @property\n\
              \x20   def area(self): return 1\n\
              \x20   def draw(self): pass\n\
              def build(): pass\n",
        ),
        (
            "main.py",
            "from shape import Shape, build\n\
              def run(s: Shape, other):\n\
              \x20   x: list[Shape] = []\n\
              \x20   if isinstance(other, Shape):\n\
              \x20       use(other.area)\n\
              \x20   use(build)\n\
              \x20   local = Shape()\n\
              \x20   use(local.draw)\n\
              \x20   use(unknown)\n\
              def hide(Shape):\n\
              \x20   return Shape\n",
        ),
    ];
    assert_eq!(
        all(&sources, "main.py"),
        [
            "1 main.py > shape.py:Shape",
            "1 main.py > shape.py:build",
            "2 run > shape.py:Shape",
            "3 run > shape.py:Shape",
            "4 run > shape.py:Shape",
            "5 run > shape.py:Shape::area",
            "6 run > shape.py:build",
            "7 run > shape.py:Shape",
            "8 run > shape.py:Shape::draw",
        ]
    );
}

#[test]
fn rust_paths_and_macro_arguments() {
    let sources = [
        (
            "src/lib.rs",
            "mod a;\n\
              fn run(x: u8) {\n\
              \x20   println!(\"{}\", crate::a::target());\n\
              \x20   assert_eq!(a::target(), 1);\n\
              \x20   let v = vec![a::Shape::new()];\n\
              \x20   let w = a::Shape::new();\n\
              \x20   let z: Vec<a::Shape> = vec![];\n\
              \x20   matches!(v, a::Kind::One if a::target() == 1);\n\
              \x20   unknown!(target => x);\n\
              \x20   let target = 1;\n\
              \x20   dbg!(target);\n\
              }\n",
        ),
        (
            "src/a.rs",
            "pub fn target() -> u8 { 1 }\n\
              pub struct Shape { x: u8 }\n\
              impl Shape { pub fn new() -> Shape { todo!() } }\n\
              pub enum Kind { One }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "src/lib.rs"),
        [
            "3 run > src/a.rs:target",
            "4 run > src/a.rs:target",
            "5 run > src/a.rs:Shape",
            "5 run > src/a.rs:Shape::new",
            "6 run > src/a.rs:Shape",
            "6 run > src/a.rs:Shape::new",
            "7 run > src/a.rs:Shape",
            "8 run > src/a.rs:Kind",
            "8 run > src/a.rs:target",
        ]
    );
}

#[test]
fn typescript_types_values_and_members() {
    let sources = [
        (
            "shape.ts",
            "export interface Shape { size: number }\n\
              export class Box { get width() { return 1; } open() {} }\n\
              export function build(): Box { return new Box(); }\n\
              export type Many = Shape[];\n",
        ),
        (
            "main.ts",
            "import { Shape, Box, build, Many } from './shape';\n\
              function run(s: Shape, b: Box) {\n\
              \x20 const list = new Map<string, Many>();\n\
              \x20 [1].map(build);\n\
              \x20 b.width;\n\
              \x20 const f = b.open;\n\
              \x20 return s as Shape;\n\
              }\n\
              function hide(build: any) { return build; }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "main.ts"),
        [
            "1 main.ts > main.ts:./shape",
            "1 main.ts > shape.ts:Box",
            "1 main.ts > shape.ts:Many",
            "1 main.ts > shape.ts:Shape",
            "1 main.ts > shape.ts:build",
            "2 run > shape.ts:Box",
            "2 run > shape.ts:Shape",
            "3 run > shape.ts:Many",
            "4 run > shape.ts:build",
            "5 run > shape.ts:Box::width",
            "6 run > shape.ts:Box::open",
            "7 run > shape.ts:Shape",
        ]
    );
}

#[test]
fn go_types_and_method_values() {
    let sources = [
        ("go.mod", "module x\n"),
        (
            "a/a.go",
            "package a\n\
              type T struct{ n int }\n\
              func (t T) M() {}\n\
              func F() {}\n",
        ),
        (
            "main.go",
            "package main\n\
              import \"x/a\"\n\
              type U struct {\n\
              \tt a.T\n\
              }\n\
              func run(t a.T) {\n\
              \tvar m map[string]a.T\n\
              \tf := a.F\n\
              \tg := t.M\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "main.go"),
        [
            "4 U > a/a.go:T",
            "6 run > a/a.go:T",
            "7 run > a/a.go:T",
            "8 run > a/a.go:F",
            "9 run > a/a.go:T::M",
        ]
    );
}

#[test]
fn csharp_patterns_type_arguments_and_enums() {
    let sources = [
        (
            "A.cs",
            "namespace N;\n\
              public class Shape { public int Size { get; set; } public static void Draw() {} }\n\
              public enum Kind { One }\n",
        ),
        (
            "B.cs",
            "namespace N;\n\
              class Main {\n\
              \x20 void Run(object o) {\n\
              \x20   var list = new System.Collections.Generic.List<Shape>();\n\
              \x20   if (o is Shape s) { Use(s.Size); }\n\
              \x20   Use(typeof(Shape));\n\
              \x20   System.Action a = Shape.Draw;\n\
              \x20   Use(Kind.One);\n\
              \x20 }\n\
              \x20 void Use(object o) {}\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "B.cs"),
        [
            "4 Run > A.cs:N::Shape",
            "5 Run > A.cs:N::Shape",
            "5 Run > B.cs:N::Main::Use",
            "6 Run > A.cs:N::Shape",
            "6 Run > B.cs:N::Main::Use",
            "7 Run > A.cs:N::Shape",
            "7 Run > A.cs:N::Shape::Draw",
            "8 Run > A.cs:N::Kind",
            "8 Run > B.cs:N::Main::Use",
        ]
    );
}

#[test]
fn java_casts_patterns_and_class_literals() {
    let sources = [
        (
            "A.java",
            "class Shape { static int size() { return 1; } }\n",
        ),
        (
            "B.java",
            "class Main {\n\
              \x20 java.util.List<Shape> list;\n\
              \x20 void run(Object o) {\n\
              \x20   if (o instanceof Shape) {}\n\
              \x20   Object c = Shape.class;\n\
              \x20   Shape s = (Shape) o;\n\
              \x20 }\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "B.java"),
        [
            "2 list > A.java:Shape",
            "4 run > A.java:Shape",
            "5 run > A.java:Shape",
            "6 run > A.java:Shape",
        ]
    );
}

#[test]
fn kotlin_objects_tests_and_class_literals() {
    let sources = [
        (
            "A.kt",
            "class Shape {\n\
              \x20 companion object {\n\
              \x20   fun make() = 1\n\
              \x20 }\n\
              }\n\
              object Tool {\n\
              \x20 val x = 1\n\
              }\n",
        ),
        (
            "B.kt",
            "fun run(o: Any) {\n\
              \x20 val l: List<Shape> = listOf()\n\
              \x20 if (o is Shape) {}\n\
              \x20 Shape.make()\n\
              \x20 println(Shape::class)\n\
              \x20 println(Tool.x)\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "B.kt"),
        [
            "2 run > A.kt:Shape",
            "3 run > A.kt:Shape",
            "4 run > A.kt:Shape",
            "4 run > A.kt:Shape::make",
            "5 run > A.kt:Shape",
            "6 run > A.kt:Tool",
        ]
    );
}

#[test]
fn scala_patterns_objects_and_operators() {
    let sources = [
        (
            "A.scala",
            "case class Shape(n: Int)\n\
              object Tool { def bare = 1 }\n\
              class Num { def +(o: Num): Num = o }\n",
        ),
        (
            "B.scala",
            "class Main {\n\
              \x20 def run(o: Any, a: Num): Any = {\n\
              \x20   o match {\n\
              \x20     case Shape(n) => n\n\
              \x20   }\n\
              \x20   val s = Shape(1)\n\
              \x20   val l: List[Shape] = Nil\n\
              \x20   val t = Tool.bare\n\
              \x20   a + a\n\
              \x20 }\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "B.scala"),
        [
            "2 run > A.scala:Num",
            "4 run > A.scala:Shape",
            "6 run > A.scala:Shape",
            "7 run > A.scala:Shape",
            "8 run > A.scala:Tool",
            "8 run > A.scala:Tool::bare",
            "9 run > A.scala:Num::+",
        ]
    );
}

#[test]
fn dart_type_arguments_setters_and_tear_offs() {
    let sources = [
        (
            "lib/a.dart",
            "class Shape { set size(int v) {} int get size => 1; void draw() {} }\n\
              enum Kind { one }\n",
        ),
        (
            "lib/b.dart",
            "import 'a.dart';\n\
              void run(Object o, Shape s) {\n\
              \x20 final l = <Shape>[];\n\
              \x20 if (o is Shape) {}\n\
              \x20 s.size = 2;\n\
              \x20 final d = s.draw;\n\
              \x20 print(Kind.one);\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "lib/b.dart"),
        [
            "2 run > lib/a.dart:Shape",
            "3 run > lib/a.dart:Shape",
            "4 run > lib/a.dart:Shape",
            "5 run > lib/a.dart:Shape::size",
            "6 run > lib/a.dart:Shape::draw",
            "7 run > lib/a.dart:Kind",
        ]
    );
}

#[test]
fn swift_type_arguments_and_static_owners() {
    let sources = [
        (
            "A.swift",
            "class Shape { static func make() {} }\n\
              enum Kind { case one }\n",
        ),
        (
            "B.swift",
            "func run(o: Any) {\n\
              \x20 let l: [Shape] = []\n\
              \x20 if o is Shape {}\n\
              \x20 Shape.make()\n\
              \x20 let k = Kind.one\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "B.swift"),
        [
            "2 run > A.swift:Shape",
            "3 run > A.swift:Shape",
            "4 run > A.swift:Shape",
            "4 run > A.swift:Shape::make",
            "5 run > A.swift:Kind",
        ]
    );
}

#[test]
fn cpp_owners_base_initializers_and_sizeof() {
    let sources = [("a.hpp","namespace n { class Shape { public: Shape(int); void draw(); }; class Sub : public Shape { public: Sub(); }; }\n\
              struct Plain { int x; };\n"),("b.cpp","#include \"a.hpp\"\n\
              n::Sub::Sub() : Shape(1) {}\n\
              void n::Shape::draw() {}\n\
              int run(void *p) {\n\
              \x20 int s = sizeof(Plain);\n\
              \x20 auto q = static_cast<n::Shape *>(p);\n\
              \x20 Plain a = Plain();\n\
              \x20 int Plain = 1;\n\
              \x20 return sizeof(Plain);\n\
              }\n")];
    assert_eq!(
        all(&sources, "b.cpp"),
        [
            "2 Sub > a.hpp:n::Shape",
            "2 Sub > a.hpp:n::Sub",
            "3 draw > a.hpp:n::Shape",
            "5 run > a.hpp:Plain",
            "6 run > a.hpp:n::Shape",
            "7 run > a.hpp:Plain",
        ]
    );
}

#[test]
fn c_casts_and_sizeof() {
    let sources = [
        (
            "a.h",
            "typedef struct node { int x; } node_t;\n\
              int size(node_t *n);\n",
        ),
        (
            "b.c",
            "#include \"a.h\"\n\
              int run(void *p) {\n\
              \x20 node_t *a = p;\n\
              \x20 node_t *b = (node_t *)p;\n\
              \x20 return sizeof(node_t);\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "b.c"),
        [
            "3 run > a.h:node_t",
            "4 run > a.h:node_t",
            "5 run > a.h:node_t",
        ]
    );
}

#[test]
fn ruby_modules_and_test_blocks() {
    let sources = [
        (
            "lib/a.rb",
            "module Tool\n\
              \x20 class Shape\n\
              \x20   def draw; end\n\
              \x20 end\n\
              end\n",
        ),
        (
            "lib/b.rb",
            "require_relative 'a'\n\
              def make; end\n\
              describe 'x' do\n\
              \x20 def helper; end\n\
              \x20 it 'y' do\n\
              \x20   Tool::Shape.new.draw\n\
              \x20   helper\n\
              \x20   make\n\
              \x20 end\n\
              end\n\
              rescue_from Tool::Shape\n",
        ),
    ];
    assert_eq!(
        all(&sources, "lib/b.rb"),
        [
            "11 b.rb > lib/a.rb:Tool",
            "11 b.rb > lib/a.rb:Tool::Shape",
            "6 b.rb > lib/a.rb:Tool",
            "6 b.rb > lib/a.rb:Tool::Shape",
            "6 b.rb > lib/a.rb:Tool::Shape::draw",
            "7 b.rb > lib/b.rb:helper",
            "8 b.rb > lib/b.rb:make",
        ]
    );
}

#[test]
fn php_static_owners_and_catches() {
    let sources = [
        (
            "a.php",
            "<?php\n\
              namespace N;\n\
              class Shape { static function make() {} const X = 1; }\n",
        ),
        (
            "b.php",
            "<?php\n\
              namespace N;\n\
              function run($o) {\n\
              \x20 Shape::make();\n\
              \x20 if ($o instanceof Shape) {}\n\
              \x20 try {} catch (Shape $e) {}\n\
              \x20 $x = Shape::class;\n\
              \x20 $y = 'make';\n\
              \x20 return fn (Shape $s) => $s;\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "b.php"),
        [
            "4 run > a.php:N::Shape",
            "4 run > a.php:N::Shape::make",
            "5 run > a.php:N::Shape",
            "6 run > a.php:N::Shape",
            "7 run > a.php:N::Shape",
            "9 run > a.php:N::Shape",
        ]
    );
}

#[test]
fn objc_casts_and_properties() {
    let sources = [
        (
            "a.h",
            "@interface Shape : NSObject\n\
              @property int size;\n\
              - (void)draw;\n\
              @end\n",
        ),
        (
            "a.m",
            "#import \"a.h\"\n\
              @implementation Shape\n\
              - (void)draw {}\n\
              @end\n",
        ),
        (
            "b.m",
            "#import \"a.h\"\n\
              void run(id o) {\n\
              \x20 Shape *a = [Shape new];\n\
              \x20 Shape *b = (Shape *)o;\n\
              \x20 [a draw];\n\
              \x20 a.size = 2;\n\
              \x20 a.draw;\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "b.m"),
        [
            "3 run > a.m:Shape",
            "4 run > a.m:Shape",
            "5 run > a.m:Shape::draw",
            "7 run > a.m:Shape::draw",
        ]
    );
}

#[test]
fn packages_of_a_workspace_lead_to_their_source() {
    let core = "{\"name\":\"@w/core\",\"exports\":{\".\":{\"import\":\"./dist/index.js\"},\"./*\":\"./dist/*.js\"}}";
    let sources = [
        ("packages/core/package.json", core),
        (
            "packages/core/src/index.ts",
            "export { Shape } from './shape';\n",
        ),
        (
            "packages/core/src/shape.ts",
            "export class Shape { draw() {} }\n\
              export function build(): Shape { return new Shape(); }\n",
        ),
        (
            "packages/core/tsconfig.json",
            "{ // c\n\
              \x20\"compilerOptions\": {\"outDir\":\"dist\",\"rootDir\":\"src\",},}",
        ),
        (
            "app/main.ts",
            "import { Shape } from '@w/core';\n\
              import { build } from '@w/core/shape';\n\
              import { other } from '@w/none';\n\
              function run(s: Shape) {\n\
              \x20 s.draw();\n\
              \x20 build();\n\
              \x20 other();\n\
              }\n",
        ),
    ];
    assert_eq!(
        all(&sources, "app/main.ts"),
        [
            "1 main.ts > packages/core/src/shape.ts:Shape",
            "2 main.ts > packages/core/src/shape.ts:build",
            "4 run > packages/core/src/shape.ts:Shape",
            "5 run > packages/core/src/shape.ts:Shape::draw",
            "6 run > packages/core/src/shape.ts:build",
        ]
    );
}

#[test]
fn tsconfig_paths_lead_to_files() {
    let sources = [
        (
            "tsconfig.base.json",
            "{\"compilerOptions\":{\"paths\":{\"@lib/*\":[\"libs/*/src\"],\"~\":[\"./one.ts\"]}}}",
        ),
        (
            "app/tsconfig.json",
            "{\"extends\":\"../tsconfig.base.json\"}",
        ),
        ("libs/a/src/index.ts", "export function build() {}\n"),
        ("one.ts", "export function one() {}\n"),
        (
            "app/main.ts",
            "import { build } from '@lib/a';\n\
              import { one } from '~';\n\
              function run() {\n\
              \x20 build();\n\
              \x20 one();\n\
              }\n",
        ),
        (
            "other/main.ts",
            "import { one } from '~';\n\
              one();\n",
        ),
    ];
    assert_eq!(
        all(&sources, "app/main.ts"),
        [
            "1 main.ts > libs/a/src/index.ts:build",
            "2 main.ts > one.ts:one",
            "4 run > libs/a/src/index.ts:build",
            "5 run > one.ts:one",
        ]
    );
}

#[test]
fn an_edit_that_adds_a_macro_call_adds_its_link() {
    let target = ("src/a.rs", "pub fn target() -> u8 { 1 }\n");
    let before = ("src/main.rs", "mod a;\nfn main() {}\n");
    let after = (
        "src/main.rs",
        "mod a;\nfn main() { let _ = format!(\"{}\", crate::a::target()); }\n",
    );
    assert!(all(&[before, target], "src/main.rs").is_empty());
    assert_eq!(
        all(&[after, target], "src/main.rs"),
        ["2 main > src/a.rs:target"]
    );
}

#[test]
fn a_line_has_one_link_to_a_target() {
    let files = index(&[(
        "a.ts",
        "class Box {}\nfunction run(a: any) {\n  return [a as Box, a as Box, new Box()];\n}\n",
    )]);
    let edges = resolve(&files).edges;
    let to = |e: &&crate::resolve::Link| {
        e["kind"] != "contains" && e["target"].as_str().unwrap().contains("class:")
    };
    assert_eq!(edges.iter().filter(to).count(), 1);
}

#[test]
fn c_macro_arguments_have_links() {
    let header =
        "#define LOG(f, x) printf(f, x)\nint size(int n);\nint size(int n) { return n; }\n";
    let main = "#include \"a.h\"\nvoid run(void) {\n  LOG(\"%d\", size(1));\n}\n";
    for (one, two) in [("a.h", "b.c"), ("a.hpp", "b.cpp")] {
        let main = main.replace("a.h", one);
        assert_eq!(
            all(&[(one, header), (two, &main)], two),
            [format!("3 run > {one}:size")]
        );
    }
}

#[test]
fn python_modules_and_members_by_literal_name() {
    let calc = "def triple(): pass\ndef quad(): pass\nclass Box:\n    size = 1\n";
    let main = "import importlib\nimport calc\nNAME = 'calc'\ndef run(other):\n    \
                name = 'calc'\n    mod = importlib.import_module(name)\n    mod.triple()\n    \
                getattr(calc, 'quad')()\n    getattr(mod, other)()\n    \
                importlib.import_module(other).triple()\n    getattr(other, 'x', None)\n    \
                getattr(other, name)\n    getattr(calc.Box(), 'size', 0)\n";
    let sources = [("calc.py", calc), ("main.py", main)];
    assert_eq!(
        all(&sources, "main.py"),
        [
            "13 run > calc.py:Box",
            "7 run > calc.py:triple",
            "8 run > calc.py:quad"
        ]
    );
    assert_eq!(unknown(&sources), ["9 run getattr", "10 run import_module"]);
}

/// Places that look a name up at run time, as `line symbol call`.
fn unknown(sources: &[(&str, &str)]) -> Vec<String> {
    let files = index(sources);
    let mut found = Vec::new();
    for site in resolve(&files).unresolved.values().flatten() {
        if site["referenceKind"] == "runtime" {
            assert_eq!(site["referenceName"], super::super::runtime::NAME);
            let mut all = files.values().flat_map(nodes);
            let owner = all.find(|n| n["id"] == site["fromNodeId"]).unwrap();
            let (name, call) = (&owner["name"], &site["candidates"][0]);
            found.push(format!(
                "{} {} {}",
                site["line"],
                name.as_str().unwrap(),
                call.as_str().unwrap()
            ));
        }
    }
    found
}

#[test]
fn run_time_names_are_recorded_in_their_symbol() {
    for (path, source, expected) in [
        (
            "a.ts",
            "async function run(x: string) {\n  await import(x);\n  require(`./${x}`);\n  \
             await import('./b');\n  require(`./b`);\n}\n",
            vec!["2 run import", "3 run require"],
        ),
        (
            "a.rb",
            "def run(o, x)\n  o.send(x)\n  Object.const_get(\"A#{x}\")\n  o.send(:y)\n  \
             YAML.load(x)\n  load(x)\nend\n",
            vec!["2 run send", "3 run const_get", "6 run load"],
        ),
        (
            "a.php",
            "<?php\nfunction run(string $f, $g, $c) {\n  $f(1);\n  $g(1);\n  new $c();\n  \
             $h = fn () => 1;\n  $h();\n  $c->$f();\n}\n",
            vec!["3 run $function()", "5 run new $class", "8 run $method()"],
        ),
        (
            "A.java",
            "class A {\n  void run(String n) {\n    Class.forName(n);\n    \
             Class.forName(\"x.Y\");\n    o.getClass().getMethod(n);\n    \
             Class.forName(A.class.getName());\n  }\n}\n",
            vec!["3 run Class.forName", "5 run getMethod"],
        ),
        (
            "a.kt",
            "fun run(n: String) {\n  Class.forName(n)\n  Class.forName(\"x.Y\")\n}\n",
            vec!["2 run Class.forName"],
        ),
        (
            "a.cs",
            "class A {\n  void Run(string n) {\n    System.Type.GetType(n);\n    \
             n.GetType();\n    typeof(A).GetMethod(n);\n    \
             typeof(A).GetMethod(nameof(Run));\n  }\n}\n",
            vec!["3 Run Type.GetType", "5 Run GetMethod"],
        ),
    ] {
        assert_eq!(unknown(&[(path, source)]), expected, "{path}");
    }
}
