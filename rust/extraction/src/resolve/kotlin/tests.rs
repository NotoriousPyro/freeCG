// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::resolve::java::tests::{calls, resolved};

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
            "3 calls other > -",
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
