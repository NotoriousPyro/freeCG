// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(repo: &Path, cache: &Path, args: &[&str]) -> Output {
    #[cfg(windows)]
    let path = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|p| p.join("git.exe").is_file())
        .unwrap();
    #[cfg(unix)]
    let path = cache.join("bin");
    assert!(!path.join("node").exists() && !path.join("node.exe").exists());
    Command::new(env!("CARGO_BIN_EXE_freecg"))
        .args(args)
        .arg("--repo")
        .arg(repo)
        .arg("--cache")
        .arg(cache)
        .env("PATH", path)
        .env("FREECG_EXTRACTOR", "invalid")
        .env("FREECG_NODE", "missing")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", cache)
        .output()
        .unwrap()
}

fn run(repo: &Path, cache: &Path, args: &[&str]) -> Value {
    let result = invoke(repo, cache, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn local_restart_and_linked_checkout() {
    let root = std::env::temp_dir().join(format!("freecg-cli-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let repo = root.join("main");
    let linked = root.join("linked");
    let cache = root.join("private cache");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    #[cfg(unix)]
    {
        let bin = cache.join("bin");
        fs::create_dir(&bin).unwrap();
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join("git"))
            .find(|p| p.is_file())
            .unwrap();
        std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    }
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &cache)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "--local", "user.name", "Codex"]);
    git(&["config", "--local", "user.email", "codex@openai.com"]);
    let original="export function sum(x:number){return x+1;}\nexport function run(){return sum(1)+sum(2);}\n";
    fs::write(repo.join("a.ts"), original).unwrap();
    git(&["add", "a.ts"]);
    git(&["commit", "-qm", "fixture"]);
    git(&["worktree", "add", "-qb", "topic", "../linked"]);
    assert!(!invoke(&repo, &repo, &["index"]).status.success());
    assert!(!invoke(&repo, &cache, &["search", "sum", "--limit", "0"])
        .status
        .success());
    assert_eq!(run(&repo, &cache, &["index"])["baseParsed"], 1);
    assert_eq!(run(&linked, &cache, &["status"])["baseParsed"], 0);
    let search = run(&repo, &cache, &["search", "sum", "--limit", "1"]);
    let sum = &search["nodes"][0];
    let id = sum["id"].as_str().unwrap();
    assert_eq!(run(&repo, &cache, &["node", id])["node"], *sum);
    let callers = run(&repo, &cache, &["callers", id]);
    assert_eq!(callers["edges"].as_array().unwrap().len(), 2, "{callers}");
    let caller = callers["nodes"][0]["id"].as_str().unwrap();
    assert_eq!(
        run(&repo, &cache, &["callees", caller, "--limit", "1"])["nodes"][0],
        *sum
    );
    fs::write(linked.join("a.ts"), original.replace("sum(1)+sum(2)", "42")).unwrap();
    let page = cache.join("report.html");
    let page_arg = page.to_str().unwrap();
    run(&linked, &cache, &["report", page_arg]);
    let html = fs::read_to_string(&page).unwrap();
    assert!(html.contains("1 changed file included") && html.contains("TypeScript"));
    assert!(
        !html.contains("<script") && !html.contains("src="),
        "{html}"
    );
    // A report can be replaced. Any other file is kept.
    run(&linked, &cache, &["report", page_arg]);
    fs::write(&page, "mine").unwrap();
    assert!(!invoke(&linked, &cache, &["report", page_arg])
        .status
        .success());
    assert_eq!(fs::read_to_string(&page).unwrap(), "mine");
    assert_eq!(
        run(&linked, &cache, &["callers", id])["edges"],
        serde_json::json!([])
    );
    assert_eq!(run(&repo, &cache, &["callers", id]), callers);
    // One malformed file stays visible, is reported, and hides nothing else.
    fs::write(
        linked.join("a.ts"),
        "export function kept(){return 1;}\nexport function broken( {",
    )
    .unwrap();
    fs::write(linked.join("b.ts"), "export function fine(){return 2;}\n").unwrap();
    fs::write(linked.join("c.py"), b"def raw():\n    return '\xff'\n").unwrap();
    fs::create_dir(linked.join("vendor")).unwrap();
    fs::write(linked.join("vendor/v.ts"), "export function hidden(){}\n").unwrap();
    fs::write(linked.join("big.ts"), "\n".repeat(2 * 1024 * 1024 + 1)).unwrap();
    let status = run(&linked, &cache, &["status"]);
    assert_eq!(
        status["changed"],
        serde_json::json!(["a.ts", "b.ts", "c.py"])
    );
    let degraded = status["degraded"].as_object().unwrap();
    assert_eq!(degraded.keys().collect::<Vec<_>>(), ["a.ts", "c.py"]);
    assert_eq!(
        run(&linked, &cache, &["status"])["degraded"],
        status["degraded"]
    );
    for (name, count) in [("kept", 1), ("fine", 1), ("raw", 1), ("hidden", 0)] {
        let found = run(&linked, &cache, &["search", name]);
        let named = found["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["name"] == name);
        assert_eq!(named.count(), count, "{name}");
    }
    for name in ["b.ts", "c.py", "big.ts", "vendor/v.ts"] {
        fs::remove_file(linked.join(name)).unwrap();
    }
    fs::write(linked.join("a.ts"), original).unwrap();
    assert_eq!(run(&linked, &cache, &["callers", id]), callers);
    assert!(git(&["status", "--porcelain"]).is_empty());
    fs::remove_dir_all(root).unwrap();
}

/// Git reads no folder of another user until that is allowed, such as one in WSL.
#[test]
fn a_folder_that_git_refuses_is_no_damaged_cache() {
    let root = std::env::temp_dir().join(format!("freecg-refused-{}", std::process::id()));
    let (repo, cache) = (root.join("repo"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(repo.join("a.py"), "def a():\n    return 1\n").unwrap();
    let git = |args: &[&str]| {
        let known = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        let output = (Command::new("git").current_dir(&repo).args(known))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "one"]);
    let index = |refused: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .args(["index", "--repo"])
            .arg(&repo)
            .arg("--cache")
            .arg(&cache)
            .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", refused)
            // The settings of a machine can allow every folder.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("none"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), text)
    };
    for partial in [false, true] {
        if partial {
            // Such a clone asks Git first which objects it has.
            git(&["config", "remote.origin.promisor", "true"]);
        }
        let (done, text) = index("1");
        assert!(
            !done && text.contains("safe.directory"),
            "{partial}: {text}"
        );
        assert!(!text.contains("damaged"), "{partial}: {text}");
    }
    let (done, text) = index("0");
    assert!(done, "{text}");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_variable_chooses_the_cache_and_the_option_wins() {
    let root = std::env::temp_dir().join(format!("freecg-variable-{}", std::process::id()));
    let [repo, one, two] = ["repo", "one", "two"].map(|name| root.join(name));
    for dir in [&repo, &one, &two] {
        fs::create_dir_all(dir).unwrap();
    }
    let git = (Command::new("git").current_dir(&repo).arg("init")).output();
    assert!(git.unwrap().status.success());
    fs::write(repo.join("a.py"), "def first():\n    pass\n").unwrap();
    let index = |variable: &Path, option: &[&str]| {
        (Command::new(env!("CARGO_BIN_EXE_freecg")).args(["index", "--repo"]))
            .arg(&repo)
            .args(option)
            .env("FREECG_CACHE", variable)
            .output()
            .unwrap()
    };
    let used = |cache: &Path| cache.join("freecg-local-v1").is_dir();
    let wrong = index(Path::new("one"), &[]);
    assert!(!wrong.status.success());
    let error = String::from_utf8_lossy(&wrong.stderr).into_owned();
    assert!(
        error.contains("FREECG_CACHE must be an absolute path"),
        "{error}"
    );

    let option = ["--cache", two.to_str().unwrap()];
    assert!(index(&one, &option).status.success());
    assert!(used(&two) && !used(&one));
    assert!(index(&one, &[]).status.success());
    assert!(used(&one));
    fs::remove_dir_all(root).unwrap();
}
