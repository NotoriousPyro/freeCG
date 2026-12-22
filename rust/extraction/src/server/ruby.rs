// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Rails route files.
use super::{re, units, Found, Source, Spec};
use crate::value::json;

const ACTIONS: [(&str, &str, &str); 7] = [
    ("index", "GET", ""),
    ("create", "POST", ""),
    ("new", "GET", "/new"),
    ("show", "GET", "/:id"),
    ("edit", "GET", "/:id/edit"),
    ("update", "PATCH", "/:id"),
    ("destroy", "DELETE", "/:id"),
];

pub(super) fn evidence(path: &str, source: &str) -> bool {
    path == "config/routes.rb"
        || path.ends_with("/config/routes.rb")
        || format!("/{path}").contains("/config/routes/")
        || source.contains("routes.draw")
}

fn plural(word: &str) -> String {
    if re!(r"[^aeiou]y$").is_match(word) {
        return format!("{}ies", &word[..word.len() - 1]);
    }
    let sibilant = ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|s| word.ends_with(s));
    format!("{word}{}", if sibilant { "es" } else { "s" })
}

/// Symbols of `only:` or `except:`, as `[:a, :b]`, `%i[a b]` or a lone `:a`.
/// The reference reads just the first form and invents routes for the others.
fn symbols<'t>(tail: &'t str, option: &str) -> Option<Vec<&'t str>> {
    let start = tail.find(&format!("{option}:"))? + option.len() + 1;
    let rest = tail[start..].trim_start();
    let list = rest
        .strip_prefix("%i")
        .unwrap_or(rest)
        .strip_prefix(['[', '('])
        .and_then(|r| r.split([']', ')']).next())
        .or_else(|| {
            rest.starts_with(':')
                .then(|| rest.split([',', ' ']).next())
                .flatten()
        })?;
    Some(
        list.split([',', ' '])
            .map(|s| s.trim().trim_start_matches(':'))
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

/// The module that `namespace` and `scope module:` blocks add on each line.
fn scopes(text: &str) -> Vec<String> {
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut scopes = Vec::new();
    for line in text.lines() {
        let code = line.trim();
        if re!(r"^end\b").is_match(code) {
            stack.pop();
        }
        scopes.push(
            stack
                .iter()
                .flatten()
                .cloned()
                .collect::<Vec<_>>()
                .join("/"),
        );
        let opens = re!(r"\bdo\b\s*(?:\|[^|]*\|)?\s*$").is_match(code)
            || re!(r"^(?:if|unless|case|def|begin|class|module|while)\b").is_match(code);
        if opens && !re!(r"\bend\s*$").is_match(code) {
            let module = re!(r#"^namespace\s*\(?\s*[:'"]([\w/]+)"#)
                .captures(code)
                .filter(|_| !code.contains("module:"))
                .or_else(|| {
                    re!(r#"^(?:namespace|scope)\b.*\bmodule:\s*[:'"]([\w/]+)"#).captures(code)
                });
            stack.push(module.map(|m| m[1].to_owned()));
        }
    }
    scopes
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let scopes = scopes(text);
    let site = |out: &mut Found, id: &str, controller: &str, action: &str, line: usize| {
        let scope = scopes.get(line - 1).map_or("", String::as_str);
        let hint = json!({"controller": controller, "action": action, "scope": scope});
        let name = format!("{controller}#{action}");
        out.site("rails", id, ("references", &name), line, hint);
    };
    let explicit = re!(
        r#"\b(get|post|put|patch|delete|match)\s+['"]([^'"]+)['"]\s*(?:,\s*to:\s*|=>\s*)['"]([^#'"]+)#([^'"]+)['"]"#
    );
    for found in explicit.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let method = found[1].to_uppercase();
        let route = (method.as_str(), &found[2]);
        let id = out.route(src, "ruby", route, line, units(all.as_str()));
        site(out, &id, &found[3], &found[4], line);
    }
    for found in re!(r"\b(resources?)\s+:(\w+)([^\n]*)").captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let (many, name, tail) = (&found[1] == "resources", &found[2], &found[3]);
        let controller = if many { name.to_owned() } else { plural(name) };
        let only = symbols(tail, "only");
        let except = symbols(tail, "except");
        for (action, method, suffix) in ACTIONS {
            let kept = match (&only, &except) {
                (Some(list), _) => list.contains(&action),
                (None, Some(list)) => !list.contains(&action),
                _ => true,
            };
            if !kept || !many && action == "index" {
                continue;
            }
            let id = out.node(
                src,
                Spec {
                    prefix: "route",
                    parts: &[
                        src.path,
                        &line.to_string(),
                        method,
                        &controller,
                        "#",
                        action,
                    ],
                    kind: "route",
                    name: &format!("{method} /{name}{suffix}"),
                    qualified: &format!("{}::route:{controller}#{action}", src.path),
                    line,
                    end: units(all.as_str()),
                    language: "ruby",
                },
            );
            site(out, &id, &controller, action, line);
        }
    }
}
