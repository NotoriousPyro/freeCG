// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! SwiftUI and UIKit declarations, Vapor routes and `@objc` selectors.
use super::{js, re, units, Found, Source, Spec};
use crate::value::{json, Value};
use std::collections::BTreeMap;

fn declarations(
    src: &Source<'_>,
    out: &mut Found,
    pattern: &regex::Regex,
    prefix: &str,
    kind: &str,
) {
    for found in pattern.captures_iter(&src.text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        out.node(
            src,
            Spec {
                prefix,
                parts: &[src.path, &found[1], &line.to_string()],
                kind,
                name: &found[1],
                qualified: &format!("{}::{}", src.path, &found[1]),
                line,
                end: units(all.as_str()),
                language: "swift",
            },
        );
    }
}

fn segments(text: &str) -> String {
    re!(r#""([^"]*)""#)
        .captures_iter(text)
        .map(|c| format!("/{}", &c[1]))
        .collect()
}

/// The one type this file gives a variable, if it gives any.
fn declared_type(text: &str, name: &str) -> Option<String> {
    let mut types = js(&format!(
        r"\b{name}\s*(?::\s*([A-Z]\w*)|=\s*(?:try\s+)?([A-Z]\w*)\s*\()"
    ))
    .captures_iter(text)
    .filter_map(|c| c.get(1).or(c.get(2)).map(|m| m.as_str().to_owned()))
    .collect::<Vec<_>>();
    types.dedup();
    (types.len() == 1).then(|| types.remove(0))
}

fn vapor(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let mut groups: BTreeMap<String, String> = BTreeMap::new();
    let grouped = re!(r"\blet\s+(\w+)\s*=\s*(\w+)\.grouped\s*\(([^)]*)\)");
    for c in grouped.captures_iter(text) {
        let base = groups.get(&c[2]).cloned().unwrap_or_default();
        groups.insert(c[1].into(), base + &segments(&c[3]));
    }
    let closures = re!(r"\b(\w+)\.group\s*\(([^)]*)\)\s*\{\s*(\w+)\s+in");
    for c in closures.captures_iter(text) {
        let base = groups.get(&c[1]).cloned().unwrap_or_default();
        groups.insert(c[3].into(), base + &segments(&c[2]));
    }
    let routes = re!(
        r"\b(\w+)\.(get|post|put|patch|delete|head|options)\s*\(\s*((?:[^,()]+,\s*)*)use:\s*([A-Za-z_][\w.]*)"
    );
    for found in routes.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let mut path = groups.get(&found[1]).cloned().unwrap_or_default() + &segments(&found[3]);
        if path.is_empty() {
            path = "/".into();
        }
        let method = found[2].to_uppercase();
        let id = out.route(src, "swift", (&method, &path), line, units(all.as_str()));
        out.frameworks.insert("vapor");
        let expr = &found[4];
        let Some(name) = expr.rsplit('.').next().filter(|n| !n.is_empty()) else {
            continue;
        };
        let mut hint = json!({"expr": expr});
        if let Some((root, _)) = expr.split_once('.').filter(|(root, _)| *root != "self") {
            hint["type"] = if root.starts_with(|c: char| c.is_ascii_uppercase()) {
                root.into()
            } else {
                declared_type(text, root).map_or(Value::Null, Value::from)
            };
        }
        out.site("vapor", &id, ("references", name), line, hint);
    }
}

/// Selectors that `@objc` exposes, by the rules in swift-objc-bridge.ts. The
/// attribute must sit on the declaration, not merely within three lines of it.
fn selectors(src: &Source<'_>) -> Vec<Value> {
    let lines: Vec<_> = src.text.split('\n').collect();
    let mut exposed = Vec::new();
    for node in src.nodes.iter().filter(|n| n["kind"] == "method") {
        let (Some(name), Some(start)) = (node["name"].as_str(), node["startLine"].as_u64()) else {
            continue;
        };
        let mut from = start as usize - 1;
        while from > 0
            && lines[from - 1].trim_start().starts_with('@')
            && !lines[from - 1].contains("func ")
        {
            from -= 1;
        }
        if !lines[from..start as usize]
            .iter()
            .any(|l| l.contains("@objc"))
        {
            continue;
        }
        let end = (start as usize + 8).min(lines.len());
        let text = lines[from..end].join("\n");
        let declaration = js(&format!(
            r"(?s)^(.*?)\bfunc\s+{}\s*(?:<[^>]*>)?\s*\(([^)]*)",
            regex::escape(name)
        ));
        let Some(found) = declaration.captures(&text) else {
            continue;
        };
        let head = &found[1];
        if !re!(r"@objc\b").is_match(head) || re!(r"@nonobjc\b").is_match(head) {
            continue;
        }
        let custom = re!(r"@objc\s*\(\s*([^)\s]+)\s*\)").captures(head);
        let selector = custom.map_or_else(
            || {
                let mut selector = name.to_owned();
                for (i, part) in found[2].split(',').enumerate() {
                    let Some(label) = part.split([':', ' ']).find(|w| !w.is_empty()) else {
                        continue;
                    };
                    let label = if label == "_" { "" } else { label };
                    if i == 0 && !label.is_empty() {
                        let mut chars = label.chars();
                        let first = chars.next().map(|c| c.to_uppercase().to_string());
                        selector.push_str("With");
                        selector.push_str(&first.unwrap_or_default());
                        selector.push_str(chars.as_str());
                    } else if i > 0 {
                        selector.push_str(label);
                    }
                    selector.push(':');
                }
                selector
            },
            |c| c[1].to_owned(),
        );
        exposed.push(json!([selector, node["id"]]));
    }
    exposed
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let imports = |module: &str| {
        text.lines().any(|line| {
            line.trim_start()
                .trim_start_matches("@testable ")
                .strip_prefix("import ")
                .is_some_and(|m| m.trim() == module)
        })
    };
    if imports("SwiftUI") {
        // `ViewModifier` is not a `View`. The reference stops at the prefix.
        let views = re!(r"struct\s+(\w+)\s*:\s*(?:\w+\s*,\s*)*View\b");
        declarations(src, out, views, "view", "component");
        let apps = re!(r"@main\s+struct\s+(\w+)\s*:\s*App\b");
        declarations(src, out, apps, "app", "class");
        out.frameworks.insert("swiftui");
    }
    if imports("UIKit") || text.contains("UIViewController") || text.contains("UIView") {
        let controllers = re!(r"class\s+(\w+)\s*:\s*(?:\w+\s*,\s*)*UIViewController\b");
        declarations(src, out, controllers, "viewcontroller", "class");
        let views = re!(r"class\s+(\w+)\s*:\s*(?:\w+\s*,\s*)*UIView[^0-9A-Za-z_]");
        declarations(src, out, views, "uiview", "class");
        out.frameworks.insert("uikit");
    }
    if imports("Vapor") {
        vapor(src, out);
        out.frameworks.insert("vapor");
    }
    if text.contains("@objc") {
        let exposed = selectors(src);
        if !exposed.is_empty() {
            out.hints.insert("selectors".into(), exposed.into());
        }
    }
}
