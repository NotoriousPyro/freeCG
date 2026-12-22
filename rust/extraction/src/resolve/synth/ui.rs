// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Component trees and re-rendering: React, Vue, SvelteKit, Flutter, ArkUI, RTK Query.

use super::observers::language;
use super::text::{end, get, is, re, start, Source, CALLABLE};
use super::{
    calls, declared, edge, id, list, single, site, Facts, Groups, Model, Name, FANOUT, FUNCTIONS,
};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};

const CHILDREN: usize = 30;
const EMITTER_FANOUT: usize = 8;
const COMPONENTS: &[&str] = &["component", "function", "class"];

pub(super) fn facts(source: &Source, edges: &Value, out: &mut Facts) {
    if source.has(&["setState"]) {
        let pattern = re!(r"this\.setState\s*\(");
        renders(source, edges, "render", "react-render", pattern, out);
        if source.path.ends_with(".dart") {
            let pattern = re!(r"\bsetState\s*\(");
            renders(source, edges, "build", "flutter-build", pattern, out);
        }
    }
    let markup = matches!(
        source.language,
        "tsx" | "jsx" | "javascript" | "svelte" | "astro" | "razor"
    );
    if markup && source.has(&["</", "/>"]) {
        children(source, out);
    }
    if source.language == "vue" {
        template(source, out);
    }
    if source.path.ends_with(".ets") {
        harmony(source, out);
    }
    if source.has(&["createApi", "injectEndpoints"]) {
        generated_hooks(source, out);
    }
}

/// `setState` re-runs `render` or `build` of the same class. Store whole edges.
fn renders(
    source: &Source,
    edges: &Value,
    method: &str,
    by: &str,
    pattern: &regex::Regex,
    out: &mut Facts,
) {
    let classes: HashSet<_> = source.of(&["class"]).map(id).collect();
    let mut owners = HashMap::new();
    for e in list(edges).filter(|e| e["kind"] == "contains") {
        if classes.contains(get(e, "source")) {
            owners.insert(get(e, "target"), get(e, "source"));
        }
    }
    let mut targets = HashMap::new();
    for node in source.of(&["method"]).filter(|n| n["name"] == method) {
        if let Some(owner) = owners.get(id(node)) {
            targets.entry(*owner).or_insert(node);
        }
    }
    let mut added = HashMap::<_, usize>::new();
    for node in source.of(&["method"]) {
        let Some(owner) = owners.get(id(node)) else {
            continue;
        };
        let Some(target) = targets.get(owner).filter(|t| id(t) != id(node)) else {
            continue;
        };
        let added = added.entry(*owner).or_default();
        if *added < FANOUT && pattern.is_match(source.body(node).1) {
            *added += 1;
            let key = if by == "react-render" {
                "render"
            } else {
                "flutter"
            };
            out.push(
                key,
                calls(
                    id(node),
                    id(target),
                    start(node),
                    json!({"synthesizedBy":by, "via":"setState", "registeredAt":declared(target)}),
                ),
            );
        }
    }
}

/// Edges that extraction could complete within one file.
pub(super) fn ready(model: &Model, key: &str, out: &mut Vec<Value>) {
    out.extend(model.facts(key).map(|(_, e)| e.clone()));
}

/// A tag has a closing tag or closes itself. `useState<Foo>()` does neither.
fn closes(text: &str, name: &str, after: usize) -> bool {
    let bytes = text.as_bytes();
    let (mut depth, mut i) = (0i32, after);
    while let Some(&b) = bytes.get(i) {
        match b {
            b'{' | b'(' => depth += 1,
            b'}' | b')' if depth == 0 => return false,
            b'}' | b')' => depth -= 1,
            b'"' | b'\'' if depth == 0 => {
                let Some(n) = bytes[i + 1..].iter().position(|&c| c == b) else {
                    return false;
                };
                i += n + 1;
            }
            b'>' if depth == 0 => {
                return bytes[i - 1] == b'/'
                    || text[i..].match_indices("</").any(|(at, _)| {
                        text[i + at + 2..]
                            .trim_start()
                            .strip_prefix(name)
                            .is_some_and(|r| r.trim_start().starts_with('>'))
                    });
            }
            b';' if depth == 0 => return false,
            _ => {}
        }
        i += 1;
    }
    false
}

fn tags<'t>(text: &'t str) -> Vec<&'t str> {
    let mut names: Vec<&'t str> = Vec::new();
    for m in re!(r"<([A-Z][A-Za-z0-9_]*)[\s/>]").captures_iter(text) {
        let name = m.get(1).unwrap();
        if !names.contains(&name.as_str()) && closes(text, name.as_str(), name.end()) {
            names.push(name.as_str());
        }
    }
    names
}

fn children(source: &Source, out: &mut Facts) {
    for node in source.of(CALLABLE) {
        let (_, body) = source.body(node);
        if body.contains("</") || body.contains("/>") {
            let names = tags(body);
            if !names.is_empty() {
                out.push("jsx", json!([id(node), start(node), names]));
            }
        }
    }
}

/// A component with the components that it renders.
pub(super) fn jsx(model: &Model, out: &mut Vec<Value>) {
    for (path, f) in model.facts("jsx") {
        let parent = f[0].as_str().unwrap_or_default();
        let language = language(model, path);
        let mut added = HashSet::new();
        for tag in list(&f[2]).filter_map(Value::as_str) {
            if added.len() >= CHILDREN {
                break;
            }
            let Some(child) = component(model, path, language, tag) else {
                continue;
            };
            if id(child) != parent && added.insert(id(child)) {
                out.push(calls(
                    parent,
                    id(child),
                    f[1].as_u64(),
                    json!({"synthesizedBy":"jsx-render", "via":tag}),
                ));
            }
        }
    }
}

fn component<'a>(model: &Model<'a>, path: &str, language: &str, tag: &str) -> Option<&'a Value> {
    let name = Name {
        path,
        language,
        text: tag,
        member: false,
    };
    // `Card.razor` has a partial class of the same name in `Card.razor.cs`.
    let markup = (language == "razor").then(|| model.target(name, &["component"]));
    markup.flatten().or_else(|| model.target(name, COMPONENTS))
}

fn pascal(name: &str) -> String {
    name.split('-')
        .flat_map(|part| {
            let mut chars = part.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(chars)
        })
        .collect()
}

/// Nuxt names `components/media/Card.vue` `MediaCard`.
fn nuxt(path: &str) -> Option<String> {
    let (_, relative) = path.rsplit_once("components/")?;
    let (stem, _) = relative.rsplit_once('.')?;
    let parts: Vec<_> = stem.split('/').map(pascal).collect();
    let mut out: Vec<&String> = Vec::new();
    for part in &parts {
        if out.last().is_some_and(|last| part.starts_with(*last)) {
            out.pop();
        }
        out.push(part);
    }
    (parts.len() > 1).then(|| out.into_iter().map(String::as_str).collect())
}

fn template(source: &Source, out: &mut Facts) {
    let Some(node) = source.of(&["component"]).next() else {
        return;
    };
    let text = source.clean();
    let Some(open) = re!(r"(?i)<template[^>]*>").find(text) else {
        return;
    };
    let Some(close) = text.rfind("</template>").filter(|&c| c > open.end()) else {
        return;
    };
    let markup = &text[open.end()..close];
    let mut tags = Vec::new();
    for pattern in [
        re!(r"<([A-Z][A-Za-z0-9]*)[\s/>]"),
        re!(r"<([a-z][a-z0-9]*(?:-[a-z0-9]+)+)[\s/>]"),
    ] {
        for m in pattern.captures_iter(markup) {
            let tag = m.get(1).unwrap().as_str();
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    let mut on = Vec::new();
    let handler = re!(r#"(?:@|v-on:)([a-zA-Z][\w-]*)(?:\.[\w]+)*\s*=\s*"([^"]+)""#);
    for m in handler.captures_iter(markup) {
        let expression = m[2].trim();
        if !expression.contains("=>") {
            if let Some(name) = re!(r"^[A-Za-z_]\w*").find(expression) {
                on.push(json!([&m[1], name.as_str()]));
            }
        }
    }
    // `const { close: closeSidebar } = useSidebar()`
    let mut uses = Vec::new();
    let destructured = re!(r"(?:const|let|var)\s*\{([^}]+)\}\s*=\s*(use[A-Z]\w*)\s*\(");
    for m in destructured.captures_iter(text) {
        for part in m[1].split(',') {
            if let Some(p) = re!(r"^(\w+)\s*(?::\s*(\w+))?$").captures(part.trim()) {
                let local = p.get(2).or(p.get(1)).unwrap().as_str();
                uses.push(json!([local, &m[2], &p[1]]));
            }
        }
    }
    if !tags.is_empty() || !on.is_empty() {
        out.push("vue", json!([id(node), start(node), tags, on, uses]));
    }
}

/// Child components and event handlers of a Vue template.
pub(super) fn vue(model: &Model, out: &mut Vec<Value>) {
    if !model.any("vue") {
        return;
    }
    let mut prefixed = HashMap::new();
    for node in model.of(&["component"]) {
        if let Some(name) = nuxt(get(node, "filePath")) {
            prefixed.entry(name).or_insert(node);
        }
    }
    for (path, f) in model.facts("vue") {
        let parent = f[0].as_str().unwrap_or_default();
        let mut added = HashSet::new();
        let mut link = |target: &Value, metadata: Value| {
            if added.len() < CHILDREN && id(target) != parent && added.insert(id(target).to_owned())
            {
                out.push(calls(parent, id(target), f[1].as_u64(), metadata));
            }
        };
        let lookup = |name: &str, kinds: &[&str]| {
            let name = Name {
                path,
                language: "vue",
                text: name,
                member: false,
            };
            model.target(name, kinds)
        };
        for tag in list(&f[2]).filter_map(Value::as_str) {
            let name = pascal(tag);
            let target = lookup(&name, COMPONENTS).or_else(|| {
                // Registered globally or imported by the framework.
                model.module(path, &name).is_none().then(|| {
                    let named = model.named(&name).iter().copied();
                    single(named.filter(|n| is(n, &["component"])))
                        .or_else(|| prefixed.get(&name).copied())
                })?
            });
            if let Some(target) = target {
                link(target, json!({"synthesizedBy":"jsx-render", "via":tag}));
            }
        }
        for handler in list(&f[3]) {
            let (event, name) = (&handler[0], handler[1].as_str().unwrap_or_default());
            if let Some(target) = lookup(name, FUNCTIONS) {
                link(
                    target,
                    json!({"synthesizedBy":"vue-handler", "event":event}),
                );
                continue;
            }
            let Some(used) = list(&f[4]).filter(|u| u[0] == name).last() else {
                continue;
            };
            let via = used[1].as_str().unwrap_or_default();
            let composable = lookup(via, FUNCTIONS).or_else(|| {
                // Nuxt imports composables as well.
                model.module(path, via).is_none().then(|| {
                    let named = model.named(via).iter().copied();
                    single(named.filter(|n| is(n, FUNCTIONS)))
                })?
            });
            let member = composable.and_then(|c| {
                model.file(get(c, "filePath")).find(|n| {
                    n["name"] == used[2]
                        && is(n, &["method", "function", "variable", "constant"])
                        && start(n) >= start(c)
                        && end(n) <= end(c)
                })
            });
            if let Some(member) = member {
                link(
                    member,
                    json!({"synthesizedBy":"vue-handler", "event":event, "via":via}),
                );
            }
        }
    }
}

/// A SvelteKit page with the `load` and `actions` of its sibling loaders.
pub(super) fn sveltekit(model: &Model, out: &mut Vec<Value>) {
    for path in model.files.keys() {
        let Some(stem) = path.strip_suffix(".svelte") else {
            continue;
        };
        if !matches!(
            stem.rsplit_once('/').map(|(_, name)| name),
            Some("+page" | "+layout")
        ) {
            continue;
        }
        let Some(page) = model.file(path).find(|n| is(n, &["component"])) else {
            continue;
        };
        for extension in [".server.ts", ".server.js", ".ts", ".js"] {
            let loader = format!("{stem}{extension}");
            for hook in model.file(&loader).filter(|n| {
                is(n, &["function", "method", "constant", "variable"])
                    && matches!(get(n, "name"), "load" | "actions")
                    && super::top_level(n)
            }) {
                out.push(edge(
                    id(page),
                    id(hook),
                    "references",
                    Some(start(page)),
                    json!({"synthesizedBy":"sveltekit-load", "via":hook["name"],
                           "registeredAt":site(&loader, start(hook))}),
                ));
            }
        }
    }
}

fn harmony(source: &Source, out: &mut Facts) {
    let text = source.clean();
    // The reference takes the shortest symbol here, not the latest.
    let around = |offset: usize| {
        let line = source.line(offset);
        source
            .of(FUNCTIONS)
            .filter(|n| start(n) <= line && end(n) >= line)
            .min_by_key(|n| end(n) - start(n))
            .map(|n| (id(n), line))
    };
    if source.has(&["emitter"]) {
        let call = re!(
            r"\bemitter\s*\.\s*(emit|on|once)\s*\(\s*([A-Za-z_$][\w$.]*|\{[^)]{0,120}?\beventId\s*:\s*[^,}]+[^)]*?\})"
        );
        for m in call.captures_iter(text) {
            let Some((node, line)) = around(m.get(0).unwrap().start()) else {
                continue;
            };
            let argument = m[2].trim();
            let token = re!(r"\beventId\s*:\s*([\w$.]+)")
                .captures(argument)
                .map_or(argument, |m| m.get(1).unwrap().as_str());
            let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
            let key = if digits(token) || token.contains('.') {
                Some(token.to_owned())
            } else {
                // A local holds the id one step away.
                let declaration = format!(
                    r"\b{}\b\s*(?::[^=\n]+)?=\s*(?:new\s+[\w$.]+\(\s*([^)\n]+?)\s*\)|([\w$.]+))",
                    regex::escape(token)
                );
                super::text::rx(&declaration)
                    .captures(text)
                    .and_then(|m| m.get(1).or(m.get(2)).map(|v| v.as_str().trim().to_owned()))
                    .filter(|v| re!(r"^[\w$.]+$").is_match(v))
            };
            if let Some(key) = key {
                out.push(
                    "bus",
                    json!([m[1] == *"emit", key, node, line, digits(&key)]),
                );
            }
        }
    }
    if source.has(&["router"]) {
        let push = re!(
            r#"\brouter\s*\.\s*(?:pushUrl|replaceUrl)\s*\(\s*\{[^)]{0,200}?\burl\s*:\s*['"]([\w\-./]+)['"]"#
        );
        for m in push.captures_iter(text) {
            if let Some((node, line)) = around(m.get(0).unwrap().start()) {
                out.push("route", json!([&m[1], node, line]));
            }
        }
    }
}

/// HarmonyOS modules keep sources in `MODULE/src/main/ets`.
fn module(path: &str) -> &str {
    path.find("/src/main/ets/")
        .or_else(|| path.find("/src/"))
        .map_or("", |at| &path[..at])
}

/// `emitter.emit` with its `on` sites, and `router.pushUrl` with the page.
pub(super) fn arkui(model: &Model, out: &mut Vec<Value>) {
    let mut emits = Groups::new();
    let mut handlers = Groups::new();
    for (path, f) in model.facts("bus") {
        let key = f[1].as_str().unwrap_or_default();
        // Numeric ids repeat across unrelated files.
        let scope = if f[4] == true { path } else { module(path) };
        let side = if f[0] == true {
            &mut emits
        } else {
            &mut handlers
        };
        side.at((scope, key)).push((path, f));
    }
    for (key, emits) in &emits.0 {
        let handlers = handlers.get(*key);
        if emits.len() > EMITTER_FANOUT || handlers.len() > EMITTER_FANOUT {
            continue;
        }
        for (_, e) in emits {
            for (path, h) in handlers {
                out.push(calls(
                    e[2].as_str().unwrap_or_default(),
                    h[2].as_str().unwrap_or_default(),
                    e[3].as_u64(),
                    json!({"synthesizedBy":"arkui-emitter", "event":key.1,
                           "registeredAt":site(path, h[3].as_u64().unwrap_or(0))}),
                ));
            }
        }
    }
    for (path, f) in model.facts("route") {
        let url = f[0].as_str().unwrap_or_default();
        let suffix = format!("/src/main/ets/{url}.ets");
        let own = format!("{}{suffix}", module(path));
        let page = match model.files.get_key_value(own.trim_start_matches('/')) {
            Some((page, _)) => Some(page),
            None => {
                let mut pages = model.files.keys().filter(|p| p.ends_with(&suffix));
                pages.next().filter(|_| pages.next().is_none())
            }
        };
        let target = page.and_then(|page| {
            model
                .file(page)
                .find(|n| is(n, &["struct"]) && list(&n["decorators"]).any(|d| d == "Entry"))
        });
        if let Some(target) = target {
            out.push(calls(
                f[1].as_str().unwrap_or_default(),
                id(target),
                f[2].as_u64(),
                json!({"synthesizedBy":"arkui-route", "event":url,
                       "registeredAt":declared(target)}),
            ));
        }
    }
}

/// `useLazyGetUserQuery` runs the endpoint `getUser` of the same file.
fn generated_hooks(source: &Source, out: &mut Facts) {
    for hook in source.of(&["function"]) {
        if hook["signature"] != "= RTK Query generated hook" {
            continue;
        }
        let Some(m) = re!(r"^use(?:Lazy)?([A-Z][A-Za-z0-9]*?)(?:Query|Mutation)$")
            .captures(get(hook, "name"))
        else {
            continue;
        };
        let endpoint = m[1][..1].to_ascii_lowercase() + &m[1][1..];
        let target = source.of(&["function"]).find(|n| n["name"] == *endpoint);
        if let Some(target) = target {
            out.push(
                "rtk",
                calls(
                    id(hook),
                    id(target),
                    start(hook),
                    json!({"synthesizedBy":"rtk-query", "via":endpoint,
                           "registeredAt":declared(hook)}),
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_need_an_end() {
        let text =
            "useState<Foo>(1); <Card a={() => <Star />}>x</Card>; f<Row >(b); <Img src='a>b' />";
        assert_eq!(tags(text), ["Card", "Star", "Img"]);
    }

    #[test]
    fn nuxt_component_names() {
        let name = |path| nuxt(path);
        assert_eq!(
            name("components/media/Card.vue").as_deref(),
            Some("MediaCard")
        );
        assert_eq!(
            name("components/base/BaseButton.vue").as_deref(),
            Some("BaseButton")
        );
        assert_eq!(name("components/NavBar.vue"), None);
        assert_eq!(name("pages/a/b.vue"), None);
    }
}
