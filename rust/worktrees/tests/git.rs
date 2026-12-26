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

/// A scan that knows the list of the last one gives what a first scan gives.
#[test]
fn a_later_scan_agrees_with_a_first_one() {
    use freecg_worktrees::inventory::{scan, scan_against, Project, Seen};
    use std::{fs, sync::atomic::AtomicBool};
    let root = std::env::temp_dir().join(format!("freecg-scan-again-{}", std::process::id()));
    fs::create_dir_all(root.join("src")).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    write("src/a.ts", "export const a = 1;\n");
    write("src/b.ts", "export const b = 2;\n");
    let identity = discover(&root, &json!({"version":1})).unwrap();
    let go = AtomicBool::new(false);
    let mut seen = Seen::default();
    let (project, base) = (Project::default(), Default::default());
    let mut sizes = Vec::new();
    let steps: [&dyn Fn(); 7] = [
        &|| {},
        &|| {},
        &|| write("src/a.ts", "export const a = 3;\n"),
        &|| write("src/c.ts", "export const c = 4;\n"),
        &|| fs::remove_file(root.join("src/b.ts")).unwrap(),
        &|| write(".gitignore", "c.ts\n"),
        &|| write("src/lakefile.toml", "name = \"x\"\n"),
    ];
    for step in steps {
        step();
        let again = scan_against(&identity, &project, &base, &mut seen, &go).unwrap();
        assert_eq!(again, scan(&identity, &go).unwrap());
        sizes.push((again.len(), seen.packages.len()));
    }
    assert_eq!(
        sizes,
        [(2, 0), (2, 0), (2, 0), (3, 0), (2, 0), (1, 0), (1, 1)]
    );
    fs::remove_dir_all(root).unwrap();
}

/// Another process goes on with what one has read, but not with files that changed.
#[test]
fn what_a_scan_has_read_can_be_kept() {
    use freecg_worktrees::{
        cache::Inventory,
        inventory::{scan, scan_against, Project, Seen},
    };
    use std::{fs, sync::atomic::AtomicBool};
    let root = std::env::temp_dir().join(format!("freecg-scan-kept-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    write("a.ts", "export const a = 1;\n");
    write("b.ts", "export const b = 2;\r\n");
    let identity = discover(&root, &json!({"version":1})).unwrap();
    let go = AtomicBool::new(false);
    let project = Project::default();
    let base = scan(&identity, &go).unwrap();
    // A file is not trusted that soon after its last change.
    // The clock of a virtual machine can jump back.
    let start = std::time::SystemTime::now();
    while start.elapsed().is_ok_and(|time| time.as_millis() < 2500) || start.elapsed().is_err() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    write("c.ts", "export const c = 3;\n");
    let mut seen = Seen::default();
    let first = scan_against(&identity, &project, &base, &mut seen, &go).unwrap();
    let kept = root.join("kept.seen");
    seen.save(&kept, &base).unwrap();
    let size = fs::metadata(&kept).unwrap().len();
    let mut seen = Seen::load(&kept, &base);
    assert!(!seen.is_empty());
    let again = scan_against(&identity, &project, &base, &mut seen, &go).unwrap();
    assert_eq!(again, first);

    // Same size, and on Unix also the time of before.
    let file = fs::File::options()
        .write(true)
        .open(root.join("a.ts"))
        .unwrap();
    let time = file.metadata().unwrap().modified().unwrap();
    write("a.ts", "export const a = 9;\n");
    if cfg!(unix) {
        file.set_modified(time).unwrap();
    }
    drop(file);
    let mut seen = Seen::load(&kept, &base);
    let changed = scan_against(&identity, &project, &base, &mut seen, &go).unwrap();
    assert_ne!(changed["a.ts"], first["a.ts"]);
    assert_eq!(changed, scan(&identity, &go).unwrap());

    // Of another base only files that are equal to it hold.
    let one = |path: &str| Inventory::from([(path.to_owned(), first[path].clone())]);
    assert!(!Seen::load(&kept, &one("a.ts")).is_empty());
    let other = Inventory::from([("a.ts".to_owned(), "0".repeat(64))]);
    assert!(Seen::load(&kept, &other).is_empty());
    let mut bytes = fs::read(&kept).unwrap();
    assert_eq!(bytes.len() as u64, size);
    bytes[60] ^= 1;
    fs::write(&kept, bytes).unwrap();
    assert!(Seen::load(&kept, &base).is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_script_is_known_by_its_first_line_and_a_submodule_is_left_out() {
    use freecg_worktrees::inventory::{scan, Project, Tree};
    use std::{fs, sync::atomic::AtomicBool};
    let root = std::env::temp_dir().join(format!("freecg-scripts-{}", std::process::id()));
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir_all(root.join("conf")).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    write("bin/tool", "#!/usr/bin/env bash\nrun\n");
    write("bin/other", "#!/usr/bin/env python\n");
    write("bin/notes", "bash\n");
    write("conf/routes", "GET / app.Home.index\n");
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    // The name of a submodule has no extension, and Git lists its folder like a file.
    let identity = discover(&root, &json!({"version":1})).unwrap();
    let link = format!("160000,{},module", identity.head);
    git(&root, &["update-index", "--add", "--cacheinfo", &link]);
    git(&root, &["commit", "-q", "-m", "two"]);
    fs::create_dir(root.join("module")).unwrap();
    let identity = discover(&root, &json!({"version":1})).unwrap();
    let go = AtomicBool::new(false);
    let tree = Tree::read(&identity, &Project::default(), &go).unwrap();
    assert_eq!(
        tree.paths().collect::<Vec<_>>(),
        ["bin/tool", "conf/routes"]
    );
    let found = scan(&identity, &go).unwrap();
    assert_eq!(
        found.keys().collect::<Vec<_>>(),
        ["bin/tool", "conf/routes"]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_symlink_that_git_wrote_as_text_is_no_source() {
    use freecg_worktrees::inventory::{scan, Project, Tree};
    use std::{fs, io::Write, process::Stdio, sync::atomic::AtomicBool};
    let root = std::env::temp_dir().join(format!("freecg-links-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "core.symlinks", "false"]);
    fs::write(root.join("a.py"), "x = 1\n").unwrap();
    git(&root, &["add", "."]);
    let mut child = std::process::Command::new("git")
        .args(["hash-object", "-w", "--stdin"])
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a.py").unwrap();
    let id = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let link = format!("120000,{},link.py", id.trim());
    git(&root, &["update-index", "--add", "--cacheinfo", &link]);
    git(&root, &["commit", "-q", "-m", "one"]);
    git(&root, &["checkout", "-q", "--", "link.py"]);
    assert_eq!(fs::read(root.join("link.py")).unwrap(), b"a.py");
    fs::write(root.join("new.py"), "y = 1\n").unwrap();
    let identity = discover(&root, &json!({"version":1})).unwrap();
    let go = AtomicBool::new(false);
    let tree = Tree::read(&identity, &Project::default(), &go).unwrap();
    assert_eq!(tree.paths().collect::<Vec<_>>(), ["a.py"]);
    // Elsewhere Git makes real links, and a text file there is an edit.
    if cfg!(windows) {
        let found = scan(&identity, &go).unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), ["a.py", "new.py"]);
    }
    fs::remove_dir_all(root).unwrap();
}
