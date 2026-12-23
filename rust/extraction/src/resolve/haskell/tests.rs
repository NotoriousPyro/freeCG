// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let language = match path.rsplit('.').next() {
            Some("cabal") => "properties",
            Some("yaml") => "yaml",
            _ => "haskell",
        };
        let file = Extractor::Native.extract_for_resolution(path, language, source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `source -kind-> target`, by the qualified names of both.
fn links(files: &Files) -> Vec<String> {
    let name = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == id).unwrap();
        node["qualifiedName"].as_str().unwrap().to_owned()
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let end = |key: &str| name(e[key].as_str().unwrap());
            let kind = e["kind"].as_str().unwrap();
            format!("{} -{kind}-> {}", end("source"), end("target"))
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

/// Kind, qualified name, first and last line.
fn declared(source: &str) -> Vec<String> {
    let files = files(&[("src/A.hs", source)]);
    let nodes = resolve::nodes(files.at(0).1).filter(|n| n["kind"] != "file");
    let text = |n: &crate::value::Value| {
        let name = n["qualifiedName"].as_str().unwrap();
        let kind = n["kind"].as_str().unwrap();
        format!("{kind} {name} {}-{}", n["startLine"], n["endLine"])
    };
    nodes.map(text).collect()
}

#[test]
fn equations_of_a_name_are_one_symbol() {
    let source = "module A where
-- | Doubles.
f :: Int -> Int
f 0 = 0
f n = go n
  where
    go :: Int -> Int
    go x = x * two
    two = 2
a <+> b = a
data T a = L | R { size, depth :: Int } deriving Show
newtype N = N { unN :: Int }
type S = [T Int]
type family F a
class K a where
  type E a
  m, k :: a -> Int
  m _ = 1
instance K (T a) where
  m L = 1
  m _ = 2
pattern P x <- Just x
foreign import ccall \"sin\" c_sin :: Double -> Double
(p, q) = (1, 2)
";
    assert_eq!(
        declared(source),
        [
            "module A 1-25",
            "enum A::T 11-11",
            "enum_member A::T::L 11-11",
            "enum_member A::T::R 11-11",
            "field A::T::size 11-11",
            "field A::T::depth 11-11",
            "struct A::N 12-12",
            "enum_member A::N::N 12-12",
            "field A::N::unN 12-12",
            "type_alias A::S 13-13",
            "type_alias A::F 14-14",
            "trait A::K 15-18",
            "method A::K::m 17-17",
            "method A::K::k 17-17",
            "type_alias A::K::E 16-16",
            "class A::K (T a) 19-21",
            "method A::K (T a)::m 20-21",
            "enum_member A::P 22-22",
            "function A::c_sin 23-23",
            "function A::p 24-24",
            "function A::q 24-24",
            "function A::f 3-9",
            "function A::f::go 7-8",
            "function A::<+> 10-10",
        ]
    );
    let files = files(&[("src/A.hs", source)]);
    let mut nodes = resolve::nodes(files.at(0).1);
    let f = nodes.find(|n| n["name"] == "f").unwrap();
    assert_eq!(f["signature"], "f :: Int -> Int");
    assert_eq!(f["docstring"], "Doubles.");
}

#[test]
fn local_names_hide_those_of_the_module() {
    let source = "module A where
a = 1
b = 2
params a = a + b
binds = let { a = b } in a
steps = do { b <- a; let { c = b }; b }
cases x = case x of { Just a | b <- a -> b; _ -> a }
lists = [a | a <- b, let b = a, b]
outer = inner 1 where { inner b = b + a; c = inner 2 }
views (b -> a) = \\b -> a b
split = x where { x : xs = a }
";
    check(
        &[("src/A.hs", source)],
        &[
            "A::params -calls-> A::b",
            "A::binds -calls-> A::b",
            "A::steps -calls-> A::a",
            "A::cases -calls-> A::a",
            "A::lists -calls-> A::b",
            "A::outer -calls-> A::outer::inner",
            "A::outer::inner -calls-> A::a",
            "A::views -calls-> A::b",
            "A::split -calls-> A::a",
        ],
    );
}

const LIB: (&str, &str) = (
    "src/Lib/Base.hs",
    "module Lib.Base (T (..), K (m), S (A), run, (<+>), pattern P) where
data T = T { size :: Int } | U
data S = A | B
class K a where { m, hidden :: a -> Int }
run = 1
secret = 2
a <+> b = a
pattern P = 1
",
);

#[test]
fn imports_follow_their_lists() {
    let all = "module Lib (module Lib.Base, module X, own) where
import Lib.Base hiding (run)
import Lib.Base as X (run)
own = 1
";
    let user = "module Main where
import qualified Lib as L
import Lib (T (U), K (..), own)
import Data.List (sort)
one = L.run L.<+> own
two = run secret m L.hidden sort B L.B L.A
three U = L.P
four :: T -> L.S
four x = x `L.run` L.T
";
    check(
        &[LIB, ("src/Lib.hs", all), ("src/Main.hs", user)],
        &[
            "Lib -imports-> Lib::Base",
            "Lib -imports-> Lib::Base::run",
            "Lib -references-> Lib::Base",
            "Lib -references-> Lib::own",
            "Lib::Base -references-> Lib::Base::<+>",
            "Lib::Base -references-> Lib::Base::K",
            "Lib::Base -references-> Lib::Base::K::m",
            "Lib::Base -references-> Lib::Base::P",
            "Lib::Base -references-> Lib::Base::S",
            "Lib::Base -references-> Lib::Base::S::A",
            "Lib::Base -references-> Lib::Base::T",
            "Lib::Base -references-> Lib::Base::run",
            "Main -imports-> Lib",
            "Main -imports-> Lib::Base::K",
            "Main -imports-> Lib::Base::T",
            "Main -imports-> Lib::Base::T::U",
            "Main -imports-> Lib::own",
            "Main::four -calls-> Lib::Base::run",
            "Main::four -instantiates-> Lib::Base::T::T",
            "Main::four -references-> Lib::Base::S",
            "Main::four -references-> Lib::Base::T",
            "Main::one -calls-> Lib::Base::<+>",
            "Main::one -calls-> Lib::Base::run",
            "Main::one -calls-> Lib::own",
            "Main::three -instantiates-> Lib::Base::P",
            "Main::three -references-> Lib::Base::T::U",
            "Main::two -calls-> Lib::Base::K::m",
            "Main::two -instantiates-> Lib::Base::S::A",
        ],
    );
}

#[test]
fn records_and_classes() {
    let source = "module A where
data T = T { size :: Int, name :: String }
data U = U { depth :: Int } deriving (K)
make = T { size = 1, name = depth u }
change t = t { size = 2 }
pun T { size, name = n } = size + n
wild T {..} = size + depth
wilder size T {..} = size
class K a where
  m :: a -> Int
  m = other
other = 1
instance K T where
  m = other
";
    check(
        &[("src/A.hs", source)],
        &[
            "A::U -implements-> A::K",
            "A::make -instantiates-> A::T::T",
            "A::make -references-> A::T::size",
            "A::make -references-> A::T::name",
            "A::make -calls-> A::U::depth",
            "A::change -references-> A::T::size",
            "A::pun -references-> A::T::T",
            "A::pun -references-> A::T::size",
            "A::pun -references-> A::T::name",
            "A::wild -references-> A::T::T",
            "A::wild -calls-> A::T::size",
            "A::wild -calls-> A::U::depth",
            "A::wilder -references-> A::T::T",
            "A::wilder -calls-> A::T::size",
            "A::K -calls-> A::other",
            "A::K T -implements-> A::K",
            "A::K T -references-> A::T",
            "A::K T::m -implements-> A::K::m",
            "A::K T::m -calls-> A::other",
        ],
    );
}

#[test]
fn doubtful_names_have_no_link() {
    let one = ("src/One.hs", "module One where\nf = 1\ng = 1\n");
    let two = ("src/Two.hs", "module Two where\nf = 2\n");
    let source = "{-# LANGUAGE CPP #-}
module A where
import One
import Two
#if NEW
import One (g)
old = 1
#else
import Other (g)
old = 2
#endif
a = f
b = old
c = [d| x = a |]
";
    check(
        &[one, two, ("src/A.hs", source)],
        &[
            "A -imports-> One",
            "A -imports-> One::g",
            "A -imports-> Two",
        ],
    );
}

#[test]
fn modules_are_found_in_the_folders_of_the_package() {
    let cabal = "name: one
library
  hs-source-dirs: src
  build-depends: base >=4 && <5, two
test-suite t
  hs-source-dirs:
    test, shared
  build-depends:
    one
  main-is: Main.hs
";
    let hpack = "name: two\nlibrary:\n  source-dirs: lib\ndependencies:\n  - base >= 4\n";
    let util = "module Util where\nu = 1\n";
    let sources = [
        ("one/one.cabal", cabal),
        ("two/package.yaml", hpack),
        ("one/src/Util.hs", util),
        ("one/shared/Util.hs", util),
        ("two/lib/Util.hs", util),
        ("two/lib/Two.hs", "module Two where\nimport Util\nt = u\n"),
        (
            "one/src/One.hs",
            "module One where\nimport Util\nimport Two\no = u t\n",
        ),
        ("one/test/Main.hs", "import Util\nimport One\nmain = u o\n"),
        (
            "three/three.cabal",
            "name: three\nlibrary\n  hs-source-dirs: .\n",
        ),
        ("three/Three.hs", "module Three where\nimport Two\nx = t\n"),
    ];
    let files = files(&sources);
    let edges = resolve::resolve(&files).edges;
    let place = |id: &crate::value::Value| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == *id).unwrap();
        node["filePath"].as_str().unwrap().to_owned()
    };
    let calls = edges.iter().filter(|e| e["kind"] == "calls");
    let mut found: Vec<_> = calls
        .map(|e| format!("{} {}", place(&e["source"]), place(&e["target"])))
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            "one/src/One.hs one/src/Util.hs",
            "one/src/One.hs two/lib/Two.hs",
            "one/test/Main.hs one/shared/Util.hs",
            "one/test/Main.hs one/src/One.hs",
            "two/lib/Two.hs two/lib/Util.hs",
        ]
    );
}

#[test]
fn literate_files_keep_their_places() {
    let source = "Text é with f\r\n\r\n> module A where\r\n> f = g\r\n\r\n\\begin{code}\r\ng = 1\r\n\\end{code}\r\n";
    let files = files(&[("A.lhs", source)]);
    assert_eq!(links(&files), ["A::f -calls-> A::g"]);
    let mut nodes = resolve::nodes(files.at(0).1);
    let f = nodes.find(|n| n["name"] == "f").unwrap();
    assert_eq!((&f["startLine"], &f["startColumn"]), (&4.into(), &2.into()));
}

#[test]
fn an_edit_gives_the_links_of_a_new_index() {
    let a = ("src/A.hs", "module A where\nimport B\nrun = go 1\n");
    let old = files(&[a, ("src/B.hs", "module B where\ngo x = x\n")]);
    let import = "A -imports-> B";
    assert_eq!(links(&old), [import, "A::run -calls-> B::go"]);
    let mut edited = old.clone();
    let new = files(&[("src/B.hs", "module B (other) where\ngo x = x\nother = go\n")]);
    edited.remove("src/B.hs");
    assert!(links(&edited).is_empty());
    let file = new.shared("src/B.hs").cloned();
    edited.change([("src/B.hs".to_owned(), file)]);
    assert_eq!(
        links(&edited),
        [
            import,
            "B -references-> B::other",
            "B::other -calls-> B::go"
        ]
    );
}
