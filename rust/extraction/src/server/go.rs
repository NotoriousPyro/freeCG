// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Gin, Echo, Fiber, Chi and net/http registrations, and GoFrame metadata.
use super::{js, re, units, Found, Source, Spec};
use crate::value::{json, Value};
use std::collections::BTreeMap;

/// What the enclosing function says about a variable: `{"type": "pkg.T"}`,
/// `{"call": "pkg.New"}`, or null when its assignments disagree.
fn owner(function: &str, name: &str) -> Option<Value> {
    let assigned = js(&format!(
        r"\b{name}\s*(?:,\s*\w+\s*)*:?=\s*(&?)\s*([A-Za-z_][\w.]*)\s*([({{]?)"
    ));
    let mut found: Vec<Value> = assigned
        .captures_iter(function)
        .map(|c| match (&c[1], &c[3]) {
            ("&", _) | (_, "{") => json!({"type": &c[2]}),
            (_, "(") => json!({"call": &c[2]}),
            _ => Value::Null,
        })
        .collect();
    let typed = js(&format!(
        r"(?:\bvar\s+|[(,]\s*){name}(?:\s*,\s*\w+)*\s+\*?([A-Za-z_][\w.]*)"
    ));
    found.extend(
        typed
            .captures_iter(function)
            .map(|c| json!({"type": &c[1]})),
    );
    let first = found.first()?.clone();
    Some(if found.iter().all(|v| *v == first) {
        first
    } else {
        Value::Null
    })
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let mut owners: BTreeMap<(usize, String), Option<Value>> = BTreeMap::new();
    let calls = re!(
        r#"\b\w+\.(GET|POST|PUT|PATCH|DELETE|OPTIONS|HEAD|Get|Post|Put|Patch|Delete|Handle|HandleFunc)\s*\(\s*"([^"]+)"\s*,\s*([^)]+)\)"#
    );
    for found in calls.captures_iter(text) {
        let all = found.get(0).unwrap();
        let any = matches!(&found[1], "Handle" | "HandleFunc");
        let pattern = re!(r"^(GET|POST|PUT|PATCH|DELETE|OPTIONS|HEAD|CONNECT|TRACE)\s+(\S.*)$")
            .captures(&found[2])
            .filter(|_| any);
        let (method, path) = match &pattern {
            Some(p) => (p[1].to_owned(), p.get(2).unwrap().as_str()),
            None if any => ("ANY".into(), &found[2]),
            None => (found[1].to_uppercase(), &found[2]),
        };
        if pattern.is_none() && !path.starts_with('/') {
            continue;
        }
        // Middleware comes first. The last argument is the handler.
        let last = found[3].rsplit(',').next().unwrap_or_default().trim();
        // `cache.Get("/users", &users)` reads a value and registers nothing.
        if !any && (last == "nil" || last.starts_with(['&', '"', '`', '\'', '[']))
            || last.starts_with(|c: char| c.is_ascii_digit())
        {
            continue;
        }
        let line = src.line(all.start());
        let id = out.route(src, "go", (&method, path), line, units(all.as_str()));
        out.frameworks.insert("go");
        if !re!(r"^[A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*$").is_match(last) {
            continue;
        }
        let expr: String = last.split_whitespace().collect();
        let mut hint = json!({"expr": expr});
        if let (Some((root, _)), Some(scope)) = (
            expr.split_once('.'),
            src.scope(all.start(), &["function", "method"]),
        ) {
            let start = scope["startLine"].as_u64().unwrap_or(1) as usize;
            let known = owners.entry((start, root.into())).or_insert_with(|| {
                let from = src.lines.get(start - 1).copied().unwrap_or(0);
                let to = scope["endLine"]
                    .as_u64()
                    .and_then(|end| src.lines.get(end as usize).copied())
                    .unwrap_or(text.len());
                owner(&text[from..to], root)
            });
            if let Some(known) = known {
                hint["owner"] = known.clone();
            }
        }
        let name = expr.rsplit('.').next().unwrap_or(&expr);
        out.site("go", &id, ("references", name), line, hint);
    }
    if text.contains("g.Meta") && text.contains("gogf/gf") {
        goframe(src, out);
    }
}

/// GoFrame binds by request type, so the route remembers `package.Type`.
fn goframe(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let package = re!(r"(?m)^\s*package\s+(\w+)").captures(text);
    let meta = re!(r"\btype\s+([A-Z]\w*)\s+struct\s*\{\s*g\.Meta\s+`([^`]*)`");
    for found in meta.captures_iter(text) {
        let Some(path) = re!(r#"\bpath:"([^"]+)""#).captures(&found[2]) else {
            continue;
        };
        let method = re!(r#"\bmethod:"([^"]+)""#)
            .captures(&found[2])
            .map_or("ANY".into(), |c| c[1].to_uppercase());
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let mut request = found[1].to_owned();
        if let Some(package) = &package {
            request = format!("{}.{request}", &package[1]);
        }
        out.node(
            src,
            Spec {
                prefix: "route",
                parts: &[src.path, &line.to_string(), &method, &path[1]],
                kind: "route",
                name: &format!("{method} {}", &path[1]),
                qualified: &format!("{}::goframe-route:{request}", src.path),
                line,
                end: units(all.as_str()),
                language: "go",
            },
        );
        out.frameworks.insert("goframe");
    }
}
