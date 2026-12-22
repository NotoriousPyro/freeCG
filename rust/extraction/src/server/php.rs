// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Laravel routes, Drupal routing files and Drupal hook implementations.
use super::{re, units, Found, Source, Spec};
use crate::value::{json, Value};

pub(super) fn laravel(path: &str, source: &str) -> bool {
    !source.contains("think\\")
        && (source.contains("Illuminate\\") || format!("/{path}").contains("/routes/"))
}

/// `Class@method` or `Class`, with the class exactly as the file writes it.
fn handler(expr: &str) -> Option<(String, Value)> {
    let expr = expr.trim();
    let tuple = re!(r#"^\[\s*([A-Za-z_\\][\w\\]*)::class\s*,\s*['"]([^'"]+)['"]\s*\]"#);
    let text = re!(r#"^['"]([^'"@]+)@([^'"]+)['"]$"#);
    let short = |class: &str| class.rsplit('\\').next().unwrap_or_default().to_owned();
    for (pattern, literal) in [(tuple, false), (text, true)] {
        if let Some(c) = pattern.captures(expr) {
            let hint = json!({"class": &c[1], "method": &c[2], "literal": literal});
            return Some((format!("{}@{}", short(&c[1]), &c[2]), hint));
        }
    }
    let class = re!(r"^([A-Za-z_\\][\w\\]*)::class").captures(expr)?;
    Some((short(&class[1]), json!({"class": &class[1]})))
}

pub(super) fn routes(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let verbs = re!(
        r#"Route::(get|post|put|patch|delete|options|any)\s*\(\s*['"]([^'"]+)['"]\s*,\s*([^)]+)\)"#
    );
    for found in verbs.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let method = found[1].to_uppercase();
        let route = (method.as_str(), &found[2]);
        let id = out.route(src, "php", route, line, units(all.as_str()));
        if let Some((name, hint)) = handler(&found[3]) {
            out.site("laravel", &id, ("references", &name), line, hint);
        }
    }
    let resources =
        re!(r#"Route::(resource|apiResource)\s*\(\s*['"]([^'"]+)['"]\s*(?:,\s*([^)]+))?\)"#);
    for found in resources.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let name = &found[2];
        let id = out.node(
            src,
            Spec {
                prefix: "route",
                parts: &[src.path, &line.to_string(), "RESOURCE", name],
                kind: "route",
                name: &format!("resource:{name}"),
                qualified: &format!("{}::route:{name}", src.path),
                line,
                end: units(all.as_str()),
                language: "php",
            },
        );
        if let Some((name, hint)) = found.get(3).and_then(|m| handler(m.as_str())) {
            out.site("laravel", &id, ("imports", &name), line, hint);
        }
    }
    out.frameworks.insert("laravel");
}

pub(super) fn routing(src: &Source<'_>, out: &mut Found) {
    struct Route<'t> {
        name: &'t str,
        line: usize,
        path: Option<&'t str>,
        handlers: Vec<&'t str>,
        methods: Vec<String>,
    }
    let mut routes: Vec<Route<'_>> = Vec::new();
    for (i, line) in src.raw.split('\n').enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if re!(r"^\S.*:\s*$").is_match(line) {
            routes.push(Route {
                name: trimmed[..trimmed.len() - 1].trim(),
                line: i + 1,
                path: None,
                handlers: Vec::new(),
                methods: Vec::new(),
            });
            continue;
        }
        let Some(route) = routes.last_mut() else {
            continue;
        };
        let value = re!(
            r##"^(path|_controller|_form|_entity_form|_entity_list|_entity_view):\s*['"]?([^'"#\n]+?)['"]?\s*(?:#.*)?$"##
        );
        if let Some(found) = value.captures(trimmed) {
            let text = found.get(2).unwrap().as_str().trim();
            if &found[1] == "path" {
                route.path = Some(text);
            } else {
                route.handlers.push(text);
            }
        } else if let Some(found) = re!(r"^methods:\s*\[([^\]]+)\]").captures(trimmed) {
            route.methods = found[1]
                .split(',')
                .map(|m| m.trim().to_uppercase())
                .filter(|m| !m.is_empty())
                .collect();
        }
    }
    for route in routes {
        let Some(path) = route.path else {
            continue;
        };
        let mut name = path.to_owned();
        if !route.methods.is_empty() {
            name.push_str(&format!(" [{}]", route.methods.join(",")));
        }
        let id = out.node(
            src,
            Spec {
                prefix: "route",
                parts: &[src.path, &route.line.to_string(), path],
                kind: "route",
                name: &name,
                qualified: &format!("{}::{}", src.path, route.name),
                line: route.line,
                end: 0,
                language: "yaml",
            },
        );
        for handler in route.handlers {
            out.site(
                "drupal",
                &id,
                ("references", handler),
                route.line,
                Value::Null,
            );
        }
    }
}

/// `Implements hook_X().` in the docblock of a function, or a function named
/// after its module. The second form is only a hook if `hook_X` is declared.
pub(super) fn hooks(src: &Source<'_>, out: &mut Found) {
    let (stem, extension) = src
        .path
        .rsplit('/')
        .next()
        .and_then(|base| base.rsplit_once('.'))
        .unwrap_or_default();
    let module = matches!(extension, "module" | "install" | "theme" | "inc");
    if !module && !src.raw.contains("Implements hook_") {
        return;
    }
    let mut hooks = std::collections::BTreeMap::new();
    let mut rest = 0;
    while let Some(start) = src.raw[rest..].find("/**").map(|i| rest + i) {
        let Some(end) = src.raw[start..].find("*/").map(|i| start + i + 2) else {
            break;
        };
        rest = end;
        let hook = re!(r"(?:@|\*\s+)Implements\s+(hook_\w+)\s*\(\)").captures(&src.raw[start..end]);
        let function = re!(r"^\s*?\n\s*function\s+(\w+)\s*\(").captures(&src.raw[end..]);
        if let (Some(hook), Some(function)) = (hook, function) {
            hooks.insert(function.get(1).unwrap().as_str(), hook[1].to_owned());
        }
    }
    for node in src.nodes.iter().filter(|n| n["kind"] == "function") {
        let (Some(id), Some(name), Some(line)) = (
            node["id"].as_str(),
            node["name"].as_str(),
            node["startLine"].as_u64(),
        ) else {
            continue;
        };
        let guess = || {
            let suffix = name.strip_prefix(stem)?.strip_prefix('_')?;
            (module && !suffix.is_empty()).then(|| format!("hook_{suffix}"))
        };
        if let Some(hook) = hooks.get(name).cloned().or_else(guess) {
            out.site(
                "drupal",
                id,
                ("references", &hook),
                line as usize,
                Value::Null,
            );
        }
    }
}
