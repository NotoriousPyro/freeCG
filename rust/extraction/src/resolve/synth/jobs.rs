// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Queued jobs and events matched by type: Celery, Spring, MediatR, Sidekiq, Laravel.

use super::text::{closing, end, get, is, re, start, Source};
use super::{calls, id, single, site, Facts, Groups, Model, Name};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};

const TARGETS: usize = 80;
const LARAVEL: usize = 200;

pub(super) fn facts(source: &Source, out: &mut Facts) {
    match source.language {
        "python" => celery(source, out),
        "java" => spring(source, out),
        "csharp" => mediatr(source, out),
        "ruby" => sidekiq(source, out),
        "php" => laravel(source, out),
        _ => {}
    }
}

fn text(fact: &Value, index: usize) -> &str {
    fact[index].as_str().unwrap_or_default()
}

/// Sites as `[source, line, name]`.
fn sites(source: &Source, key: &str, pattern: &regex::Regex, out: &mut Facts) {
    for m in pattern.captures_iter(source.clean()) {
        let at = m.get(0).unwrap().start();
        if let Some(node) = source.enclosing(at) {
            out.push(key, json!([id(node), source.line(at), &m[1]]));
        }
    }
}

fn celery(source: &Source, out: &mut Facts) {
    if source.has(&["task"]) {
        for node in source.of(&["function"]) {
            let (_, above) = source.span(start(node).saturating_sub(12), start(node) - 1);
            let decorated = above
                .lines()
                .rev()
                .take_while(|l| !re!(r"^\s*(?:async\s+def|def|class)\b").is_match(l))
                .any(|l| re!(r"^\s*@\s*(?:[A-Za-z_][\w.]*\.)?(?:shared_task|task)\b").is_match(l));
            if start(node) > 1 && decorated {
                out.push("task", id(node).into());
            }
        }
    }
    if source.has(&[".delay(", ".apply_async("]) {
        let pattern = re!(r"\b([A-Za-z_]\w*)\s*\.\s*(?:delay|apply_async)\s*\(");
        sites(source, "delay", pattern, out);
    }
}

fn spring(source: &Source, out: &mut Facts) {
    let legacy = source.has(&["ApplicationListener"]);
    if legacy || source.has(&["EventListener"]) {
        for node in source.of(&["method"]) {
            // The range of a Java method starts at its annotations.
            let (_, head) = source.span(start(node), (start(node) + 7).min(end(node)));
            let head = head
                .lines()
                .map(str::trim)
                .take_while(|l| l.starts_with('@'))
                .collect::<Vec<_>>()
                .join("\n");
            let annotated = re!(r"@(?:EventListener|TransactionalEventListener)\b").is_match(&head);
            if !annotated && !(legacy && node["name"] == "onApplicationEvent") {
                continue;
            }
            let explicit = re!(
                r"@(?:EventListener|TransactionalEventListener)\s*\(\s*([A-Z][A-Za-z0-9_]*)\.class"
            );
            let event = parameter_type(get(node, "signature"))
                .or_else(|| explicit.captures(&head).map(|m| m[1].to_owned()));
            if let Some(event) = event {
                out.push("listener", json!([event, id(node)]));
            }
        }
    }
    if source.has(&["publishEvent"]) {
        let pattern = re!(r"\.publishEvent\s*\(\s*new\s+([A-Z][A-Za-z0-9_]*)");
        sites(source, "publish", pattern, out);
    }
}

/// The first parameter's class in `void (final OrderPlaced event)`.
fn parameter_type(signature: &str) -> Option<String> {
    let open = signature.find('(')?;
    let inner = &signature[open + 1..closing(signature, open)?];
    let generic = re!(r"<[^<>]*>").replace_all(inner, "");
    let first = generic.split(',').next()?;
    let mut words = first.split_whitespace().rev();
    let (_, class) = (words.next()?, words.next()?);
    let class = class.split('<').next()?;
    re!(r"^[A-Z][A-Za-z0-9_]*$")
        .is_match(class)
        .then(|| class.into())
}

fn mediatr(source: &Source, out: &mut Facts) {
    if source.has(&["IRequestHandler", "INotificationHandler"]) {
        for class in source.of(&["class"]) {
            let (_, head) = source.span(start(class), start(class) + 3);
            let base = re!(r"(?:IRequestHandler|INotificationHandler)\s*<\s*([A-Za-z_]\w*)");
            let handle = source.of(&["method"]).find(|n| {
                n["name"] == "Handle" && start(n) >= start(class) && start(n) <= end(class)
            });
            // One line can hold several classes, so stop at the class body.
            let head = head.split('{').next().unwrap_or(head);
            if let (Some(m), Some(handle)) = (base.captures(head), handle) {
                out.push("handles", json!([&m[1], id(handle)]));
            }
        }
    }
    if source.has(&["Send", "Publish"]) {
        let call = re!(
            r"([A-Za-z_][\w.]*)\s*\.\s*(?:Send|Publish)\s*\(\s*(?:new\s+([A-Z]\w*)|([A-Za-z_]\w*))"
        );
        for m in call.captures_iter(source.clean()) {
            let at = m.get(0).unwrap().start();
            if !re!(r"(?i)mediator|sender|publisher").is_match(&m[1]) {
                continue;
            }
            let Some(node) = source.enclosing(at) else {
                continue;
            };
            let line = source.line(at);
            let class = match (m.get(2), m.get(3)) {
                (Some(class), _) => Some(class.as_str().to_owned()),
                (_, Some(name)) => local_type(source.span(start(node), line).1, name.as_str()),
                _ => None,
            };
            if let Some(class) = class {
                out.push("request", json!([id(node), line, class]));
            }
        }
    }
}

/// The class of a local from `x = new T(..)`, else from a declaration `T x`.
fn local_type(body: &str, name: &str) -> Option<String> {
    let (mut assigned, mut declared) = (None, None);
    let pattern = re!(r"\b(\w+)\s*=\s*new\s+([A-Z]\w*)");
    for m in pattern.captures_iter(body).filter(|m| m[1] == *name) {
        assigned = Some(m[2].to_owned());
    }
    for (at, _) in body.match_indices(name) {
        let after = body[at + name.len()..].chars().next();
        let head = re!(r"\b([A-Z]\w*)\s+$").captures(&body[..at]);
        if let (Some(head), true) = (
            head,
            !after.is_some_and(|c| c == '_' || c.is_alphanumeric()),
        ) {
            declared.get_or_insert(head[1].to_owned());
        }
    }
    assigned.or(declared)
}

fn sidekiq(source: &Source, out: &mut Facts) {
    if source.has(&["Sidekiq::"]) {
        for class in source.of(&["class"]) {
            let (_, body) = source.body(class);
            if !re!(r"\binclude\s+Sidekiq::(?:Job|Worker)\b").is_match(body) {
                continue;
            }
            let perform = source.of(&["method"]).find(|n| {
                n["name"] == "perform" && start(n) >= start(class) && start(n) <= end(class)
            });
            if let Some(perform) = perform {
                out.push(
                    "worker",
                    json!([class["name"], class["qualifiedName"], id(perform)]),
                );
            }
        }
    }
    if source.has(&["perform_"]) {
        let pattern =
            re!(r"([A-Z][A-Za-z0-9_]*(?:::[A-Z][A-Za-z0-9_]*)*)\s*\.\s*perform_(?:async|in|at)\b");
        sites(source, "enqueue", pattern, out);
    }
}

fn simple(name: &str) -> &str {
    name.rsplit(['\\', ':']).next().unwrap_or(name).trim()
}

fn laravel(source: &Source, out: &mut Facts) {
    if source.has(&["function handle"]) {
        for node in source.of(&["method"]).filter(|n| n["name"] == "handle") {
            let (_, head) = source.span(start(node), start(node) + 2);
            let parameter = re!(
                r"function\s+handle\s*\(\s*(?:\.\.\.\s*)?\??([A-Za-z_\\][\w\\|]*)\s+&?\s*(?:\.\.\.\s*)?\$"
            );
            let types = parameter.captures(head);
            for event in types.iter().flat_map(|m| m[1].split('|')).map(simple) {
                if event.starts_with(|c: char| c.is_ascii_uppercase()) {
                    out.push("listener", json!([event, id(node)]));
                }
            }
        }
    }
    if source.has(&["$listen"]) {
        let clean = source.clean();
        let class = r#"(?:([A-Za-z_\\][\w\\]*)::class|'([^']+)'|"([^"]+)")"#;
        let entry = super::text::rx(&format!(r"{class}\s*=>\s*\[([^\]]*)\]"));
        let class = super::text::rx(class);
        let named = |m: &regex::Captures| {
            let name = m.get(1).or(m.get(2)).or(m.get(3));
            name.map_or(String::new(), |n| simple(n.as_str()).to_owned())
        };
        let table = re!(r"\$listen\s*=\s*\[")
            .find(clean)
            .and_then(|m| Some(&clean[m.end()..closing(clean, m.end() - 1)?]));
        for m in table.iter().flat_map(|table| entry.captures_iter(table)) {
            for listener in class.captures_iter(&m[4]) {
                out.push("listens", json!([named(&m), named(&listener)]));
            }
        }
    }
    if source.has(&["event("]) {
        let pattern = re!(r"\bevent\s*\(\s*new\s+\\?([A-Za-z_][\w\\]*)");
        sites(source, "publish", pattern, out);
    }
}

/// Link sites `[source, line, name]` to the targets of each name.
fn link<'a>(
    model: &Model<'a>,
    key: &str,
    extension: &str,
    by: &str,
    cap: usize,
    out: &mut Vec<Value>,
    targets: impl Fn(&'a str, &'a str) -> Vec<&'a str>,
) {
    let mut added = HashMap::<_, HashSet<_>>::new();
    for (path, f) in model.facts(key).filter(|(p, _)| p.ends_with(extension)) {
        let seen = added.entry(path).or_default();
        if seen.len() >= cap {
            continue;
        }
        let (source, name) = (text(f, 0), f[2].as_str().unwrap_or_default());
        for target in targets(path, name) {
            if target != source && seen.insert((source, target)) {
                let line = f[1].as_u64();
                let via = if extension == ".php" {
                    simple(name)
                } else {
                    name
                };
                out.push(calls(
                    source,
                    target,
                    line,
                    json!({"synthesizedBy":by, "via":via,
                           "registeredAt":site(path, line.unwrap_or(0))}),
                ));
            }
        }
    }
}

pub(super) fn edges(model: &Model, out: &mut Vec<Value>) {
    let tasks: HashSet<_> = model
        .facts("task")
        .filter_map(|(_, f)| f.as_str())
        .collect();
    if !tasks.is_empty() {
        link(
            model,
            "delay",
            ".py",
            "celery-dispatch",
            TARGETS,
            out,
            |path, name| {
                let task = |n: &&Value| tasks.contains(id(n));
                let name = Name {
                    path,
                    language: "python",
                    text: name,
                    member: false,
                };
                // The decorator already proves a task, so other functions do not compete.
                let found = model
                    .target(name, &["function"])
                    .filter(task)
                    .or_else(|| single(model.named(name.text).iter().copied().filter(task)));
                found.map(id).into_iter().collect()
            },
        );
    }

    let mut listeners = Groups::new();
    for (path, f) in model.facts("listener") {
        listeners
            .at((path.ends_with(".java"), text(f, 0)))
            .push(text(f, 1));
    }
    link(
        model,
        "publish",
        ".java",
        "spring-event",
        TARGETS,
        out,
        |_, name| listeners.get((true, name)).to_vec(),
    );

    let mut handlers = Groups::new();
    for (_, f) in model.facts("handles") {
        handlers.at(text(f, 0)).push(text(f, 1));
    }
    link(
        model,
        "request",
        ".cs",
        "mediatr-dispatch",
        TARGETS,
        out,
        |_, name| handlers.get(name).to_vec(),
    );

    let workers: Vec<_> = model.facts("worker").map(|(_, f)| f).collect();
    link(
        model,
        "enqueue",
        ".rb",
        "sidekiq-dispatch",
        TARGETS,
        out,
        |_, name| {
            // `Admin::MailWorker` is exact. A bare name must be the only one.
            let exact = workers
                .iter()
                .find(|w| name.contains("::") && text(w, 1) == name);
            let last = name.rsplit("::").next().unwrap_or(name);
            let mut named = workers.iter().filter(|w| text(w, 0) == last);
            let only = named.next().filter(|_| named.next().is_none());
            exact.or(only).map(|w| text(w, 2)).into_iter().collect()
        },
    );

    for (_, f) in model.facts("listens") {
        let handle = model
            .named(text(f, 1))
            .iter()
            .filter(|n| is(n, &["class"]) && n["language"] == "php")
            .find_map(|c| model.members(id(c)).iter().find(|m| m["name"] == "handle"));
        if let Some(handle) = handle {
            let list = listeners.at((false, text(f, 0)));
            if !list.contains(&id(handle)) {
                list.push(id(handle));
            }
        }
    }
    link(
        model,
        "publish",
        ".php",
        "laravel-event",
        LARAVEL,
        out,
        |_, name| listeners.get((false, simple(name))).to_vec(),
    );
}

#[test]
fn types_of_parameters_and_locals() {
    for (signature, class) in [
        ("void (final OrderPlaced event)", Some("OrderPlaced")),
        ("void (Event<A, B> event, int n)", Some("Event")),
        ("void (int n)", None),
        ("void ()", None),
    ] {
        assert_eq!(parameter_type(signature).as_deref(), class, "{signature}");
    }
    let body = "void Ship(Order note) { var c = new Cancel(); Send(";
    assert_eq!(local_type(body, "c").as_deref(), Some("Cancel"));
    assert_eq!(local_type(body, "note").as_deref(), Some("Order"));
    assert_eq!(local_type(body, "not"), None);
}
