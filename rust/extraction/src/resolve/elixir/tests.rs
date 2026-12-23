// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Native.extract_for_resolution(path, "elixir", source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `source -kind-> target`, by the qualified names and lines of both.
fn links(files: &Files) -> Vec<String> {
    let name = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == id).unwrap();
        let text = |key: &str| node[key].as_str().unwrap().to_owned();
        match node["kind"].as_str().unwrap() {
            "function" => format!("{}:{}", text("qualifiedName"), node["startLine"]),
            kind => format!("{kind} {}", text("qualifiedName")),
        }
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let end = |key: &str| name(e[key].as_str().unwrap());
            format!(
                "{} -{}-> {}",
                end("source"),
                e["kind"].as_str().unwrap(),
                end("target")
            )
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(links(&files(sources)), expected);
}

#[test]
fn calls_go_by_name_and_arity() {
    let source = "defmodule A do
  def run(x) do
    x |> one() |> one(2) |> then(&two/1)
    one(1, 2, 3)
    one = 5
    one.two
    apply(A, :two, [x])
  end
  defp one(a, b \\\\ 1)
  defp one(0, _), do: 0
  defp one(a, b), do: a + b
  def two(a) when a > 0, do: a
  def two(_), do: 0
  def two(a, b), do: Enum.map(a, &(two(&1) == b))
end
";
    check(
        &[("lib/a.ex", source)],
        &[
            "A::run:2 -calls-> A::one:9",
            "A::run:2 -references-> A::two:12",
            "A::run:2 -references-> module A",
            "A::two:14 -calls-> A::two:12",
        ],
    );
    let files = files(&[("lib/a.ex", source)]);
    let functions = resolve::nodes(files.at(0).1).filter(|n| n["kind"] == "function");
    let spans: Vec<_> = functions
        .map(|n| {
            (
                n["name"].as_str().unwrap(),
                n["startLine"].as_u64(),
                n["endLine"].as_u64(),
            )
        })
        .collect();
    let line = |a, b| (Some(a), Some(b));
    let expected = [
        ("run", line(2, 8)),
        ("one", line(9, 11)),
        ("two", line(12, 13)),
        ("two", line(14, 14)),
    ];
    assert_eq!(spans, expected.map(|(name, (a, b))| (name, a, b)));
}

#[test]
fn modules_go_by_alias() {
    check(
        &[
            ("lib/b.ex", "defmodule App.B do\n  defstruct [:x]\n  def f(x), do: x\n  defmodule In do\n    def g, do: 1\n  end\n  def h, do: In.g()\nend\n"),
            ("lib/c.ex", "defmodule App.C do\n  def f(x), do: x\nend\n"),
            ("lib/a.ex", "defmodule App.A do
  alias App.{B, C}
  alias App.B.In, as: Inner
  @other C
  def a(%B{} = b), do: B.f(b)
  def b(x), do: @other.f(x)
  def c, do: Inner.g()
  def d(mod), do: mod.f(1)
  def e, do: B.unknown()
  def f, do: Missing.B.f(1)
end
"),
        ],
        &[
            "App::B::h:7 -calls-> App::B::In::g:5",
            "module App::A -imports-> module App::B",
            "module App::A -imports-> module App::C",
            "module App::A -imports-> module App::B::In",
            "module App::A -references-> module App::C",
            "App::A::a:5 -references-> struct App::B",
            "App::A::a:5 -calls-> App::B::f:3",
            "App::A::b:6 -calls-> App::C::f:2",
            "App::A::c:7 -calls-> App::B::In::g:5",
            "App::A::e:9 -references-> module App::B",
        ],
    );
}

#[test]
fn imports_and_use() {
    let web = "defmodule Web do
  def html do
    quote do
      import Helpers, only: [link: 1]
      unquote(shared())
    end
  end
  defp shared do
    quote do
      alias Web.Core
    end
  end
  defmacro __using__(which) when is_atom(which), do: apply(__MODULE__, which, [])
end
defmodule Web.Core do
  def icon(a), do: a
end
defmodule Helpers do
  def link(a), do: a
  def link(a, b), do: {a, b}
  def other(a), do: a
end
";
    let page = "defmodule Page do
  use Web, :html
  def a(x) do
    link(x)
    other(x)
    Core.icon(x)
  end
  def b(x), do: ~H\"\"\"
  <.link to={link(x)}>é</.link><Core.icon />
  \"\"\"
  def c(x) do
    import Helpers, except: [link: 1]
    other(x)
  end
  def d(x), do: other(x)
end
";
    check(
        &[("lib/web.ex", web), ("lib/page.ex", page)],
        &[
            "module Page -imports-> module Web",
            "Web::html:2 -imports-> module Helpers",
            "Web::html:2 -calls-> Web::shared:8",
            "Web::shared:8 -imports-> module Web::Core",
            "Page::a:3 -calls-> Helpers::link:19",
            "Page::a:3 -calls-> Web::Core::icon:16",
            "Page::b:8 -calls-> Helpers::link:19",
            "Page::b:8 -calls-> Web::Core::icon:16",
            "Page::c:11 -imports-> module Helpers",
            "Page::c:11 -calls-> Helpers::other:21",
        ],
    );
}

#[test]
fn behaviours_protocols_types_and_tests() {
    let source = "defprotocol Size do
  @spec size(t) :: integer
  def size(data)
end
defmodule Store do
  @type key :: atom
  @callback get(key) :: term
end
defmodule Mem do
  @behaviour Store
  defstruct []
  @spec get(Store.key()) :: term
  @impl true
  def get(k), do: k
  defdelegate fetch(k), to: Mem.Raw, as: :read
  defimpl Size do
    def size(_), do: 0
  end
end
defmodule Mem.Raw do
  def read(k), do: Size.size(k)
end
defmodule MemTest do
  use ExUnit.Case
  describe \"get\" do
    test \"works\" do
      assert Mem.get(:a)
    end
  end
end
";
    check(
        &[("test/mem_test.exs", source)],
        &[
            "Store::get:7 -references-> type_alias Store::key",
            "module Mem -implements-> module Store",
            "Mem::get:14 -references-> type_alias Store::key",
            "Mem::get:14 -implements-> Store::get:7",
            "Mem::fetch:15 -calls-> Mem::Raw::read:21",
            "Mem::fetch:15 -references-> module Mem::Raw",
            "module Size::Mem -implements-> protocol Size",
            "Size::Mem::size:17 -implements-> Size::size:3",
            "Mem::Raw::read:21 -calls-> Size::size:3",
            "MemTest::test get works:26 -calls-> Mem::get:14",
        ],
    );
}

#[test]
fn doubtful_names_have_no_link() {
    // Two projects of one checkout, and two branches of one module.
    let helper = "defmodule Helper do\n  def f, do: 1\nend\n";
    let twice = "defmodule Twice do\n  if X do\n    def f, do: 1\n  else\n    def f, do: 2\n  end\n  def g, do: f()\n  def h, do: Helper.f()\nend\n";
    check(
        &[
            ("a/mix.exs", ""),
            ("b/mix.exs", ""),
            ("a/lib/h.ex", helper),
            ("b/lib/h.ex", helper),
            ("c/t.ex", twice),
        ],
        &[],
    );
    check(
        &[
            ("a/mix.exs", ""),
            ("b/mix.exs", ""),
            ("a/lib/h.ex", helper),
            ("b/lib/h.ex", helper),
            ("a/t.ex", twice),
        ],
        &["Twice::h:8 -calls-> Helper::f:2"],
    );
}

#[test]
fn an_edit_gives_the_links_of_a_new_index() {
    let a = (
        "lib/a.ex",
        "defmodule A do\n  import B\n  def run, do: go(1)\nend\n",
    );
    let old = files(&[a, ("lib/b.ex", "defmodule B do\n  def go(x), do: x\nend\n")]);
    let import = "module A -imports-> module B";
    assert_eq!(links(&old), ["A::run:3 -calls-> B::go:2", import]);
    let mut edited = old.clone();
    let new = files(&[(
        "lib/b.ex",
        "defmodule B do\n  def go(x, y), do: x + y\nend\n",
    )]);
    edited.remove("lib/b.ex");
    assert!(links(&edited).is_empty());
    edited.insert("lib/b.ex".into(), new.at(0).1.clone());
    assert_eq!(links(&edited), [import]);
}
