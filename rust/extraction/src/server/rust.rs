// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Actix, Rocket and Axum routes. Handler paths are expanded through `use`.
use super::{re, units, Found, Source};
use crate::value::json;
use std::collections::BTreeMap;

pub(super) fn evidence(source: &str) -> bool {
    source.contains(".route") || source.contains("web::resource") || source.contains("#[")
}

fn closing(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, b) in text.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split a `use` tree at top-level commas and record what each leaf binds.
fn tree(prefix: &str, text: &str, uses: &mut BTreeMap<String, Option<String>>) {
    let (mut depth, mut start) = (0, 0);
    let mut items = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                items.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    items.push(&text[start..]);
    for item in items.iter().map(|i| i.trim()).filter(|i| !i.is_empty()) {
        if let Some((head, rest)) = item.split_once('{') {
            let rest = rest.trim_end().strip_suffix('}').unwrap_or(rest);
            tree(&format!("{prefix}{}", head.trim()), rest, uses);
            continue;
        }
        let (path, alias) = item.split_once(" as ").unwrap_or((item, ""));
        let mut full = format!("{prefix}{}", path.trim());
        if let Some(parent) = full.strip_suffix("::self") {
            full = parent.into();
        }
        let local = match alias.trim() {
            "" => full.rsplit("::").next().unwrap_or_default().to_owned(),
            alias => alias.to_owned(),
        };
        uses.entry(local)
            .and_modify(|known| {
                if known.as_ref() != Some(&full) {
                    *known = None;
                }
            })
            .or_insert(Some(full));
    }
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    let text = src.text.as_str();
    let mut uses = BTreeMap::new();
    for found in re!(r"\buse\s+([^;]+);").captures_iter(text) {
        tree("", &found[1], &mut uses);
    }
    let emit = |out: &mut Found, verb: &str, path: &str, handler: &str, line: usize| {
        let Some(name) = handler.rsplit("::").find(|p| !p.is_empty()) else {
            return;
        };
        let id = out.route(src, "rust", (&verb.to_uppercase(), path), line, 0);
        let (head, tail) = handler.split_at(handler.find("::").unwrap_or(handler.len()));
        let expr = match uses.get(head) {
            Some(Some(full)) => format!("{full}{tail}"),
            // Two imports in different scopes bind the same name.
            Some(None) => return out.site("rust", &id, ("references", name), line, json!({})),
            None => handler.to_owned(),
        };
        out.site(
            "rust",
            &id,
            ("references", name),
            line,
            json!({"expr": expr}),
        );
    };
    let attributes =
        re!(r#"#\[(get|post|put|patch|delete|head|options)\s*\(\s*["']([^"']+)["'][^\]]*\)\]"#);
    for found in attributes.captures_iter(text) {
        let all = found.get(0).unwrap();
        let line = src.line(all.start());
        let verb = found[1].to_uppercase();
        let id = out.route(src, "rust", (&verb, &found[2]), line, units(all.as_str()));
        out.frameworks.insert("rust");
        let function = re!(r"\n\s*(?:pub(?:\s*\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)");
        if let Some(name) = function.captures(&text[all.end()..]).and_then(|c| c.get(1)) {
            let handler = src.declared(name.as_str(), src.line(all.end() + name.start()));
            let hint = json!({"handler": handler.map(|n| &n["id"])});
            out.site("rust", &id, ("references", name.as_str()), line, hint);
        }
    }
    for call in re!(r"\.route\s*\(").find_iter(text) {
        let open = call.end() - 1;
        let Some(args) = closing(text, open).map(|close| &text[open + 1..close]) else {
            continue;
        };
        let Some(path) = re!(r#"^\s*"([^"]+)"\s*,"#).captures(args) else {
            continue;
        };
        let line = src.line(call.start());
        let body = &args[path[0].len()..];
        let verbs =
            re!(r"\b(get|post|put|patch|delete|head|options|trace)\s*\(\s*([A-Za-z_][\w:]*)");
        for found in verbs.captures_iter(body) {
            emit(out, &found[1], &path[1], &found[2], line);
        }
        let actix = re!(
            r"^\s*web::(get|post|put|patch|delete|head)\s*\(\s*\)\s*\.to\s*\(\s*([A-Za-z_][\w:]*)"
        );
        if let Some(found) = actix.captures(body) {
            emit(out, &found[1], &path[1], &found[2], line);
        }
    }
    let mut resources = re!(r#"web::resource\s*\(\s*"([^"]+)"\s*\)"#)
        .captures_iter(text)
        .peekable();
    while let Some(found) = resources.next() {
        let all = found.get(0).unwrap();
        let next = resources
            .peek()
            .map_or(text.len(), |n| n.get(0).unwrap().start());
        let mut end = next.min(all.end() + 500);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let chain = &text[all.end()..end];
        let verbs =
            re!(r"web::(get|post|put|patch|delete|head)\s*\(\s*\)\s*\.to\s*\(\s*([A-Za-z_][\w:]*)");
        let mut found_verb = false;
        for verb in verbs.captures_iter(chain) {
            let line = src.line(all.end() + verb.get(0).unwrap().start());
            emit(out, &verb[1], &found[1], &verb[2], line);
            found_verb = true;
        }
        let direct = re!(r"^\s*\.to\s*\(\s*([A-Za-z_][\w:]*)").captures(chain);
        if let Some(direct) = direct.filter(|_| !found_verb) {
            emit(out, "ANY", &found[1], &direct[1], src.line(all.start()));
        }
    }
}
