// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::dynamic::testing::{links, NONE};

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
