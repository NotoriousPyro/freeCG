// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::dynamic::testing::{links, NONE};
use crate::{local::Extractor, value::Value};

const BRUSH: &str = "@interface Tool : NSObject\n- (void)clean;\n@end\n@implementation Tool\n- (void)clean {}\n@end\n@interface Brush : Tool\n@property (nonatomic) Tool *spare;\n+ (instancetype)brush;\n- (void)set:(int)x amount:(int)y;\n@end\n@implementation Brush\n+ (instancetype)brush { return nil; }\n- (void)set:(int)x amount:(int)y {}\n@end\n@interface Pen : NSObject\n- (void)set:(int)x amount:(int)y;\n@end\n@implementation Pen\n- (void)set:(int)x amount:(int)y {}\n@end\n";

fn calls(body: &str) -> Vec<String> {
    let user = format!("void run(Brush *b, Pen *p, id any) {{\n{body}\n}}\n");
    let found = links("calls", &[("Brush.m", BRUSH), ("run.m", &user)]);
    found
        .iter()
        .filter_map(|l| l.strip_prefix("run.m:2 "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_receiver_type_selects_the_class() {
    assert_eq!(
        calls("[b set:1 amount:2];"),
        ["b.set:amount: > Brush.m Brush::set:amount:"]
    );
    assert_eq!(
        calls("[p set:1 amount:2];"),
        ["p.set:amount: > Brush.m Pen::set:amount:"]
    );
    assert_eq!(calls("[b clean];"), ["b.clean > Brush.m Tool::clean"]);
    assert_eq!(calls("[b.spare clean];").len(), 1);
    assert_eq!(calls("[[Brush brush] clean];").len(), 2);
}

#[test]
fn selectors_need_all_labels_and_a_known_receiver() {
    for body in [
        "[b set:1];",
        "[any set:1 amount:2];",
        "[other clean];",
        "[Brush clean];",
        "[p clean];",
        "[b description];",
    ] {
        assert_eq!(calls(body), NONE, "{body}");
    }
}

#[test]
fn a_parameter_type_is_one_link_of_its_function() {
    let user = "void run(Brush *b) {}\n";
    let found = links("references", &[("Brush.m", BRUSH), ("run.m", user)]);
    let own = found.iter().filter(|l| l.starts_with("run.m"));
    assert_eq!(own.collect::<Vec<_>>(), ["run.m:1 Brush > Brush.m Brush"]);
}

#[test]
fn super_categories_and_macros() {
    let source = "#define same(x) equal(x)\n@interface A : NSObject\n@end\n@implementation A\n- (void)go {}\n@end\n@interface B : A\n@end\n@implementation B\n- (void)go { [super go]; [self extra]; }\n@end\n@implementation B (More)\n- (void)extra {}\n- (A *(^)(int))same { return nil; }\n- (void)use { self.same(1); }\n@end\n";
    assert_eq!(
        links("calls", &[("a.m", source)]),
        ["a.m:10 extra > a.m B::extra", "a.m:10 go > a.m A::go"]
    );
    // A category of a library class is not that class.
    let view = "@interface UIView (Mine)\n@end\n@implementation UIView (Mine)\n@end\nvoid run(UIView *v) {}\n";
    assert_eq!(links("references", &[("v.m", view)]), NONE);
}

#[test]
fn a_property_declared_twice_is_the_first_one() {
    let twice = "@interface Tool : NSObject\n@property Tool *next;\n@property Tool *next;\n- (void)use:(Tool *)t;\n@end\n@implementation Tool\n- (Tool *)next { return nil; }\n@end\n";
    let user = "void run(Tool *t) {\n[t use:t.next];\n}\n";
    let sources = [("Tool.m", twice), ("run.m", user)];
    // Each run has maps with another order.
    for _ in 0..12 {
        let extract = |(path, source): (&str, &str)| {
            let data = Extractor::Native.extract_for_resolution(path, "objc", source);
            (path.to_owned(), data.unwrap())
        };
        let files: super::super::Files = sources.into_iter().map(extract).collect();
        let edges = super::super::resolve(&files).edges;
        let line = |id: &Value| {
            let mut all = files.values().flat_map(super::super::nodes);
            let node = all.find(|n| n["id"] == *id && n["kind"] == "property");
            node.map(|n| n["startLine"].as_u64())
        };
        let used = edges
            .iter()
            .filter(|e| e["line"] == 2 && e["kind"] != "contains");
        let lines: Vec<_> = used.filter_map(|e| line(&e["target"])).collect();
        assert_eq!(lines, [Some(2)]);
    }
}
