// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::local::Extractor;
use crate::resolve::java::tests::{calls, resolved};
use crate::resolve::uses::tests::all;

#[test]
fn receivers_lambdas_and_extensions() {
    let main = "package app
import lib.Node
import lib.build
import lib.twice
class Main(private val root: Node) : Base() {
    fun run(maybe: Node?, any: Any, list: List<Node>) {
        root.child().child()
        maybe?.child()?.name()
        list.map { it.child() }.forEach { n -> n.name() }
        list.first().let { it.name() }
        root.apply { child(); name() }
        with(root) { child() }
        build { child() }
        if (any is Node) any.name()
        val cast = any as? Node; cast?.name()
        any.name()
        list.size; list.child()
        root.twice(); 1.twice()
        inherited(); println(1); missing()
        val f = Node::name
        root[0]; root + root
    }
}
";
    let lib = "package lib
open class Node {
    fun child(): Node = this
    fun name(): String = \"\"
    operator fun get(i: Int): Node = this
    operator fun plus(o: Node): Node = this
}
fun Node.twice() = 1
fun build(block: Node.() -> Unit) {}
";
    let base = "package app\nopen class Base {\n    protected fun inherited() {}\n}\n";
    assert_eq!(
        calls(&[
            ("app/Main.kt", main),
            ("lib/Node.kt", lib),
            ("app/Base.kt", base)
        ]),
        [
            "7 child > lib/Node.kt:3",
            "7 root.child > lib/Node.kt:3",
            "8 maybe.child > lib/Node.kt:3",
            "8 name > lib/Node.kt:4",
            "9 forEach > -",
            "9 list.map > -",
            "9 it.child > lib/Node.kt:3",
            "9 n.name > lib/Node.kt:4",
            "10 let > -",
            "10 list.first > -",
            "10 it.name > lib/Node.kt:4",
            "11 root.apply > -",
            "11 child > lib/Node.kt:3",
            "11 name > lib/Node.kt:4",
            "12 with > -",
            "12 with(root) > -",
            "12 child > lib/Node.kt:3",
            "13 build > lib/Node.kt:9",
            "13 child > lib/Node.kt:3",
            "14 any.name > lib/Node.kt:4",
            "15 cast.name > lib/Node.kt:4",
            "16 any.name > -",
            "17 list.child > -",
            "18 root.twice > lib/Node.kt:8",
            "19 inherited > app/Base.kt:3",
            "19 println > -",
            "19 missing > -"
        ]
    );
}

#[test]
fn packages_overloads_and_shadowing() {
    let main = "package app.core
import other.helper as local
fun run(value: Int, call: () -> Unit) {
    peer(); hidden(); local(); helper()
    pick(1); pick(\"\"); pick(value, name = \"\"); pick(1.5)
    call()
    fun peer(x: Int) {}
    peer(1)
}
fun pick(a: Int) {}
fun pick(a: String) {}
fun pick(a: Int, b: Int = 0, name: String) {}
fun call() {}
";
    let peer = "package app.core\nfun peer() {}\nprivate fun hidden() {}\n";
    let other = "package other\nfun helper() {}\nfun peer() {}\n";
    assert_eq!(
        calls(&[("src/a.kt", main), ("lib/b.kt", peer), ("lib/c.kt", other)]),
        [
            "4 peer > lib/b.kt:2",
            "4 hidden > -",
            "4 local > lib/c.kt:2",
            "4 helper > -",
            "5 pick > src/a.kt:10",
            "5 pick > src/a.kt:11",
            "5 pick > src/a.kt:12",
            "5 pick > -",
            "6 call > -",
            "8 peer > src/a.kt:7"
        ]
    );
}

#[test]
fn library_names_and_duplicates_stay_open() {
    let main = "package app
fun run(m: Map<String, Int>, e: Element) {
    m.getOrDefault(\"\", 1)
    listOf(1).map { it }
    e.map { }
    e.go()
    StringBuilder().append(1)
}
";
    let own = "package other\nclass StringBuilder { fun append(i: Int) {} }\nfun <T> listOf(t: T) {}\nfun map(f: () -> Unit) {}\n";
    let twice = "package app\nclass Element { fun go() {} }\n";
    assert_eq!(
        calls(&[
            ("a.kt", main),
            ("o.kt", own),
            ("jvm/e.kt", twice),
            ("js/e.kt", twice)
        ]),
        [
            "3 m.getOrDefault > -",
            "4 listOf > -",
            "4 map > -",
            "5 e.map > -",
            "6 e.go > -",
            "7 StringBuilder > -",
            "7 StringBuilder().append > -"
        ]
    );
}

#[test]
fn types_and_supertypes() {
    let main = "package app
import lib.*
class Main<T : Shape>(shape: Shape.Kind) : Shape(), Named by other {
    val one: List<Shape> = listOf()
    @Mark fun two(s: String): Named? = null
    companion object : Named
}
typealias Alias = Shape
enum class Color { RED; fun mix() = RED }
";
    let lib = "package lib\nopen class Shape {\n    enum class Kind { A }\n}\ninterface Named\nannotation class Mark\nclass String\n";
    assert_eq!(
        resolved(&[("a.kt", main), ("lib.kt", lib)]),
        [
            "2 imports lib > -",
            "3 extends Shape > lib.kt:2",
            "3 implements Named > lib.kt:5",
            "5 decorates Mark > lib.kt:6"
        ]
    );
}

#[test]
fn code_the_grammar_cannot_read() {
    let main = "class Main {
    fun interface Hook { fun go() }
    private val data = Box()
    fun a(block: Box.Part.() -> Unit) where Box : Any {
        data.go()
        val r = 0..<5
        listOf(data)
            .forEach { box, -> box.go() }
    }
    class Late @Inject
    constructor(val box: Box) { fun z() = box.go() }
    fun b() = data
        .go()
}
class Box { fun go() {}
    class Part }
";
    assert_eq!(
        calls(&[("a.kt", main)]),
        [
            "5 data.go > a.kt:15",
            "7 forEach > -",
            "7 listOf > -",
            "8 box.go > a.kt:15",
            "11 box.go > a.kt:15",
            "12 data.go > a.kt:15"
        ]
    );
}

#[test]
fn nodes_come_from_mended_source() {
    let main = "package app
fun use(d: Dns, r: Reader) {
    d.lookup(\"\")
    r.next()
    val value = r.size
}
";
    let lib = "package app
fun interface Dns { fun lookup(name: String): Int }
class Reader @Inject constructor(data: Data) {
    val size = data.size
    val range = 0..<size
    fun next(): Reader = this }
class Data { val size = 1 }
annotation class Inject
";
    let found = resolved(&[("app/Main.kt", main), ("app/Lib.kt", lib)]);
    for line in [
        "3 calls d.lookup > app/Lib.kt:2",
        "4 calls r.next > app/Lib.kt:6",
    ] {
        assert!(found.iter().any(|f| f == line), "{line}: {found:?}");
    }
    let nodes = Extractor::Native
        .extract_for_resolution("app/Lib.kt", "kotlin", lib)
        .unwrap();
    let nodes = nodes["nodes"].as_array().unwrap().iter();
    let shown = nodes.filter(|n| !matches!(n["kind"].as_str(), Some("file" | "namespace")));
    let shown: Vec<_> = shown
        .map(|n| {
            let text = |key: &str| n[key].as_str().unwrap_or_default().to_owned();
            let place = format!("{}-{}", n["startLine"], n["endLine"]);
            format!("{} {} {place}", text("kind"), text("name"))
        })
        .collect();
    assert_eq!(
        shown,
        [
            "interface Dns 2-2",
            "method lookup 2-2",
            "class Reader 3-6",
            "field size 4-4",
            "field range 5-5",
            "method next 6-6",
            "class Data 7-7",
            "field size 7-7",
            "class Inject 8-8"
        ]
    );
}

#[test]
fn an_import_names_all_overloads() {
    let main = "package app
import lib.open
import lib.Tool.of
import lib.Shape
import lib.shared
";
    let lib = "package lib
fun open(a: Int) {}
fun open(a: String) {}
val open = 1
object Tool {
    fun of(a: Int) {}
    fun of(a: String) {}
}
class Shape(val a: Int)
fun Shape(a: String): Shape = Shape(1)
";
    let near = "package lib\nfun shared(a: Int) {}\n";
    let files = [
        ("one/src/Main.kt", main),
        ("one/src/Lib.kt", lib),
        ("one/src/Near.kt", near),
        ("two/src/Near.kt", near),
    ];
    let found = resolved(&files);
    let shown: Vec<_> = found.iter().map(|l| l.replace("one/src/", "")).collect();
    assert_eq!(
        shown,
        [
            "2 imports lib.open > Lib.kt:2",
            "2 imports lib.open > Lib.kt:3",
            "2 imports lib.open > Lib.kt:4",
            "3 imports lib.Tool.of > Lib.kt:6",
            "3 imports lib.Tool.of > Lib.kt:7",
            "4 imports lib.Shape > Lib.kt:10",
            "4 imports lib.Shape > Lib.kt:9",
            "5 imports lib.shared > Near.kt:2",
        ]
    );
    let main = "package app;
import static lib.Tools.make;
class Main {}
";
    let tools = "package lib;
public class Tools {
  public static void make(int a) {}
  public static void make(String a) {}
  public void make() {}
}
";
    assert_eq!(
        resolved(&[("app/Main.java", main), ("lib/Tools.java", tools)]),
        [
            "2 imports lib.Tools.make > lib/Tools.java:3",
            "2 imports lib.Tools.make > lib/Tools.java:4",
        ]
    );
}

#[test]
fn more_code_the_grammar_cannot_read() {
    let main = "class Main {
    context(_: Box)
    private fun a(box: Box, any: Any, on: Boolean) {
        val text = $$\"\"\"$a ${b} $$$box\"\"\"
        listOf(box).forEach { annotation -> annotation.go() }
        box.next().size = box.two()
        box.next().size += box.two()
        when (any) {
            is Box if box.isOn() -> any.go()
            else -> box.go()
        }
        when {
            !isOff(1) || (on && isOff(2)) -> box.go()
            (on) -> box.two()
        }
    }
    val late: Box
        by lazy { Box() }
    fun isOff(i: Int) = true
    fun z() = open(Box()).go()
    fun open(box: Box) = box
}
class Box { fun go() {}
    fun next() = this
    fun two() = 2
    fun isOn() = true
    var size = 1 }
";
    let found = all(&[("a.kt", main)], "a.kt");
    assert_eq!(
        found,
        [
            "10 a > a.kt:Box::go",
            "13 a > a.kt:Box::go",
            "13 a > a.kt:Main::isOff",
            "14 a > a.kt:Box::two",
            "17 late > a.kt:Box",
            "18 late > a.kt:Box",
            "20 z > a.kt:Box",
            "20 z > a.kt:Box::go",
            "20 z > a.kt:Main::open",
            "21 open > a.kt:Box",
            "3 a > a.kt:Box",
            "5 a > a.kt:Box::go",
            "6 a > a.kt:Box::next",
            "6 a > a.kt:Box::two",
            "7 a > a.kt:Box::next",
            "7 a > a.kt:Box::two",
            "9 a > a.kt:Box",
            "9 a > a.kt:Box::go",
            "9 a > a.kt:Box::isOn"
        ]
    );
}

#[test]
fn objects_are_values() {
    let main = "@file:Mark(Other::class)
package app
fun use(a: Any, Local: Int) {
    use(Empty, 1)
    val same = a == Empty
    val item = if (same) Empty else Color.RED
    use(Local, 1); use(LIMIT, 1); use(Outside, 1)
    when (a) { Empty -> Unit }
}
object Empty
object Local
class Other
const val LIMIT = 1
enum class Color { RED }
annotation class Mark(val of: Any)
";
    let found = all(&[("a.kt", main)], "a.kt");
    assert_eq!(
        found,
        [
            "1 a.kt > a.kt:app::Mark",
            "1 a.kt > a.kt:app::Other",
            "4 use > a.kt:app::Empty",
            "4 use > a.kt:app::use",
            "5 use > a.kt:app::Empty",
            "6 use > a.kt:app::Color",
            "6 use > a.kt:app::Empty",
            "7 use > a.kt:app::use",
            "8 use > a.kt:app::Empty"
        ]
    );
}

#[test]
fn an_extension_can_be_meant_instead_of_a_member() {
    let main = "package app
import other.Buffer
class Box : Base() {
    fun put(b: Buffer) {}
    fun add(b: Buffer) {}
    fun set(b: String) {}
    fun get(b: Buffer) {}
}
fun Box.put(s: String) {}
fun Box.set(s: String) {}
fun use(box: Box, b: Buffer) {
    box.put(\"\")
    box.put(b)
    box.put(b.text())
    box.add(b.text())
    box.set(\"\")
    box.get(b.text())
    Tool.run(b.text())
}
open class Base
fun Base.get(s: String) {}
object Tool { fun run(s: String) {} }
";
    let found = calls(&[("a.kt", main)]);
    assert_eq!(
        found,
        [
            "12 box.put > a.kt:9",
            "13 box.put > a.kt:4",
            "14 box.put > -",
            "14 b.text > -",
            "15 box.add > a.kt:5",
            "15 b.text > -",
            "16 box.set > a.kt:6",
            "17 box.get > a.kt:7",
            "17 b.text > -",
            "18 Tool.run > a.kt:22",
            "18 b.text > -"
        ]
    );
}

#[test]
fn a_receiver_is_not_widened() {
    let main = "\
fun run(b: Byte, i: Int) {
    take(b and 1)
    take(i and 1)
    take(i and 1L)
}
fun take(i: Int) {}
fun take(s: String) {}
fun take(l: Long) {}
infix fun Byte.and(mask: Int): String = \"\"
infix fun Short.and(mask: Int): Int = 1
infix fun Int.and(mask: Long): Long = 1
";
    let found = calls(&[("a.kt", main)]);
    // `Int.and(Int)` is a member, and its result is not told.
    assert_eq!(found, ["2 take > a.kt:7", "3 take > -", "4 take > a.kt:8"]);
}
