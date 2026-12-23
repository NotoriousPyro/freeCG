// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::resolve::java::tests::{calls, resolved};
use crate::resolve::uses::tests::all;

#[test]
fn receivers_companions_and_apply() {
    let main = "package app
import lib.{Node, Tool => Kit, _}
class Main(root: Node) extends Base with Named {
  val items = List(root)
  def run(any: Any, opt: Option[Node]): Unit = {
    root.child.child
    Node(1).name()
    Node.empty.name()
    new Node(2).name()
    items.map(_.child).foreach(n => n.name())
    for (n <- items; m = n.child) yield m.name()
    opt.map { case Node(x) => x }
    any match { case n: Node => n.name(); case _ => any.name() }
    Kit.go(); Tool.go()
    inherited(); label(); missing(); println(1)
    items(0).name(); items.name()
    root add root
    def nested(i: Int) = i
    nested(1)
  }
}
";
    let lib = "package lib
case class Node(id: Int) {
  def child: Node = this
  def name(): String = null
  def add(o: Node): Node = o
}
object Node { def empty: Node = null }
object Tool { def go(): Unit = () }
trait Named { def label(): String = null }
";
    let base = "package app\nabstract class Base\n{\n  def inherited(): Unit = ()\n}\n";
    assert_eq!(
        calls(&[
            ("app/Main.scala", main),
            ("lib/Node.scala", lib),
            ("app/Base.scala", base)
        ]),
        [
            "7 Node > lib/Node.scala:2",
            "7 Node().name > lib/Node.scala:4",
            "8 name > lib/Node.scala:4",
            "9 Node > lib/Node.scala:2",
            "9 name > lib/Node.scala:4",
            "10 foreach > -",
            "10 items.map > -",
            "10 n.name > lib/Node.scala:4",
            "11 m.name > lib/Node.scala:4",
            "12 opt.map > -",
            "13 n.name > lib/Node.scala:4",
            "13 any.name > -",
            "14 Kit.go > lib/Node.scala:8",
            "14 Tool.go > -",
            "15 inherited > app/Base.scala:4",
            "15 label > lib/Node.scala:9",
            "15 missing > -",
            "15 println > -",
            "16 items > -",
            "16 name > lib/Node.scala:4",
            "16 items.name > -",
            "19 nested > -"
        ]
    );
}

#[test]
fn packages_overloads_and_implicit_names() {
    let main = "package app.core
import util.Text
import scala.collection.mutable.ListBuffer
object Main {
  def pick(a: Int): Int = a
  def pick(a: String): Int = 1
  def pick(a: Int, b: Int): Int = a
  def run(): Unit = {
    pick(1); pick(\"\"); pick(1, 2); pick(None)
    Text.cut(); Outer.go(); Far.go()
    new ListBuffer[Int]().append(1)
    List(1).map(pick)
  }
}
";
    let near = "package app\npackage util\nobject Text { def cut(): Unit = () }\n";
    let outer = "package app\nobject Outer { def go(): Unit = () }\n";
    let far = "package far\nobject Far { def go(): Unit = () }\nclass ListBuffer { def append(i: Int): Unit = () }\nclass List { def map(i: Int): Unit = () }\n";
    // `package app.core` does not open `app`, so `util` and `Outer` are not in scope.
    assert_eq!(
        calls(&[
            ("a.scala", main),
            ("b.scala", near),
            ("c.scala", outer),
            ("d.scala", far)
        ]),
        [
            "9 pick > a.scala:5",
            "9 pick > a.scala:6",
            "9 pick > a.scala:7",
            "9 pick > -",
            "10 Text.cut > -",
            "10 Outer.go > -",
            "10 Far.go > -",
            "11 ListBuffer > -",
            "11 append > -",
            "12 List > -",
            "12 List().map > -"
        ]
    );
    let main = main.replace("package app.core", "package app\npackage core");
    assert_eq!(
        calls(&[
            ("a.scala", &main),
            ("b.scala", near),
            ("c.scala", outer),
            ("d.scala", far)
        ]),
        [
            "10 pick > a.scala:6",
            "10 pick > a.scala:7",
            "10 pick > a.scala:8",
            "10 pick > -",
            "11 Text.cut > b.scala:3",
            "11 Outer.go > c.scala:2",
            "11 Far.go > -",
            "12 ListBuffer > -",
            "12 append > -",
            "13 List > -",
            "13 List().map > -"
        ]
    );
}

#[test]
fn types_and_duplicates() {
    let main = "package app
import lib.Shape
class Main[T <: Shape](s: Shape.Kind) extends Shape with Twice {
  type Own = Shape
  val a: Own = null
  def b(l: List[Shape], t: Twice): String = { t.go(); null }
}
";
    let lib = "package lib\nclass Shape\nobject Shape { class Kind }\nclass String\nclass List\n";
    let twice = "package app\ntrait Twice { def go(): Unit = () }\n";
    assert_eq!(
        resolved(&[
            ("a.scala", main),
            ("l.scala", lib),
            ("two/t.scala", twice),
            ("three/t.scala", twice)
        ]),
        [
            "2 imports lib > l.scala:2",
            "3 extends Shape > l.scala:2",
            "3 extends Twice > -",
            "5 references Own > a.scala:4",
            "6 references List > -",
            "6 references Shape > l.scala:2",
            "6 references Twice > -",
            "6 calls t.go > -"
        ]
    );
}

#[test]
fn givens_and_extensions() {
    let main = "package app
class Node { def go(): Unit = () }
extension (n: Node) def one(): Unit = n.go()
extension [A](n: Node) {
  def two(): Unit = n.go()
  def three(m: A): Unit = m.go()
}
given order: Ordering[Node] = new Ordering[Node] {
  def compare(a: Node, b: Node): Int = { a.go(); 1 }
}
object Main {
  given Node = { val n = new Node; n.go(); n }
  def run(n: Node): Unit = { n.two(); extension (i: Int) def four() = n.go(); n.go() }
}
";
    assert_eq!(
        calls(&[("a.scala", main)]),
        [
            "3 n.go > a.scala:2",
            "8 Ordering > -",
            "9 a.go > a.scala:2",
            "12 n.go > a.scala:2",
            "13 n.two > -",
            "13 n.go > a.scala:2",
            "13 n.go > a.scala:2"
        ]
    );
}

#[test]
fn many_relative_imports() {
    // Looking each of them up through all others would not end.
    let wild: String = (0..14).map(|n| format!("import gone{n}._\n")).collect();
    let main = format!(
        "package app
import far.Tool
{wild}object Main {{
  import Tool._
  def run(): Unit = {{ go(); Tool.go(); missing() }}
}}
"
    );
    let far = "package far\nobject Tool { def go(): Unit = () }\n";
    assert_eq!(
        calls(&[("a.scala", &main), ("b.scala", far)]),
        [
            "19 go > b.scala:2",
            "19 Tool.go > b.scala:2",
            "19 missing > -"
        ]
    );
}

#[test]
fn code_around_and_inside_of_markup() {
    let main = "package app
class Page(tool: Tool) {
  def show(all: List[Tool]): Any = {
    val a = <a b={tool.name}>{ all.map(t => <i>{t.name}</i>) } text { tool.size }</a>
    a match {
      case <a>{ inner }</a> => inner
      case _ => tool.name
    }
  }
  def page = <br/>
  def next = tool.size
}
class Tool { def name = 1
  def size = 2 }
";
    assert_eq!(
        all(&[("A.scala", main)], "A.scala"),
        [
            "11 next > A.scala:Tool::size",
            "2 Page > A.scala:Tool",
            "3 show > A.scala:Tool",
            "4 show > A.scala:Tool::name",
            "4 show > A.scala:Tool::size",
            "7 show > A.scala:Tool::name"
        ]
    );
}

#[test]
fn objects_that_a_call_applies() {
    let main = "package app
object make {
  def apply(a: Int): Int = a
  def apply(a: String): Int = 1
  object all { def apply(a: Int): Int = a }
  def one(a: Int): Int = a
}
class Outer {
  object Outer { def same = Outer.this }
}
object Main {
  val f = make
  def run() = { make(1); make.all(2); app.make(\"\"); f(3); make.one(4); make.all.apply(5) }
  val all = Seq(make.all(6))
}
";
    assert_eq!(
        all(&[("A.scala", main)], "A.scala"),
        [
            "12 f > A.scala:make",
            "13 run > A.scala:make",
            "13 run > A.scala:make::all",
            "13 run > A.scala:make::all::apply",
            "13 run > A.scala:make::apply",
            "13 run > A.scala:make::one",
            "14 all > A.scala:make",
            "14 all > A.scala:make::all",
            "14 all > A.scala:make::all::apply",
            "9 same > A.scala:Outer::Outer"
        ]
    );
}
