// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::super::{annotate_exports, annotate_receivers, nodes, resolve, Files};

fn project(files: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let language = match path.rsplit('.').next() {
            Some("js") => "javascript",
            Some("tsx") => "tsx",
            _ => "typescript",
        };
        let mut data = crate::local::Extractor::Recovering
            .extract_for_resolution(path, language, source)
            .unwrap();
        annotate_exports(&mut data, source);
        annotate_receivers(&mut data, source);
        ((*path).to_owned(), data)
    };
    files.iter().map(read).collect()
}

/// `line name:line` of each link from `main` to a declaration in another line.
fn links(files: &[(&str, &str)]) -> Vec<String> {
    let files = project(files);
    let mut found: Vec<_> = resolve(&files)
        .edges
        .iter()
        .filter(|e| e["kind"] != "contains")
        .filter_map(|e| {
            let node = |id: &crate::value::Value| {
                let all = files.values().flat_map(nodes);
                all.into_iter().find(|n| n["id"] == *id)
            };
            let from = node(&e["source"])?;
            let to = node(&e["target"])?;
            from["filePath"].as_str()?.starts_with("main").then(|| {
                format!(
                    "{} {}:{}",
                    e["line"],
                    to["qualifiedName"].as_str().unwrap_or(""),
                    to["startLine"]
                )
            })
        })
        .collect();
    found.sort_by_key(|l| {
        (
            l.split(' ').next().unwrap().parse::<u32>().unwrap(),
            l.clone(),
        )
    });
    found.dedup();
    found
}

const LIB: &str = "export interface Env { A: string }
export class Context<E extends Env = any> {
  req: Req = new Req();
  text(s: string): string { return s; }
  get<K extends string>(key: K): E { return null as any; }
}
export class Req { header(name?: string): string { return ''; } }
export class Other { text(s: string): string { return s; } header() {} }
export type Next = () => Promise<void>;
export type Handler<E extends Env = any, P = any> = (c: Context<E>, next: Next) => string;
export type Middle<E extends Env = any> = (c: Context<E>, next: Next) => Promise<string | void>;
export type H<E extends Env = any, P = any> = Handler<E, P> | Middle<E>;
export interface Handlers<E extends Env = Env> {
  <P extends string>(path: P, handler: H<E>): App<E>;
  <E2 extends Env = E>(...handlers: [H<E2>, H<E2>]): App<E2>;
  (path: string, ...handlers: H<E>[]): App<E>;
}
export class App<E extends Env = Env> {
  get!: Handlers<E>;
  on(event: 'a', run: (c: Context<E>) => void): void;
  on(event: 'b', run: (c: Other) => void): void;
  on(event: string, run: any): void {}
}
export const make = <E extends Env = any>(run: Middle<E>): Middle<E> => run;
export function each<T, U>(items: T[], run: (item: T) => U): U[] { return items.map(run); }
export interface Hooks { start?: (c: Context) => void; all: ((c: Context) => void)[]; }
export type Mixed = ((c: Context) => void) | ((c: Other) => void);
export const box: Hooks = { all: [] };
";
const IMPORT: &str =
    "import { App, Context, Other, Hooks, Handler, Mixed, Env, make, each, box } from './lib';\n";

/// Links of a body that starts in line 2.
fn main(body: &str) -> Vec<String> {
    links(&[("main.ts", &format!("{IMPORT}{body}")), ("lib.ts", LIB)])
}

fn members(body: &str) -> Vec<String> {
    let mut found = main(body);
    found.retain(|l| l.contains("Context::") || l.contains("Other::") || l.contains("Req::"));
    found
}

#[test]
fn arguments_take_the_types_that_the_call_states() {
    let text = ["2 Context::text:4"];
    for body in [
        "const app = new App(); app.get('/', (c) => c.text('x'));",
        "const app = new App(); app.get('/', async function (c, next) { return c.text('x'); });",
        "const app = new App(); app.get((c) => c.text('x'), (c) => '');",
        "const app = new App(); app.get('/', (c) => '', (c) => '', (c) => c.text('x'));",
        "const m = make(async (c) => { c.text('x'); });",
        "const m = make(async (c) => { await each([1], () => c.text('x')); });",
        "const app = new App(); app.on('a', (c) => c.text('x'));",
        "const h: Handler = (c) => c.text('x');",
        "function f(): Handler { return (c) => c.text('x'); }",
        "function f(): Hooks { return { start: (c) => c.text('x'), all: [] }; }",
        "function f(): Hooks { return { start(c) { c.text('x'); }, all: [] }; }",
        "const f = (h: Hooks) => {}; f({ all: [(c) => c.text('x')] });",
        "class A { run: Handler = (c) => c.text('x'); }",
        "let h: Handler; h = (c) => c.text('x');",
        "box.start = (c) => c.text('x');",
        "const h = ((c) => c.text('x')) satisfies Handler;",
        "function f(list: Context[]) { each(list, (c) => c.text('x')); }",
        "function f(list: Context[]) { each(list, (c) => c).forEach((c) => c.text('x')); }",
        "function f(list: Map<string, Context>) { for (const [, c] of list) c.text('x'); }",
        "async function f(run: () => Promise<Context>) { const c = await run(); c.text('x'); }",
    ] {
        assert_eq!(members(body), text, "{body}");
    }
    let body = "const app = new App(); app.get('/', ({ req }) => req.header());";
    assert_eq!(members(body), ["2 Req::header:7"]);
    let body = "const app = new App(); app.on('b', (c) => c.text('x'));";
    assert_eq!(members(body), ["2 Other::text:8"]);
}

#[test]
fn contexts_that_disagree_or_are_unknown_give_no_type() {
    for body in [
        "const m: Mixed = (c) => c.text('x');",
        "function f(run: any) { run((c) => c.text('x')); }",
        "const app = new App(); app.on(name(), (c) => c.text('x'));",
        "import { x } from 'gone'; x((c) => c.text('x'));",
        "const f = (c) => c.text('x');",
        "const app = new App(); app.get('/', (a) => (c) => c.text('x'));",
        "each([], (c) => c.text('x'));",
    ] {
        assert!(members(body).is_empty(), "{body}");
    }
}

#[test]
fn generics_guards_and_inferred_results_keep_their_types() {
    for (body, found) in [
        (
            "function pick<T>(a: T): { value: T } { return { value: a }; }\nfunction f(c: Context) { pick(c).value.text('x'); }",
            "3 Context::text:4",
        ),
        (
            "function isC(x: unknown): x is Context { return true; }\nfunction f(x: Context | Other) { if (!isC(x)) return; x.text('x'); }",
            "3 Context::text:4",
        ),
        (
            "function isC(x: unknown): x is Context { return true; }\nfunction f(x: { c: Context | Other }) { isC(x.c) ? 0 : x.c.text('x'); }",
            "3 Other::text:8",
        ),
        (
            "function f(x: Context | string) { if (x instanceof Context) { x.text('x'); } }",
            "2 Context::text:4",
        ),
        (
            "type A = { kind: 'a'; c: Context } | { kind: 'b'; c: Other };\nfunction f(x: A) { if (x.kind === 'b') x.c.text('x'); }",
            "3 Other::text:8",
        ),
        (
            "type Less = Omit<Context, 'text'> & { text(s: string): string };\nfunction f(x: Less) { x.text('x'); x.req; } function g(y: Context) { y.text('x'); }",
            "3 Context::text:4",
        ),
        (
            "function open() { return { c: new Context() }; }\nfunction f() { const { c } = open(); c.text('x'); }",
            "3 Context::text:4",
        ),
    ] {
        assert!(members(body).contains(&found.to_owned()), "{body} {:?}", members(body));
        assert_eq!(members(body).iter().filter(|l| l.contains("::text")).count(), 1, "{body}");
    }
}

#[test]
fn overloads_link_to_the_one_that_accepts_the_call() {
    let bus = "interface Bus {\n  on(event: 'a', run: (c: Context) => void): void;\n  on(event: 'b', run: (c: Other) => void): void;\n}\n";
    let on = |body: &str| {
        let mut found = main(&format!("{bus}{body}"));
        found.retain(|l| l.contains("Bus::on"));
        found
    };
    assert_eq!(
        on("function f(bus: Bus) { bus.on('b', (c) => {}); }"),
        ["6 Bus::on:4"]
    );
    assert!(on("function f(bus: Bus) { bus.on(name(), (c) => {}); }").is_empty());
}

#[test]
fn call_signatures_need_no_semicolon() {
    let lib = LIB
        .replace("App<E>;\n", "App<E>\n  // next\n")
        .replace("App<E2>;\n", "App<E2>\n");
    assert_ne!(lib, LIB);
    let main = format!("{IMPORT}const app = new App(); app.get('/', (c) => c.text('x'));");
    let found = links(&[("main.ts", &main), ("lib.ts", &lib)]);
    assert!(found.contains(&"2 Context::text:4".to_owned()), "{found:?}");
}

#[test]
fn export_lists_link_to_what_they_name() {
    let index = "import { App, Other as O } from './lib';\nexport { App, O };\nexport { Req, make as build } from './lib';\nfunction own() {}\nexport { own };\n";
    let found = links(&[("main.ts", index), ("lib.ts", LIB)]);
    for link in ["2 App:18", "2 Other:8", "3 Req:7", "3 make:24", "5 own:4"] {
        assert!(found.contains(&link.to_owned()), "{link} {found:?}");
    }
}

#[test]
fn namespaces_pass_through_export_lists() {
    let space = "import { Context } from './lib';\nexport namespace Box { export const c = new Context(); }\n";
    let index = "import { Box } from './space';\nexport { Box };\n";
    let main = "import { Box } from './index';\nBox.c.text('x');\n";
    let files = [
        ("main.ts", main),
        ("index.ts", index),
        ("space.ts", space),
        ("lib.ts", LIB),
    ];
    assert!(links(&files).contains(&"2 Context::text:4".to_owned()));
}

#[test]
fn modules_pass_through_export_lists() {
    for index in [
        "import * as tools from './lib';\nexport { tools };\n",
        "export * as tools from './lib';\n",
    ] {
        let main = "import { tools } from './index';\nconst c: tools.Context = tools.box.start;\ntools.make(null);\n";
        let files = [("main.ts", main), ("index.ts", index), ("lib.ts", LIB)];
        let found = links(&files);
        for link in ["2 Context:2", "3 make:24"] {
            assert!(found.contains(&link.to_owned()), "{index} {link} {found:?}");
        }
    }
}

#[test]
fn defaults_pass_through_export_lists() {
    let one = "export default class One { static build(): One { return new One(); } add() {} }\n";
    let two = "const Two = (p: { a: string }) => null;\nexport default Two;\n";
    let index = "export { default as First } from './one';\nexport { default } from './two';\n";
    let main = "import { First, default as Two } from './index';\nFirst.build().add();\nexport const a = <Two a=\"\" />;\n";
    let files = [
        ("main.tsx", main),
        ("index.ts", index),
        ("one.ts", one),
        ("two.tsx", two),
    ];
    let found = links(&files);
    for link in [
        "1 One:1",
        "1 Two:1",
        "2 One:1",
        "2 One::build:1",
        "2 One::add:1",
        "3 Two:1",
    ] {
        assert!(found.contains(&link.to_owned()), "{link} {found:?}");
    }
}

#[test]
fn components_give_their_attributes_a_type() {
    let main = "import { Context } from './lib';
interface Props { run: (c: Context) => void }
function Box(props: Props) { return null; }
export const a = <Box run={(c) => c.text('x')} />;
";
    let mut found = links(&[("main.tsx", main), ("lib.ts", LIB)]);
    found.retain(|l| l.contains("Context::"));
    assert_eq!(found, ["4 Context::text:4"]);
}
