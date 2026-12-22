// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! NestJS HTTP, GraphQL, message and WebSocket handlers.
use super::{id, node, site, text, Out, Place, Text};
use crate::value::{json, Value};
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

static DECORATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(\w+)\s*\(").unwrap());
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"['"`]([^'"`]*)['"`]"#).unwrap());
static STACKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*@[\w.]+\s*").unwrap());
static METHOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:(?:public|private|protected|async|static)(?-u:\b)\s*)*([A-Za-z_$][\w$]*)\s*\(",
    )
    .unwrap()
});
static CLASS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)")
        .unwrap()
});
static REGISTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)RouterModule\s*\.\s*(?:register|forRoot|forChild)\s*\(").unwrap()
});
static MODULE_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.module\.(m?[jt]s|cjs)$").unwrap());

struct Hit<'t> {
    name: &'t str,
    args: &'t str,
    start: usize,
    end: usize,
}

/// Decorators imported from a Nest package, in source order. A project's own
/// `@Get` is somebody else's.
fn decorators<'t>(text: &'t Text<'_>) -> Vec<Hit<'t>> {
    let imports = text::imports(text);
    let mut hits: Vec<Hit<'_>> = Vec::new();
    for m in text.find(&DECORATOR) {
        let whole = m.get(0).unwrap();
        let name = m.get(1).unwrap().as_str();
        if !imports
            .get(name)
            .is_some_and(|i| i.module.starts_with("@nestjs/") && i.name == name)
        {
            continue;
        }
        if let Some(close) = text.close(whole.end() - 1) {
            hits.push(Hit {
                name,
                args: &text.safe[whole.end()..close],
                start: whole.start(),
                end: close + 1,
            });
        }
    }
    hits
}

fn quoted(args: &str) -> Option<&str> {
    Some(QUOTED.captures(args)?.get(1)?.as_str())
}

/// `key: 'value'` anywhere in the arguments.
fn field<'t>(args: &'t str, key: &str) -> Option<&'t str> {
    args.match_indices(key).find_map(|(i, _)| {
        let rest = args[i + key.len()..]
            .trim_start()
            .strip_prefix(':')?
            .trim_start();
        rest.starts_with(['\'', '"', '`']).then(|| quoted(rest))?
    })
}

fn join(prefix: &str, sub: &str) -> String {
    let parts: Vec<_> = [prefix, sub]
        .iter()
        .map(|p| p.trim().trim_matches('/'))
        .filter(|p| !p.is_empty())
        .collect();
    format!("/{}", parts.join("/"))
}

/// The declaration below a decorator, past any further decorators.
fn below<'t>(text: &'t Text<'_>, mut at: usize, declaration: &Regex) -> Option<&'t str> {
    while let Some(m) = STACKED.find(&text.safe[at..]) {
        at += m.end();
        if text.safe[at..].starts_with('(') {
            at = text.close(at)? + 1;
        }
    }
    Some(declaration.captures(&text.safe[at..])?.get(1)?.as_str())
}

pub(super) fn extract(path: &str, text: &Text<'_>, out: &mut Out) {
    let hits = decorators(text);
    let language = if path.ends_with(".ts") {
        "typescript"
    } else {
        "javascript"
    };
    let mut found = Vec::new();
    // A class decorator covers everything up to the next one.
    let mut scope = ("", "");
    for hit in &hits {
        let args = hit.args;
        let handler = || below(text, hit.end, &METHOD);
        let first = quoted(args).filter(|s| !s.is_empty());
        let (order, verb, name) = match hit.name {
            "Controller" => {
                scope = ("http", field(args, "path").or(quoted(args)).unwrap_or(""));
                continue;
            }
            "WebSocketGateway" => {
                scope = ("socket", field(args, "namespace").unwrap_or(""));
                continue;
            }
            "Resolver" | "Injectable" | "Module" | "Catch" => {
                scope = (hit.name, "");
                continue;
            }
            "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options" | "All" => {
                let prefix = if scope.0 == "http" { scope.1 } else { "" };
                (
                    0,
                    hit.name.to_uppercase(),
                    join(prefix, quoted(args).unwrap_or("")),
                )
            }
            // `@Query()` is also a REST parameter decorator.
            "Query" | "Mutation" | "Subscription" if scope.0 == "Resolver" => {
                let lead = args
                    .trim_start()
                    .starts_with(['\'', '"', '`'])
                    .then(|| quoted(args))
                    .flatten();
                let name = field(args, "name").or(lead).or_else(handler).unwrap_or("");
                (1, hit.name.to_uppercase(), name.to_owned())
            }
            "MessagePattern" | "EventPattern" => {
                let verb = if hit.name == "EventPattern" {
                    "EVENT"
                } else {
                    "MESSAGE"
                };
                (
                    2,
                    verb.into(),
                    first.or_else(handler).unwrap_or("").to_owned(),
                )
            }
            "SubscribeMessage" => {
                let event = first.or_else(handler).unwrap_or("");
                let name = if scope.0 == "socket" && !scope.1.is_empty() {
                    format!("{}:{event}", scope.1)
                } else {
                    event.to_owned()
                };
                (3, "WS".into(), name)
            }
            _ => continue,
        };
        found.push((order, hit, verb, name, handler()));
    }
    found.sort_by_key(|f| f.0);
    for (_, hit, verb, name, handler) in found {
        let line = text.line(hit.start);
        let place = Place {
            path,
            language,
            line,
            column: 0,
            end: text::utf16(&text.source[hit.start..hit.end]),
        };
        let from = node(
            &place,
            id("route", &[path, &line.to_string(), &verb, &name]),
            "route",
            &format!("{verb} {name}"),
            &format!("{verb}:{name}"),
        );
        if let Some(handler) = handler {
            out.1.push(site(
                &place,
                &from,
                handler,
                "references",
                json!({"below": true}),
            ));
        }
        out.0.push(from);
    }
}

/// An array field `key: […]`, with the offset of its content.
fn array(text: &Text<'_>, from: usize, to: usize, key: &str) -> Option<(usize, usize)> {
    let at = text.safe[from..to]
        .match_indices(key)
        .map(|(i, _)| from + i)
        .find(|i| {
            text.code(*i)
                && text.level(from, *i)
                && !text.safe[from..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })?;
    let rest = text.safe[at + key.len()..to]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let open = to - rest.len();
    rest.starts_with('[')
        .then(|| Some((open + 1, text.close(open)?)))?
}

fn routes(text: &Text<'_>, from: usize, to: usize, parent: &str, out: &mut Vec<Value>) {
    let mut at = from;
    while let Some(open) = (at..to).find(|i| text.code(*i) && text.safe.as_bytes()[*i] == b'{') {
        let Some(close) = text.close(open) else {
            return;
        };
        let children = array(text, open + 1, close, "children");
        // Only this object's own fields, never those of a child.
        let own = &text.safe[open + 1..children.map_or(close, |c| c.0)];
        let prefix = join(parent, field(own, "path").unwrap_or(""));
        let tail = children.map_or("", |c| &text.safe[c.1 + 1..close]);
        for part in [own, tail] {
            if let Some(name) = MODULE.captures(part) {
                out.push(json!([&name[1], prefix]));
            }
        }
        if let Some((from, to)) = children {
            routes(text, from, to, &prefix, out);
        }
        at = close + 1;
    }
}

static MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[,{\s])module\s*:\s*([A-Za-z_$][\w$]*)").unwrap());

/// Route prefixes from `RouterModule.register` and the controllers of each
/// module. They apply to controllers of other files, so `resolve` joins them.
pub(super) fn modules(path: &str, text: &Text<'_>) -> Option<Value> {
    if !MODULE_FILE.is_match(path) {
        return None;
    }
    let mut prefixes = Vec::new();
    for m in text.find(&REGISTER) {
        let open = m.get(0).unwrap().end() - 1;
        if let Some(close) = text.close(open) {
            if text.safe[open + 1..close].trim_start().starts_with('[') {
                routes(text, open + 1, close, "", &mut prefixes);
            }
        }
    }
    let mut controllers = BTreeMap::new();
    for hit in decorators(text).iter().filter(|h| h.name == "Module") {
        let Some(module) = below(text, hit.end, &CLASS) else {
            continue;
        };
        let Some(open) = text.safe[hit.start..hit.end]
            .find('{')
            .map(|i| hit.start + i)
        else {
            continue;
        };
        let Some((from, to)) = array(text, open + 1, hit.end - 1, "controllers") else {
            continue;
        };
        for name in text.safe[from..to]
            .split(',')
            .map(str::trim)
            .filter(|n| super::identifier(n))
        {
            controllers.entry(name).or_insert(module);
        }
    }
    (!prefixes.is_empty() || !controllers.is_empty())
        .then(|| json!({"prefixes": prefixes, "controllers": controllers}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::found;

    #[test]
    fn decorators_join_their_class_and_find_their_method() {
        let source = "import { Controller, Get, Put, Query, UseGuards } from '@nestjs/common';\nimport { Resolver, Query as Q } from '@nestjs/graphql';\n@Controller({ path: 'a', host: 'h' })\nclass A {\n  // @Get('gone')\n  @Get(':id')\n  @UseGuards(G)\n  public async one(@Query() q) {}\n  @Put()\n  two() {}\n}\n@Controller()\nclass B {\n  @Get()\n  three() {}\n}";
        let (nodes, refs) = found("a.ts", "typescript", source);
        assert_eq!(nodes, ["6 GET /a/:id", "9 PUT /a", "14 GET /"]);
        assert_eq!(refs, ["6 one", "9 two", "14 three"]);
        let own = source.replace("@nestjs/common", "./mine");
        assert_eq!(found("a.ts", "typescript", &own).0, [""; 0]);
    }

    #[test]
    fn operations_events_and_sockets() {
        let source = "import { Mutation, Query, Resolver } from '@nestjs/graphql';\nimport { EventPattern } from '@nestjs/microservices';\nimport { SubscribeMessage, WebSocketGateway } from '@nestjs/websockets';\n@Resolver(() => X)\nclass R {\n  @Query(() => [X], { name: 'cat', description: 'no' }) a() {}\n  @Mutation('b') b1() {}\n  @Query(() => X) c() {}\n}\n@WebSocketGateway(81, { namespace: 'chat' })\nclass G {\n  @SubscribeMessage('m') d() {}\n  @EventPattern({ cmd: 'e' }) e1() {}\n}";
        assert_eq!(
            found("a.ts", "typescript", source).0,
            [
                "6 QUERY cat",
                "7 MUTATION b",
                "8 QUERY c",
                "13 EVENT e",
                "12 WS chat:m"
            ]
        );
    }

    #[test]
    fn module_tree_yields_prefixes() {
        let source = "import { Module } from '@nestjs/common';\n@Module({ imports: [RouterModule.register([{ path: 'x', module: X, children: [{ path: '/y/', module: Y }, { path: 'z', children: [{ module: Z, path: 'w' }] }] }])], controllers: [C, ...more, D] })\nexport class Root {}";
        let text = Text::new(source, true);
        assert_eq!(
            modules("a.module.ts", &text).unwrap(),
            json!({"prefixes": [["X", "/x"], ["Y", "/x/y"], ["Z", "/x/z/w"]], "controllers": {"C": "Root", "D": "Root"}})
        );
        assert!(modules("a.ts", &text).is_none());
    }
}
