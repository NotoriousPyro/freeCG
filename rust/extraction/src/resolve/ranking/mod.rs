// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Exact-name ranking after language-family, import and lexical filtering.

use crate::value::Value;

// Keep persistent graph semantics independent of the launching shell.
pub(super) const AMBIGUOUS_LIMIT: usize = 500;

pub(super) fn proximity(path: &str, other: &str) -> i32 {
    let mut left = path.split('/');
    let mut right = other.split('/');
    left.next_back();
    right.next_back();
    let shared = left.zip(right).take(6).take_while(|(a, b)| a == b).count();
    (shared as i32 * 15).min(80)
}

fn kind_bonus(reference: &str, kind: &str) -> i32 {
    match (reference, kind) {
        ("calls" | "decorates", "function" | "method")
        | ("instantiates" | "extends" | "implements", "class" | "struct" | "interface")
        | ("extends" | "implements", "trait" | "protocol" | "enum") => 25,
        ("decorates", "class" | "interface") => 15,
        _ => 0,
    }
}

/// Preserve lookup order. The TypeScript matcher keeps the first equal score.
pub(super) fn choose<'a>(
    path: &str,
    language: &str,
    site: &Value,
    candidates: &[&'a Value],
) -> Option<(&'a Value, f64)> {
    match candidates {
        [] => return None,
        &[only] => {
            let same = only["language"].as_str()? == language;
            return Some((only, if same { 0.9 } else { 0.5 }));
        }
        _ if candidates.len() > AMBIGUOUS_LIMIT => return None,
        _ => {}
    }

    let reference = site["referenceKind"].as_str()?;
    let has_same_language = candidates.iter().any(|node| node["language"] == language);
    let mut best = None;
    let mut best_score = -1.0;
    for &node in candidates {
        let same = node["language"].as_str()? == language;
        if has_same_language && !same {
            continue;
        }
        let target = node["filePath"].as_str()?;
        let near = proximity(path, target);
        let mut score = if same { 50 } else { -80 };
        score += near + kind_bonus(reference, node["kind"].as_str()?);
        if node["isExported"] == true {
            score += 10;
        }
        let mut score = f64::from(score);
        if path == target {
            score += 100.0;
            if let Some(start) = node["startLine"].as_f64().filter(|&n| n != 0.0) {
                let distance = (start - site["line"].as_f64()?).abs();
                score += (20.0 - distance / 10.0).max(0.0);
            }
        }
        if score > best_score {
            best_score = score;
            best = Some((node, if near >= 30 { 0.7 } else { 0.4 }));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    fn node(path: &str, language: &str, kind: &str) -> Value {
        json!({"filePath":path, "language":language, "kind":kind})
    }

    #[test]
    fn unique_and_cross_language_scores() {
        fn pick<'a>(nodes: &[&'a Value]) -> Option<(&'a Value, f64)> {
            let site = json!({"referenceKind":"calls"});
            choose("a/b/c/d/e/f/site.ts", "typescript", &site, nodes)
        }
        let local = node("x.ts", "typescript", "class");
        let far = node("x.js", "javascript", "function");
        let near = node("a/b/c/d/e/f/y.js", "javascript", "class");
        assert_eq!(pick(&[]), None);
        assert_eq!(pick(&[&local]), Some((&local, 0.9)));
        assert_eq!(pick(&[&far]), Some((&far, 0.5)));
        assert_eq!(pick(&[&far, &far]), None);
        // Six directories give 80 points, exactly cancelling the penalty.
        assert_eq!(pick(&[&far, &near]), Some((&near, 0.7)));
        assert_eq!(pick(&[&near, &local]), Some((&local, 0.4)));
    }

    #[test]
    fn same_file_line_distance_and_stable_ties() {
        fn pick<'a>(nodes: &[&'a Value]) -> Option<(&'a Value, f64)> {
            let site = json!({"referenceKind":"calls", "line":20});
            choose("x.ts", "typescript", &site, nodes)
        }
        let mut a = node("x.ts", "typescript", "method");
        let mut b = a.clone();
        a["startLine"] = json!(18);
        b["startLine"] = json!(21);
        // Even a same-file winner at the root gets low proximity confidence.
        assert_eq!(pick(&[&a, &b]), Some((&b, 0.4)));
        let mut c = b.clone();
        c["startLine"] = json!(19);
        assert_eq!(pick(&[&c, &b]), Some((&c, 0.4)));
        assert_eq!(pick(&[&b, &c]), Some((&b, 0.4)));
    }

    #[test]
    fn kind_and_export_bonuses_compete_with_proximity() {
        let mut class = node("src/base.ts", "typescript", "class");
        class["isExported"] = json!(true);
        let function = node("src/lib/f.ts", "typescript", "function");
        let pick = |kind: &str| {
            choose(
                "src/lib/site.ts",
                "typescript",
                &json!({"referenceKind":kind}),
                &[&function, &class],
            )
        };
        for kind in ["calls", "decorates", "references"] {
            assert_eq!(pick(kind), Some((&function, 0.7)));
        }
        for kind in ["instantiates", "extends", "implements"] {
            assert_eq!(pick(kind), Some((&class, 0.4)));
        }
        let mut exported = function.clone();
        exported["isExported"] = json!(true);
        assert_eq!(
            choose(
                "src/lib/site.ts",
                "typescript",
                &json!({"referenceKind":"calls"}),
                &[&function, &exported],
            ),
            Some((&exported, 0.7))
        );
        assert_eq!(proximity("a/b/c/d/e/f/g/x", "a/b/c/d/e/f/g/y"), 80);
    }
}
