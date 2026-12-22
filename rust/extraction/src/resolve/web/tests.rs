// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::{resolve, Files};
use super::*;
use crate::local::Extractor;

fn index(sources: &[(&str, &str)]) -> Files {
    let language = |path: &str| match path.rsplit('.').next().unwrap() {
        "ts" => "typescript",
        "js" => "javascript",
        "m" | "mm" => "objc",
        "kt" => "kotlin",
        other => Box::leak(other.to_owned().into_boxed_str()),
    };
    sources
        .iter()
        .map(|(path, source)| {
            let data = Extractor::Recovering.extract_for_resolution(path, language(path), source);
            (path.to_string(), data.unwrap())
        })
        .collect()
}

/// `source name -> target file:name confidence` of the resolved links.
fn links(sources: &[(&str, &str)], from: &str) -> Vec<String> {
    let files = index(sources);
    let place = |id: &Value| {
        let n = files
            .values()
            .flat_map(nodes)
            .find(|n| n["id"] == *id)
            .unwrap();
        (
            n["filePath"].as_str().unwrap().to_owned(),
            n["name"].as_str().unwrap().to_owned(),
        )
    };
    resolve(&files)
        .edges
        .iter()
        // Rendering edges are tested with the other synthesizers.
        .filter(|e| e["metadata"]["synthesizedBy"].is_null())
        .filter(|e| e["kind"] != "imports" && place(&e["source"]).1 == from)
        .map(|e| {
            let (file, name) = place(&e["target"]);
            format!("{file}:{name} {}", e["metadata"]["confidence"])
        })
        .collect()
}

const HANDLER: (&str, &str) = (
    "src/h.ts",
    "export function list() {}\nexport const o = { find() {} };",
);

#[test]
fn handlers_need_an_import_or_a_local_declaration() {
    let route = |head: &str, handler: &str| {
        let source = format!("import express from 'express';\n{head}\nconst app = express();\napp.get('/a', {handler});");
        links(&[HANDLER, ("src/a.ts", &source)], "GET /a")
    };
    assert_eq!(
        route("import { list as all } from './h';", "all"),
        ["src/h.ts:list 0.9"]
    );
    assert_eq!(
        route("import * as h from './h';", "h.list"),
        ["src/h.ts:list 0.9"]
    );
    assert_eq!(route("function own() {}", "own"), ["src/a.ts:own 0.9"]);
    assert_eq!(
        route(
            "import { list } from './h';",
            "(q, r) => { list(q); r.json(1); }"
        ),
        ["src/h.ts:list 0.9"]
    );
    // Every reference match below goes to the only `list` in the project.
    for (head, handler) in [
        ("", "list"),
        ("import { list } from 'other';", "list"),
        ("import * as h from './gone';", "h.list"),
        ("", "(q, r) => { q.list(); }"),
    ] {
        assert_eq!(route(head, handler), [""; 0], "{head} {handler}");
    }
}

#[test]
fn route_components_follow_default_imports() {
    let view = ("src/V.tsx", "export default function V() { return <p/>; }");
    let app =
        |import: &str| format!("{import}\nexport const r = <Route path=\"/v\" element={{<V/>}}/>;");
    assert_eq!(
        links(&[view, ("src/a.tsx", &app("import V from './V';"))], "/v"),
        ["src/V.tsx:V 0.9"]
    );
    assert_eq!(links(&[view, ("src/a.tsx", &app(""))], "/v"), [""; 0]);
}

#[test]
fn component_files_follow_imports_and_aliases() {
    let math = ("src/lib/math.ts", "export function total() {}");
    let card = ("src/lib/Card.svelte", "<b/>");
    let page = |spec: &str| {
        let source = format!("<script>\nimport Card from '{spec}/Card.svelte';\nimport {{ total }} from '{spec}/math';\n</script>\n<Card/>{{total()}}");
        links(&[math, card, ("src/routes/P.svelte", &source)], "P")
    };
    assert_eq!(
        page("$lib"),
        ["src/lib/math.ts:total 0.5", "src/lib/Card.svelte:Card 0.9"]
    );
    assert_eq!(
        page("../lib"),
        ["src/lib/math.ts:total 0.9", "src/lib/Card.svelte:Card 0.9"]
    );
    assert_eq!(page("pkg"), [""; 0]);
    // Another package has its own `$lib`.
    let other = (
        "web/src/routes/Q.svelte",
        "<script>\nimport { total } from '$lib/math';\n</script>\n{total()}",
    );
    assert_eq!(links(&[math, other], "Q"), [""; 0]);
}

#[test]
fn vue_registers_only_unique_files_below_components() {
    let page = ("app/pages/p.vue", "<template><BaseButton/></template>");
    let button = |path| (path, "<template><b/></template>");
    let a = button("app/components/BaseButton.vue");
    assert_eq!(
        links(&[page, a], "p"),
        ["app/components/BaseButton.vue:BaseButton 0.9"]
    );
    assert_eq!(
        links(&[page, button("app/old/BaseButton.vue")], "p"),
        [""; 0]
    );
    assert_eq!(
        links(&[page, a, button("app/components/x/BaseButton.vue")], "p"),
        [""; 0]
    );
}

#[test]
fn native_calls_need_the_module_and_not_only_the_method() {
    let native = ("ios/Geo.m", "#import <React/RCTBridgeModule.h>\n@implementation Geo\nRCT_EXPORT_MODULE()\nRCT_EXPORT_METHOD(clear:(id)cb) {}\n@end\n");
    let call = |body: &str| {
        let source = format!("import {{ NativeModules }} from 'react-native';\nconst {{ Geo }} = NativeModules;\nconst map = new Map();\nexport function run() {{ {body}; }}");
        links(&[native, ("src/a.ts", &source)], "run")
    };
    assert_eq!(call("Geo.clear()"), ["ios/Geo.m:clear 0.85"]);
    assert_eq!(call("NativeModules.Geo.clear()"), ["ios/Geo.m:clear 0.6"]);
    for body in ["map.clear()", "NativeModules.Other.clear()", "Geo.gone()"] {
        assert_eq!(call(body), [""; 0], "{body}");
    }
}

#[test]
fn view_components_do_not_capture_types() {
    let files = [
        ("a/ChartManager.java", "class ChartManager extends SimpleViewManager<Chart> {\n@ReactProp(name = \"a\")\npublic void setA(Chart view) {}\n}"),
    ];
    assert_eq!(links(&files, "setA"), [""; 0]);
}

#[test]
fn router_module_renames_the_controllers_of_its_modules() {
    let controller = ("src/c.controller.ts", "import { Controller, Get } from '@nestjs/common';\n@Controller('c')\nexport class C {\n  @Get(':id')\n  one() {}\n}\n@Controller()\nexport class D {\n  @Get()\n  two() {}\n}");
    let module = ("src/c.module.ts", "import { Module } from '@nestjs/common';\nimport { C } from './c.controller';\n@Module({ controllers: [C] })\nexport class M {}");
    let app = |import: &str| {
        let source = format!("import {{ Module }} from '@nestjs/common';\n{import}\n@Module({{ imports: [RouterModule.register([{{ path: 'v1', module: M }}])] }})\nexport class App {{}}");
        let files = index(&[controller, module, ("src/app.module.ts", &source)]);
        resolve(&files).renames.into_values().collect::<Vec<_>>()
    };
    assert_eq!(app("import { M } from './c.module';"), ["GET /v1/c/:id"]);
    assert_eq!(app("import { M } from './other.module';"), [""; 0]);
}
