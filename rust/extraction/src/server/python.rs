// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Django URLconfs, DRF routers, Flask and FastAPI decorators, Flask-RESTful.
use super::{re, units, Found, Source, Spec};
use crate::value::{json, Value};

pub(super) fn evidence(source: &str) -> bool {
    ["django", "rest_framework", "add_", "@", "url"]
        .iter()
        .any(|word| source.contains(word))
}

/// Does the file import one of these top-level packages?
fn imports(text: &str, packages: &[&str]) -> bool {
    re!(r"(?m)^[ \t]*(?:from|import)[ \t]+(\w+)")
        .captures_iter(text)
        .any(|c| packages.contains(&&c[1]))
}

const FLASK: [&str; 5] = [
    "flask",
    "flask_restful",
    "flask_restx",
    "flask_classful",
    "flask_smorest",
];
const FASTAPI: [&str; 2] = ["fastapi", "starlette"];
const OTHERS: [&str; 6] = ["bottle", "sanic", "quart", "aiohttp", "responses", "falcon"];

/// `from app.routes import bp` binds the decorated object in another module.
fn imported(text: &str, name: &str) -> bool {
    re!(r"(?m)^[ \t]*from[ \t]+[\w.]+[ \t]+import[ \t]+(\([^)]*\)|[^\n]*)")
        .captures_iter(text)
        .any(|c| {
            c[1].trim_matches(['(', ')'])
                .split(',')
                .any(|item| item.split_whitespace().next_back() == Some(name))
        })
}

fn node(
    src: &Source<'_>,
    out: &mut Found,
    parts: &[&str],
    name: &str,
    qualified: &str,
    (line, end): (usize, usize),
) -> String {
    out.node(
        src,
        Spec {
            prefix: "route",
            parts,
            kind: "route",
            name,
            qualified: &format!("{}::{qualified}", src.path),
            line,
            end,
            language: "python",
        },
    )
}

/// The view a URLconf entry names: kind, last name and the full expression.
fn view(expr: &str) -> Option<(&'static str, String, Value)> {
    if let Some(module) = re!(r#"^include\s*\(\s*['"]([^'"]+)['"]"#).captures(expr) {
        return Some(("imports", module[1].into(), json!({"module": &module[1]})));
    }
    let head = re!(r"\.as_view\s*\([^)]*\)\s*$").replace(expr, "");
    let head = re!(r"\.\w+\s*\([^)]*\)\s*$").replace(&head, "");
    let last = head.split('.').rfind(|p| !p.is_empty())?;
    re!(r"^[A-Za-z_]\w*$")
        .is_match(last)
        .then(|| ("references", last.to_owned(), json!({"expr": head})))
}

fn django(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let routes =
        re!(r#"\b(path|re_path|url)\s*\(\s*r?['"]([^'"]+)['"]\s*,\s*([\w.]+(?:\s*\([^)]*\))?)"#);
    for found in routes.captures_iter(text) {
        let all = found.get(0).unwrap();
        let (line, url) = (src.line(all.start()), &found[2]);
        let place = (line, units(all.as_str()));
        let parts = [src.path, &line.to_string(), url];
        let id = node(src, out, &parts, url, &format!("route:{url}"), place);
        if let Some((kind, name, hint)) = view(found[3].trim()) {
            out.site("django", &id, (kind, &name), line, hint);
        }
    }
    let registered = re!(r#"\.register\s*\(\s*r?['"]([^'"]+)['"]\s*,\s*([\w.]+)"#);
    for found in registered.captures_iter(text) {
        let all = found.get(0).unwrap();
        let name = found[2].rsplit('.').next().unwrap_or_default();
        if !name.ends_with("View") && !name.ends_with("ViewSet") {
            continue;
        }
        let url = found[1].strip_prefix('^').unwrap_or(&found[1]);
        let url = url
            .strip_suffix("/$")
            .or(url.strip_suffix('$'))
            .unwrap_or(url);
        let line = src.line(all.start());
        let place = (line, units(all.as_str()));
        let parts = [src.path, &line.to_string(), "VIEWSET", url];
        let title = format!("VIEWSET /{url}");
        let id = node(src, out, &parts, &title, &format!("route:{url}"), place);
        let hint = json!({"expr": &found[2]});
        out.site("django", &id, ("references", name), line, hint);
    }
}

/// A decorator belongs to the next `def`, below any stacked decorators.
fn decorated(
    src: &Source<'_>,
    out: &mut Found,
    framework: &'static str,
    (method, url): (&str, &str),
    (start, end): (usize, usize),
) {
    let line = src.line(start);
    let shown = if url.is_empty() { "/" } else { url };
    let parts = [src.path, &line.to_string(), method, url];
    let place = (line, units(&src.text[start..end]));
    let title = format!("{method} {shown}");
    let id = node(src, out, &parts, &title, &format!("{method}:{url}"), place);
    out.frameworks.insert(framework);
    if let Some(def) = re!(r"\n\s*(?:async\s+)?def\s+(\w+)").captures(&src.text[end..]) {
        let name = def.get(1).unwrap();
        let handler = src.declared(name.as_str(), src.line(end + name.start()));
        let hint = json!({"handler": handler.map(|n| &n["id"])});
        out.site(framework, &id, ("references", name.as_str()), line, hint);
    }
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    if imports(text, &["django", "rest_framework"]) {
        django(src, out);
    }
    let flask = imports(text, &FLASK);
    let fastapi = imports(text, &FASTAPI);
    let other = imports(text, &OTHERS);
    let routes = re!(
        r#"@(\w+)\.route\s*\(\s*['"]([^'"]*)['"](?:\s*,\s*methods\s*=\s*[\[(]([^\])]+)[\])])?\s*\)"#
    );
    for found in routes.captures_iter(text) {
        if !flask && (other || !imported(text, &found[1])) {
            continue;
        }
        let method = found
            .get(3)
            .and_then(|m| re!(r#"['"]([A-Za-z]+)['"]"#).captures(m.as_str()))
            .map_or("GET".into(), |c| c[1].to_uppercase());
        let all = found.get(0).unwrap().range();
        decorated(
            src,
            out,
            "flask",
            (&method, &found[2]),
            (all.start, all.end),
        );
    }
    let verbs = re!(r#"@(\w+)\.(get|post|put|patch|delete|options|head)\s*\(\s*['"]([^'"]*)['"]"#);
    for found in verbs.captures_iter(text) {
        let url = &found[3];
        let shaped = url.is_empty() || url.starts_with('/');
        if !fastapi && (flask || other || !shaped || !imported(text, &found[1])) {
            continue;
        }
        let all = found.get(0).unwrap().range();
        let method = found[2].to_uppercase();
        decorated(src, out, "fastapi", (&method, url), (all.start, all.end));
    }
    if !flask {
        return;
    }
    let resources = re!(r#"\.add\w*[Rr]esource\s*\(\s*(\w+)\s*,\s*((?:['"][^'"]+['"]\s*,?\s*)+)"#);
    for found in resources.captures_iter(text) {
        let line = src.line(found.get(0).unwrap().start());
        for url in re!(r#"['"]([^'"]+)['"]"#).captures_iter(&found[2]) {
            let url = &url[1];
            let parts = [src.path, &line.to_string(), "ANY", url];
            let title = format!("ANY {url}");
            let id = node(src, out, &parts, &title, &format!("ANY:{url}"), (line, 0));
            let hint = json!({"expr": &found[1]});
            out.site("flask", &id, ("references", &found[1]), line, hint);
        }
    }
}
