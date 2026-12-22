// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::strip::{comments, Style};
use crate::local::Extractor;
use crate::value::Value;

fn extract(path: &str, language: &str, source: &str) -> Value {
    Extractor::Native
        .extract_for_resolution(path, language, source)
        .unwrap()
}

/// Names of the synthetic nodes only.
fn names(path: &str, language: &str, source: &str) -> Vec<String> {
    let plain = Extractor::Native.extract(path, language, source).unwrap();
    let known = plain["nodes"].as_array().unwrap().len();
    extract(path, language, source)["nodes"].as_array().unwrap()[known..]
        .iter()
        .map(|n| n["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn comments_blank_without_moving_text() {
    for (style, source, expected) in [
        (Style::C, "a /* é\n😀 */ b", "a     \n      b"),
        (Style::C, "\"//x\" //y\nz", "\"//x\"    \nz"),
        (
            Style::Python,
            "'#a' #b\n\"\"\"q\n\"\"\"c",
            "'#a'   \n    \n   c",
        ),
        (Style::Ruby, "=begin\nx\n=end z\ny", "      \n \n      \ny"),
        (Style::Ruby, "a =begin", "a =begin"),
        (Style::Php, "# x\n'#' ;", "   \n'#' ;"),
        (Style::Rust, "/* /* */ x */y", "             y"),
        (Style::Go, "`//\\` //", "`//\\`   "),
        (Style::Plain, "// x", "// x"),
        (Style::C, "x /* open", "x        "),
        (Style::C, "\"open\\", "\"open\\"),
        (Style::Python, "'''é", "    "),
    ] {
        assert_eq!(comments(source, style), expected, "{source}");
    }
}

#[test]
fn nodes_match_the_reference_identity() {
    let source = "from flask import Flask\n\n@app.route('/é')\ndef home():\n    pass\n";
    let data = extract("app.py", "python", source);
    let node = data["nodes"].as_array().unwrap().last().unwrap();
    // boundedSyntheticId('route', 'app.py', 3, 'GET', '/é')
    assert_eq!(node["id"].as_str().unwrap().len(), "route:".len() + 32);
    assert_eq!(node["name"], "GET /é");
    assert_eq!(node["qualifiedName"], "app.py::GET:/é");
    assert_eq!(node["startLine"], 3);
    assert_eq!(node["endColumn"], 16);
    assert_eq!(data["server"]["sites"][0]["referenceName"], "home");
    // The kernel's own extraction stays as it was.
    let plain = Extractor::Native
        .extract("app.py", "python", source)
        .unwrap();
    assert!(plain.get("server").is_none());
}

#[test]
fn a_file_without_framework_evidence_has_no_routes() {
    let empty: [&str; 0] = [];
    for (path, language, source) in [
        (
            "a.py",
            "python",
            "from bottle import app\n@app.route('/x')\ndef x(): pass\n",
        ),
        ("a.py", "python", "@app.route('/x')\ndef x(): pass\n"),
        (
            "a.py",
            "python",
            "import mock\n@mock.get('/x')\ndef x(): pass\n",
        ),
        ("a.py", "python", "path('x/', view)\n"),
        (
            "A.java",
            "java",
            "class A { @GetMapping(\"/x\") public void x() {} }",
        ),
        ("lib/tool.rb", "ruby", "get '/x', to: 'a#b'\n"),
        ("src/a.php", "php", "<?php\nRoute::get('/x', 'A@b');\n"),
        (
            "routes/a.php",
            "php",
            "<?php\nuse think\\facade\\Route;\nRoute::get('/x', 'A@b');\n",
        ),
        (
            "a.go",
            "go",
            "package a\nfunc f() { cache.Put(\"key\", v); cache.Get(\"/x\", &v) }\n",
        ),
        (
            "a.swift",
            "swift",
            "import SwiftUI\nstruct S: ViewModifier {}\n",
        ),
        (
            "a.swift",
            "swift",
            "import Vapor\nlet k = Environment.get(\"KEY\")\n",
        ),
        (
            "a.rs",
            "rust",
            "fn f() { table.route(\"/x\", other(1)); }\n",
        ),
        ("application.yml", "yaml", "server:\n  port: 1\n"),
        (
            "src/main/resources/application.yml",
            "yaml",
            "quarkus:\n  port: 1\n",
        ),
        ("config.yml", "yaml", "spring:\n  port: 1\n"),
    ] {
        assert_eq!(names(path, language, source), empty, "{source}");
    }
}

#[test]
fn spring_paths_use_the_enclosing_class_and_the_path_argument() {
    let source = r#"import org.springframework.web.bind.annotation.*;
@RequestMapping("/a")
class A { @GetMapping({"/x", "/y"}) void x() {} }
@RequestMapping(path = "/b", produces = "text/csv")
class B {
  @PostMapping(consumes = "text/csv") void y() {}
  @RequestMapping(value = "/z", method = RequestMethod.DELETE) void z() {}
}
class C { @GetMapping("/c") void c() {} }
"#;
    assert_eq!(
        names("A.java", "java", source),
        ["GET /a/x", "POST /b", "GET /c", "DELETE /b/z"]
    );
}

#[test]
fn spring_configuration_keeps_keys_and_never_values() {
    let source =
        "spring:\n  datasource:\n    password: \"s3cret\"\n  # note\n  list:\n    - x: 1\n";
    let data = extract("application-dev.yml", "yaml", source);
    assert!(!data.to_string().contains("s3cret"));
    let nodes = data["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["qualifiedName"], "spring.datasource.password");
    assert_eq!(nodes[0]["signature"], "spring.datasource.password");
    let flat = "# c\n! c\napp.a = 1\r\napp\\:b:2\nnovalue\n";
    let data = extract(
        "src/main/resources/bootstrap.properties",
        "properties",
        flat,
    );
    let keys: Vec<_> = data["nodes"].as_array().unwrap().iter().collect();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0]["qualifiedName"], "app.a");
    assert_eq!(keys[1]["qualifiedName"], "app\\:b");
}

#[test]
fn rails_resources_follow_every_option_form() {
    let source = "Rails.application.routes.draw do
  resources :boxes, only: :index
  resources :cities, only: %i[show]
  resource :city, except: [:destroy, :new, :edit]
end
";
    assert_eq!(
        names("config/routes.rb", "ruby", source),
        [
            "GET /boxes",
            "GET /cities/:id",
            "POST /city",
            "GET /city/:id",
            "PATCH /city/:id"
        ]
    );
    let data = extract("config/routes.rb", "ruby", source);
    let sites = data["server"]["sites"].as_array().unwrap();
    assert_eq!(sites[2]["referenceName"], "cities#create");
}

#[test]
fn aspnet_absolute_templates_replace_the_class_route() {
    let source = r#"[Route("api/a")]
public class A { [HttpGet("/x")] public int X() { return 1; } [HttpPut] public int Y() { return 1; } }
public class B { [HttpGet("~/z")] public int Z() { return 1; } }
"#;
    assert_eq!(
        names("A.cs", "csharp", source),
        ["GET /x", "PUT /api/a", "GET /z"]
    );
}

#[test]
fn play_routes_skip_includes_and_comments() {
    let source = "# x\nGET /a controllers.A.b(id: Int)\n-> /sub sub.Routes\nGET /c nope\n";
    let data = extract("conf/routes", "yaml", source);
    let nodes = data["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["name"], "GET /a");
    assert_eq!(nodes[0]["language"], "scala");
    assert_eq!(data["server"]["sites"][0]["referenceName"], "A.b");
}

#[test]
fn swift_exposes_only_attributed_selectors() {
    let source = "class M: NSObject {
    @objc
    func mix(track: String, by name: String) { }
    func near() { }
    @objc(custom:) func other(_ x: Int) { }
    @objc func plain() { }
    @nonobjc @objc func hidden() { }
}
";
    let data = extract("M.swift", "swift", source);
    let selectors: Vec<_> = data["server"]["selectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s[0].as_str().unwrap())
        .collect();
    assert_eq!(selectors, ["mixWithTrack:by:", "custom:", "plain"]);
}

#[test]
fn vapor_groups_nest() {
    let source = "import Vapor
func routes(_ app: Application) {
    let api = app.grouped(\"api\", \"v1\")
    api.group(\"users\") { users in
        users.get(\":id\", use: show)
        users.post(use: show)
    }
    app.get(use: show)
}
";
    assert_eq!(
        names("r.swift", "swift", source),
        ["GET /api/v1/users/:id", "POST /api/v1/users", "GET /"]
    );
}
