// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Callback registries, closure collections, event emitters and React Native events.

use super::text::{get, re, start, Source, CALLABLE};
use super::{calls, family, id, site, string, Facts, Groups, Model, Name, FANOUT, FUNCTIONS};
use crate::parallel;
use crate::resolve::Link;
use crate::value::{json, Value};

/// Handlers or dispatchers of one event before it counts as generic.
const EVENT_FANOUT: usize = 6;
const FIELD_FANOUT: usize = 8;

/// A callback argument must be the whole argument: `f`, `this.f` or `f.bind(..)`.
fn whole(text: &str, end: usize) -> bool {
    let rest = text.get(end..).unwrap_or_default();
    let rest = rest.trim_start();
    rest.is_empty() || rest.starts_with([',', ')']) || rest.starts_with(".bind(")
}

/// A parameter of the enclosing function hides an outer name.
fn parameter(source: &Source, offset: usize, name: &str) -> bool {
    source
        .enclosing(offset)
        .is_some_and(|f| super::has_word(get(f, "signature"), name))
}

pub(super) fn facts(source: &Source, out: &mut Facts) {
    registry(source, out);
    if matches!(source.language, "swift" | "kotlin") {
        collections(source, out);
    }
    events(source, out);
    native_events(source, out);
}

fn registry(source: &Source, out: &mut Facts) {
    let registrar = re!(
        r"^(on[A-Z]\w*|subscribe|addListener|addEventListener|register|watch|listen|addCallback)$"
    );
    let dispatcher = re!(r"(?i)(emit|trigger|notify|dispatch|fire|publish|flush)");
    if source.has(&["this."]) {
        for node in source.of(FUNCTIONS) {
            let name = get(node, "name");
            if registrar.is_match(name) {
                let (_, body) = source.body(node);
                if let Some(m) = re!(r"this\.(\w+)\.(?:add|push|set)\(").captures(body) {
                    out.push("registrar", json!([id(node), &m[1]]));
                }
            }
            if dispatcher.is_match(name) {
                let (_, body) = source.body(node);
                let field = re!(r"\bof\s+(?:Array\.from\(\s*)?this\.(\w+)")
                    .captures(body)
                    .or_else(|| re!(r"this\.(\w+)\.forEach\(").captures(body));
                if let Some(m) = field {
                    out.push("dispatcher", json!([id(node), &m[1], start(node)]));
                }
            }
        }
    }
    let call = re!(
        r"\b(on[A-Z]\w*|subscribe|addListener|addEventListener|register|watch|listen|addCallback)[ \t]*\([ \t]*(this\.)?(\w+)"
    );
    if !call.is_match(source.raw) {
        return;
    }
    let text = source.clean();
    for m in call.captures_iter(text) {
        let (at, arg) = (m.get(0).unwrap(), &m[3]);
        let member = m.get(2).is_some();
        if whole(text, at.end())
            && !arg.starts_with(|c: char| c.is_ascii_digit())
            && (member || !parameter(source, at.start(), arg))
        {
            out.push(
                "registration",
                json!([source.line(at.start()), &m[1], arg, member]),
            );
        }
    }
}

/// `onUpdate(cb) { this.callbacks.add(cb) }` with `triggerUpdate()` running them.
pub(super) fn callbacks(model: &Model, out: &mut Vec<Value>) {
    let mut dispatchers = Groups::new();
    for (path, f) in model.facts("dispatcher") {
        dispatchers.at((path, get_at(f, 1))).push(f);
    }
    let mut registrars = std::collections::HashMap::new();
    for (path, f) in model.facts("registrar") {
        let field = get_at(f, 1);
        if !dispatchers.get((path, field)).is_empty() {
            registrars.insert(get_at(f, 0), (path, field, 0usize));
        }
    }
    if registrars.is_empty() {
        return;
    }
    let mut sites = Groups::new();
    for (path, f) in model.facts("registration") {
        sites
            .at((path, f[0].as_u64().unwrap_or(0), get_at(f, 1)))
            .push(f);
    }
    let known = |e: &&Link| e.kind == "calls" && registrars.contains_key(string(&e.target));
    let edges = parallel::map(model.resolved, |edges| {
        edges.iter().filter(known).collect::<Vec<_>>()
    });
    for edge in edges.into_iter().flatten() {
        let Some((path, field, added)) = registrars.get_mut(string(&edge.target)) else {
            continue;
        };
        let (Some(caller), Some(registrar), Some(line)) = (
            model.node(string(&edge.source)),
            model.node(string(&edge.target)),
            edge.line.as_u64(),
        ) else {
            continue;
        };
        let (from, via) = (get(caller, "filePath"), get(registrar, "name"));
        let Some(f) = sites.get((from, line, via)).first() else {
            continue;
        };
        let name = Name {
            path: from,
            language: get(caller, "language"),
            text: get_at(f, 2),
            member: f[3] == true,
        };
        let Some(handler) = model.target(name, FUNCTIONS) else {
            continue;
        };
        for d in dispatchers.get((path, field)) {
            if *added < FANOUT && get_at(d, 0) != id(handler) {
                out.push(calls(
                    get_at(d, 0),
                    id(handler),
                    d[2].as_u64(),
                    json!({"synthesizedBy":"callback", "via":via, "field":*field,
                           "registeredAt":site(from, line)}),
                ));
                *added += 1;
            }
        }
    }
}

fn get_at(fact: &Value, index: usize) -> &str {
    fact[index].as_str().unwrap_or_default()
}

fn collections(source: &Source, out: &mut Facts) {
    if source.has(&[".forEach"]) {
        for node in source.of(FUNCTIONS) {
            let (from, body) = source.body(node);
            let mut seen = Vec::new();
            for m in re!(r"(\w+)\.forEach\s*\{\s*(?:\$0|it)\s*\(").captures_iter(body) {
                if !seen.contains(&m.get(1).unwrap().as_str()) {
                    seen.push(m.get(1).unwrap().as_str());
                    let line = source.line(from + m.get(0).unwrap().start());
                    out.push("invokes", json!([id(node), &m[1], line]));
                }
            }
        }
    }
    if source.has(&[".append(", ".add(", ".push(", ".insert("]) {
        for node in source.of(FUNCTIONS) {
            let (from, body) = source.body(node);
            let write =
                re!(r"(\w+)\.write\s*\{\s*\$0(?:\.(\w+))?\.(?:append|add|push|insert)\s*\(");
            let direct = re!(r"(\w+)\.(?:append|add|push|insert)\s*\(");
            let mut seen = Vec::new();
            for m in write.captures_iter(body).chain(direct.captures_iter(body)) {
                let field = m.get(2).or(m.get(1)).unwrap().as_str();
                if !field.bytes().all(|b| b.is_ascii_digit()) && !seen.contains(&field) {
                    seen.push(field);
                    let line = source.line(from + m.get(0).unwrap().start());
                    out.push("appends", json!([id(node), field, line]));
                }
            }
        }
    }
}

/// `validators.forEach { $0() }` with the methods that append to `validators`.
pub(super) fn closures(model: &Model, out: &mut Vec<Value>) {
    let mut invokes = Groups::new();
    let mut appends = Groups::new();
    for (path, f) in model.facts("invokes") {
        invokes.at((path.ends_with(".swift"), get_at(f, 1))).push(f);
    }
    if invokes.0.is_empty() {
        return;
    }
    for (path, f) in model.facts("appends") {
        appends
            .at((path.ends_with(".swift"), get_at(f, 1)))
            .push((path, f));
    }
    for (key, dispatchers) in &invokes.0 {
        let registrars = appends.get(*key);
        if dispatchers.len() > FIELD_FANOUT || registrars.len() > FIELD_FANOUT {
            continue;
        }
        for d in dispatchers {
            for (path, r) in registrars {
                out.push(calls(
                    get_at(d, 0),
                    get_at(r, 0),
                    d[2].as_u64(),
                    json!({"synthesizedBy":"closure-collection", "field":key.1,
                           "registeredAt":site(path, r[2].as_u64().unwrap_or(0))}),
                ));
            }
        }
    }
}

fn events(source: &Source, out: &mut Facts) {
    if source.has(&[".emit(", ".fire(", ".dispatchEvent("]) {
        let emit = re!(r#"\.(?:emit|fire|dispatchEvent)\(\s*(?:'([^'"]+)'|"([^'"]+)")"#);
        for m in emit.captures_iter(source.clean()) {
            if let Some(node) = source.enclosing(m.get(0).unwrap().start()) {
                let event = m.get(1).or(m.get(2)).unwrap().as_str();
                out.push("emit", json!([event, id(node)]));
            }
        }
    }
    if source.has(&[".on(", ".once(", ".addListener("]) {
        let on = re!(
            r#"\.(?:on|once|addListener)\(\s*(?:'([^'"]+)'|"([^'"]+)")\s*,\s*(?:(?:async\s+)?function\s+(\w+)|((?:\w+\.)*)(\w+))"#
        );
        let text = source.clean();
        for m in on.captures_iter(text) {
            let at = m.get(0).unwrap();
            let event = m.get(1).or(m.get(2)).unwrap().as_str();
            let line = source.line(at.start());
            // A subscription inside a wrapper is reached through the wrapper.
            let wrapper = source
                .around(line, CALLABLE)
                .or_else(|| source.around(line, &["constant", "variable"]))
                .map(id);
            let (name, member) = match m.get(3) {
                Some(name) => (name.as_str(), false),
                None => {
                    let member = matches!(&m[4], "this." | "self.");
                    let known = member || m[4].is_empty() && !parameter(source, at.start(), &m[5]);
                    let known = known && whole(text, at.end());
                    (
                        if known {
                            m.get(5).unwrap().as_str()
                        } else {
                            ""
                        },
                        member,
                    )
                }
            };
            out.push("on", json!([event, line, name, member, wrapper]));
        }
    }
}

/// Handlers by event. A script wrapper can stand in for a handler it is given.
fn handlers<'a>(model: &Model<'a>, wrappers: bool) -> Groups<&'a str, (&'a str, String)> {
    let mut handlers = Groups::new();
    for (path, f) in model.facts("on") {
        let language = language(model, path);
        if wrappers && family(language) != "js" {
            continue;
        }
        let name = Name {
            path,
            language,
            text: get_at(f, 2),
            member: f[3] == true,
        };
        let wrapper = f[4].as_str().filter(|_| wrappers);
        let Some(node) = model.target(name, FUNCTIONS).map(id).or(wrapper) else {
            continue;
        };
        // The last registration of a handler is the one reported.
        let registered = site(path, f[1].as_u64().unwrap_or(0));
        let list: &mut Vec<(&str, String)> = handlers.at(get_at(f, 0));
        match list.iter_mut().find(|(n, _)| *n == node) {
            Some(entry) => entry.1 = registered,
            None => list.push((node, registered)),
        }
    }
    handlers
}

pub(super) fn language<'a>(model: &Model<'a>, path: &str) -> &'a str {
    model
        .file(path)
        .find_map(|n| n["language"].as_str())
        .unwrap_or_default()
}

fn channel(
    model: &Model,
    emits: &str,
    handlers: &Groups<&str, (&str, String)>,
    by: &str,
    out: &mut Vec<Value>,
) {
    let mut dispatchers = Groups::new();
    for (_, f) in model.facts(emits) {
        let list = dispatchers.at(get_at(f, 0));
        if !list.contains(&get_at(f, 1)) {
            list.push(get_at(f, 1));
        }
    }
    for (event, dispatchers) in &dispatchers.0 {
        let handlers = handlers.get(event);
        if dispatchers.len() > EVENT_FANOUT || handlers.len() > EVENT_FANOUT {
            continue;
        }
        for d in dispatchers {
            for (handler, registered) in handlers {
                out.push(calls(
                    d,
                    handler,
                    None,
                    json!({"synthesizedBy":by, "event":event, "registeredAt":registered}),
                ));
            }
        }
    }
}

/// `emit('e')` with the named handlers of `on('e', handler)`.
pub(super) fn emitters(model: &Model, out: &mut Vec<Value>) {
    if model.any("emit") {
        channel(model, "emit", &handlers(model, false), "event-emitter", out);
    }
}

fn native_events(source: &Source, out: &mut Facts) {
    let mut send = |pattern: &regex::Regex| {
        for m in pattern.captures_iter(source.clean()) {
            if let Some(node) = source.enclosing(m.get(0).unwrap().start()) {
                out.push("send", json!([&m[1], id(node)]));
            }
        }
    };
    let ends = |any: &[&str]| any.iter().any(|e| source.path.ends_with(e));
    if ends(&[".m", ".mm"]) && source.has(&["sendEventWithName"]) {
        send(re!(r#"\bsendEventWithName\s*:\s*@"([^"]+)""#));
    }
    if ends(&[".swift"]) && source.has(&["sendEvent"]) {
        send(re!(r#"\bsendEvent\s*\(\s*withName\s*:\s*"([^"]+)""#));
    }
    if ends(&[".java", ".kt"]) && source.has(&[".emit"]) {
        send(re!(r#"\.emit\s*\(\s*"([^"]+)"\s*,"#));
    }
    if ends(&[".java", ".kt", ".swift"]) && source.has(&["sendEvent"]) {
        send(re!(r#"\bsendEvent\s*\([^;{}]*?"([^"]+)""#));
    }
}

/// A native `sendEvent` with the script side that listens for it.
pub(super) fn react_native(model: &Model, out: &mut Vec<Value>) {
    if model.any("send") {
        channel(
            model,
            "send",
            &handlers(model, true),
            "rn-event-channel",
            out,
        );
    }
}
