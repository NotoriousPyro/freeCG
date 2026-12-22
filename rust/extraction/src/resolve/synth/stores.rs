// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Handlers behind a table or store: Gin, Redux thunks, object registries, Pinia, Vuex.

use super::observers::language;
use super::text::{closing, end, get, has_word, is, re, split, start, Source};
use super::{
    calls, directory, family, id, list, single, site, Facts, Groups, Model, Name, FANOUT, FUNCTIONS,
};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};

const THUNKS: usize = 24;
const PINIA: usize = 80;
const VUEX: usize = 120;
/// Methods that run a registered command object.
const ENTRIES: &[&str] = &[
    "execute", "run", "handle", "perform", "process", "call", "apply", "dispatch",
];

pub(super) fn facts(source: &Source, out: &mut Facts) {
    if source.language == "go" {
        routes(source, out);
    }
    if !matches!(
        source.language,
        "typescript" | "tsx" | "javascript" | "jsx" | "vue"
    ) {
        return;
    }
    if source.has(&["Thunk"]) {
        dispatched_thunks(source, out);
    }
    if source.language != "vue" {
        registry(source, out);
    }
    if source.has(&["Store", "defineStore"]) {
        store_calls(source, out);
    }
    string_dispatch(source, out);
}

fn text(fact: &Value, index: usize) -> &str {
    fact[index].as_str().unwrap_or_default()
}

fn routes(source: &Source, out: &mut Facts) {
    if source.has(&[".handlers"]) {
        for node in source.of(&["method"]) {
            if re!(r"\.handlers\s*\[[^\]]*\]\s*\(").is_match(source.body(node).1) {
                out.push("gin", json!([id(node), start(node)]));
            }
        }
    }
    let register = re!(r"\.(?:Use|GET|POST|PUT|PATCH|DELETE|OPTIONS|HEAD|Any|Handle)\s*\(");
    if !register.is_match(source.raw) {
        return;
    }
    let clean = source.clean();
    for m in register.find_iter(clean) {
        let Some(close) = closing(clean, m.end() - 1) else {
            continue;
        };
        for argument in split(&clean[m.end()..close], b',') {
            // `auth`, `gin.Logger()` or `h.List`, but no path or closure.
            let handler = re!(r"^(?:([A-Za-z_]\w*)\.)?([A-Za-z_]\w*)\s*(?:\(\s*\))?$");
            if let Some(h) = handler.captures(argument.trim()) {
                let qualifier = h.get(1).map(|q| q.as_str());
                out.push("handler", json!([&h[2], qualifier, source.line(m.start())]));
            }
        }
    }
}

/// `Context.Next` runs every handler that a route registers.
pub(super) fn gin(model: &Model, out: &mut Vec<Value>) {
    if !model.any("gin") {
        return;
    }
    let mut handlers: Vec<(&Value, &str, String)> = Vec::new();
    for (path, f) in model.facts("handler") {
        let go = model.named(text(f, 0)).iter().copied();
        let pool = go.filter(|n| n["language"] == "go" && is(n, FUNCTIONS));
        fn place<'n>(n: &&'n Value) -> &'n str {
            directory(get(n, "filePath"))
        }
        let found = match f[1].as_str() {
            None => pool
                .clone()
                .find(|n| is(n, &["function"]) && place(n) == directory(path)),
            Some(package) => pool
                .clone()
                .find(|n| is(n, &["function"]) && place(n).rsplit('/').next() == Some(package))
                .or_else(|| single(pool)),
        };
        if let Some(node) = found.filter(|n| !handlers.iter().any(|h| id(h.0) == id(n))) {
            handlers.push((node, text(f, 0), site(path, f[2].as_u64().unwrap_or(0))));
        }
    }
    for (_, f) in model.facts("gin") {
        for (node, via, registered) in handlers.iter().take(FANOUT) {
            out.push(calls(
                text(f, 0),
                id(node),
                f[1].as_u64(),
                json!({"synthesizedBy":"gin-middleware-chain", "via":via,
                       "registeredAt":registered}),
            ));
        }
    }
}

fn thunk(node: &Value) -> bool {
    re!(r"create(?:Async)?Thunk").is_match(get(node, "signature"))
}

fn dispatched_thunks(source: &Source, out: &mut Facts) {
    for node in source.of(&["constant"]).filter(|n| thunk(n)) {
        let (from, body) = source.body(node);
        for m in re!(r"\bdispatch\s*\(\s*([A-Za-z_]\w*)\s*[(),]").captures_iter(body) {
            let line = source.line(from + m.get(0).unwrap().start());
            out.push("thunk", json!([id(node), line, &m[1]]));
        }
    }
}

/// A thunk body is an argument, so its `dispatch(next())` has no caller of its own.
pub(super) fn thunks(model: &Model, out: &mut Vec<Value>) {
    let mut added = HashMap::<_, usize>::new();
    for (path, f) in model.facts("thunk") {
        let name = Name {
            path,
            language: language(model, path),
            text: text(f, 2),
            member: false,
        };
        // A thunk or action creator wins over a helper with its name.
        let target = model
            .target(name, &["constant"])
            .or_else(|| model.target(name, &["function"]));
        let count = added.entry(text(f, 0)).or_default();
        if let Some(target) = target.filter(|t| id(t) != text(f, 0) && *count < THUNKS) {
            *count += 1;
            out.push(calls(
                text(f, 0),
                id(target),
                f[1].as_u64(),
                json!({"synthesizedBy":"redux-thunk", "via":name.text,
                       "registeredAt":site(path, f[1].as_u64().unwrap_or(0))}),
            ));
        }
    }
}

fn registry(source: &Source, out: &mut Facts) {
    let site =
        re!(r"((?:this\.)?[A-Za-z_$][\w$]*)\s*\[\s*([A-Za-z_$][\w$.]*)\s*\]\s*(?:\(|\.[A-Za-z_$])");
    // Minified bundles are full of short lookups.
    let lines = source.raw.bytes().filter(|&b| b == b'\n').count() + 1;
    if source.raw.len() / lines > 200 || !site.is_match(source.raw) {
        return;
    }
    let clean = source.clean();
    let bare = |name: &str| name.trim_start_matches("this.").to_owned();
    let mut tables = HashMap::new();
    let assign = re!(
        r"(?:(?:const|let|var)\s+([A-Za-z_$][\w$]*)|((?:this\.)?[A-Za-z_$][\w$]*))\s*(?::[^=;{}()]+)?=\s*\{"
    );
    for m in assign.captures_iter(clean) {
        let at = m.get(0).unwrap();
        let Some(close) = closing(clean, at.end() - 1) else {
            continue;
        };
        let mut names = Vec::new();
        for entry in split(&clean[at.end()..close], b',') {
            let pair = re!(r#"^\s*(?:\[[^\]]+\]|['"]?[\w$]+['"]?)\s*:\s*([A-Za-z_$][\w$]*)\s*$"#);
            if let Some(p) = pair.captures(entry) {
                let name = p.get(1).unwrap().as_str();
                if name.len() >= 3 && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if names.len() >= 2 {
            let name = m.get(1).or(m.get(2)).unwrap().as_str();
            tables
                .entry(bare(name))
                .or_insert((names, source.line(at.start())));
        }
    }
    if tables.is_empty() {
        return;
    }
    for m in site.captures_iter(clean) {
        let at = m.get(0).unwrap();
        let (Some((names, line)), Some(node)) =
            (tables.get(&bare(&m[1])), source.enclosing(at.start()))
        else {
            continue;
        };
        // `new table[key](..).execute()` or `table[key].execute()`
        let bracket = m.get(2).unwrap().end();
        let mut rest = clean[bracket..]
            .trim_start()
            .trim_start_matches(']')
            .trim_start();
        if rest.starts_with('(') {
            rest = closing(rest, 0).map_or("", |c| rest[c + 1..].trim_start());
        }
        let chained = re!(r"^\.\s*([A-Za-z_$][\w$]*)").captures(rest);
        let chained = chained.map(|c| c[1].to_owned());
        out.push(
            "registry",
            json!([id(node), source.line(at.start()), chained, line, names]),
        );
    }
}

/// `commands[name]()` with every callable in the literal `commands = {..}`.
pub(super) fn registries(model: &Model, out: &mut Vec<Value>) {
    for (path, f) in model.facts("registry") {
        let mut added = HashSet::new();
        for via in list(&f[4]).filter_map(Value::as_str) {
            if added.len() >= FANOUT {
                break;
            }
            let name = Name {
                path,
                language: language(model, path),
                text: via,
                member: false,
            };
            let Some(mut target) = model.target(name, &["function", "class"]) else {
                continue;
            };
            if is(target, &["class"]) {
                let methods = model.members(id(target));
                let named = |name: &str| methods.iter().find(|m| m["name"] == name);
                target = f[2]
                    .as_str()
                    .filter(|c| ENTRIES.contains(c))
                    .and_then(named)
                    .or_else(|| methods.iter().find(|m| ENTRIES.contains(&get(m, "name"))))
                    .or_else(|| named("constructor"))
                    .copied()
                    .unwrap_or(target);
            }
            if id(target) != text(f, 0) && added.insert(id(target)) {
                out.push(calls(
                    text(f, 0),
                    id(target),
                    f[1].as_u64(),
                    json!({"synthesizedBy":"object-registry", "via":via,
                           "registeredAt":site(path, f[3].as_u64().unwrap_or(0))}),
                ));
            }
        }
    }
}

/// The function at an offset, or the component that a Vue `setup` belongs to.
fn owner<'a>(source: &Source<'a>, offset: usize) -> Option<&'a Value> {
    source
        .enclosing(offset)
        .or_else(|| source.of(&["component"]).next())
}

fn store_calls(source: &Source, out: &mut Facts) {
    let clean = source.clean();
    for m in re!(r"\bconst\s+(\w+)\s*=\s*defineStore\s*\(").captures_iter(clean) {
        out.push("store", json!(&m[1]));
    }
    let mut bound = HashMap::<_, Vec<_>>::new();
    for m in re!(r"\bconst\s+(\w+)\s*=\s*(?:await\s+)?(use[A-Z]\w*)\s*\(").captures_iter(clean) {
        let at = m.get(0).unwrap().start();
        let scope = source
            .enclosing(at)
            .map_or((0, u64::MAX), |n| (start(n), end(n)));
        let entry = bound.entry(m.get(1).unwrap().as_str()).or_default();
        entry.push((at, scope, m.get(2).unwrap().as_str()));
    }
    if bound.is_empty() {
        return;
    }
    for m in re!(r"(\w+)\s*\.\s*(\w+)\s*\(").captures_iter(clean) {
        let Some(bindings) = bound.get(&m[1]) else {
            continue;
        };
        let at = m.get(0).unwrap().start();
        let line = source.line(at);
        let hidden = source
            .enclosing(at)
            .is_some_and(|f| has_word(get(f, "signature"), &m[1]));
        let factory = bindings
            .iter()
            .rfind(|(_, scope, _)| scope.0 <= line && line <= scope.1);
        if let (Some((_, _, factory)), Some(node), false) = (factory, owner(source, at), hidden) {
            out.push("action", json!([id(node), line, factory, &m[2]]));
        }
    }
}

/// `const cart = useCartStore(); cart.add()` with the store's `add`.
pub(super) fn pinia(model: &Model, out: &mut Vec<Value>) {
    let stores: HashSet<_> = model
        .facts("store")
        .filter_map(|(path, f)| Some((path, f.as_str()?)))
        .collect();
    if stores.is_empty() {
        return;
    }
    let mut added = HashMap::<_, HashSet<_>>::new();
    for (path, f) in model.facts("action") {
        let factory = text(f, 2);
        let name = Name {
            path,
            language: language(model, path),
            text: factory,
            member: false,
        };
        let known = |n: &&Value| stores.contains(&(get(n, "filePath"), get(n, "name")));
        let store = model
            .target(name, &["constant", "variable", "function"])
            .filter(known)
            .or_else(|| {
                // Nuxt imports stores without a statement.
                model
                    .module(path, factory)
                    .is_none()
                    .then(|| single(model.named(factory).iter().copied().filter(known)))?
            });
        let action = store.and_then(|s| {
            model
                .file(get(s, "filePath"))
                .find(|n| is(n, &["function"]) && n["name"] == f[3])
        });
        let seen = added.entry(path).or_default();
        if let Some(action) = action.filter(|a| id(a) != text(f, 0) && seen.len() < PINIA) {
            if seen.insert((text(f, 0), id(action))) {
                out.push(calls(
                    text(f, 0),
                    id(action),
                    f[1].as_u64(),
                    json!({"synthesizedBy":"pinia-store", "via":f[3],
                           "registeredAt":site(path, f[1].as_u64().unwrap_or(0))}),
                ));
            }
        }
    }
}

fn string_dispatch(source: &Source, out: &mut Facts) {
    let signal = re!(r"\b(?:defineStore|createStore|Vuex|mutations|actions|getters|namespaced)\b");
    if signal.is_match(source.raw) {
        let mut found = signal.find_iter(source.clean()).map(|m| m.as_str());
        let first = found.next();
        if first.is_some() && found.any(|s| Some(s) != first) {
            out.push("vuex", true.into());
        }
    }
    if source.has(&["dispatch(", "commit("]) {
        let site = re!(r#"\b(?:dispatch|commit)\s*\(\s*['"]([A-Za-z][\w/]*)['"]"#);
        for m in site.captures_iter(source.clean()) {
            let at = m.get(0).unwrap().start();
            if let Some(node) = owner(source, at) {
                out.push("commit", json!([id(node), source.line(at), &m[1]]));
            }
        }
    }
}

/// `dispatch('user/login')` with `login` in the store module `user`.
pub(super) fn vuex(model: &Model, out: &mut Vec<Value>) {
    let stores: HashSet<_> = model.facts("vuex").map(|(path, _)| path).collect();
    if stores.is_empty() {
        return;
    }
    let mut added = Groups::new();
    for (path, f) in model.facts("commit") {
        let key = text(f, 2);
        let mut segments = key.rsplit('/');
        let name = segments.next().unwrap_or(key);
        let pool: Vec<_> = model
            .named(name)
            .iter()
            .copied()
            .filter(|n| {
                is(n, &["function"])
                    && family(get(n, "language")) == "js"
                    && stores.contains(get(n, "filePath"))
            })
            .collect();
        let exact = match segments.next() {
            Some(module) => pool.iter().find(|n| {
                let path = get(n, "filePath");
                path.split(['/', '.']).skip(1).any(|part| part == module)
            }),
            None => pool.iter().find(|n| get(n, "filePath") == path),
        };
        let target = exact.copied().or_else(|| single(pool.iter().copied()));
        let seen: &mut Vec<(&str, &str)> = added.at(path);
        if let Some(target) = target.filter(|t| id(t) != text(f, 0) && seen.len() < VUEX) {
            let pair = (text(f, 0), id(target));
            if !seen.contains(&pair) {
                seen.push(pair);
                out.push(calls(
                    pair.0,
                    pair.1,
                    f[1].as_u64(),
                    json!({"synthesizedBy":"vuex-dispatch", "via":key,
                           "registeredAt":site(path, f[1].as_u64().unwrap_or(0))}),
                ));
            }
        }
    }
}
