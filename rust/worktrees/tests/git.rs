// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_worktrees::{discover, Status};
use serde_json::json;
use std::{path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("unused-config"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn linked_checkouts_share_only_the_base() {
    let tmp = std::env::temp_dir().join(format!("freecg-real-git-{}", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    let root = tmp.join("main");
    let other = tmp.join("other");
    git(&tmp, &["init", "-b", "main", "main"]);
    git(&root, &["config", "user.name", "Codex"]);
    git(&root, &["config", "user.email", "codex@openai.com"]);
    git(&root, &["commit", "--allow-empty", "-m", "fixture"]);
    git(&root, &["worktree", "add", "-b", "second", "../other"]);
    let read = |p: &Path| discover(p, &json!({"version":1})).unwrap();
    let a = read(&root);
    let b = read(&other);
    assert_eq!(a.key, b.key);
    assert_ne!(a.admin_dir, b.admin_dir);
    assert_eq!(b.status, Status::Stable);
    git(&root, &["worktree", "move", "../other", "../moved"]);
    let moved = read(&tmp.join("moved"));
    assert_eq!(moved.key, a.key);
    assert_ne!(moved.checkout_root, b.checkout_root);
    let moved_path = tmp.join("moved");
    git(&moved_path, &["config", "user.name", "Codex"]);
    git(&moved_path, &["config", "user.email", "codex@openai.com"]);
    git(
        &moved_path,
        &["commit", "--allow-empty", "-m", "branch-only"],
    );
    let branch = read(&moved_path);
    assert_ne!(branch.key, a.key);
    assert_eq!(read(&root).key, a.key);
    git(&root, &["worktree", "remove", "../moved"]);
    git(&root, &["worktree", "add", "-b", "recreated", "../moved"]);
    assert_eq!(read(&moved_path).key, a.key);
    assert_ne!(read(&moved_path).key, branch.key);
    git(&tmp, &["clone", "--local", "main", "clone"]);
    assert_ne!(read(&tmp.join("clone")).key, a.key);
    std::fs::remove_dir_all(tmp).unwrap();
}
