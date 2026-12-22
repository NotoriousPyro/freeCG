// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::super::dynamic::testing::{links, NONE};

#[test]
fn names_follow_namespace_and_use() {
    let models = ("src/User.php", "<?php\nnamespace App\\Models;\nclass User {\n  public function __construct() {}\n  public function name(): string { return ''; }\n  public static function find(): self { return new self(); }\n}\n");
    let other = (
        "src/Other.php",
        "<?php\nnamespace Lib;\nclass User { public function name() {} }\n",
    );
    let user = ("src/run.php", "<?php\nnamespace App;\nuse App\\Models\\User;\nfunction run(User $u) {\n  $u->name();\n  User::find()->name();\n  (new User())->name();\n}\n");
    let found = links("calls", &[models, other, user]);
    let found: Vec<_> = found.iter().filter(|l| l.contains("run.php")).collect();
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(
        found.iter().all(|l| l.contains("> src/User.php ")),
        "{found:?}"
    );
    let made = links("instantiates", &[models, other, user]);
    assert!(
        made.iter()
            .any(|l| l.starts_with("src/run.php:7 ") && l.contains("> src/User.php ")),
        "{made:?}"
    );
    // Without the import the name belongs to the own namespace.
    let bare = (
        "src/run.php",
        "<?php\nnamespace App;\nfunction run(User $u) {\n  $u->name();\n}\n",
    );
    let found = links("calls", &[models, other, bare]);
    assert!(!found.iter().any(|l| l.contains("run.php")), "{found:?}");
}

#[test]
fn functions_fall_back_to_the_global_namespace() {
    let global = ("a.php", "<?php\nfunction twice($x) { return 2 * $x; }\n");
    let user = (
        "b.php",
        "<?php\nnamespace App;\nfunction run() {\n  twice(1);\n  strlen('a');\n  missing();\n}\n",
    );
    assert_eq!(
        links("calls", &[global, user]),
        ["b.php:4 twice > a.php twice"]
    );
    let imported = (
        "b.php",
        "<?php\nnamespace App;\nuse function Other\\twice;\nfunction run() {\n  twice(1);\n}\n",
    );
    assert_eq!(links("calls", &[global, imported]), NONE);
    let again = ("c.php", "<?php\nfunction twice($x) { return 0; }\n");
    assert_eq!(links("calls", &[global, again, user]), NONE);
}

#[test]
fn self_parent_traits_and_properties() {
    let source = "<?php\ntrait Loud {\n  public function shout() { return 1; }\n}\nclass Base {\n  protected function save() {}\n}\nclass Logger { public function info() {} }\nclass Post extends Base {\n  use Loud;\n  private Logger $log;\n  public function save() {\n    parent::save();\n    $this->shout();\n    $this->log->info();\n    static::make();\n    $this->unknown();\n  }\n  static function make() {}\n}\n";
    assert_eq!(
        links("calls", &[("a.php", source)]),
        [
            "a.php:13 save > a.php Base::save",
            "a.php:14 shout > a.php Loud::shout",
            "a.php:15 this->log.info > a.php Logger::info",
            "a.php:16 make > a.php Post::make",
        ]
    );
}

#[test]
fn an_unknown_receiver_or_library_base_stays_open() {
    let source = "<?php\nclass A { function go() {} }\nclass B extends \\Vendor\\Thing {\n  function run($x, \\Vendor\\A $y) {\n    $x->go();\n    $y->go();\n    $this->go();\n  }\n}\n";
    assert_eq!(links("calls", &[("a.php", source)]), NONE);
}
