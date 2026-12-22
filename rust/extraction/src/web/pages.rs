// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! File-based routes of Next.js, Nuxt, SvelteKit and Astro.
use super::{id, node, Place, Text};
use crate::value::Value;
use regex::Regex;
use std::sync::LazyLock;

static DEFAULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)export default(?-u:\b)").unwrap());
static HANDLER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?-u:\b)(?:\w*[eE]ventHandler|defineNuxtRouteMiddleware|fromNodeMiddleware)\s*[(<]",
    )
    .unwrap()
});
static ENDPOINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)export\s+(?:(?:const|let|var|async\s+function|function)\s+|\{[^}]*(?-u:\b))(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|ALL)(?-u:\b)").unwrap()
});
static OPTIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[{2}([^\]]+)\]{2}").unwrap());
static REST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\.\.\.([^\]]+)\]").unwrap());
static PARAMETER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]").unwrap());

pub(super) fn candidate(path: &str) -> bool {
    ["pages/", "app/", "/server/api/", "/middleware/"]
        .iter()
        .any(|dir| path.contains(dir))
}

fn stem(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, extension)) if !extension.contains('/') => stem,
        _ => path,
    }
}

/// Drop a final `index` segment, also when it is the only one.
fn index(route: &str) -> &str {
    if route == "index" {
        return "";
    }
    route.strip_suffix("/index").unwrap_or(route)
}

fn parameters(route: &str, optional: bool) -> String {
    let mut route = REST.replace_all(route, "*$1").into_owned();
    if optional {
        route = OPTIONAL.replace_all(&route, ":$1?").into_owned();
    }
    format!(
        "/{}",
        PARAMETER.replace_all(&route, ":$1").trim_end_matches('/')
    )
}

fn route(path: &str, language: &str, name: &str) -> Value {
    let place = Place {
        path,
        language,
        line: 1,
        column: 0,
        end: 0,
    };
    node(
        &place,
        id("route", &[path, name, "1"]),
        "route",
        name,
        &format!("route:{name}"),
    )
}

/// Text after the first `marker`, which must start a path segment.
fn after<'t>(path: &'t str, marker: &str) -> Option<&'t str> {
    Some(&path[path.find(marker)? + marker.len()..])
}

fn astro(path: &str) -> Option<String> {
    let rest = match path.strip_prefix("src/pages/") {
        Some(rest) => rest,
        None => after(path, "/src/pages/")?,
    };
    let base = rest.rsplit('/').next()?;
    if rest.split('/').any(|s| s.starts_with('_')) || stem(base).ends_with(".config") {
        return None;
    }
    Some(parameters(index(stem(rest)), false))
}

/// Next.js page and API files.
fn next(path: &str, jsx: bool) -> Option<String> {
    let base = path.rsplit('/').next()?;
    let (name, extension) = base.rsplit_once('.')?;
    if !matches!(extension, "ts" | "tsx" | "js" | "jsx")
        || name.starts_with('_')
        || name.ends_with(".config")
    {
        return None;
    }
    let segment = |dir: &str| path.starts_with(dir) || path.contains(&format!("/{dir}"));
    let rest = if segment("pages/") {
        let rest = &path[path.rfind("pages/")? + "pages/".len()..];
        // A plain module with a default export is not a page.
        if !jsx && !rest.starts_with("api/") {
            return None;
        }
        index(stem(rest)).to_owned()
    } else if segment("app/") && name == "page" {
        let rest = stem(&path[path.rfind("app/")? + "app/".len()..]);
        rest.strip_suffix("/page").unwrap_or("").to_owned()
    } else {
        return None;
    };
    Some(format!("/{}", PARAMETER.replace_all(&rest, ":$1")))
}

pub(super) fn script(path: &str, language: &str, text: &Text<'_>, out: &mut Vec<Value>) {
    if let Some(name) = astro(path).filter(|_| text.has(&ENDPOINT)) {
        out.push(route(path, "typescript", &name));
    }
    let Some(at) = text
        .find(&DEFAULT)
        .next()
        .map(|m| m.get(0).unwrap().start())
    else {
        return;
    };
    let handles = text.has(&HANDLER);
    if let Some(rest) = after(path, "/server/api/").filter(|_| handles) {
        let rest = index(stem(rest));
        let name = if rest.is_empty() {
            "/api".into()
        } else {
            format!("/api/{rest}")
        };
        out.push(route(path, "typescript", &name));
    }
    if let Some(rest) = after(path, "/middleware/").filter(|_| handles) {
        let name = stem(rest);
        let place = Place {
            path,
            language: "typescript",
            line: 1,
            column: 0,
            end: 0,
        };
        let id = id("middleware", &[path, name, "1"]);
        out.push(node(
            &place,
            id,
            "function",
            name,
            &format!("middleware:{name}"),
        ));
    }
    let jsx = matches!(language, "tsx" | "jsx")
        || language == "javascript" && (text.source.contains("/>") || text.source.contains("</"));
    if let Some(name) = next(path, jsx) {
        let line = text.line(at);
        let language = if language == "jsx" {
            "javascript"
        } else {
            language
        };
        let place = Place {
            path,
            language,
            line,
            column: 0,
            end: 0,
        };
        let id = id("route", &[path, &name, &line.to_string()]);
        out.push(node(&place, id, "route", &name, &format!("route:{name}")));
    }
}

pub(super) fn component(path: &str, language: &str, out: &mut Vec<Value>) {
    let name = match language {
        "vue" => after(path, "/pages/").map(|rest| parameters(index(stem(rest)), true)),
        "astro" => astro(path),
        _ => {
            let (dir, base) = path.rsplit_once('/').unwrap_or(("", path));
            matches!(base, "+page.svelte" | "+layout.svelte" | "+error.svelte")
                .then(|| format!("{dir}/"))
                .and_then(|dir| Some(parameters(after(&dir, "/routes/")?, true)))
        }
    };
    out.extend(name.map(|name| route(path, language, &name)));
}

#[cfg(test)]
mod tests {
    use crate::web::found;

    fn name(path: &str, source: &str) -> Vec<String> {
        let language = match path.rsplit('.').next().unwrap() {
            "ts" => "typescript",
            "js" | "mjs" => "javascript",
            other => other,
        };
        let (nodes, _) = found(path, language, source);
        nodes
            .into_iter()
            .map(|n| n.split_once(' ').unwrap().1.to_owned())
            .collect()
    }

    #[test]
    fn component_paths() {
        for (path, expected) in [
            ("app/pages/index.vue", "/"),
            ("app/pages/a/index.vue", "/a"),
            ("app/pages/[...slug].vue", "/*slug"),
            ("app/pages/[[lang]]/[id].vue", "/:lang?/:id"),
            ("src/routes/+page.svelte", "/"),
            ("src/routes/a/[id]/+layout.svelte", "/a/:id"),
            ("src/pages/index.astro", "/"),
            ("x/src/pages/blog/[...path].astro", "/blog/*path"),
        ] {
            assert_eq!(name(path, ""), [expected], "{path}");
        }
        for path in [
            "app/App.vue",
            "src/routes/a/Card.svelte",
            "src/pages/_a/b.astro",
            "src/lib/+page.svelte",
        ] {
            assert_eq!(name(path, ""), [""; 0], "{path}");
        }
    }

    #[test]
    fn scripts_need_what_the_framework_runs() {
        let handler = "export default defineEventHandler(() => 1);";
        let page = "export default function P() { return <p/>; }";
        for (path, source, expected) in [
            ("a/server/api/users/index.ts", handler, "/api/users"),
            ("a/server/api/index.ts", handler, "/api"),
            (
                "a/middleware/auth.ts",
                "export default defineNuxtRouteMiddleware(() => {});",
                "auth",
            ),
            (
                "src/pages/api/p.ts",
                "export async function GET() {}",
                "/api/p",
            ),
            ("web/pages/blog/[slug].tsx", page, "/blog/:slug"),
            ("web/pages/index.js", page, "/"),
            ("pages/api/u.ts", "export default function h() {}", "/api/u"),
            ("app/page.tsx", page, "/"),
            ("app/shop/[id]/page.jsx", page, "/shop/:id"),
        ] {
            assert_eq!(name(path, source), [expected], "{path}");
        }
        for (path, source) in [
            ("a/server/api/util.ts", "export default 1;"),
            ("a/middleware/log.ts", "export default function log() {}"),
            ("src/pages/helpers.ts", "export function pad() {}"),
            ("web/pages/names.ts", "export default ['a'];"),
            ("web/pages/_app.tsx", page),
            ("app/homepage.tsx", page),
            (
                "web/pages/a.tsx",
                "// export default a\nexport const a = <p/>;",
            ),
        ] {
            assert_eq!(name(path, source), [""; 0], "{path}");
        }
    }
}
