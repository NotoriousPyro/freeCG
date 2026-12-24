// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Bugs reported against SpannerCG, checked here so that freeCG does not get them.
//! <https://github.com/cloudspannerecosystem/spannercg/issues>

use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

struct Project(PathBuf);

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!("freecg-{name}-{}", std::process::id()));
        let project = Self(root);
        fs::create_dir_all(project.0.join("cache")).unwrap();
        for (path, text) in files {
            let path = project.0.join("repo").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        for args in [&["init", "-q"][..], &["add", "."], &["commit", "-qm", "a"]] {
            let done = Command::new("git")
                .current_dir(project.0.join("repo"))
                .args(identity)
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .status()
                .unwrap();
            assert!(done.success());
        }
        project
    }

    fn run(&self, command: &str, argument: &str) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .args([command, argument, "--repo"])
            .arg(self.0.join("repo"))
            .arg("--cache")
            .arg(self.0.join("cache"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// `name file` of the symbols that call, or are called by, every symbol of this name.
    fn linked(&self, command: &str, name: &str) -> Vec<String> {
        let mut found = Vec::new();
        for hit in self.run("search", name)["nodes"].as_array().unwrap() {
            if hit["name"] != name || hit["kind"] == "import" {
                continue;
            }
            let answer = self.run(command, hit["id"].as_str().unwrap());
            for node in answer["nodes"].as_array().unwrap() {
                found.push(format!(
                    "{} {}",
                    node["name"].as_str().unwrap(),
                    node["file"].as_str().unwrap()
                ));
            }
        }
        found.sort();
        found
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Issue 36: the explicit import decides, not another function of the same name.
#[test]
fn an_explicit_import_beats_a_namesake() {
    let project = Project::new(
        "namesake",
        &[
            ("rules.py", "def label():\n    return 'rules'\n"),
            ("archive.py", "def label():\n    return 'archive'\n"),
            (
                "gate.py",
                "from rules import label\n\ndef render():\n    return label()\n",
            ),
        ],
    );
    assert_eq!(project.linked("callees", "render"), ["label rules.py"]);
}

/// Issue 35: tests in `tests/` at the root are found like those further down.
#[test]
fn tests_at_the_root_reach_the_code() {
    let test = "from calc import increment\n\ndef test_calc():\n    assert increment(1) == 2\n";
    let project = Project::new(
        "root-tests",
        &[
            ("calc.py", "def increment(n):\n    return n + 1\n"),
            ("tests/test_calc.py", test),
            ("pkg/tests/test_calc.py", test),
        ],
    );
    let callers = project.linked("callers", "increment");
    for file in [
        "test_calc tests/test_calc.py",
        "test_calc pkg/tests/test_calc.py",
    ] {
        assert!(callers.iter().any(|c| c == file), "{callers:?}");
    }
}

/// Issue 28: methods of inherent, generic and trait `impl` blocks keep their callers.
#[test]
fn rust_impl_methods_have_callers() {
    let project = Project::new(
        "impl-methods",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "src/lib.rs",
                "pub struct Store { stock: u32 }
pub struct Wrap<T>(pub T);
pub trait Named { fn name(&self) -> u32; }
impl Store { pub fn put(&mut self, n: u32) { self.stock += n; } }
impl<T> Wrap<T> { pub fn get(&self) -> &T { &self.0 } }
impl Named for Store { fn name(&self) -> u32 { self.stock } }
pub fn use_put(s: &mut Store) { s.put(1); }
pub fn use_get(w: &Wrap<u32>) -> u32 { *w.get() }
pub fn use_name(s: &Store) -> u32 { s.name() }
",
            ),
        ],
    );
    for (method, caller) in [("put", "use_put"), ("get", "use_get"), ("name", "use_name")] {
        let callers = project.linked("callers", method);
        let caller = format!("{caller} src/lib.rs");
        assert!(callers.contains(&caller), "{method}: {callers:?}");
    }
}

/// Issue 46: repositories with long, similar names keep their own graphs.
#[test]
fn long_similar_names_do_not_share_a_graph() {
    let long = "namespace-of-a-customer-portal-api-with-a-long-name";
    let one = Project::new(long, &[("a.py", "def first():\n    pass\n")]);
    let other = Project::new(
        &format!("{long}-dashboard"),
        &[("a.py", "def second():\n    pass\n")],
    );
    let find = |project: &Project, name: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .args(["search", name, "--repo"])
            .arg(project.0.join("repo"))
            .arg("--cache")
            .arg(one.0.join("cache"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let found: Value = serde_json::from_slice(&output.stdout).unwrap();
        let nodes = found["nodes"].as_array().unwrap();
        nodes.iter().any(|n| n["name"] == name)
    };
    // Twice, so that the second index could have replaced the first.
    for _ in 0..2 {
        assert!(find(&one, "first") && !find(&one, "second"));
        assert!(find(&other, "second") && !find(&other, "first"));
    }
}

/// Issue 41: a command that did nothing says so and fails, also without a terminal.
#[test]
fn a_command_that_did_nothing_fails() {
    let project = Project::new("no-checkout", &[("a.py", "")]);
    let plain = project.0.join("cache");
    for args in [&["index"][..], &["connect"], &["search", "x"], &[]] {
        let output = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .args(args)
            .current_dir(&plain)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
    }
}

/// Issue 29: a call only inside a macro counts, also after an edit.
#[test]
fn calls_inside_a_rust_macro_are_linked() {
    let lib = "pub fn price() -> u32 { 1 }\npub fn show() -> String { format!(\"{}\", price()) }\n";
    let project = Project::new(
        "macro-calls",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", lib),
        ],
    );
    assert_eq!(project.linked("callers", "price"), ["show src/lib.rs"]);
    let more = format!("{lib}pub fn log() {{ println!(\"{{}}\", price()); }}\n");
    fs::write(project.0.join("repo/src/lib.rs"), more).unwrap();
    assert_eq!(
        project.linked("callers", "price"),
        ["log src/lib.rs", "show src/lib.rs"]
    );
}

/// Issues 52 and 51: a call through an injected service goes to its declared type, although
/// both classes have a method of this name, and it stays when the file is edited.
#[test]
fn injected_services_are_told_apart_also_after_an_edit() {
    let service = "import { UserRepository } from './repository';
export class UserService {
  constructor(private _userRepository: UserRepository) {}
  save(name: string) { return this._userRepository.save(name); }
}
";
    let project = Project::new(
        "injected",
        &[
            (
                "src/repository.ts",
                "export class UserRepository {\n  save(name: string) { return name; }\n}\n",
            ),
            ("src/service.ts", service),
            (
                "src/job.ts",
                "import { UserService } from './service';
export function runJob(service: UserService) { return service.save('b'); }
",
            ),
        ],
    );
    let expected = ["runJob src/job.ts", "save src/service.ts"];
    let called = ["UserService src/service.ts", "save src/service.ts"];
    assert_eq!(project.linked("callers", "save"), expected);
    assert_eq!(project.linked("callees", "runJob"), called);
    let edited = format!("{service}// a comment\n");
    fs::write(project.0.join("repo/src/service.ts"), edited).unwrap();
    assert_eq!(project.linked("callers", "save"), expected);
    assert_eq!(project.linked("callees", "runJob"), called);
}
