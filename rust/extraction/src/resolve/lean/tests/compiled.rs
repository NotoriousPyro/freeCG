// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Invented `.ilean` files with the links that they add.
use super::super::super::uses::tests::{index, lean, links as linked};
use crate::lean::compiled::add;

/// `x` has no written type, and `f` is declared twice.
const SHAPE: &str = "namespace One\ndef f := 1\nend One\nnamespace Two\ndef f := 2\nstructure Box where\n  side : Nat\nend Two\n";
const USE: &str = "import Shape\ndef a (x) := x.side\ndef «odd name» := 1\ndef b := «odd name» + List.length []\ndef c : Two.Box := /- side -/ ⟨a 𝔸⟩\n";

fn at(source: &str, line: usize, text: &str) -> [usize; 4] {
    let line_text = source.lines().nth(line).unwrap();
    let units = |text: &str| text.encode_utf16().count();
    let from = units(&line_text[..line_text.rfind(text).unwrap()]);
    [line, from, line, from + units(text)]
}

fn links(
    source: &str,
    version: u32,
    uses: &[(&str, &str, [usize; 4])],
    check: bool,
) -> Option<Vec<String>> {
    let mut list = Vec::new();
    let mut map = serde_json::Map::new();
    for (module, name, place) in uses {
        let found = serde_json::json!({"definition": null, "usages": [place]});
        list.extend([serde_json::json!([0, module, name]), found.clone()]);
        map.insert(format!(r#"{{"c":{{"m":"{module}","n":"{name}"}}}}"#), found);
    }
    let references = match version {
        5 => map.into(),
        _ => serde_json::Value::from(list),
    };
    let ilean = serde_json::json!({"version": version, "module": "Use", "references": references});
    let files = [("Shape.lean", SHAPE), ("Use.lean", source)];
    let mut files = index(&files);
    let mut file = lean("Use.lean", source);
    let fits = add(&mut file, source, ilean.to_string().as_bytes(), check);
    files.insert("Use.lean".into(), file);
    let found = linked(&files, "Use.lean");
    fits.then(|| found.iter().map(|l| l.replace("Use.lean:", "")).collect())
}

#[test]
fn uses_become_links() {
    let uses = [
        ("Shape", "Two.Box.side", at(USE, 1, "side")),
        ("Use", "«odd name»", at(USE, 3, "«odd name»")),
        ("Init.Prelude", "List.length", at(USE, 3, "List.length")),
        ("Shape", "Two.Box", at(USE, 4, "Two.Box")),
        ("Use", "a", at(USE, 4, "a")),
    ];
    let expected = [
        "2 a > Shape.lean:Two::Box::side",
        "4 b > odd name",
        "5 c > Shape.lean:Two::Box",
        "5 c > a",
    ];
    for version in [5, 6] {
        for check in [false, true] {
            assert_eq!(
                links(USE, version, &uses, check).unwrap(),
                expected,
                "{version}"
            );
        }
    }
    for version in [4, 7] {
        assert_eq!(links(USE, version, &uses, false), None);
    }
}

#[test]
fn what_the_compiler_says_goes_before_our_own_way() {
    // Two meanings of one place are none, and a place in a comment is no use.
    let source = "import Shape\nopen One\ndef a := f\n-- f\n";
    let own = links(source, 6, &[], false).unwrap();
    assert_eq!(own, ["3 a > Shape.lean:One::f"]);
    let two = ("Shape", "Two.f", at(source, 2, "f"));
    assert_eq!(
        links(source, 6, &[two], false).unwrap(),
        ["3 a > Shape.lean:Two::f"]
    );
    let one = ("Shape", "One.f", at(source, 2, "f"));
    assert_eq!(links(source, 6, &[one, two], false).unwrap(), [""; 0]);
    let comment = ("Shape", "Two.f", at(source, 3, "f"));
    assert_eq!(links(source, 6, &[comment], false).unwrap(), own);
    let gone = ("Shape", "Two.g", at(source, 2, "f"));
    assert_eq!(links(source, 6, &[gone], false).unwrap(), [""; 0]);
    // A library of the compiler is not in the project.
    let core = ("Init.Core", "One.f", at(source, 2, "f"));
    assert_eq!(links(source, 6, &[core], false).unwrap(), [""; 0]);
}

#[test]
fn places_show_another_source() {
    let use_side = |place| [("Shape", "Two.Box.side", place)];
    assert!(links(USE, 6, &use_side(at(USE, 1, "side")), true).is_some());
    for place in [
        [1, 16, 1, 19],
        [1, 17, 1, 22],
        [1, 13, 1, 99],
        [40, 0, 40, 4],
        [4, 33, 4, 34],
    ] {
        assert_eq!(links(USE, 6, &use_side(place), true), None, "{place:?}");
    }
}
