// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::files::Files;
use crate::local::Extractor;
use crate::value::Value;

fn files(sources: &[(&str, &str)]) -> Files {
    let files = sources.iter().map(|(path, source)| {
        let language = match path.rsplit('.').next() {
            Some("html") => "html",
            Some("css") => "css",
            _ => "javascript",
        };
        let file = Extractor::Recovering.extract_for_resolution(path, language, source);
        ((*path).to_owned(), file.unwrap())
    });
    files.collect()
}

/// Links as `file:line > file:line name` in the order of their text.
fn links(files: &Files) -> Vec<String> {
    let mut places = std::collections::HashMap::new();
    for (path, file) in files.iter() {
        for node in file["nodes"].as_array().into_iter().flatten() {
            let text = format!(
                "{path}:{} {}",
                node["startLine"],
                node["name"].as_str().unwrap()
            );
            places.insert(node["id"].as_str().unwrap(), (path, text));
        }
    }
    let place = |id: &Value| &places[id.as_str().unwrap()];
    let mut out: Vec<_> = super::edges(files)
        .iter()
        .map(|e| {
            let (from, to) = (place(&e.source), place(&e.target));
            format!("{}:{} > {}", from.0, e.line, to.1)
        })
        .collect();
    out.sort();
    out
}

const PAGE: &str = r##"<!doctype html>
<link rel="stylesheet" href="css/site.css?v=1">
<link rel=stylesheet href="https://cdn.example/x.css">
<script src="/app.js"></script>
<style>.own { color: red }</style>
<div id="menu" class="nav own none
  wide"></div>
<!-- <a href="other.html"> -->
<label for="menu"></label><a href="other.html#x">x</a><a href="#menu">y</a>
<button onclick="toggle(1); return false">a</button>
<script>
function local() { toggle(); document.querySelector(".nav > #menu"); }
local();
</script>
"##;

const SHEET: &str = "@import url(base.css);\n.nav .wide, .nav { color: var(--main); animation: 2s spin ease }\n@media print { .wide { margin: 0 } }\n#menu { color: var(--none) }\n@keyframes spin { from { top: 0 } }\n";

#[test]
fn a_page_uses_what_it_loads() {
    let mut files = files(&[
        ("app.js", "function toggle(x) {\n  document.getElementById('menu').classList.add('wide', x);\n}\n"),
        ("css/base.css", "/* .nav {} */\n:root { --main: red }\n"),
        ("css/site.css", SHEET),
        ("index.html", PAGE),
        ("other.html", "<p class='nav' id=menu2>"),
        ("spare.css", ".none { --none: 1 }"),
    ]);
    let expected = [
        "app.js:2 > css/site.css:3 wide",
        "app.js:2 > index.html:6 menu",
        "css/site.css:1 > css/base.css:1 base.css",
        "css/site.css:2 > css/base.css:2 --main",
        "css/site.css:2 > css/site.css:5 spin",
        "index.html:10 > app.js:1 toggle",
        "index.html:12 > app.js:1 toggle",
        "index.html:12 > css/site.css:2 nav",
        "index.html:12 > index.html:6 menu",
        "index.html:13 > index.html:12 local",
        "index.html:2 > css/site.css:1 site.css",
        "index.html:4 > app.js:1 app.js",
        "index.html:6 > css/site.css:2 nav",
        "index.html:6 > css/site.css:4 menu",
        "index.html:6 > index.html:5 own",
        "index.html:7 > css/site.css:3 wide",
        "index.html:9 > index.html:6 menu",
        "index.html:9 > other.html:1 other.html",
    ];
    assert_eq!(links(&files), expected);

    // Every sheet that the page loads applies, also one that comes later.
    let edit = |files: &mut Files, path: &str, text: &str| {
        let file = Extractor::Recovering.extract_for_resolution(path, "css", text);
        *files.get_mut(path).unwrap() = file.unwrap();
    };
    edit(
        &mut files,
        "css/base.css",
        ".nav { top: 0 }\n:root { --main: red }\n",
    );
    let mut both: Vec<_> = expected.map(str::to_owned).into();
    both.extend([
        "index.html:12 > css/base.css:1 nav".into(),
        "index.html:6 > css/base.css:1 nav".into(),
    ]);
    both.sort();
    assert_eq!(links(&files), both);
    // The class goes from one of the two, then the sheet does.
    edit(&mut files, "css/base.css", "\n:root { --main: red }\n");
    assert_eq!(links(&files), expected);
    files.remove("css/site.css");
    assert!(!links(&files).iter().any(|l| l.contains(".css:")));
}

/// Custom properties and keyframes of all sheets that a page loads together, of a sheet that
/// no page loads only those that it imports, and never one that is not loaded.
#[test]
fn a_name_leads_to_each_sheet_that_is_loaded() {
    let page = "<link rel=stylesheet href=a.css><link rel=stylesheet href=b.css>\n<style>.x { color: var(--c) }</style>\n<p class=x id=i>";
    let mut files = files(&[
        ("a.css", ":root { --c: red }\n.x { color: var(--c) }\n#i {}"),
        ("b.css", ":root { --c: blue }\n#i {}\n.x {}"),
        (
            "c.css",
            ":root { --c: green }\n.x { color: var(--c) }\n#i {}",
        ),
        ("p.html", page),
    ]);
    let all = [
        "a.css:2 > a.css:1 --c",
        "a.css:2 > b.css:1 --c",
        "c.css:2 > c.css:1 --c",
        "p.html:1 > a.css:1 a.css",
        "p.html:1 > b.css:1 b.css",
        "p.html:2 > a.css:1 --c",
        "p.html:2 > b.css:1 --c",
        "p.html:3 > a.css:2 x",
        "p.html:3 > a.css:3 i",
        "p.html:3 > b.css:2 i",
        "p.html:3 > b.css:3 x",
        "p.html:3 > p.html:2 x",
    ];
    assert_eq!(links(&files), all);
    files.remove("b.css");
    let left: Vec<_> = all.iter().filter(|l| !l.contains("b.css")).collect();
    assert_eq!(links(&files).iter().collect::<Vec<_>>(), left);
    let sheet = ":root { --c: blue }\n#i {}\n.x {}";
    let sheet = Extractor::Recovering.extract_for_resolution("b.css", "css", sheet);
    files.insert("b.css".into(), sheet.unwrap());
    assert_eq!(links(&files), all);
}

#[test]
fn templates_take_the_files_of_what_they_extend() {
    let files = files(&[
        ("app/static/css/a.css", ".a {}\n.b-1 {}\n.c {}\n.d {}"),
        (
            "app/templates/base.html",
            "<link rel=\"stylesheet\" href=\"{% static \"css/a.css\" %}\">\n{% include 'part.html' %}",
        ),
        (
            "app/templates/page.html",
            "{% extends \"base.html\" %}\n<p class=\"a b-{{ n }} {% if x %}c{% endif %} d{% if y %}-e{% endif %}\">\n<a href=\"{% url 'x' %}\"><a href=\"{{ page }}.html\">\n<script>go({{ data|safe }}); {% if x %} function go() {} {% endif %}</script>",
        ),
        ("app/templates/part.html", "<p class=a id=\"p{{ n }}\">"),
    ]);
    assert_eq!(
        links(&files),
        [
            "app/templates/base.html:1 > app/static/css/a.css:1 a.css",
            "app/templates/base.html:2 > app/templates/part.html:1 part.html",
            "app/templates/page.html:1 > app/templates/base.html:1 base.html",
            "app/templates/page.html:2 > app/static/css/a.css:1 a",
            "app/templates/page.html:2 > app/static/css/a.css:3 c",
            "app/templates/page.html:4 > app/templates/page.html:4 go",
            "app/templates/part.html:1 > app/static/css/a.css:1 a",
        ]
    );
}

#[test]
fn custom_elements_lead_to_their_class() {
    let files = files(&[
        (
            "a.html",
            "<script type=module src=./box.js></script>\n<my-box></my-box><your-box>",
        ),
        (
            "box.js",
            "class Box extends HTMLElement {}\ncustomElements.define('my-box', Box);\n",
        ),
    ]);
    assert_eq!(
        links(&files),
        ["a.html:1 > box.js:1 box.js", "a.html:2 > box.js:1 Box"]
    );
}

#[test]
fn generated_and_broken_files_do_no_harm() {
    let made = [
        (
            "a.html",
            "<html><head><meta name=\"generator\" content=\"Sphinx\"><p id=x>",
        ),
        (
            "b.html",
            "<!-- Generated by javadoc (17) on Mon -->\n<p id=x>",
        ),
        ("c.html", "<title>Coverage for a.py: 90%</title><p id=x>"),
        (
            "d.html",
            "<p id=x>\n<footer>Generated by <a href=\"https://github.com/realm/jazzy\">jazzy</a>",
        ),
        ("a.min.css", ".a{}"),
        ("b.css", ".a{}\n/*# sourceMappingURL=b.css.map */"),
    ];
    for (path, source) in made {
        let files = files(&[(path, source)]);
        assert!(
            files.get(path).unwrap()["nodes"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{path}"
        );
    }
    let long = ".a{top:0}".repeat(1000);
    assert!(files(&[("l.css", &long)]).get("l.css").unwrap()["nodes"]
        .as_array()
        .unwrap()
        .is_empty());
    let deep = "a{".repeat(50_000);
    let open = "<div ".repeat(20_000);
    for source in [
        "",
        "<",
        "<a",
        "<a b",
        "<a b=",
        "<a b=\"",
        "<!--",
        "<script>",
        "<style>.a{",
        "{%",
        "<p class=\"é{{",
        "a{b:\\",
        "@import",
        "@import url(",
        ".\\",
        "/*",
        "é{é:é}\\é",
        ".a:not(",
        "--x:",
        "a{--",
        &deep,
        &open,
    ] {
        for path in ["x.html", "x.css"] {
            let files = files(&[(path, source)]);
            assert!(
                files.get(path).unwrap()["degraded"].is_null(),
                "{path} {source:.20}"
            );
            links(&files);
        }
    }
}

#[test]
fn a_class_is_shown_at_the_rule_about_it() {
    let source = ".card .title { top: 0 }\n.title:hover, h1.x {}\n.title { left: 0 }\n@layer base, theme;\n.md\\:flex { .inner & { --gap: 1px } }\n@media (width > 1px) { .deep {} }";
    let files = files(&[("a.css", source)]);
    let nodes = files.get("a.css").unwrap()["nodes"].as_array().unwrap();
    let mut found: Vec<_> = nodes[1..]
        .iter()
        .map(|n| {
            format!(
                "{}:{}",
                n["qualifiedName"].as_str().unwrap(),
                n["startLine"]
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            "--gap:5",
            ".card:1",
            ".deep:6",
            ".inner:5",
            ".md:flex:5",
            ".title:3",
            ".x:2",
            "@layer base:4",
            "@layer theme:4"
        ]
    );
}

/// The address of a page with only a query is that page. A part does not know its page.
#[test]
fn a_query_alone_is_no_other_page() {
    let part = "<a href='?page=2'>next</a><a href=' ?'>all</a>";
    let files = files(&[
        ("a/index.html", "<p>"),
        ("a/list.html", "{% include 'part.html' %}<a href='?'>x</a>"),
        ("a/part.html", part),
    ]);
    assert_eq!(links(&files), ["a/list.html:1 > a/part.html:1 part.html"]);
}
