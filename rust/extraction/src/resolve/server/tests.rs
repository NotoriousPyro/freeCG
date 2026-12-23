// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::{resolve, Files};
use crate::local::Extractor;

fn load(sources: &[(&str, &str)]) -> Files {
    sources
        .iter()
        .map(|(path, source)| {
            let language = match path.rsplit('.').next().unwrap() {
                "py" => "python",
                "rb" => "ruby",
                "cs" => "csharp",
                "rs" => "rust",
                "yml" | "yaml" => "yaml",
                "php" | "module" => "php",
                "m" => "objc",
                "cbl" => "cobol",
                "conf/routes" => "yaml",
                "kt" => "kotlin",
                other => other,
            };
            let data = Extractor::Native
                .extract_for_resolution(path, language, source)
                .unwrap();
            ((*path).to_owned(), data)
        })
        .collect()
}

/// Edges of these files as `source -> file:line strategy confidence`, for
/// sources or strategies that only framework support produces.
fn links(files: &Files) -> Vec<String> {
    let nodes: std::collections::HashMap<_, _> = files
        .values()
        .flat_map(|f| f["nodes"].as_array().unwrap())
        .map(|n| (n["id"].as_str().unwrap(), n))
        .collect();
    let mut links: Vec<_> = resolve(files)
        .edges
        .iter()
        .filter_map(|e| {
            let source = nodes[e["source"].as_str()?];
            let target = nodes[e["target"].as_str()?];
            let meta = &e["metadata"];
            let id = source["id"].as_str()?;
            let ours = id.starts_with("route:")
                || id.starts_with("spring-")
                || meta["resolvedBy"] == "framework"
                || meta["refName"]
                    .as_str()
                    .is_some_and(|n| n.starts_with("hook_"));
            ours.then(|| {
                format!(
                    "{} -> {}:{} {} {}",
                    source["name"].as_str().unwrap(),
                    target["filePath"].as_str().unwrap(),
                    target["startLine"],
                    meta["resolvedBy"].as_str().unwrap_or("synthesized"),
                    meta["confidence"]
                )
            })
        })
        .collect();
    links.sort();
    links
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    assert_eq!(links(&load(sources)), expected);
}

#[test]
fn spring_links_the_annotated_method_even_when_it_is_not_public() {
    let source = "import org.springframework.web.bind.annotation.*;
class A {
  @GetMapping(\"/x\")
  String hidden() { return \"\"; }
  @GetMapping(\"/y\")
  public String shown() { return \"\"; }
}
";
    check(
        &[("A.java", source)],
        &[
            "GET /x -> A.java:3 exact-match 0.9",
            "GET /y -> A.java:5 exact-match 0.9",
        ],
    );
}

#[test]
fn spring_keys_stay_inside_their_module() {
    let bean = "import org.springframework.beans.factory.annotation.Value;
class A {
  @Value(\"${app.maxSize:1}\") int a;
  @Value(\"${app.none}\") int b;
}
";
    let key = "app:\n  max-size: 5\n";
    let mut files = load(&[
        ("one/src/main/java/A.java", bean),
        ("one/src/main/resources/application.yml", key),
        ("one/src/main/resources/application-dev.yml", key),
        ("two/src/main/resources/application.yml", key),
    ]);
    let base = "app.maxSize -> one/src/main/resources/application.yml:2 framework 0.75";
    assert_eq!(links(&files), [base]);
    files.remove("one/src/main/resources/application-dev.yml");
    let only = "app.maxSize -> one/src/main/resources/application.yml:2 framework 0.9";
    assert_eq!(links(&files), [only]);
    // Another module's key is used while it is the only one.
    files.remove("one/src/main/resources/application.yml");
    assert_eq!(links(&files).len(), 1);
    files.extend(load(&[("three/src/main/resources/application.yml", key)]));
    assert!(links(&files).is_empty());
}

#[test]
fn spring_prefixes_end_at_a_key_boundary() {
    let bean = "import org.springframework.boot.context.properties.ConfigurationProperties;
@ConfigurationProperties(prefix = \"app.cache\")
class A {}
";
    let path = "src/main/resources/application.yml";
    let near = ("A.java", bean);
    check(&[near, (path, "app:\n  cachesize: 1\n")], &[]);
    let expected = "app.cache -> src/main/resources/application.yml:4 framework 0.85";
    check(
        &[near, (path, "app:\n  cache:\n    longer: 1\n    ttl: 1\n")],
        &[expected],
    );
}

#[test]
fn django_views_follow_imports_from_any_project_root() {
    let urls = "from django.urls import path, include
from . import views
from shop.views import Page as Shown
import shop.views
urlpatterns = [
    path('a/', views.page),
    path('b/', Shown.as_view()),
    path('c/', shop.views.Page.as_view()),
    path('d/', include('shop.urls')),
    path('e/', views.missing),
    path('f/', unknown),
    path('g/', lambda r: r),
]
";
    check(
        &[
            ("web/blog/urls.py", urls),
            ("web/blog/views.py", "def page(r): pass\n"),
            (
                "web/shop/views.py",
                "class Page: pass\ndef unknown(r): pass\n",
            ),
            ("web/shop/urls.py", "x = 1\n"),
        ],
        &[
            "a/ -> web/blog/views.py:1 exact-match 0.9",
            "b/ -> web/shop/views.py:1 import 0.9",
            "c/ -> web/shop/views.py:1 exact-match 0.9",
            "d/ -> web/shop/urls.py:1 import 0.9",
        ],
    );
}

#[test]
fn python_ambiguity_and_reexports() {
    let urls =
        "from django.urls import path\nfrom api import page\nurlpatterns = [path('a/', page)]\n";
    let views = "def page(r): pass\n";
    let mut files = load(&[
        ("urls.py", urls),
        ("api/__init__.py", "from .views import page\n"),
        ("api/views.py", views),
    ]);
    assert_eq!(links(&files), ["a/ -> api/views.py:1 exact-match 0.9"]);
    // A second declaration of the name makes the binding uncertain.
    files.extend(load(&[(
        "api/__init__.py",
        "from .views import page\ndef page(r): pass\n",
    )]));
    assert!(links(&files).is_empty());
}

#[test]
fn decorators_reach_the_function_below_them() {
    let source = "from fastapi import APIRouter
router = APIRouter()

@router.get('/a')
@cached
async def same(): pass

@router.post('/b')
def same(): pass
";
    check(
        &[("r.py", source)],
        &[
            "GET /a -> r.py:6 exact-match 0.4",
            "POST /b -> r.py:9 exact-match 0.4",
        ],
    );
}

#[test]
fn rails_controllers_respect_namespaces() {
    let routes = "Rails.application.routes.draw do
  resources :items, only: [:index]
  namespace :admin do
    resources :items, only: [:index]
    get 'x', to: 'users#index'
  end
  scope module: 'api' do
    get 'y', to: 'items#index'
  end
end
";
    let admin = "module Admin\n  class ItemsController\n    def index; end\n  end\nend\n";
    let plain = "class ItemsController\n  def index; end\nend\n";
    let users = "class UsersController\n  def index; end\nend\n";
    check(
        &[
            ("config/routes.rb", routes),
            ("app/controllers/admin/items_controller.rb", admin),
            ("app/controllers/items_controller.rb", plain),
            ("app/controllers/users_controller.rb", users),
        ],
        &[
            "GET /items -> app/controllers/admin/items_controller.rb:3 framework 0.85",
            "GET /items -> app/controllers/items_controller.rb:2 framework 0.85",
        ],
    );
}

#[test]
fn lean_does_not_make_a_rails_model_ambiguous() {
    let rails = [
        (
            "config/routes.rb",
            "Rails.application.routes.draw do\nend\n",
        ),
        ("app/models/user.rb", "class User\nend\n"),
        ("lib/make.rb", "def make\n  User\n  User.new\nend\n"),
    ];
    let found = |more: &[(&str, &str)]| {
        let edges = resolve(&load(&[&rails, more].concat())).edges;
        let own = edges.into_iter().filter(|e| e["kind"] != "contains");
        own.collect::<Vec<_>>()
    };
    let alone = found(&[]);
    assert!(!alone.is_empty());
    assert_eq!(
        found(&[("A.lean", "structure User where\n  x : Nat\n")]),
        alone
    );
}

#[test]
fn laravel_controllers_follow_use_statements() {
    let class = |space: &str| {
        format!("<?php\nnamespace {space};\nclass C\n{{\n    public function a() {{}}\n}}\n")
    };
    let routes = "<?php
use App\\Http\\Controllers\\Admin\\C as Boss;
use Vendor\\Pack\\C;
Route::get('/a', [Boss::class, 'a']);
Route::get('/b', [C::class, 'a']);
Route::get('/c', 'C@a');
Route::get('/d', [Boss::class, 'gone']);
Route::get('/e', [\\App\\Http\\Controllers\\C::class, 'a']);
";
    let (one, two) = (
        class("App\\Http\\Controllers"),
        class("App\\Http\\Controllers\\Admin"),
    );
    check(
        &[
            ("routes/web.php", routes),
            ("app/Http/Controllers/C.php", &one),
            ("app/Http/Controllers/Admin/C.php", &two),
        ],
        &[
            "GET /a -> app/Http/Controllers/Admin/C.php:5 framework 0.9",
            "GET /c -> app/Http/Controllers/C.php:5 framework 0.9",
            "GET /e -> app/Http/Controllers/C.php:5 framework 0.9",
        ],
    );
}

#[test]
fn drupal_needs_the_full_name_and_the_canonical_hook() {
    let class = "<?php\nnamespace Drupal\\b\\Form;\nclass F {}\n";
    let routing = "x.y:\n  path: '/x'\n  defaults:\n    _form: '\\Drupal\\a\\Form\\F'\n\
                   x.z:\n  path: '/z'\n  defaults:\n    _form: '\\Drupal\\b\\Form\\F'\n";
    let module = "<?php\n\n/**\n * Implements hook_help().\n */\nfunction a_help() {}\n\nfunction a_tool() {}\n";
    let mut files = load(&[
        ("a/a.routing.yml", routing),
        ("b/src/Form/F.php", class),
        ("a/a.module", module),
    ]);
    assert_eq!(links(&files), ["/z -> b/src/Form/F.php:3 framework 0.85"]);
    files.extend(load(&[(
        "core/api.php",
        "<?php\nfunction hook_help() {}\n",
    )]));
    assert!(links(&files).contains(&"a_help -> core/api.php:2 exact-match 0.9".to_owned()));
}

#[test]
fn aspnet_handlers_use_the_containing_or_named_type() {
    let program = "app.MapGet(\"/a\", One.Run);
app.MapGet(\"/b\", Three.Run);
app.MapGet(\"/c\", () => 1);
app.MapGet(\"/d\", x => x.Run);
";
    let types = "namespace N;
public class One { public static int Run() { return 1; } }
public class Two { public static int Run() { return 1; } }
";
    check(
        &[("Program.cs", program), ("T.cs", types)],
        &["GET /a -> T.cs:2 exact-match 0.4"],
    );
}

#[test]
fn go_handlers_follow_receivers_and_packages() {
    let main = "package main
import (
\t\"net/http\"
\th \"example.com/app/handlers\"
\t\"github.com/other/handlers2\"
)
type server struct{}
func (s *server) show() {}
func setup(r Router, given func(), b *h.B) {
\ts := &server{}
\ta, err := h.NewA()
\tr.GET(\"/a\", auth, a.List)
\tr.GET(\"/b\", b.List)
\tr.GET(\"/c\", s.show)
\tr.GET(\"/d\", h.Free)
\tr.GET(\"/e\", given)
\tr.Handle(\"/f\", http.Free)
\tr.GET(\"/g\", handlers2.Free)
\tr.HandleFunc(\"GET /h\", local)
\tr.GET(\"/i\", func() {})
}
func local() {}
func auth() {}
func given() {}
";
    let handlers = "package handlers
type A struct{}
type B struct{}
func NewA() (*A, error) { return nil, nil }
func (a *A) List() {}
func (b *B) List() {}
func Free() {}
";
    check(
        &[("main.go", main), ("handlers/h.go", handlers)],
        &[
            "GET /a -> handlers/h.go:5 exact-match 0.4",
            "GET /b -> handlers/h.go:6 import 0.9",
            "GET /c -> main.go:8 exact-match 0.9",
            "GET /d -> handlers/h.go:7 exact-match 0.9",
            "GET /h -> main.go:22 exact-match 0.9",
        ],
    );
}

#[test]
fn goframe_joins_request_types_without_guessing() {
    let api = "package v1\nimport \"github.com/gogf/gf/v2/frame/g\"\ntype AddReq struct {\n\tg.Meta `path:\"/add\" method:\"post\"`\n}\ntype AddRes struct {\n\tg.Meta `mime:\"x\"`\n}\n";
    let one = "package c\ntype C struct{}\nfunc (c *C) Add(ctx X, req *v1.AddReq) (res *v1.AddRes, err error) { return }\n";
    let mut files = load(&[("api/v1/a.go", api), ("internal/controller/c.go", one)]);
    let result = resolve(&files);
    let edge = result
        .edges
        .iter()
        .find(|e| e["metadata"]["synthesizedBy"] == "goframe-route")
        .unwrap();
    assert_eq!(edge["kind"], "calls");
    assert_eq!(edge["provenance"], "heuristic");
    assert_eq!(edge["metadata"]["route"], "POST /add");
    assert_eq!(
        edge["metadata"]["registeredAt"],
        "internal/controller/c.go:3"
    );
    files.extend(load(&[("internal/controller/d.go", one)]));
    assert!(links(&files).is_empty());
}

#[test]
fn play_actions_need_the_right_package() {
    let source = "GET /a controllers.admin.U.index\nGET /b controllers.V.index\nGET /c controllers.U.index\n";
    let mut files = load(&[
        (
            "app/a/U.scala",
            "package controllers\n\nclass U {\n  def index = 1\n}\n",
        ),
        (
            "app/b/U.scala",
            // Windows line endings must not hide the package.
            "package controllers\r\npackage admin\r\n\r\nclass U {\n  def index = 1\n}\n",
        ),
    ]);
    let routes = Extractor::Native
        .extract_for_resolution("conf/routes", "yaml", source)
        .unwrap();
    files.insert("conf/routes".into(), routes);
    assert_eq!(
        links(&files),
        [
            "GET /a -> app/b/U.scala:5 framework 0.9",
            "GET /c -> app/a/U.scala:4 framework 0.9"
        ]
    );
}

#[test]
fn rust_handlers_follow_module_paths() {
    let main = "mod a;
use axum::routing::get;
use crate::a::{b::list as listed, Api};
fn app() {
    Router::new()
        .route(\"/1\", get(listed))
        .route(\"/2\", get(a::list).post(crate::a::b::list))
        .route(\"/3\", get(Api::list))
        .route(\"/4\", get(other::list))
        .route(\"/5\", get(list));
}
";
    let a = "pub mod b;\npub struct Api;\nimpl Api {\n    pub async fn list() {}\n}\npub async fn list() {}\n";
    let b = "use actix_web::web;\npub async fn list() {}\nfn c() {\n    x.route(\"/6\", web::get().to(super::list));\n}\n";
    check(
        &[
            ("src/main.rs", main),
            ("src/a/mod.rs", a),
            ("src/a/b.rs", b),
        ],
        &[
            "GET /1 -> src/a/b.rs:2 import 0.9",
            "GET /2 -> src/a/mod.rs:6 import 0.9",
            "GET /3 -> src/a/mod.rs:4 import 0.9",
            "GET /6 -> src/a/mod.rs:6 import 0.9",
            "POST /2 -> src/a/b.rs:2 exact-match 0.4",
        ],
    );
}

#[test]
fn swift_views_and_vapor_handlers() {
    let views = "import SwiftUI\nstruct AView: View {\n    var body: some View { BView() }\n}\nstruct BView: View {\n    var body: some View { Missing() }\n}\n";
    check(
        &[("App/V.swift", views)],
        &["body -> App/V.swift:5 framework 0.85"],
    );
    let routes = "import Vapor
func routes(_ app: Application, other: Unknown) {
    let one = OneController()
    app.get(\"a\", use: one.list)
    app.get(\"b\", use: other.list)
    app.get(\"c\", use: TwoController.list)
}
struct OneController { func list() {} }
struct TwoController { static func list() {} }
";
    let found = links(&load(&[("r.swift", routes)]));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].starts_with("GET /a -> r.swift:8"));
    assert!(found[1].starts_with("GET /c -> r.swift:9"));
}

#[test]
fn the_objc_bridge_declines_several_candidates() {
    let caller = "class V {\n    func go(p: P) { p.fade(forDuration: 1) }\n}\n";
    let one = "@implementation P\n- (void)fadeForDuration:(int)s { }\n@end\n";
    let mut files = load(&[("V.swift", caller), ("P.m", one)]);
    assert_eq!(links(&files), ["go -> P.m:2 framework 0.6"]);
    files.extend(load(&[(
        "Q.m",
        "@implementation Q\n- (void)fadeWithDuration:(int)s { }\n@end\n",
    )]));
    assert!(links(&files).is_empty());
}

#[test]
fn cics_transactions_need_one_owner() {
    let program = |name: &str, id: &str, next: &str| {
        format!(
            "       IDENTIFICATION DIVISION.
       PROGRAM-ID. {name}.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 WS-TRANID    PIC X(04) VALUE '{id}'.
       PROCEDURE DIVISION.
       MAIN-PARA.
           EXEC CICS RETURN TRANSID('{next}') END-EXEC.
"
        )
    };
    let (a, b, c) = (
        program("A", "AA00", "BB00"),
        program("B", "BB00", "ZZ99"),
        program("C", "BB00", "AA00"),
    );
    let mut files = load(&[("A.cbl", &a), ("B.cbl", &b)]);
    assert_eq!(links(&files), ["MAIN-PARA -> B.cbl:1 framework 0.85"]);
    files.extend(load(&[("C.cbl", &c)]));
    assert_eq!(links(&files), ["MAIN-PARA -> A.cbl:1 framework 0.85"]);
}

#[test]
fn unresolved_sites_lose_internal_hints() {
    let files = load(&[(
        "urls.py",
        "from django.urls import path\nurlpatterns = [path('a/', views.x)]\n",
    )]);
    let result = resolve(&files);
    let site = result.unresolved["urls.py"]
        .iter()
        .find(|s| s["referenceName"] == "x")
        .unwrap();
    assert!(site.get("hint").is_none() && site.get("framework").is_none());
    // The result depends on the snapshot alone.
    assert_eq!(resolve(&files), result);
}

#[test]
fn swift_calls_do_not_reach_extensions_of_outside_types() {
    let source = "import SwiftUI\nextension Data { func hex() {} }\nstruct Row: View {}\n\
        struct V: View {\n    var body: some View { Data() }\n    \
        var other: some View { Row() }\n}\n";
    let files = load(&[("App/V.swift", source)]);
    let target = |line: u64| {
        let mut nodes = crate::resolve::nodes(&files["App/V.swift"]);
        nodes.find(|n| n["startLine"] == line).unwrap()["id"].clone()
    };
    let (data, row) = (target(2), target(3));
    let edges = resolve(&files).edges;
    assert!(edges.iter().any(|e| e["target"] == row));
    assert!(edges.iter().all(|e| e["target"] != data), "{edges:?}");
}
