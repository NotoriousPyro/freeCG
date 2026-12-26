// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Threads find what one thread finds, also in types that need each other.

use super::{engine_with, uses::tests::index, Engine};

const COUNT: usize = 90;

/// `kinds` declares pair `~` of types that need each other, after `start`. Every file
/// uses one pair, first by one name and in later files by the other. `@` is the number
/// of the file.
fn check(
    engine: Engine,
    end: &'static str,
    start: &'static str,
    pair: &'static str,
    uses: [&'static str; 2],
) {
    // Tests have small stacks.
    let run = move || compare(engine, end, start, pair, uses);
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(run);
    thread.unwrap().join().unwrap();
}

fn compare(engine: Engine, end: &str, start: &str, pair: &str, uses: [&str; 2]) {
    let pairs = COUNT / 2;
    let kinds = (0..pairs).map(|i| pair.replace('~', &i.to_string()));
    let mut files = vec![(
        format!("kinds.{end}"),
        start.to_owned() + &kinds.collect::<String>(),
    )];
    if end == "go" {
        files.push(("go.mod".into(), "module x\n".into()));
    }
    for at in 0..COUNT {
        let (number, later) = (at % pairs, at / pairs);
        let source = uses[(number + later) % 2]
            .replace('~', &number.to_string())
            .replace('@', &at.to_string());
        let end = if end == "hpp" { "cpp" } else { end };
        files.push((format!("use{at:03}.{end}"), source));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let files = index(&files);
    let threads = engine_with(&files, engine, false);
    assert_eq!(threads, engine_with(&files, engine, true));
    let step = |link: &super::Link| {
        let target = files.values().flat_map(super::nodes);
        let mut target = target.filter(|n| n["id"] == link.target);
        let name = target.next().unwrap()["name"].as_str().unwrap();
        name.to_lowercase().contains("step")
    };
    for (at, links) in threads.iter().enumerate().skip(1) {
        assert!(links.iter().any(step), "file {at} of {end}: {links:?}");
    }
}

#[test]
fn go() {
    check(
        Engine::Go,
        "go",
        "package x\ntype S struct{}\nfunc (s S) Step() {}\n",
        "type A~ struct{ B *B~; S S }\ntype B~ struct{ A *A~; S S }\n",
        [
            "package x\nfunc run@(x A~) { x.B.A.S.Step(); x.B.S.Step() }\n",
            "package x\nfunc run@(x B~) { x.A.B.S.Step(); x.A.S.Step() }\n",
        ],
    );
}

#[test]
fn csharp() {
    check(
        Engine::CSharp,
        "cs",
        "public class S { public void Step() {} }\n",
        "public class A~ { public S s; public B~ Go() { return null; } }\npublic class B~ { public S s; public A~ Go() { return null; } }\n",
        [
            "class Use@ { void Run(A~ x) { x.Go().Go().s.Step(); var y = z; var z = y; y.Step(); } }\n",
            "class Use@ { void Run(B~ x) { x.Go().Go().s.Step(); var y = z; var z = y; z.Step(); } }\n",
        ],
    );
}

#[test]
fn dart() {
    check(
        Engine::Dart,
        "dart",
        "class S { void step() {} }\n",
        "class A~ { S s = S(); B~ go() => B~(); }\nclass B~ { S s = S(); A~ go() => A~(); }\nfinal va~ = [vb~, S()];\nfinal vb~ = [va~, S()];\n",
        [
            "import 'kinds.dart';\nvoid run(A~ x) { x.go().go().s.step(); va#[1].step(); }\n",
            "import 'kinds.dart';\nvoid run(B~ x) { x.go().go().s.step(); vb#[1].step(); }\n",
        ],
    );
}

#[test]
fn swift() {
    check(
        Engine::Swift,
        "swift",
        "class S { func step() {} }\n",
        "class A~ { var s = S()\n func go() -> B~ { return B~() } }\nclass B~ { var s = S()\n func go() -> A~ { return A~() } }\nlet va~ = (vb~, S())\nlet vb~ = (va~, S())\n",
        [
            "func run@(x: A~) { x.go().go().s.step(); va~.0.1.step() }\n",
            "func run@(x: B~) { x.go().go().s.step(); vb~.0.1.step() }\n",
        ],
    );
}

#[test]
fn vbnet() {
    check(
        Engine::Basic,
        "vb",
        "Public Class S\n Public Sub [Step]()\n End Sub\nEnd Class\n",
        "Public Class A~\n Public T As S\n Public Function Go() As B~\n End Function\nEnd Class\nPublic Class B~\n Public T As S\n Public Function Go() As A~\n End Function\nEnd Class\n",
        [
            "Class Use@\n Sub Run(x As A~)\n  x.Go().Go().T.Step()\n  Dim y = z\n  Dim z = y\n  y.Step()\n End Sub\nEnd Class\n",
            "Class Use@\n Sub Run(x As B~)\n  x.Go().Go().T.Step()\n  Dim y = z\n  Dim z = y\n  z.Step()\n End Sub\nEnd Class\n",
        ],
    );
}

#[test]
fn php() {
    check(
        Engine::Php,
        "php",
        "<?php\nclass S { function step() {} }\n",
        "class A~ { public S $s; private $b; function __construct() { $this->b = new B~(); } }\nclass B~ { public S $s; private $a; function __construct() { $this->a = new A~(); } }\n",
        [
            "<?php\nfunction run@(A~ $x) { $x->b->a->s->step(); $x->b->s->step(); }\n",
            "<?php\nfunction run@(B~ $x) { $x->a->b->s->step(); $x->a->s->step(); }\n",
        ],
    );
}

#[test]
fn cpp() {
    check(
        Engine::Cc,
        "hpp",
        "struct Sam { void step() {} };\n",
        "struct Ann~ { Sam s; struct Bob~ *go() { return 0; } };\nstruct Bob~ { Sam s; Ann~ *go() { return 0; } };\ntypedef BobToo~ AnnToo~;\ntypedef AnnToo~ BobToo~;\nextern AnnToo~ va~;\nextern BobToo~ vb~;\n",
        [
            "#include \"kinds.hpp\"\ninline void run@(Ann~ *x) { x->go()->go()->s.step(); va~.step(); }\n",
            "#include \"kinds.hpp\"\ninline void run@(Bob~ *x) { x->go()->go()->s.step(); vb~.step(); }\n",
        ],
    );
}

#[test]
fn objc() {
    check(
        Engine::ObjC,
        "m",
        "@interface S : NSObject\n- (void)step;\n@end\n@implementation S\n- (void)step {}\n@end\n",
        "@interface A~ : S\n- (B~ *)go;\n@end\n@implementation A~\n- (B~ *)go { return 0; }\n@end\n@interface B~ : S\n- (A~ *)go;\n@end\n@implementation B~\n- (A~ *)go { return 0; }\n@end\n",
        [
            "void run@(A~ *x) { [[[x go] go] step]; }\n",
            "void run@(B~ *x) { [[[x go] go] step]; }\n",
        ],
    );
}

/// Source that is being written can hold variables that stand for each other.
#[test]
fn variables_in_a_circle_have_no_type() {
    for (engine, path, source) in [
        (
            Engine::Go,
            "a.go",
            "package x\nvar A = B\nvar B = A\nvar C = C\nfunc f() { A.Step(); C.Step(); g() }\nfunc g() {}\n",
        ),
        (
            Engine::Swift,
            "a.swift",
            "let a = b\nlet b = a\nlet c = c\nfunc f() { a.step(); c.step(); g() }\nfunc g() {}\n",
        ),
        (
            Engine::Dart,
            "a.dart",
            "var a = b;\nvar b = a;\nvar c = c;\nvoid f() { a.step(); c.step(); g(); }\nvoid g() {}\n",
        ),
    ] {
        let files = index(&[(path, source)]);
        let links = engine_with(&files, engine, true);
        let target = |link: &super::Link| link.target.to_string();
        let found: Vec<_> = links.iter().flatten().map(target).collect();
        assert!(!found.is_empty(), "{path}");
    }
}

#[test]
fn python() {
    check(
        Engine::Python,
        "py",
        "class S:\n    def step(self):\n        pass\n\n",
        "class A~:\n    def __init__(self):\n        self.b = B~()\n        self.s = S()\n\nclass B~:\n    def __init__(self):\n        self.a = A~()\n        self.s = S()\n\n",
        [
            "from kinds import A~\ndef run@(x: A~):\n    x.b.a.s.step()\n    x.b.s.step()\n",
            "from kinds import B~\ndef run@(x: B~):\n    x.a.b.s.step()\n    x.a.s.step()\n",
        ],
    );
}
