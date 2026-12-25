// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Dispatch that types decide: overrides, Go method sets, Kotlin `expect`, gRPC
//! stubs, implementations on another platform and MyBatis statements.

use super::text::{closing, get, has_word, is, start, Source};
use super::{
    calls, declared, directory, edge, family, id, list, single, string, Facts, Groups, Link, Model,
    FANOUT,
};
use crate::{
    parallel,
    value::{json, Value},
};
use std::collections::{HashMap, HashSet};

const TYPES: &[&str] = &["struct", "class", "interface", "enum", "type_alias"];

/// Parameters and results of a signature such as `(a, b int) (string, error)`.
fn arity(signature: &str) -> Option<(usize, usize)> {
    let open = signature.find('(')?;
    let close = closing(signature, open)?;
    let count = |list: &str| {
        let (mut depth, mut commas) = (0i32, 0);
        let list = list.trim().trim_end_matches(',');
        for b in list.bytes() {
            match b {
                b'(' | b'[' | b'{' | b'<' => depth += 1,
                b')' | b']' | b'}' | b'>' => depth -= 1,
                b',' if depth == 0 => commas += 1,
                _ => {}
            }
        }
        if list.is_empty() {
            0
        } else {
            commas + 1
        }
    };
    let results = signature[close + 1..].trim();
    let results = match results.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        Some(inner) => count(inner),
        None => usize::from(!results.is_empty()),
    };
    Some((count(&signature[open + 1..close]), results))
}

/// C++ methods carry no static flag.
pub(super) fn facts(source: &Source, out: &mut Facts) {
    if source.language == "cpp" && source.has(&["static"]) {
        for node in source.of(&["method"]) {
            let head = source.body(node).1.split(['(', '{']).next();
            if head.is_some_and(|head| has_word(head, "static")) {
                out.push("static", id(node).into());
            }
        }
    }
}

/// Methods declared in another file than their type, and implicit `implements`.
pub(super) fn go(model: &Model) -> Vec<Value> {
    let mut out = Vec::new();
    let positions: Vec<_> = (0..model.files.len()).collect();
    let own = |i: &usize| super::super::nodes(model.files.at(*i).1).any(|n| n["language"] == "go");
    if !parallel::map(&positions, own).contains(&true) {
        return out;
    }
    let go = |kinds: &'static [&str]| model.of(kinds).filter(|n| n["language"] == "go");
    let mut types = HashMap::new();
    for node in go(TYPES) {
        let key = (directory(get(node, "filePath")), get(node, "name"));
        types.entry(key).or_insert(node);
    }
    if types.is_empty() {
        return out;
    }
    let owned: HashSet<_> = types
        .values()
        .flat_map(|t| model.members(id(t)))
        .map(|m| id(m))
        .collect();
    let mut sets = HashMap::<_, Vec<_>>::new();
    for node in types.values() {
        sets.insert(id(node), model.members(id(node)).to_vec());
    }
    for method in go(&["method"]).filter(|m| !owned.contains(id(m))) {
        let Some((receiver, _)) = get(method, "qualifiedName").rsplit_once("::") else {
            continue;
        };
        let key = (directory(get(method, "filePath")), receiver);
        if let Some(owner) = types.get(&key) {
            sets.entry(id(owner)).or_default().push(method);
            out.push(
                json!({"source":id(owner), "target":id(method), "kind":"contains",
                            "line":start(method)}),
            );
        }
    }

    // An embedded interface adds its methods.
    let mut embedded = HashMap::<_, Vec<_>>::new();
    for (source, target) in supers(model) {
        embedded.entry(*source).or_default().push(id(target));
    }
    let shape = |m: &Value| m["signature"].as_str().and_then(arity);
    let structs: Vec<_> = go(&["struct"])
        .filter(|s| sets.get(id(s)).is_some_and(|m| !m.is_empty()))
        .collect();
    // Structs by the names of their methods, in order.
    let mut with = HashMap::<_, Vec<usize>>::new();
    for (at, node) in structs.iter().enumerate() {
        for method in &sets[id(node)] {
            let list = with.entry(get(method, "name")).or_default();
            if list.last() != Some(&at) {
                list.push(at);
            }
        }
    }
    let interfaces: Vec<_> = go(&["interface"]).collect();
    let found = parallel::map(&interfaces, |interface| {
        let mut out = Vec::new();
        let mut wanted = HashMap::new();
        let (mut queue, mut seen) = (vec![id(interface)], HashSet::new());
        while let Some(next) = queue.pop() {
            if seen.insert(next) {
                for m in sets.get(next).into_iter().flatten() {
                    wanted.insert(get(m, "name"), *m);
                }
                queue.extend(embedded.get(next).into_iter().flatten());
            }
        }
        // One without the rarest method does not satisfy it.
        let some = wanted.keys().map(|name| with.get(name));
        let Some(Some(some)) = some.min_by_key(|list| list.map_or(0, Vec::len)) else {
            return out;
        };
        let wanted: Vec<_> = wanted.iter().map(|(name, m)| (*name, shape(m))).collect();
        let place = directory(get(interface, "filePath"));
        let satisfies = |candidate: &&Value| {
            let have = &sets[id(candidate)];
            wanted.iter().all(|(name, want)| {
                have.iter().any(|m| {
                    // An unexported method can only be satisfied in its package.
                    get(m, "name") == *name
                        && (name.starts_with(char::is_uppercase)
                            || directory(get(m, "filePath")) == place)
                        && match (shape(m), want) {
                            (Some(a), Some(b)) => a == *b,
                            _ => true,
                        }
                })
            })
        };
        let some = some.iter().map(|at| structs[*at]);
        for found in some.filter(satisfies).take(FANOUT) {
            out.push(edge(
                id(found),
                id(interface),
                "implements",
                Some(start(found)),
                json!({"synthesizedBy":"go-implements", "via":interface["name"],
                       "registeredAt":declared(found)}),
            ));
        }
        out
    });
    out.extend(found.into_iter().flatten());
    out
}

/// Let later passes see the methods and interfaces that `go` found.
pub(super) fn adopt<'a>(model: &mut Model<'a>, added: &[Value]) {
    if added.is_empty() {
        return;
    }
    let pairs: Vec<(bool, &'a Value, &'a Value)> = added
        .iter()
        .filter_map(|e| {
            let node = |end| model.node(get(e, end));
            Some((e["kind"] == "contains", node("source")?, node("target")?))
        })
        .collect();
    model.all_members();
    supers(model);
    for (contains, source, target) in pairs {
        let source = get(source, "id");
        if let (true, Some(members)) = (contains, model.members.get_mut()) {
            members.slot(source).push(target);
        } else if let (false, Some(supers)) = (contains, model.supers.get_mut()) {
            supers.push((source, target));
        }
    }
}

/// Resolved supertypes, and those that ordinary resolution leaves open.
fn supers<'m, 'a>(model: &'m Model<'a>) -> &'m [(&'a str, &'a Value)] {
    model.supers.get_or_init(|| {
        let mut found = Vec::new();
        let mut known = HashSet::new();
        let above = |kind: &Value| matches!(kind.as_str(), Some("implements" | "extends"));
        // Those of Lean and other languages apart lead to no override.
        let other = |i: &usize| !super::super::apart_file(model.files.at(*i).1);
        let positions: Vec<_> = (0..model.files.len()).filter(other).collect();
        let extracted = parallel::map(&positions, |i| {
            let edges = model.files.edges(*i);
            let edges = list(&edges).filter(|e| above(&e["kind"]));
            let id = |end: &Value| Some(get(model.node(string(end))?, "id"));
            let ends = edges.filter_map(|e| Some((id(&e["source"])?, id(&e["target"])?)));
            ends.collect::<Vec<_>>()
        });
        let resolved = parallel::map(model.resolved, |edges| {
            let edges = edges.iter().filter(|e| above(&e.kind));
            let ends = edges.map(|e| (string(&e.source), string(&e.target)));
            ends.collect::<Vec<_>>()
        });
        for (source, target) in extracted.into_iter().chain(resolved).flatten() {
            if let Some(target) = model.node(target) {
                known.insert((source, get(target, "name")));
                found.push((source, target));
            }
        }
        let open = parallel::map(&positions, |i| {
            let (path, file) = model.files.at(*i);
            let sites = list(&file["unresolvedReferences"]).filter(|s| above(&s["referenceKind"]));
            let bases = sites.filter_map(|site| {
                let source = get(site, "fromNodeId");
                let name = get(site, "referenceName");
                let name = name.split(['<', '[']).next().unwrap_or(name).trim();
                let last = name.rsplit(['.', ':']).next().unwrap_or(name);
                if known.contains(&(source, last)) {
                    return None;
                }
                let language = get(model.node(source)?, "language");
                Some((source, supertype(model, path, language, name, last)?))
            });
            bases.collect::<Vec<_>>()
        });
        found.extend(open.into_iter().flatten());
        found
    })
}

fn package(node: &Value) -> &str {
    get(node, "qualifiedName")
        .rsplit_once("::")
        .map_or("", |(p, _)| p)
}

/// The type that a class names as its base, by the language's visibility rules.
fn supertype<'a>(
    model: &Model<'a>,
    path: &str,
    language: &str,
    name: &str,
    last: &str,
) -> Option<&'a Value> {
    const KINDS: &[&str] = &["class", "struct", "interface", "trait", "protocol"];
    if family(language) == "js" {
        return None; // Ordinary resolution already follows script imports.
    }
    let pool: Vec<_> = model
        .named(last)
        .iter()
        .copied()
        .filter(|n| is(n, KINDS) && family(get(n, "language")) == family(language))
        .collect();
    let at = |n: &&Value, place: &str| directory(get(n, "filePath")) == place;
    if language == "go" {
        let own = pool.iter().find(|n| at(n, directory(path)));
        return match name.split_once('.') {
            None => own.copied(),
            Some((alias, _)) => single(
                pool.iter()
                    .copied()
                    .filter(|n| directory(get(n, "filePath")).ends_with(alias)),
            ),
        };
    }
    if let Some(own) = pool.iter().find(|n| n["filePath"] == path) {
        return Some(own);
    }
    if !matches!(language, "java" | "kotlin" | "scala" | "csharp") {
        let near = single(pool.iter().copied().filter(|n| at(n, directory(path))));
        return near.or_else(|| single(pool.iter().copied()));
    }
    let imports: Vec<_> = model
        .file(path)
        .filter(|n| is(n, &["import"]))
        .map(|n| get(n, "name").trim_end_matches(".*").trim_end_matches("._"))
        .collect();
    let dotted = |s: &str| s.replace("::", ".");
    // An explicit import decides, even when it leads out of the repository.
    if imports
        .iter()
        .any(|i| i.rsplit('.').next() == Some(last) && i.contains('.'))
    {
        let exact = |n: &&Value| imports.contains(&dotted(get(n, "qualifiedName")).as_str());
        return pool.into_iter().find(exact);
    }
    let own = model
        .file(path)
        .find(|n| is(n, &["namespace"]))
        .map_or("", |n| get(n, "name"));
    let own = dotted(own);
    let seen = |n: &&Value| {
        let package = dotted(package(n));
        package == own
            || imports.contains(&package.as_str())
            || language == "csharp" && own.starts_with(&format!("{package}."))
    };
    single(pool.into_iter().filter(seen))
}

fn nominal(language: &str) -> bool {
    matches!(
        language,
        "java"
            | "kotlin"
            | "csharp"
            | "typescript"
            | "javascript"
            | "swift"
            | "scala"
            | "go"
            | "rust"
            | "arkts"
    )
}

/// A call through a base type can run the override in a derived type.
fn overrides_of(language: &str, base: &Value, found: &Value) -> bool {
    if get(base, "name") != get(found, "name")
        || base["name"] == "constructor"
        || base["isStatic"] == true
        || found["isStatic"] == true
    {
        return false;
    }
    // Scripts may drop trailing parameters. Others must agree.
    if matches!(language, "java" | "csharp" | "go") {
        let count = |n: &Value| n["signature"].as_str().and_then(arity).map(|a| a.0);
        if let (Some(a), Some(b)) = (count(base), count(found)) {
            return a == b;
        }
    }
    true
}

pub(super) fn overrides(model: &Model, out: &mut Vec<Value>) {
    let mut derived = Groups::new();
    for (source, base) in supers(model) {
        derived.at(*source).push(*base);
    }
    let fixed: HashSet<_> = model
        .facts("static")
        .filter_map(|(_, f)| f.as_str())
        .collect();
    for cpp in [true, false] {
        let found = parallel::map(&derived.0, |(class, bases)| {
            let mut out = Vec::new();
            let Some(class) = model.node(class).filter(|c| is(c, &["class", "struct"])) else {
                return out;
            };
            let language = get(class, "language");
            if cpp != (language == "cpp") || cpp && class["kind"] != "class" {
                return out;
            }
            let methods = model.members(id(class));
            let mut seen = HashSet::new();
            for base in bases {
                let known = if cpp {
                    base["language"] == "cpp"
                } else {
                    nominal(language) && nominal(get(base, "language"))
                };
                if !known || id(base) == id(class) || !seen.insert(id(base)) {
                    continue;
                }
                let by = if cpp {
                    "cpp-override"
                } else {
                    "interface-impl"
                };
                // Members of an interface default to private in some extractors.
                let hides = !cpp && is(base, &["class", "struct"]);
                let pairs = model.members(id(base)).iter().flat_map(|b| {
                    methods
                        .iter()
                        .filter(|_| !(hides && b["visibility"] == "private"))
                        .filter(|m| overrides_of(language, b, m) && !fixed.contains(id(m)))
                        .map(move |m| (b, m))
                });
                for (b, m) in pairs.take(FANOUT) {
                    out.push(calls(
                        id(b),
                        id(m),
                        start(b),
                        json!({"synthesizedBy":by, "via":m["name"], "registeredAt":declared(m)}),
                    ));
                }
            }
            out
        });
        out.extend(found.into_iter().flatten());
    }
}

fn marked(node: &Value, decorator: &str) -> bool {
    list(&node["decorators"]).any(|d| d == decorator)
}

/// A Kotlin multiplatform `expect` with each platform's `actual`.
pub(super) fn expect_actual(model: &Model, out: &mut Vec<Value>) {
    let kotlin = || model.nodes().filter(|n| n["language"] == "kotlin");
    let actuals: Vec<_> = kotlin().filter(|n| marked(n, "actual")).collect();
    if actuals.is_empty() {
        return;
    }
    let mut names = HashMap::<_, Vec<_>>::new();
    for node in kotlin().filter(|n| !marked(n, "actual")) {
        names
            .entry(get(node, "qualifiedName"))
            .or_default()
            .push(node);
    }
    for actual in actuals {
        let compatible = |n: &&&Value| {
            n["filePath"] != actual["filePath"]
                && (n["kind"] == actual["kind"] || is(n, TYPES) && is(actual, TYPES))
        };
        let named = names
            .get(get(actual, "qualifiedName"))
            .into_iter()
            .flatten();
        for expected in named.filter(compatible).take(FANOUT) {
            out.push(calls(
                id(expected),
                id(actual),
                start(expected),
                json!({"synthesizedBy":"kotlin-expect-actual", "via":actual["name"],
                       "registeredAt":declared(actual)}),
            ));
        }
    }
}

fn generated_go(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [".pb.go", ".pulsar.go", "_mock.go", "_mocks.go"]
        .iter()
        .any(|end| name.ends_with(end))
        || name.starts_with("mock_") && name.ends_with(".go")
}

/// `UnimplementedBankServer.Send` with the handwritten server's `Send`.
pub(super) fn grpc(model: &Model, out: &mut Vec<Value>) {
    let structs: Vec<_> = model
        .of(&["struct"])
        .filter(|n| n["language"] == "go")
        .collect();
    for stub in &structs {
        let name = get(stub, "name");
        if !name.starts_with("Unimplemented")
            || !name.ends_with("Server")
            || !generated_go(get(stub, "filePath"))
        {
            continue;
        }
        let methods: Vec<_> = model
            .members(id(stub))
            .iter()
            .filter(|m| {
                let name = get(m, "name");
                !name.starts_with("mustEmbed") && name != "testEmbeddedByValue"
            })
            .collect();
        if methods.is_empty() {
            continue;
        }
        for server in structs.iter().filter(|s| !generated_go(get(s, "filePath"))) {
            let found = model.members(id(server));
            let pairs: Vec<_> = methods
                .iter()
                .filter_map(|m| Some((m, found.iter().find(|f| f["name"] == m["name"])?)))
                .collect();
            if pairs.len() < methods.len() {
                continue;
            }
            for (method, found) in pairs.into_iter().take(FANOUT) {
                out.push(calls(
                    id(method),
                    id(found),
                    start(method),
                    json!({"synthesizedBy":"go-grpc-stub-impl", "via":found["name"],
                           "registeredAt":declared(found)}),
                ));
            }
        }
    }
}

/// One script-visible symbol implemented for more than one platform.
pub(super) fn platforms(model: &Model, out: &mut Vec<Value>) {
    let native = |n: &Value| {
        matches!(
            n["language"].as_str(),
            Some("java" | "kotlin" | "objc" | "cpp")
        )
    };
    for component in model
        .of(&["component"])
        .filter(|n| id(n).starts_with("fabric-component:"))
    {
        for suffix in ["", "View", "ViewManager", "ComponentView", "Manager"] {
            let name = format!("{}{suffix}", get(component, "name"));
            for class in model.named(&name) {
                if is(class, &["class"]) && native(class) {
                    let suffix = if suffix.is_empty() { "(exact)" } else { suffix };
                    out.push(calls(
                        id(component),
                        id(class),
                        None,
                        json!({"synthesizedBy":"fabric-native-impl", "viaSuffix":suffix,
                               "componentName":component["name"]}),
                    ));
                }
            }
        }
    }

    let mut modules = Groups::new();
    for method in model
        .of(&["method"])
        .filter(|n| id(n).starts_with("expo-module:"))
    {
        let qualified = get(method, "qualifiedName");
        let key = qualified.rsplit("::").next().unwrap_or(qualified);
        modules.at(key).push(method);
    }
    for (_, group) in &modules.0 {
        for a in group {
            for b in group.iter().filter(|b| b["language"] != a["language"]) {
                out.push(calls(
                    id(a),
                    id(b),
                    start(a),
                    json!({"synthesizedBy":"expo-cross-platform", "via":a["name"]}),
                ));
            }
        }
    }

    // A method that a script calls is a bridge method.
    let mut bridged: Vec<&Value> = Vec::new();
    let calls_native = parallel::map(model.resolved, |edges| {
        let native = |e: &&Link| {
            let target = model.node(string(&e.target));
            target.is_some_and(|n| is(n, &["method"]) && native(n))
        };
        let calls = edges.iter().filter(|e| e.kind == "calls");
        calls.filter(native).collect::<Vec<_>>()
    });
    for e in calls_native.into_iter().flatten() {
        let Some(target) = model.node(string(&e.target)) else {
            continue;
        };
        if is(target, &["method"])
            && native(target)
            && model
                .node(string(&e.source))
                .is_some_and(|s| family(get(s, "language")) == "js")
            && !bridged.iter().any(|b| id(b) == id(target))
        {
            bridged.push(target);
        }
    }
    if bridged.is_empty() {
        return;
    }
    let visible = |n: &Value| {
        get(n, "name")
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    for method in bridged {
        let name = visible(method);
        // The runtime calls these on every module.
        if matches!(
            name.as_str(),
            "addListener"
                | "removeListeners"
                | "getConstants"
                | "constantsToExport"
                | "getName"
                | "invalidate"
                | "initialize"
                | "getDefaultEventTypes"
                | "supportedEvents"
                | "requiresMainQueueSetup"
                | "methodQueue"
        ) {
            continue;
        }
        // Only a method that is the sole one of its name on a platform is a sibling.
        let mut siblings = Groups::new();
        for node in model.of(&["method"]).filter(|n| native(n)) {
            if node["language"] != method["language"] && visible(node) == name {
                siblings.at(get(node, "language")).push(node);
            }
        }
        for sibling in siblings
            .0
            .iter()
            .filter(|(_, n)| n.len() == 1)
            .map(|(_, n)| n[0])
        {
            for (a, b) in [(method, sibling), (sibling, method)] {
                out.push(calls(
                    id(a),
                    id(b),
                    start(a),
                    json!({"synthesizedBy":"rn-cross-platform", "via":name}),
                ));
            }
        }
    }
}

/// A mapper method with its XML statement `<select id="..">`.
pub(super) fn mybatis(model: &Model, out: &mut Vec<Value>) {
    for statement in model.of(&["method"]).filter(|n| n["language"] == "xml") {
        let Some((namespace, name)) = get(statement, "qualifiedName").rsplit_once("::") else {
            continue;
        };
        let class = namespace.rsplit('.').next().unwrap_or(namespace);
        let owner = format!("{class}::{name}");
        let method = single(model.named(name).iter().copied().filter(|n| {
            is(n, &["method"])
                && matches!(n["language"].as_str(), Some("java" | "kotlin"))
                && get(n, "qualifiedName")
                    .strip_suffix(owner.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
        }));
        if let Some(method) = method {
            out.push(calls(
                id(method),
                id(statement),
                start(method),
                json!({"synthesizedBy":"mybatis-java-xml", "via":format!("{class}.{name}"),
                       "registeredAt":declared(statement)}),
            ));
        }
    }
}

#[test]
fn signatures_are_counted() {
    assert_eq!(arity("(a, b int) (string, error)"), Some((2, 2)));
    assert_eq!(arity("(f func(a, b int)) error"), Some((1, 1)));
    assert_eq!(arity("void (Map<String, Integer> m)"), Some((1, 0)));
    assert_eq!(arity("()"), Some((0, 0)));
    assert_eq!(arity("name"), None);
}
