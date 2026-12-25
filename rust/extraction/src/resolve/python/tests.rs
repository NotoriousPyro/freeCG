// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::local::Extractor;

/// Every resolved site as "line name > file:line of the declaration".
fn links(files: &[(&str, &str)]) -> Vec<String> {
    let files = files.iter().map(|(path, source)| {
        let data = Extractor::Native.extract_for_resolution(path, "python", source);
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
    let found = links(&[("a.py", source)]);
    found.iter().map(|l| l.replace("a.py:", "")).collect()
}

const NONE: [&str; 0] = [];

#[test]
fn scopes_and_assignment_order_select_the_binding() {
    let source = "\
def run(): pass
def use(run): run()
def late():
    run()
    def inner(): return helper()
    def helper(): pass
    inner()
def local():
    run = print
    run()
def again(): pass
def again(): pass
again()
print(); len(); missing()";
    assert_eq!(
        one(source),
        ["4 run > 1", "5 helper > 6", "7 inner > 5", "13 again > 12"]
    );
}

#[test]
fn branches_with_different_definitions_are_ambiguous() {
    let source = "\
import os
if os.name:
    def pick(): pass
else:
    def pick(): pass
pick()
if TYPE_CHECKING:
    def sure(): pass
else:
    def sure(): pass
sure()";
    assert_eq!(one(source), ["11 sure > 8"]);
}

#[test]
fn members_follow_the_class_order() {
    let source = "\
class Base:
    def run(self): pass
    def stop(self): pass
class Left(Base):
    def run(self): self.stop()
class Right(Base):
    def run(self): super().run()
    def stop(self): pass
class Both(Left, Right):
    def go(self):
        self.run()
        self.stop()
        super().run()
        self.missing()
Both().go()
Both.run(1)";
    let found = one(source);
    for link in [
        "5 stop > 3",
        "7 run > 2",
        "11 run > 5",
        "12 stop > 8",
        "13 run > 5",
        "15 go > 10",
        "16 Both.run > 5",
    ] {
        assert!(found.iter().any(|l| l == link), "{link} in {found:?}");
    }
    assert!(!found.iter().any(|l| l.contains("missing")));
}

#[test]
fn unknown_bases_hide_later_members() {
    let source = "\
from elsewhere import Foreign
class Own:
    def run(self): pass
class Mixed(Foreign, Own): pass
class First(Own, Foreign): pass
class Fault(ValueError, Own): pass
Mixed().run()
First().run()
Fault().run()";
    let found = one(source);
    let runs: Vec<_> = found.iter().filter(|l| l.contains(" run ")).collect();
    assert_eq!(runs, ["8 run > 3", "9 run > 3"]);
}

#[test]
fn values_have_the_types_that_reach_them() {
    let source = "\
from typing import Optional, List
class A:
    def go(self) -> 'B': pass
    @property
    def item(self): return B()
    @classmethod
    def make(cls): return cls()
    @staticmethod
    def of(x): return B()
class B:
    def go(self): pass
class Box:
    late: 'Optional[B]' = None
    def __init__(self, a: A, items: List[B]):
        self.a = a
        self.items = items
    def __enter__(self): return self.a
    def use(self, other):
        self.a.go()
        self.a.go().go()
        self.late.go()
        self.a.item.go()
        A.make().go()
        A.of(1).go()
        for x in self.items: x.go()
        with self as entered: entered.go()
        [y.go() for y in self.items]
        other.go()";
    let found = one(source);
    let goes: Vec<_> = found
        .iter()
        .filter(|l| l.contains("go >"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        goes,
        [
            "19 go > 3",
            "20 go > 11",
            "20 go > 3",
            "21 go > 11",
            "22 go > 11",
            "23 go > 3",
            "24 go > 11",
            "25 x.go > 11",
            "26 entered.go > 3",
            "27 y.go > 11",
        ]
    );
}

#[test]
fn tests_and_assignments_narrow_a_type() {
    let source = "\
class A:
    def go(self): pass
class B(A):
    def go(self): pass
class C:
    def go(self): pass
def f(x: A, y, z: 'A | C'):
    if isinstance(x, B): x.go()
    else: x.go()
    if not isinstance(y, C): return
    y.go()
    z.go()
    if isinstance(z, C): z.go()
    x = C()
    x.go()
    while x:
        x.go()
        x = A()";
    let found = one(source);
    let goes: Vec<_> = found
        .iter()
        .filter(|l| l.contains("go >"))
        .map(String::as_str)
        .collect();
    // `z` can be either class, and so can `x` in the loop.
    assert_eq!(
        goes,
        [
            "8 x.go > 4",
            "9 x.go > 2",
            "11 y.go > 6",
            "13 z.go > 6",
            "15 x.go > 6"
        ]
    );
}

#[test]
fn decorators_keep_or_replace_the_function() {
    let source = "\
import functools
from contextlib import contextmanager
from typing import TypeVar, Callable
class Made:
    def go(self): pass
def plain(f):
    @functools.wraps(f)
    def wrapper(*args): return f(*args)
    return wrapper
def wrap(f): return Made()
@plain
def one() -> Made: pass
@wrap
def two(): pass
@contextmanager
def three(): yield Made()
one().go()
two.go()
with three() as made: made.go()";
    let found = one(source);
    for link in [
        "11 plain > 6",
        "13 wrap > 10",
        "17 one > 12",
        "17 go > 5",
        "18 two.go > 5",
        "19 made.go > 5",
    ] {
        assert!(found.iter().any(|l| l == link), "{link} in {found:?}");
    }
}

#[test]
fn generic_functions_and_overloads_use_their_arguments() {
    let source = "\
from typing import TypeVar, overload, Literal, Type
T = TypeVar('T')
class A:
    def go(self): pass
class B:
    def go(self): pass
def same(x: T) -> T: return x
def build(kind: Type[T]) -> T: return kind()
@overload
def pick(name: Literal['a']) -> A: ...
@overload
def pick(name: str) -> B: ...
def pick(name): pass
same(A()).go()
build(B).go()
pick('a').go()
pick('b').go()";
    let found = one(source);
    let goes: Vec<_> = found.iter().filter(|l| l.contains(" go >")).collect();
    assert_eq!(goes, ["14 go > 4", "15 go > 6", "16 go > 4", "17 go > 6"]);
}

#[test]
fn imports_follow_aliases_packages_and_stars() {
    let found = links(&[
        ("pkg/__init__.py", "from .core import run as start\nfrom .stars import *\nfrom . import tools"),
        ("pkg/core.py", "def run(): pass"),
        ("pkg/stars.py", "__all__ = ['shown']\ndef shown(): pass\ndef kept(): pass"),
        ("pkg/tools.py", "def fix(): pass"),
        (
            "main.py",
            "import pkg.core as core\nimport pkg\nfrom pkg import start, shown, kept\ncore.run()\nstart()\nshown()\nkept()\npkg.tools.fix()",
        ),
    ]);
    let main: Vec<_> = found
        .iter()
        .filter(|l| !l.starts_with(['1', '2']))
        .collect();
    assert_eq!(
        main,
        [
            "3 . > pkg/__init__.py:1",
            "3 pkg > pkg/__init__.py:1",
            "3 shown > pkg/stars.py:2",
            "3 start > pkg/core.py:1",
            "3 tools > pkg/tools.py:1",
            "4 core.run > pkg/core.py:1",
            "5 start > pkg/core.py:1",
            "6 shown > pkg/stars.py:2",
            "8 fix > pkg/tools.py:1",
        ]
    );
    assert!(
        found.contains(&"1 pkg.core > pkg/core.py:1".into()),
        "{found:?}"
    );
}

#[test]
fn foreign_modules_never_link_here() {
    let found = links(&[
        ("json.py", "def dumps(): pass"),
        ("app/__init__.py", ""),
        (
            "app/redis.py",
            "import redis\ndef connect(): pass\nredis.connect()",
        ),
        (
            "app/main.py",
            "import redis, json\nredis.connect()\njson.dumps()",
        ),
        ("lib/x.py", "def f(): pass"),
        (
            "other/y.py",
            "import x\nx.f()\nfrom elsewhere import *\nmaybe()",
        ),
        ("other/z.py", "def maybe(): pass"),
    ]);
    // `redis` beside `app/main.py` is only importable as `app.redis`.
    assert_eq!(found, NONE);
}

#[test]
fn scripts_import_their_neighbours_and_src_is_a_root() {
    let found = links(&[
        ("tools/util.py", "def f(): pass"),
        ("tools/run.py", "import util\nutil.f()"),
        ("src/pkg/__init__.py", "def g(): pass"),
        ("tests/test_a.py", "from pkg import g\ng()"),
    ]);
    assert_eq!(
        found,
        [
            "1 g > src/pkg/__init__.py:1",
            "1 pkg > src/pkg/__init__.py:1",
            "1 util > tools/util.py:1",
            "2 g > src/pkg/__init__.py:1",
            "2 util.f > tools/util.py:1",
        ]
    );
}

#[test]
fn function_values_name_functions_and_not_variables() {
    let source = "\
def handler(): pass
def use(f): pass
def again(handler): use(handler)
local = handler
def one(): use(handler)
def two(): use(local)
def three(): use(key=handler)";
    let found = one(source);
    let handlers: Vec<_> = found.iter().filter(|l| l.contains("handler")).collect();
    assert_eq!(
        handlers,
        ["4 handler > 1", "5 handler > 1", "7 handler > 1"]
    );
    assert!(!found.iter().any(|l| l.contains("local")), "{found:?}");
}

#[test]
fn circular_code_ends() {
    // Joins of joins would take forever if every path was followed.
    let mut source = String::from("class A(A): pass\ndef f(x):\n    while x:\n");
    for _ in 0..60 {
        source += "        if x: x = x.y\n        elif isinstance(x, A): x = x or f(x)\n";
    }
    source += "        x()\n    return f(x)\n";
    let found = one(&source);
    assert!(found.contains(&"125 f > 2".to_owned()), "{found:?}");
    assert!(!found.iter().any(|l| l.contains(" x ")));
}

/// A cell sees what earlier cells declare, and the modules of the project. A notebook is no
/// module, and one that lies beside a file of the same name changes nothing.
#[test]
fn notebooks_are_read_as_one_module() {
    let cell = |lines: &[&str]| {
        let lines: Vec<_> = (lines.iter())
            .map(|l| serde_json::to_string(&format!("{l}\n")).unwrap())
            .collect();
        let lines = lines.join(",\n");
        format!("{{\"cell_type\": \"code\", \"source\": [\n{lines}\n]}}")
    };
    let book = |cells: &[String]| format!("{{\"cells\": [\n{}\n]}}", cells.join(",\n"));
    let first = cell(&["%pylab", "import sys", "from tools.util import f"]);
    let second = cell(&["def g(x=\"é\"):", "    !ls", "    return f(x)"]);
    let text = book(&[
        first,
        cell(&["this is no code"]),
        second,
        cell(&["g()", "h()"]),
    ]);
    let found = links(&[
        ("nb/a.ipynb", &text),
        ("nb/a.py", "import b\nfrom b import h"),
        ("nb/b.ipynb", &book(&[cell(&["def h(): pass"])])),
        ("tools/util.py", "def f(x): pass"),
    ]);
    assert_eq!(
        found,
        [
            "5 f > tools/util.py:1",
            "5 tools.util > tools/util.py:1",
            "13 f > tools/util.py:1",
            "16 g > nb/a.ipynb:11",
        ]
    );
}

/// A notebook that declares the same names changes no link between modules.
#[test]
fn notebooks_are_no_rivals_of_modules() {
    let app = "from b import h\ndef g(): pass\ng()\nh()";
    let book = "{\"cells\": [\n{\"cell_type\": \"code\", \"source\": [\n\"def g(): pass\\n\",\n\"def h(): pass\\n\",\n\"g()\"\n]}\n]}";
    let edges = |sources: &[(&str, &str)]| {
        let files = sources.iter().map(|(path, source)| {
            let data = Extractor::Native.extract_for_resolution(path, "python", source);
            ((*path).to_owned(), data.unwrap())
        });
        let files: super::Files = files.collect();
        let edges = super::super::resolve(&files).edges;
        let own = |e: &&super::super::Link| !e["source"].as_str().unwrap().contains(".ipynb");
        let mut out: Vec<_> = (edges.iter().filter(own))
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        out.sort();
        (out, edges.len())
    };
    let alone = edges(&[("a.py", app), ("b.py", "def h(): pass")]);
    let both = edges(&[("a.ipynb", book), ("a.py", app), ("b.py", "def h(): pass")]);
    assert!(alone.0.iter().any(|e| e.contains("\"confidence\":0.9")));
    assert_eq!(alone.0, both.0);
    assert_eq!(both.1, alone.1 + 1);
}

/// The script in the folder does not import itself but the module above. That is no
/// answer for its neighbour, which could mean either.
#[test]
fn a_file_that_imports_its_own_name_does_not_decide_for_others() {
    let found = links(&[
        ("shapes.py", "def draw():\n    pass\n"),
        ("tools/shapes.py", "import shapes\nshapes.draw()\n"),
        ("tools/zoom.py", "\n\nimport shapes\nshapes.draw()\n"),
    ]);
    let expected = ["1 shapes > shapes.py:1", "2 shapes.draw > shapes.py:1"];
    assert_eq!(found, expected);
}
