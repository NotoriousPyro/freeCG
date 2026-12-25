// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lean sources with all links that they have. A name without a link is one that the source
//! does not settle.

use super::super::uses::tests::all;
use crate::{local::Extractor, resolve};

mod compiled;

fn one(source: &str) -> Vec<String> {
    let found = all(&[("A.lean", source)], "A.lean");
    found.iter().map(|l| l.replace("A.lean:", "")).collect()
}

#[test]
fn names_in_types_values_and_proofs() {
    let found = one("structure Point where
  x : Nat
  y : Nat

inductive Tree where
  | leaf
  | node (left : Tree) (at : Point)

def origin : Point := ⟨0, 0⟩
theorem same (p : Point) : p = origin → Tree.leaf = Tree.leaf := by
  intro h
  rw [h]
  exact fun _ => rfl
theorem again : True := by
  have := same origin
  simp [origin]
");
    assert_eq!(
        found,
        [
            "10 same > Point",
            "10 same > Tree::leaf",
            "10 same > origin",
            "15 again > origin",
            "15 again > same",
            "16 again > origin",
            "7 node > Point",
            "7 node > Tree",
            "9 origin > Point",
        ]
    );
}

#[test]
fn a_written_type_is_the_return_type() {
    let source = "def twice (n : Nat) : List Nat := [n, n]
def open' (n) := n
theorem same : 1 = 1 := rfl
";
    let file = Extractor::Recovering.extract_for_resolution("A.lean", "lean", source);
    let file = file.unwrap();
    let types: Vec<_> = (resolve::nodes(&file).skip(1))
        .map(|n| n["returnType"].as_str())
        .collect();
    assert_eq!(types, [Some("List Nat"), None, None]);
}

#[test]
fn namespaces_from_the_inside_out() {
    let found = one("def f := 1
namespace A
def f := 2
def g := f
namespace B
def h := f + g
def k := _root_.f
theorem _root_.C.t : f = f := rfl
end B
end A
def u := f + A.B.h
section S
namespace A.B
def w := h + g
end A.B
end S
");
    assert_eq!(
        found,
        [
            "11 u > A::B::h",
            "11 u > f",
            "14 w > A::B::h",
            "14 w > A::g",
            "4 g > A::f",
            "6 h > A::f",
            "6 h > A::g",
            "7 k > f",
            // This does not open `C`.
            "8 t > A::f",
        ]
    );
}

#[test]
fn open_and_export() {
    let lib = "namespace A
def a := 1
def b := 2
protected def c := 3
end A
namespace B
def b := 4
def d := 5
end B
namespace E
export A (a)
end E
";
    let links = |source: &str| {
        all(
            &[
                ("Lib.lean", lib),
                ("M.lean", &format!("import Lib\n{source}")),
            ],
            "M.lean",
        )
    };
    // `b` can be both, and a protected name needs its namespace.
    assert_eq!(
        links("open A B\ndef u := a\ndef v := b\ndef w := c\ndef x := A.c\n"),
        ["3 u > Lib.lean:A::a", "6 x > Lib.lean:A::c"]
    );
    assert_eq!(
        links("open A in\ndef u := a\ndef v := a\n"),
        ["3 u > Lib.lean:A::a"]
    );
    assert_eq!(
        links("def u := open A in b\ndef v := b\n"),
        ["2 u > Lib.lean:A::b"]
    );
    assert_eq!(
        links("open A (a)\ndef u := a\ndef v := b\n"),
        ["2 M.lean > Lib.lean:A::a", "3 u > Lib.lean:A::a"]
    );
    assert_eq!(
        links("open A hiding b\nopen B\ndef u := a + b\n"),
        [
            "2 M.lean > Lib.lean:A::b",
            "4 u > Lib.lean:A::a",
            "4 u > Lib.lean:B::b"
        ]
    );
    assert_eq!(
        links("open A renaming a → z\ndef u := z\ndef v := a\n"),
        ["2 M.lean > Lib.lean:A::a", "3 u > Lib.lean:A::a"]
    );
    assert_eq!(links("open scoped A\ndef u := a\n"), [""; 0]);
    assert_eq!(
        links("def u := E.a\nopen E\ndef v := a\n"),
        ["2 u > Lib.lean:A::a", "4 v > Lib.lean:A::a"]
    );
}

#[test]
fn only_imported_files_are_seen() {
    let sources = [
        ("P/A.lean", "def a := 1\nprivate def hidden := 2\n"),
        ("P/B.lean", "import P.A\ndef b := a\n"),
        ("P/C.lean", "import P.B\ndef c := a + b\ndef d := hidden\n"),
        ("P/D.lean", "def e := a\n"),
        ("P/M.lean", "module\nimport P.A\npublic def m := a\n"),
        ("P/N.lean", "module\nimport P.M\ndef n := a + m\n"),
    ];
    assert_eq!(
        all(&sources, "P/C.lean"),
        ["2 c > P/A.lean:a", "2 c > P/B.lean:b"]
    );
    assert_eq!(all(&sources, "P/D.lean"), [""; 0]);
    assert_eq!(all(&sources, "P/M.lean"), ["3 m > P/A.lean:a"]);
    // An `import` of a module that is not public ends there.
    assert_eq!(all(&sources, "P/N.lean"), ["3 n > P/M.lean:m"]);
}

#[test]
fn local_names_hide_declarations() {
    let found = one("def a := 1
def b := 2
def s1 (a : Nat) := a + b
def s2 : Nat → Nat := fun a => a + b
def s3 := let a := b; a
theorem s4 : ∀ a, a = b → ∃ b, b = a := by
  intro b c
  exact ⟨b, rfl⟩
def s5 (x : Nat × Nat) := match x with
  | (a, b) => a + b
def s6 := (fun (a : Nat) => a, a)
section
variable (a : Nat)
def s7 := a + b
end
def s8 := a
theorem s9 : True := by
  obtain ⟨a, b⟩ : True ∧ True := by simp
  rcases b with a | b
  · exact a
def s10 {a b} : a = b := s10 a
def s11 := s!\"{a} b\"
");
    // The last `a` of line 11 is the declaration. A binder counts up to the end of its bracket.
    assert_eq!(
        found,
        [
            "14 s7 > b",
            "16 s8 > a",
            "21 s10 > s10",
            "22 s11 > a",
            "3 s1 > b",
            "4 s2 > b",
            "5 s3 > b",
            "6 s4 > b",
        ]
    );
}

#[test]
fn members_of_written_types() {
    let found = one("structure Base where
  size : Nat
structure Box extends Base where
  next : Base
def Box.grow (b : Box) (n : Nat) : Box := b
def make (n : Nat) : Box := make n
abbrev Alias := Box
def u (b : Box) (c) := b.size + c.size
def v (b : Alias) := b.next.size
def w := (make 1).grow 2
def x := (make 1 |>.grow 2)
def y (b : Box) := (b.grow 1).toBase.size
def z := let b := make 1; b.next
def z1 (f : Nat → Box) := (f 1).size + f.size
def z2 : Box := { size := 1, next := { size := 2 } }
def z3 (bs : List Box) := bs.map (fun b => b.size)
theorem z4 : (make 1).size = 1 ∧ True := by
  have h : Box := make 1
  exact h.unknown
");
    assert_eq!(
        found,
        [
            "10 w > Box::grow",
            "10 w > make",
            "11 x > make",
            "12 y > Base::size",
            // The compiler makes `toBase` for the structure.
            "12 y > Box",
            "12 y > Box::grow",
            "13 z > Box::next",
            "13 z > make",
            "14 z1 > Base::size",
            "14 z1 > Box",
            "15 z2 > Base::size",
            "15 z2 > Box",
            "15 z2 > Box::next",
            "16 z3 > Box",
            "17 z4 > Base::size",
            "17 z4 > make",
            "18 z4 > Box",
            "18 z4 > make",
            "3 Box > Base",
            "4 next > Base",
            "5 grow > Box",
            "6 make > Box",
            "6 make > make",
            "7 Alias > Box",
            "8 u > Base::size",
            "8 u > Box",
            "9 v > Alias",
            "9 v > Base::size",
            "9 v > Box::next",
        ]
    );
}

#[test]
fn monads_and_loops() {
    let found = one("structure Item where
  id : Nat
def load (n : Nat) : IO Item := load n
def all : IO (Array Item) := all
def run : IO Unit := do
  let i ← load 1
  use i.id
  for x in ← all do
    use x.id
  let items ← all
  for x in items do
    use x.id
  use (← load 2).id
");
    let found: Vec<_> = found.iter().filter(|l| l.contains("run")).collect();
    assert_eq!(
        found,
        [
            "10 run > all",
            "12 run > Item::id",
            "13 run > Item::id",
            "13 run > load",
            "6 run > load",
            "7 run > Item::id",
            "8 run > all",
            "9 run > Item::id",
        ]
    );
}

#[test]
fn notation_of_the_program() {
    let lib = "structure Poly (R : Type) where
  terms : Nat
scoped[Poly] notation:9000 R \"[X]\" => Poly R
namespace Poly
def degree (p : Poly R) : Nat := p.terms
end Poly
structure Real where
  cut : Nat
notation \"ℝ\" => Real
structure Hom (A B : Type) where
  map : Nat
infixr:25 \" →ₕ \" => Hom
notation:25 A \" ≃[\" R \"] \" B => Iso R A B
structure Iso (R A B : Type) extends A →ₕ B where
  inv : Nat
";
    let user = "import Lib
def q (x : ℝ) := x.cut
def f (g : ℝ →ₕ Nat) := g.map
def i (e : ℝ ≃[Nat] ℝ) := e.toHom.map + e.inv
def no (p : R[X]) := p.degree
open scoped Poly in
def yes (p : R[X]) := p.degree
theorem sorry_not_parsed : ⟪f ⊗⊗ q⟫ ≋ 〚f〛 := by frobnicate [f] ⟸ q
def after := f
";
    let sources = [("Lib.lean", lib), ("M.lean", user)];
    assert_eq!(
        all(&sources, "M.lean"),
        [
            "2 q > Lib.lean:Real",
            "2 q > Lib.lean:Real::cut",
            "3 f > Lib.lean:Hom::map",
            "3 f > Lib.lean:Real",
            "4 i > Lib.lean:Hom::map",
            "4 i > Lib.lean:Iso",
            "4 i > Lib.lean:Iso::inv",
            "4 i > Lib.lean:Real",
            "7 yes > Lib.lean:Poly::degree",
            // Unknown syntax does not end the command or hide the names in it.
            "8 sorry_not_parsed > M.lean:f",
            "8 sorry_not_parsed > M.lean:q",
            "9 after > M.lean:f",
        ]
    );
}

#[test]
fn declarations_that_attributes_make() {
    let sources = [
        (
            "Lib.lean",
            "@[to_additive]
theorem mul_one (a : Nat) : a = a := rfl
@[to_additive (attr := simp) add_swap
/-- Text -/]
theorem mul_swap : True := trivial
/-- Bot -/
@[to_dual /-- Attach `⊤` to a type. -/]
def WithBot (α : Type) := α
@[reassoc]
theorem step : True := trivial
@[simps]
def pair := (1, 2)
theorem add_zero : True := trivial
",
        ),
        (
            "M.lean",
            "import Lib
theorem t : True := by simp [add_zero, add_swap, step_assoc, pair_fst, step_other]
def u := WithTop Nat
",
        ),
    ];
    assert_eq!(
        all(&sources, "M.lean"),
        [
            // `add_zero` is written as well, so it is the one that the attribute would make.
            "2 t > Lib.lean:add_zero",
            "2 t > Lib.lean:mul_swap",
            "2 t > Lib.lean:pair",
            "2 t > Lib.lean:step",
            "3 u > Lib.lean:WithBot",
        ]
    );
}

#[test]
fn where_functions_mutual_blocks_and_order() {
    let found = one("def early := late
def late := early
mutual
def even (n : Nat) := odd n
def odd (n : Nat) := even n
end
def f (n : Nat) := go n
where
  go (k : Nat) := helper k
  helper (k : Nat) := late
def g := go 1
def h := let rec loop (n : Nat) := loop n; loop 1
theorem twice : True := trivial
nonrec theorem N.twice : True := twice
");
    assert_eq!(
        found,
        [
            "10 helper > late",
            "12 h > h::loop",
            "12 loop > h::loop",
            "14 twice > twice",
            "2 late > early",
            "4 even > odd",
            "5 odd > even",
            "7 f > f::go",
            "9 go > f::helper",
        ]
    );
}

#[test]
fn cases_of_a_proof_belong_to_what_is_split() {
    let found = one("inductive Expr where
  | leaf
  | app (f : Expr)
inductive Typed : Expr → Prop where
  | leaf : Typed .leaf
  | app : Typed f → Typed (.app f)
namespace Expr
theorem a (e : Expr) (h : Typed e) : True := by
  induction h with
  | leaf => trivial
  | app h ih => exact ih
theorem b (e : Expr) : True := by
  cases e with
  | leaf | app f => trivial
theorem c (e : Expr) : True := by
  induction e using other with
  | leaf => trivial
theorem d (e : Expr) : True :=
  match e with
  | leaf => trivial
  | app f => trivial
end Expr
");
    let cases: Vec<_> = found
        .iter()
        .filter(|l| l.contains("::leaf") || l.contains("::app"))
        .collect();
    assert_eq!(
        cases,
        [
            "10 a > Typed::leaf",
            "11 a > Typed::app",
            "14 b > Expr::app",
            "14 b > Expr::leaf",
            "20 d > Expr::leaf",
            "21 d > Expr::app",
        ]
    );
}

#[test]
fn types_that_are_members_of_a_value() {
    let found = one("structure Env where
def Env.Has (e : Env) (n : Nat) : Prop := True
theorem Env.Has.next {e : Env} (h : e.Has 1) : e.Has 2 := trivial
theorem use {e : Env} (h : e.Has 1) : True := h.next
theorem no (h : e.Has 1) : True := h.next
");
    assert_eq!(
        found,
        [
            "2 Has > Env",
            "3 next > Env",
            "3 next > Env::Has",
            "4 use > Env",
            "4 use > Env::Has",
            "4 use > Env::Has::next"
        ]
    );
}

#[test]
fn macros_that_name_a_type() {
    let found = one("structure Poly (R : Type) where
namespace Poly
scoped syntax:9000 term:max noWs \"[\" noWs &\"X\" noWs \"]\" : term
scoped macro_rules
  | `($R[X]) => `(Poly $R)
def degree (p : R[X]) : Nat := 0
theorem t (p : R[X]) : p.degree = 0 := rfl
end Poly
theorem t (p : R[X]) : p.degree = 0 := rfl
");
    assert_eq!(found, ["7 t > Poly::degree"]);
}

#[test]
fn text_after_doc_is_no_code() {
    let found = one("def page := 1
def cite := 2
#doc (Manual) \"Title\" =>
Every page isn't code.
```lean
def x := page
```
A page \\cite{a}.
");
    assert_eq!(found, ["6 x > page"]);
    assert_eq!(
        one("def cite := 2\ndef a := tex \\cite{x}\ndef b := s \\ cite\n"),
        ["3 b > cite"]
    );
}

#[test]
fn modules_with_one_name() {
    let files = [
        ("lib/Main/Part.lean", "def a := 1\n"),
        ("lib/Main.lean", "import Main.Part\n"),
        ("tests/Tests/Main.lean", "def a := 2\n"),
        ("tests/Tests/Use.lean", "import Main\ndef u := a\n"),
        ("tests/Tests.lean", "import Tests.Main\nimport Tests.Use\n"),
    ];
    assert_eq!(
        all(&files, "tests/Tests/Use.lean"),
        ["2 u > lib/Main/Part.lean:a"]
    );
}

#[test]
fn an_edit_changes_only_its_links() {
    let lib = |body: &str| format!("namespace A\n{body}\nend A\n");
    let user = ("M.lean", "import Lib\nopen A\ndef u := f\n");
    let links = |body: &str| all(&[("Lib.lean", &lib(body)), user], "M.lean");
    assert_eq!(links("def f := 1"), ["3 u > Lib.lean:A::f"]);
    assert_eq!(links("def g := 1"), [""; 0]);
    assert_eq!(
        links("theorem f : True := trivial"),
        ["3 u > Lib.lean:A::f"]
    );
    // Half of a declaration, as while typing.
    assert_eq!(
        links("def broken (x : Nat := (\ndef f := 1"),
        ["3 u > Lib.lean:A::f"]
    );
}

#[test]
fn a_clause_can_end_the_file() {
    let source = "def size (n : Nat) : Nat := n\ndef run : Nat → Nat\n  | 0 => 0\n  | _+1 => size fun _ => 1\ntermination_by n";
    assert_eq!(one(source), ["4 run > size"]);
}

#[test]
fn names_compare_with_a_node_without_a_copy() {
    let node = crate::value::json!({"qualifiedName":"A.B::c::d"});
    assert_eq!(super::full(&node).as_deref(), Some("A.B.c.d"));
    assert!(super::is_full(&node, "A.B.c.d"));
    for other in [
        "",
        "A.B.c",
        "A.B.c.d.e",
        "A.B.c.dd",
        "A.B::c::d",
        "A.B.cd",
        ".A.B.c.d",
    ] {
        assert!(!super::is_full(&node, other), "{other}");
    }
}
