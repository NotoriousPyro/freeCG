// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! ASP.NET attribute routes and minimal APIs.
use super::{join, prefix, re, units, Found, Source};
use crate::value::json;

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let classes = re!(
        r#"\[Route\s*\(\s*"([^"]+)"[^)]*\)\]\s*(?:\[[^\]]*\]\s*)*(?:(?:public|internal|sealed|abstract|partial)\s+)*class\b"#
    );
    let prefixes: Vec<_> = classes
        .captures_iter(text)
        .map(|c| (c.get(0).unwrap().start(), c[1].to_owned()))
        .collect();
    let attributes = re!(r#"\[Http(Get|Post|Put|Patch|Delete)(?:\s*\(\s*"([^"]+)"[^)]*\))?\s*\]"#);
    for found in attributes.captures_iter(text) {
        let all = found.get(0).unwrap();
        let own = found.get(2).map_or("", |m| m.as_str());
        // A template that starts with `/` or `~/` replaces the class route.
        let path = if own.starts_with('/') || own.starts_with("~/") {
            join("", own.trim_start_matches('~'))
        } else {
            join(prefix(src, &prefixes, all.start()), own)
        };
        let line = src.line(all.start());
        let method = found[1].to_uppercase();
        let id = out.route(src, "csharp", (&method, &path), line, units(all.as_str()));
        out.frameworks.insert("aspnet");
        // The attribute lies inside the action it decorates.
        let action = src.scope(all.start(), &["method", "function"]);
        if let Some(name) = action.and_then(|n| n["name"].as_str()) {
            let hint = json!({"handler": action.map(|n| &n["id"])});
            out.site("aspnet", &id, ("references", name), line, hint);
        }
    }
    let minimal = re!(r#"\.Map(Get|Post|Put|Patch|Delete)\s*\(\s*"([^"]+)"\s*,\s*([^,)]+)"#);
    for found in minimal.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let method = found[1].to_uppercase();
        let route = (method.as_str(), &found[2]);
        let id = out.route(src, "csharp", route, line, units(all.as_str()));
        out.frameworks.insert("aspnet");
        let expr = found[3].trim();
        if re!(r"^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*$").is_match(expr) {
            let name = expr.rsplit('.').next().unwrap_or(expr);
            let hint = json!({"expr": expr});
            out.site("aspnet", &id, ("references", name), line, hint);
        }
    }
}
