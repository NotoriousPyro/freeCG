// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! React Router routes, written as `<Route>` elements or as route objects.
use super::{bound, id, node, site, text, Out, Place, Text};
use regex::Regex;
use std::sync::LazyLock;

static ROUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Route(?-u:\b)").unwrap());
static ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)(path|component|element)\s*=\s*").unwrap());
static ROUTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:createBrowserRouter|createHashRouter|createMemoryRouter|createRoutesFromElements)(?-u:\b)").unwrap()
});
static KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)(path|element|Component)\s*:\s*").unwrap());
static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^["']([^"']*)["']"#).unwrap());
static COMPONENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\{?\s*([A-Z]\w*)").unwrap());
static ELEMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\{?\s*<\s*([A-Z]\w*)").unwrap());

/// End of the opening tag at `at`.
fn tag(text: &Text<'_>, at: usize) -> usize {
    let mut i = at + 1;
    while i < text.safe.len() {
        if text.code(i) {
            match text.safe.as_bytes()[i] {
                b'{' => i = text.close(i).unwrap_or(text.safe.len()),
                b'>' => return i,
                _ => {}
            }
        }
        i += 1;
    }
    text.safe.len()
}

/// Path and component among the attributes directly between two offsets.
/// The reference reads a fixed window and can take both from the next route.
fn fields<'t>(
    text: &'t Text<'_>,
    from: usize,
    to: usize,
    keys: &Regex,
) -> (Option<(usize, &'t str)>, Option<&'t str>) {
    let (mut path, mut component, mut element) = (None, None, None);
    for m in keys.captures_iter(&text.safe[from..to]) {
        let at = from + m.get(0).unwrap().start();
        if !text.code(at) || !text.level(from, at) {
            continue;
        }
        let value = &text.safe[from + m.get(0).unwrap().end()..to];
        let read = |r: &Regex| Some(r.captures(value)?.get(1)?.as_str());
        match &m[1] {
            "path" => path = path.or(read(&PATH).map(|p| (at, p))),
            "element" => element = element.or(read(&ELEMENT)),
            _ => component = component.or(read(&COMPONENT)),
        }
    }
    (path, component.or(element))
}

pub(super) fn extract(path: &str, language: &str, text: &Text<'_>, out: &mut Out) {
    let mut found = Vec::new();
    if language != "typescript" {
        for m in text.find(&ROUTE) {
            let at = m.get(0).unwrap().start();
            if let (Some((_, route)), component) = fields(text, at + 1, tag(text, at), &ATTRIBUTE) {
                if !route.is_empty() {
                    found.push((at, route, component));
                }
            }
        }
    }
    if text.has(&ROUTER) {
        for m in text.find(&KEY).filter(|m| &m[1] == "path") {
            let at = m.get(0).unwrap().start();
            let Some(open) = text.open(at).filter(|i| text.safe.as_bytes()[*i] == b'{') else {
                continue;
            };
            let close = text.close(open).unwrap_or(text.safe.len());
            // Without a component it is some other object with a path.
            if let (Some((_, route)), component @ Some(_)) = fields(text, open + 1, close, &KEY) {
                found.push((at, if route.is_empty() { "/" } else { route }, component));
            }
        }
    }
    if found.is_empty() {
        return;
    }
    let imports = text::imports(text);
    let language = if path.ends_with(".tsx") { "tsx" } else { "jsx" };
    for (at, route, component) in found {
        let line = text.line(at);
        let place = Place {
            path,
            language,
            line,
            column: 0,
            end: 0,
        };
        let from = node(
            &place,
            id("route", &[path, &line.to_string(), route]),
            "route",
            route,
            &format!("route:{route}"),
        );
        if let Some(name) = component {
            out.1.push(site(
                &place,
                &from,
                name,
                "references",
                bound(&imports, None, name),
            ));
        }
        out.0.push(from);
    }
}

#[cfg(test)]
mod tests {
    use crate::web::found;

    #[test]
    fn each_tag_owns_its_path_and_component() {
        let source = "const a = <Routes>\n<Route index element={<Home/>}/>\n<Route path=\"/a\" element={<A path=\"/no\" n={1 > 0}/>}/>\n<Route\n  component={B} path='/b'/>\n<Route path=\"/c\"><Route path=\"d\" element={<D/>}/></Route>\n{/* <Route path=\"/gone\"/> */}\n</Routes>;\nconst s = '<Route path=\"/quoted\"/>';";
        let (nodes, refs) = found("a.tsx", "tsx", source);
        assert_eq!(nodes, ["3 /a", "4 /b", "6 /c", "6 d"]);
        assert_eq!(refs, ["3 A", "4 B", "6 D"]);
        assert_eq!(found("a.ts", "typescript", source).0, [""; 0]);
    }

    #[test]
    fn route_objects_need_a_component_of_their_own() {
        let source = "createBrowserRouter([\n{ path: '', element: <Home/>, children: [\n{ Component: A, path: 'a' },\n{ path: 'b', loader }, { path: 'c', element: <C/> }] }]);";
        let (nodes, refs) = found("a.tsx", "tsx", source);
        assert_eq!(nodes, ["2 /", "3 a", "4 c"]);
        assert_eq!(refs, ["2 Home", "3 A", "4 C"]);
        let other = "const o = { path: 'a', Component: A };";
        assert_eq!(found("a.tsx", "tsx", other).0, [""; 0]);
    }
}
