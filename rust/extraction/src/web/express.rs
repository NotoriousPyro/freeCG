// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `app.get('/path', …)` routes of Express, Fastify, Koa and hapi.
use super::{bound, id, identifier, node, site, text, Import, Out, Place, Text};
use crate::value::json;
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

static HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?-u:\b)(app|router)\.(get|post|put|patch|delete|all|use)\s*\(\s*['"]([^'"]+)['"]\s*,"#,
    )
    .unwrap()
});
static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?-u:\b)(?:const|let|var)\s+(app|router)\s*(?::[^=;]+)?=\s*(?:await\s+)?(?:new\s+)?(?:require\(\s*['"]([^'"]+)['"]\s*\)|([\w$]+))"#).unwrap()
});
static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)([A-Za-z_$][\w$]*)\s*\(").unwrap());
static RECEIVER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\w$.)\]])([A-Za-z_$][\w$]*)\s*\??\.\s*$").unwrap());

/// Response helpers and common builtins, as in the reference, then keywords.
const RESERVED: &str = " json jsonp send sendStatus sendFile status end redirect render set get header type format attachment download cookie clearCookie append location vary links accepts is next then catch finally resolve reject all race map filter forEach reduce find push pop slice splice includes keys values entries assign parse stringify log error warn info String Number Boolean Array Object Date Math JSON Promise require fail if for while switch return function await typeof new ";

pub(crate) fn server(module: &str) -> bool {
    matches!(
        module,
        "express"
            | "express-promise-router"
            | "fastify"
            | "koa"
            | "koa-router"
            | "@koa/router"
            | "hapi"
            | "@hapi/hapi"
    )
}

/// Whether `app` or `router` can be a server here. A router of another package,
/// such as a client-side one, is not. Without a declaration the receiver is a
/// parameter or member, and only a path argument speaks for a route.
fn serves(
    name: &str,
    route: &str,
    declared: &BTreeMap<String, String>,
    imports: &BTreeMap<String, Import>,
) -> bool {
    let rooted = route.starts_with('/') || route.starts_with('*');
    match declared.get(name).or(imports.get(name).map(|i| &i.module)) {
        Some(module) => server(module) || module.starts_with('.') && rooted,
        None => rooted,
    }
}

fn reference(expr: &str) -> Option<(Option<String>, String)> {
    let expr: String = expr.split_whitespace().collect();
    let expr = expr.strip_suffix("()").unwrap_or(&expr);
    let (receiver, name) = match expr.rsplit_once('.') {
        Some((receiver, name)) => (Some(receiver.to_owned()), name),
        None => (None, expr),
    };
    (identifier(name) && name.is_ascii()).then(|| (receiver, name.to_owned()))
}

pub(super) fn extract(path: &str, text: &Text<'_>, out: &mut Out) {
    let mut heads = text.find(&HEAD).peekable();
    if heads.peek().is_none() {
        return;
    }
    let imports = text::imports(text);
    let declared: BTreeMap<_, _> = text
        .find(&DECLARED)
        .map(|m| {
            let module = m.get(2).map(|s| s.as_str().to_owned()).unwrap_or_else(|| {
                let callee = &m[3];
                imports
                    .get(callee)
                    .map_or_else(|| callee.to_owned(), |i| i.module.clone())
            });
            (m[1].to_owned(), module)
        })
        .collect();
    let language = if path.ends_with(".ts") {
        "typescript"
    } else {
        "javascript"
    };
    for m in heads {
        let whole = m.get(0).unwrap();
        let (method, route) = (m[2].to_uppercase(), &m[3]);
        if method == "USE" && !route.starts_with('/') || !serves(&m[1], route, &declared, &imports)
        {
            continue;
        }
        let line = text.line(whole.start());
        let place = Place {
            path,
            language,
            line,
            column: 0,
            end: text::utf16(&text.source[whole.range()]),
        };
        let from = node(
            &place,
            id("route", &[path, &line.to_string(), &method, route]),
            "route",
            &format!("{method} {route}"),
            &format!("{method}:{route}"),
        );
        let open = whole.start() + whole.as_str().find('(').unwrap();
        let close = text.close(open).unwrap_or(open + 1);
        let args = &text.safe[open + 1..close];
        if let Some(arrow) = args
            .match_indices("=>")
            .map(|(i, _)| open + 1 + i)
            .find(|i| text.code(*i))
        {
            // The arrow has no name, so the route owns its calls.
            let mut start = arrow + 2;
            start += text.safe[start..close].len() - text.safe[start..close].trim_start().len();
            let end = if text.safe[start..].starts_with('{') {
                text.close(start).unwrap_or(close)
            } else {
                close
            };
            let mut calls: BTreeMap<&str, (usize, Vec<_>)> = BTreeMap::new();
            for call in CALL.captures_iter(&text.safe[start..end]) {
                let name = call.get(1).unwrap();
                let at = start + name.start();
                if !text.code(at) || RESERVED.contains(&format!(" {} ", name.as_str())) {
                    continue;
                }
                let before = &text.safe[start..at];
                let web = if before.trim_end().ends_with('.') {
                    match RECEIVER.captures(before) {
                        Some(r) => bound(&imports, Some(&r[1]), name.as_str()),
                        None => json!({}),
                    }
                } else {
                    bound(&imports, None, name.as_str())
                };
                calls
                    .entry(name.as_str())
                    .or_insert((at, Vec::new()))
                    .1
                    .push(web);
            }
            let mut calls: Vec<_> = calls.into_iter().collect();
            calls.sort_by_key(|(_, (at, _))| *at);
            for (name, (_, mut uses)) in calls {
                uses.dedup();
                // One edge stands for the name, so all its receivers must agree.
                let mut web = if uses.len() == 1 {
                    uses.remove(0)
                } else {
                    json!({})
                };
                web["span"] = json!([text.line(start), text.line(end)]);
                out.1.push(site(&place, &from, name, "calls", web));
            }
        } else if let Some((receiver, name)) = args
            .split(',')
            .map(str::trim)
            .rfind(|s| !s.is_empty())
            .and_then(reference)
        {
            let web = bound(&imports, receiver.as_deref(), &name);
            out.1.push(site(&place, &from, &name, "references", web));
        }
        out.0.push(from);
    }
}

#[cfg(test)]
mod tests {
    use crate::web::found;

    #[test]
    fn routes_take_the_last_handler_or_the_calls_of_an_arrow() {
        let source = "import { Router } from 'express';\nconst router = Router();\nrouter.get('/a', auth, ctrl.list);\nrouter.post('/b', async (req, res) => {\n  if (x) save(req); // gone()\n  res.json('fake()');\n});\nrouter.use('/c', make());\nrouter.put('/d', function (req, res) { save(); });";
        let (nodes, refs) = found("a.ts", "typescript", source);
        assert_eq!(nodes, ["3 GET /a", "4 POST /b", "8 USE /c", "9 PUT /d"]);
        assert_eq!(refs, ["3 list", "4 save", "8 make"]);
    }

    #[test]
    fn other_routers_and_quoted_routes_are_not_servers() {
        for source in [
            "import { router } from '@inertiajs/react';\nrouter.get('/a', done);",
            "import { createRouter } from 'vue-router';\nconst router = createRouter();\nrouter.get('/a', done);",
            "// app.get('/a', done);",
            "const s = `app.get('/a', done);`;",
            "function f(app) { app.get('setting', done); }",
            "app.use('json spaces', 2);",
        ] {
            assert_eq!(found("a.js", "javascript", source).0, [""; 0], "{source}");
        }
        for source in [
            "module.exports = app => { app.get('/a', done); };",
            "const app = require('express')();\napp.get('/a', done);",
            "import { app } from './app';\napp.get('/a', done);",
        ] {
            assert_eq!(found("a.js", "javascript", source).0.len(), 1, "{source}");
        }
    }
}
