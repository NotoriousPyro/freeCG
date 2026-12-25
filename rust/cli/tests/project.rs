// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Checkouts that need care: no commit yet, nested repositories, project
//! settings and migration from the reference.
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("freecg-{name}-{}", std::process::id()));
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir(root.join("cache")).unwrap();
        let fixture = Self { root, repo };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", self.root.join("cache"));
        command
    }

    fn git(&self, args: &[&str]) {
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        let output = self.command("git").args(identity).args(args).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn freecg(&self, args: &[&str]) -> Value {
        let output = self
            .command(env!("CARGO_BIN_EXE_freecg"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn finds(&self, name: &str) -> bool {
        let cache = self.root.join("cache");
        let found = self.freecg(&["search", name, "--cache", cache.to_str().unwrap()]);
        let nodes = found["nodes"].as_array().unwrap();
        nodes.iter().any(|n| n["name"] == name)
    }

    fn end(self) {
        fs::remove_dir_all(self.root).unwrap();
    }
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[test]
fn indexes_before_the_first_commit_and_beside_nested_repositories() {
    let f = Fixture::new("unborn");
    f.write("a.ts", "export function first(){}\n");
    assert!(f.finds("first"));
    f.write("inner/b.ts", "export function nested(){}\n");
    let inner = f.repo.join("inner");
    f.git(&["-C", inner.to_str().unwrap(), "init", "-q"]);
    assert!(f.finds("first") && !f.finds("nested"));
    f.git(&["add", "a.ts"]);
    f.git(&["commit", "-qm", "one"]);
    f.write("B.TS", "export function upper(){}\n");
    assert!(f.finds("first") && f.finds("upper"));
    f.end();
}

#[test]
fn applies_and_migrates_project_settings() {
    let f = Fixture::new("project");
    f.write(".gitignore", "/Tools/\n");
    f.write("a.ts", "export function kept(){}\n");
    f.write("static/theme.js", "export function theme(){}\n");
    f.write("Tools/own.ts", "export function own(){}\n");
    f.write("mod.dota_lua", "function mapped() end\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "one"]);
    for (name, found) in [
        ("kept", true),
        ("theme", true),
        ("own", false),
        ("mapped", false),
    ] {
        assert_eq!(f.finds(name), found, "{name}");
    }
    let old = json!({"extensions": {".dota_lua": "lua"}, "exclude": ["static/"],
        "include": ["Tools/"], "spanner": {"project": "p"}});
    f.write("spannercg.json", &old.to_string());
    let after = [
        ("kept", true),
        ("theme", false),
        ("own", true),
        ("mapped", true),
    ];
    for (name, found) in after {
        assert_eq!(f.finds(name), found, "{name}");
    }

    let new = f.repo.join("freecg.json");
    let plan = f.freecg(&["migrate"]);
    assert_eq!(plan["settings"]["unused"], json!(["spanner"]));
    assert!(!exists(&new));
    assert_eq!(
        f.freecg(&["migrate", "--write"])["settings"]["state"],
        "written"
    );
    let written: Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
    assert_eq!(written, plan["settings"]["values"]);
    assert_eq!(
        f.freecg(&["migrate", "--write"])["settings"]["state"],
        "current"
    );
    assert!(exists(&f.repo.join("spannercg.json")));
    for (name, found) in after {
        assert_eq!(f.finds(name), found, "{name}");
    }
    f.end();
}

#[test]
fn private_settings_stay_out_of_the_repository() {
    let f = Fixture::new("private");
    f.write("a.ts", "export function kept(){}\n");
    f.write("data/b.ts", "export function data(){}\n");
    f.write("old/c.ts", "export function old(){}\n");
    f.write("freecg.json", r#"{"exclude": ["old/"]}"#);
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "one"]);
    f.git(&["worktree", "add", "-q", "../linked", "-b", "other"]);
    let expect = |data: bool, old: bool| {
        assert_eq!(
            (f.finds("kept"), f.finds("data"), f.finds("old")),
            (true, data, old)
        );
    };
    expect(true, false);
    let private = f.repo.join(".git/info/freecg.json");
    fs::create_dir_all(private.parent().unwrap()).unwrap();
    fs::write(&private, r#"{"exclude": ["data/"], "colour": 1}"#).unwrap();
    // It replaces the file of the repository.
    expect(false, true);
    let cache = f.root.join("cache");
    let linked = f.root.join("linked");
    let args = [
        "--cache",
        cache.to_str().unwrap(),
        "--repo",
        linked.to_str().unwrap(),
    ];
    let found = f.freecg(&[&["search", "data"], &args[..]].concat());
    assert!(!found.to_string().contains("data/b.ts"), "{found}");
    let status = f.freecg(&[&["status"], &args[..]].concat());
    assert_eq!(status["project"]["file"], ".git/info/freecg.json");
    assert!(status["project"]["warnings"]
        .to_string()
        .contains("unknown setting"));
    fs::remove_file(&private).unwrap();
    expect(true, false);
    f.end();
}

#[test]
fn the_log_is_off_by_default_and_never_quotes_the_project() {
    let f = Fixture::new("log");
    f.write(
        "secretfolder/hiddenfile.ts",
        "export function privatename(){}\n",
    );
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "one"]);
    assert!(f.finds("privatename"));
    let log = f.root.join("cache/freecg-log-v1/activity.log");
    assert!(!exists(&log));

    f.write(".git/info/freecg.json", r#"{"log": true}"#);
    f.write(
        "secretfolder/hiddenfile.ts",
        "export function othername(){}\n",
    );
    assert!(f.finds("othername"));
    let text = fs::read_to_string(&log).unwrap();
    for part in [
        "open project",
        "the index of this commit serves",
        "files 1, changed 1",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // The setting alone made no new index.
    assert!(!text.contains("a new index is needed"), "{text}");
    let root = f.root.file_name().unwrap().to_str().unwrap();
    for private in [
        "secretfolder",
        "hiddenfile",
        "privatename",
        "othername",
        ".ts",
        root,
    ] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    let cache = f.root.join("cache");
    let shown = f
        .command(env!("CARGO_BIN_EXE_freecg"))
        .args(["log", "--cache", cache.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(shown.stdout).unwrap(), text);
    f.end();
}
