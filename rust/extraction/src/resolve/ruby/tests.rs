// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::dynamic::testing::{links, NONE};
use crate::local::Extractor;
use std::collections::HashMap;

#[test]
fn constants_follow_the_lexical_scope() {
    let a = ("lib/a.rb", "module App\n  class Store\n    def initialize(n)\n    end\n    def save\n    end\n    def self.open\n      new(1)\n    end\n  end\nend\nmodule Other\n  class Store\n    def save\n    end\n  end\nend\n");
    let b = ("lib/b.rb", "require_relative 'a'\nmodule App\n  class Run\n    def initialize\n      @store = Store.new(1)\n    end\n    def go\n      @store.save\n      Store.open.save\n      unknown.save\n    end\n  end\nend\n");
    let found = links("calls", &[a, b]);
    let found: Vec<_> = found.iter().filter(|l| l.starts_with("lib/b.rb")).collect();
    let saves = found
        .iter()
        .filter(|l| l.ends_with("> lib/a.rb App::Store::save"))
        .count();
    assert_eq!(saves, 2, "{found:?}");
    assert!(
        found.iter().any(|l| l.ends_with("App::Store::open")),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|l| l.contains("Other") || l.contains(":10 ")),
        "{found:?}"
    );
    assert_eq!(links("imports", &[a, b]).len(), 1);
}

#[test]
fn mixins_superclasses_and_own_calls() {
    let source = "module Loud\n  def shout\n  end\nend\nmodule Build\n  def build\n  end\nend\nclass Base\n  def save\n  end\nend\nclass Post < Base\n  include Loud\n  extend Build\n  def run\n    shout\n    save\n    self.class.build\n    build\n  end\n  def save\n    super\n  end\nend\n";
    let found = links("calls", &[("a.rb", source)]);
    for link in [
        "a.rb:17 shout > a.rb Loud::shout",
        "a.rb:18 save > a.rb Post::save",
        "a.rb:23 super > a.rb Base::save",
    ] {
        assert!(found.iter().any(|l| l == link), "{link}: {found:?}");
    }
    assert!(
        found
            .iter()
            .any(|l| l.starts_with("a.rb:19 ") && l.ends_with("Build::build")),
        "{found:?}"
    );
    // An extended method belongs to the class and not to its objects.
    assert!(
        !found.iter().any(|l| l.starts_with("a.rb:20 ")),
        "{found:?}"
    );
}

#[test]
fn library_and_unknown_receivers_stay_open() {
    let source = "class Array2\n  def push(x)\n  end\n  def each\n  end\nend\ndef run(x)\n  [1].push(2)\n  x.push(1)\n  Set.new.each\n  'a'.each\nend\n";
    assert_eq!(links("calls", &[("a.rb", source)]), NONE);
}

#[test]
fn locals_hide_methods_and_predicates_resolve() {
    let source = "def ready?\nend\ndef twice\nend\ndef run\n  ready?\n  twice = 1\n  twice\nend\n";
    assert_eq!(
        links("calls", &[("a.rb", source)]),
        ["a.rb:6 ready? > a.rb ready?"]
    );
}

/// Whether the edges of a source are exactly these, as "line name", where a name
/// can have its class in front.
fn check(source: &str, links_wanted: &[&str]) {
    let extract = |path: &str| {
        let data = Extractor::Native.extract_for_resolution(path, "ruby", source);
        (path.to_owned(), data.unwrap())
    };
    let files: super::super::Files = [extract("a.rb")].into_iter().collect();
    let names: HashMap<_, _> = super::super::nodes(&files["a.rb"])
        .map(|node| (node["id"].clone(), node["qualifiedName"].as_str().unwrap()))
        .collect();
    let mut found: Vec<_> = super::super::resolve(&files)
        .edges
        .iter()
        .filter(|edge| edge["kind"] == "calls")
        .map(|edge| {
            let line = edge["line"].as_u64().unwrap();
            (line, format!("{line} {}", names[&edge["target"]]))
        })
        .collect();
    found.sort();
    found.dedup();
    let found: Vec<_> = found.into_iter().map(|(_, link)| link).collect();
    assert_eq!(found, links_wanted);
}

#[test]
fn parameters_have_the_types_that_calls_pass() {
    check(
        "class Pen
  def draw(at: nil)
    at.x
  end
end
class Point
  def x
  end
end
class Board
  def initialize(pen, *more)
    @pen = pen
    @more = more
  end
  def run
    @pen.draw(at: Point.new)
    @more.first.x
  end
end
Board.new(Pen.new, Point.new).run
def other(unknown)
  unknown.x
end
other(foo)
",
        &[
            "3 Point::x",
            "16 Pen::draw",
            "17 Point::x",
            "20 Board::run",
            "24 other",
        ],
    );
}

#[test]
fn a_parameter_with_two_classes_stays_open() {
    check(
        "class A
  def go
  end
  def only
  end
end
class B
  def go
  end
end
def run(x)
  x.go
  x.only
end
run(A.new)
run(B.new)
",
        &["13 A::only", "15 run", "16 run"],
    );
}

#[test]
fn containers_keep_the_types_of_their_values() {
    check(
        "class Node
  attr_reader :children
  def initialize
    @children = []
    @names = {}
  end
  def name
  end
  def fill
    children << Node.new
    @names[:a] = Node.new
    children.each { |node| node.name }
    children.map(&:name)
    @names.each { |key, value| value.name }
    @names.each { |pair| pair.name }
    first, second = [1, Node.new]
    second.name
    first.name
  end
end
",
        &[
            "12 Node::name",
            "13 Node::name",
            "14 Node::name",
            "17 Node::name",
        ],
    );
}

#[test]
fn a_project_container_is_not_a_hash() {
    // `box[1] = 2` says nothing about the class of `box`.
    check(
        "class Box
  def []=(key, value)
  end
  def size
  end
end
class Use
  def initialize
    @box = Box.new
  end
  def run(plain)
    @box[1] = Use.new
    @box.size
    plain[1] = Use.new
    plain.size
  end
end
",
        &["12 Box::[]=", "13 Box::size"],
    );
}

#[test]
fn blocks_run_in_the_object_that_evaluates_them() {
    check(
        "class Builder
  def initialize(&block)
    instance_eval(&block) if block
  end
  def self.build(&block)
    new(&block)
  end
  def use(name)
  end
  def twice
    yield self
  end
end
Builder.new do
  use :a
end
Builder.build do
  use :b
end
Builder.new.twice do |builder|
  builder.use :c
  use :d
end
",
        &[
            "15 Builder::use",
            "17 Builder::build",
            "18 Builder::use",
            "20 Builder::twice",
            "21 Builder::use",
        ],
    );
}

#[test]
fn methods_that_include_their_parameter() {
    check(
        "module Loud
  def shout
  end
end
class Template
  def self.add(filter)
    include(filter)
  end
end
Loaded = Class.new(Template)
Loaded.add(Loud)
Loaded.new.shout
Template.new.shout
",
        &["11 Template::add", "12 Loud::shout"],
    );
}

#[test]
fn computed_names_only_tell_what_methods_get() {
    check(
        "class Item
  def kind
  end
  def text
  end
end
class Writer
  def write(item)
    send(\"write_#{item.kind}\", item)
    send(:done)
  end
  def write_line(item)
    item.text
  end
  def other(item)
    item.text
  end
  def done
  end
end
Writer.new.write(Item.new)
",
        &[
            "9 Item::kind",
            "10 Writer::done",
            "13 Item::text",
            "21 Writer::write",
        ],
    );
}

#[test]
fn abstract_methods_and_overrides() {
    check(
        "class Base
  def self.convert(tree)
    new.convert(tree)
  end
  def render
    body
  end
end
class Page < Base
  def convert(tree)
    tree.leaf
  end
  def body
  end
end
class Tree
  def leaf
  end
end
module Formats
  class Text < Base
  end
  class Html < Base
  end
end
Formats.const_get(name).convert(Tree.new)
",
        &[
            "3 Page::convert",
            "6 Page::body",
            "11 Tree::leaf",
            "26 Base::convert",
        ],
    );
}

#[test]
fn checks_of_a_class_hold_in_their_branch() {
    check(
        "class Store
  def size
  end
end
def run(x)
  if x.is_a?(Store)
    x.size
  else
    x.size
  end
end
run(Store.new)
",
        &["7 Store::size", "12 run"],
    );
}

#[test]
fn lazy_values_and_helpers_of_a_test_suite() {
    let helper = "RSpec.configure do |config|\n  def capture(stream)\n    yield\n  end\n  alias silence capture\n  config.include Helpers\nend\nmodule Helpers\n  def visit(page)\n  end\nend\n";
    let code = "class Shop\n  def open\n  end\nend\n";
    let spec = "require 'helper'\nrequire 'shop'\ndescribe Shop do\n  let(:shop) { Shop.new }\n  before { @own = Shop.new }\n  it 'runs' do\n    shop.open\n    subject.open\n    described_class.new.open\n    expect([1]).to include(1)\n  end\n  describe 'inside' do\n    def action\n      @own.open\n      capture(:out) { 1 }\n      silence(:out) { 1 }\n      visit(1)\n    end\n  end\nend\n";
    let files = [
        ("spec/helper.rb", helper),
        ("lib/shop.rb", code),
        ("spec/shop_spec.rb", spec),
    ];
    let extract = |&(path, source): &(&str, &str)| {
        let data = Extractor::Native.extract_for_resolution(path, "ruby", source);
        (path.to_owned(), data.unwrap())
    };
    let files: super::super::Files = files.iter().map(extract).collect();
    let mut found: Vec<_> = super::super::resolve(&files)
        .edges
        .iter()
        .filter(|edge| edge["kind"] == "calls")
        .map(|edge| edge["line"].as_u64().unwrap())
        .collect();
    found.sort();
    found.dedup();
    assert_eq!(found, [7, 8, 9, 14, 15, 16, 17]);
}
