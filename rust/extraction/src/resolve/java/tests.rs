// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::local::Extractor;
use crate::{files::Files, value::Value};
use std::collections::BTreeMap;

/// Resolve sources. Gives `line kind name > file:line` for each edge from the first
/// file, in the order of the source, and `-` as the target if there is none.
pub(crate) fn resolved(sources: &[(&str, &str)]) -> Vec<String> {
    resolved_with(sources, &crate::jars::Set::default())
}

/// The same with the jars of libraries.
pub(crate) fn resolved_with(sources: &[(&str, &str)], jars: &crate::jars::Set) -> Vec<String> {
    let language = |path: &str| match path.rsplit('.').next() {
        Some("kt") => "kotlin",
        Some("scala") => "scala",
        _ => "java",
    };
    let extract = |(path, source): &(&str, &str)| {
        let file = Extractor::Recovering.extract_for_resolution(path, language(path), source);
        ((*path).to_owned(), file.unwrap())
    };
    let mut files: Files = sources.iter().map(extract).collect();
    files.set_libraries(jars.clone());
    let result = crate::resolve::resolve(&files);
    let nodes = files.values().flat_map(|f| f["nodes"].as_array().unwrap());
    let nodes: BTreeMap<_, _> = nodes.map(|n| (n["id"].as_str().unwrap(), n)).collect();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut lines = Vec::new();
    for edge in &result.edges {
        let source = nodes[edge["source"].as_str().unwrap()];
        if source["filePath"] == sources[0].0 && edge["metadata"]["refName"].is_string() {
            let target = nodes[edge["target"].as_str().unwrap()];
            let place = (edge["line"].as_u64(), edge["column"].as_u64());
            let end = format!("{}:{}", text(&target["filePath"]), target["startLine"]);
            lines.push((
                place,
                text(&edge["metadata"]["refName"]),
                text(&edge["kind"]),
                end,
            ));
        }
    }
    for site in result.unresolved.get(sources[0].0).into_iter().flatten() {
        let place = (site["line"].as_u64(), site["column"].as_u64());
        let kind = text(&site["referenceKind"]);
        lines.push((place, text(&site["referenceName"]), kind, "-".into()));
    }
    lines.sort();
    let show = |((line, _), name, kind, end): (_, _, _, _)| {
        let line: Option<u64> = line;
        format!("{} {kind} {name} > {end}", line.unwrap_or_default())
    };
    lines.into_iter().map(show).collect()
}

/// The lines of `resolved` for calls and constructors, without the kind.
pub(crate) fn calls(sources: &[(&str, &str)]) -> Vec<String> {
    let kinds = [" calls ", " instantiates "];
    let lines = resolved(sources).into_iter();
    let lines = lines.filter_map(|line| {
        let kind = kinds.iter().find(|k| line.contains(*k))?;
        Some(line.replacen(kind, " ", 1))
    });
    lines.collect()
}

const SHAPES: (&str, &str) = (
    "lib/shape/Shape.java",
    "package lib.shape;
public abstract class Shape implements Named {
  public static final Shape UNIT = null;
  protected int size;
  public Shape grow(int by) { return this; }
  public Shape grow(String by) { return this; }
  public Shape grow(int by, int more) { return this; }
  public static Shape of(Object... parts) { return null; }
  public static class Box<T extends Named> { public T get() { return null; } }
  private void hidden() {}
}
interface Named { default String label() { return null; } }
",
);

#[test]
fn receivers_fields_and_inherited_members() {
    let main = "package app;
import lib.shape.Shape;
import java.util.List;
class Main extends Shape {
  Shape field; List<Shape> all;
  void run(Shape.Box<Shape> box, Other other) {
    field.grow(1).grow(\"a\");
    box.get().label();
    all.stream().map(s -> s.grow(1, 2)).forEach(Shape::label);
    for (var s : all) s.label();
    label(); this.size(); hidden();
    other.grow(1);
    all.get(0).grow(null, null, null);
    all.size(); all.grow(1);
    Shape.of(1, 2); Shape.UNIT.label();
  }
}
";
    assert_eq!(
        calls(&[("app/Main.java", main), SHAPES]),
        [
            "7 field.grow > lib/shape/Shape.java:5",
            "7 field.grow().grow > lib/shape/Shape.java:6",
            "8 box.get > lib/shape/Shape.java:9",
            "8 box.get().label > lib/shape/Shape.java:12",
            "9 all.stream > -",
            "9 all.stream().map > -",
            "9 all.stream().map().forEach > -",
            "9 s.grow > lib/shape/Shape.java:7",
            "10 s.label > lib/shape/Shape.java:12",
            "11 label > lib/shape/Shape.java:12",
            "11 size > -",
            "11 hidden > -",
            "12 other.grow > -",
            "13 all.get > -",
            "13 all.get().grow > -",
            "14 all.size > -",
            "14 all.grow > -",
            "15 Shape.of > lib/shape/Shape.java:8",
            "15 Shape.UNIT.label > lib/shape/Shape.java:12"
        ]
    );
}

#[test]
fn argument_types_choose_the_overload() {
    let main = "class Main {
  void one(Object o) {}
  void one(CharSequence o) {}
  void one(long o) {}
  void two(Integer a, Object b) {}
  void two(Object a, Integer b) {}
  void three(Runnable r) {}
  void three(java.util.function.Supplier<String> r) {}
  <T extends Number> void four(T a) {}
  void four(String a) {}
  void run(int i, Unknown u) {
    one(\"\"); one(i); one(this); one(u);
    two(i, i); two(i, \"\");
    three(() -> {}); three(() -> \"\");
    four(1.5); four(\"\"); four();
  }
}
";
    assert_eq!(
        calls(&[("Main.java", main)]),
        [
            "12 one > Main.java:3",
            "12 one > Main.java:4",
            "12 one > Main.java:2",
            "12 one > -",
            "13 two > -",
            "13 two > Main.java:5",
            "14 three > Main.java:7",
            "14 three > Main.java:8",
            "15 four > Main.java:9",
            "15 four > Main.java:10",
            "15 four > -"
        ]
    );
}

#[test]
fn packages_and_imports_bound_names() {
    let list = ("app/util/List.java", "package app.util;\npublic class List { public static void of() {} public void add(int i) {} }\n");
    let peer = (
        "other/dir/Peer.java",
        "package app;\nclass Peer { static void go() {} }\n",
    );
    let same = (
        "app/util/Peer.java",
        "package app.util;\nclass Peer { static void go() {} }\n",
    );
    let main = "package app;
import java.util.*;
import static app.util.List.of;
import app.util.Missing;
class Main {
  void run(List l, Missing m, app.util.List own) {
    Peer.go(); l.add(1); m.go(); own.add(1); of(); go();
    new List(); new String(); String.valueOf(1);
  }
}
";
    assert_eq!(
        resolved(&[("app/Main.java", main), list, peer, same]),
        [
            "2 imports java.util > -",
            "3 imports app.util.List.of > app/util/List.java:2",
            "4 imports app.util.Missing > -",
            "6 references List > -",
            "6 references Missing > -",
            "6 references app > -",
            "6 references util > -",
            "6 references List > app/util/List.java:2",
            "7 calls Peer.go > other/dir/Peer.java:2",
            "7 calls l.add > -",
            "7 calls m.go > -",
            "7 calls own.add > app/util/List.java:2",
            "7 calls of > app/util/List.java:2",
            "7 calls go > -",
            "8 instantiates List > -",
            "8 instantiates String > -",
            "8 calls String.valueOf > -"
        ]
    );
    let wild = "package app;
import app.util.*;
import java.util.*;
class Main { void run(List l) { l.add(1); new Main() { void x() { run(null); } }; } }
";
    // Both packages have a `List`.
    assert_eq!(
        calls(&[("app/Main.java", wild), list]),
        [
            "4 l.add > -",
            "4 Main > app/Main.java:4",
            "4 run > app/Main.java:4"
        ]
    );
}

#[test]
fn scopes_shadow_and_duplicates_stay_open() {
    let main = "class Main extends Gone {
  Helper helper;
  static class Inner { void go() {} void outer() { go(); help(); } }
  void help() {}
  void run(String helper) {
    helper.go();
    this.helper.go();
    { Inner helper2 = new Inner(); helper2.go(); }
    unknown(); toString();
    class Helper { void go() {} }
    new Helper().go();
  }
}
";
    let one = ("a/Helper.java", "class Helper { void go() {} }\n");
    let two = ("b/Helper.java", "class Helper { void go() {} }\n");
    assert_eq!(
        calls(&[("Main.java", main), one]),
        [
            "3 go > Main.java:3",
            "3 help > Main.java:4",
            "6 helper.go > -",
            "7 helper.go > a/Helper.java:1",
            "8 Inner > Main.java:3",
            "8 helper2.go > Main.java:3",
            "9 unknown > -",
            "9 toString > -",
            "11 Helper > Main.java:10",
            "11 new Helper().go > Main.java:10"
        ]
    );
    let main = "class Main { void run(Helper h) { h.go(); new Helper(); } }\n";
    assert_eq!(
        calls(&[("Main.java", main), one, two]),
        ["1 h.go > -", "1 Helper > -"]
    );
}

#[test]
fn kotlin_and_java_call_each_other() {
    let java = (
        "j/Bean.java",
        "package j;
public class Bean {
  public String getName() { return null; }
  public void setName(String n) {}
  public static Bean make() { return null; }
  public void listen(Listener l) {}
  public interface Listener { void on(Bean b); }
}
",
    );
    let kotlin = (
        "k/Tools.kt",
        "package k
import j.Bean
class Tool(val bean: Bean) {
    fun use(): Bean = bean
    companion object {
        @JvmStatic fun open(): Tool = Tool(Bean.make())
    }
}
fun Bean.shout() = getName()
fun top() {}
object Single { fun ping() {} }
",
    );
    let main = "package app;
import j.Bean; import k.*;
class Main {
  void run(Tool t) {
    t.use().getName(); t.getBean().getName();
    Tool.open().use(); Tool.Companion.open();
    ToolsKt.top(); ToolsKt.shout(null); Single.INSTANCE.ping();
    Tools.top(); top();
  }
}
";
    assert_eq!(
        calls(&[("app/Main.java", main), java, kotlin]),
        [
            "5 t.use > k/Tools.kt:4",
            "5 t.use().getName > j/Bean.java:3",
            "5 t.getBean > -",
            "5 t.getBean().getName > j/Bean.java:3",
            "6 Tool.open > k/Tools.kt:6",
            "6 Tool.open().use > k/Tools.kt:4",
            "6 Tool.Companion.open > k/Tools.kt:6",
            "7 ToolsKt.top > k/Tools.kt:10",
            "7 ToolsKt.shout > k/Tools.kt:9",
            "7 Single.INSTANCE.ping > k/Tools.kt:11",
            "8 Tools.top > -",
            "8 top > -"
        ]
    );
    let main = "package app
import j.Bean
import k.Tool
import k.shout
fun run(bean: Bean) {
    bean.shout()
    Bean.make().getName()
    bean.listen { it.shout() }
    Tool(bean).use().setName(\"\")
    Tool.open().bean.getName()
    top()
}
";
    assert_eq!(
        calls(&[("app/Main.kt", main), java, kotlin]),
        [
            "6 bean.shout > k/Tools.kt:9",
            "7 Bean.make > j/Bean.java:5",
            "7 Bean.make().getName > j/Bean.java:3",
            "8 bean.listen > j/Bean.java:6",
            "8 it.shout > k/Tools.kt:9",
            "9 Tool > k/Tools.kt:3",
            "9 Tool().use > k/Tools.kt:4",
            "9 Tool(bean).use().setName > j/Bean.java:4",
            "10 Tool.open > k/Tools.kt:6",
            "10 getName > j/Bean.java:3",
            "11 top > -"
        ]
    );
}
