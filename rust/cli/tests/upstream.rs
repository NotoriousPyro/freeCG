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
