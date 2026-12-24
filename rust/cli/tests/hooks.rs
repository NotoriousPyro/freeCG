// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Hooks that index after a Git operation, beside a hook that was there before.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

struct Project {
    base: PathBuf,
    repo: PathBuf,
    cache: PathBuf,
}

impl Project {
    fn new(name: &str) -> Self {
        // A space and a quote have to survive the shell.
        let base = std::env::temp_dir().join(format!("freecg it's {name}-{}", std::process::id()));
        let (repo, cache) = (base.join("repo"), base.join("cache"));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir(&cache).unwrap();
        let own = Self { base, repo, cache };
        own.git(&["init", "-q", "-b", "main"]);
        own.git(&["config", "--local", "user.name", "Test"]);
        own.git(&["config", "--local", "user.email", "test@example.com"]);
        own.commit("one");
        own
    }

    fn run(&self, program: &str, args: &[&str]) -> Output {
        let mut command = Command::new(program);
        command.current_dir(&self.repo).args(args);
        command.env("GIT_CONFIG_NOSYSTEM", "1");
        command.env("HOME", &self.base).output().unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let out = self.run("git", args);
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().into()
    }

    fn commit(&self, name: &str) {
        let text = format!("export function {name}() {{}}\n");
        fs::write(self.repo.join(format!("{name}.ts")), text).unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", name]);
    }

    fn freecg(&self, args: &[&str]) -> Output {
        let cache = self.cache.to_str().unwrap();
        let args = [args, &["--cache", cache]].concat();
        self.run(env!("CARGO_BIN_EXE_freecg"), &args)
    }

    fn hook(&self, name: &str) -> PathBuf {
        self.repo.join(".git/hooks").join(name)
    }

    /// Whether the note about the index names this commit.
    fn indexed(&self, head: &str) -> bool {
        let Ok(notes) = fs::read_dir(self.cache.join("freecg-repositories-v1")) else {
            return false;
        };
        let mut notes = notes.flatten().map(|note| note.path());
        notes.any(|note| fs::read_to_string(note).is_ok_and(|text| text.contains(head)))
    }

    fn wait(&self) {
        let head = self.git(&["rev-parse", "HEAD"]);
        let began = Instant::now();
        while !self.indexed(&head) {
            assert!(began.elapsed() < Duration::from_secs(90), "not indexed");
            thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // The process of a hook can still hold a file for a moment.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.base).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = path;
}

#[test]
fn git_operations_start_an_index_of_a_known_clone() {
    let p = Project::new("known");
    let theirs = "#!/bin/sh\necho ran >> theirs.txt\nexit 0\n";
    fs::create_dir_all(p.repo.join(".git/hooks")).unwrap();
    fs::write(p.hook("post-commit"), theirs).unwrap();
    executable(&p.hook("post-commit"));
    for _ in 0..2 {
        let out = p.freecg(&["hooks", "install"]);
        assert!(out.status.success(), "{out:?}");
    }
    let text = fs::read_to_string(p.hook("post-commit")).unwrap();
    assert_eq!(text.matches("hooks run").count(), 1, "{text}");

    // Nobody has indexed this clone yet.
    let work = p.freecg(&["hooks", "work"]);
    assert!(work.status.success(), "{work:?}");
    assert_eq!(fs::read_dir(&p.cache).unwrap().count(), 0);

    assert!(p.freecg(&["index"]).status.success());
    p.wait();
    p.commit("two");
    assert!(p.repo.join("theirs.txt").exists());
    p.wait();
    p.git(&["switch", "-q", "-c", "topic", "HEAD~1"]);
    p.wait();

    assert!(p.freecg(&["hooks", "remove"]).status.success());
    assert_eq!(fs::read_to_string(p.hook("post-commit")).unwrap(), theirs);
    assert!(!p.hook("post-merge").exists());
}

#[test]
fn hooks_of_another_tool_stay_as_they_are() {
    let p = Project::new("managed");
    p.git(&["config", "--local", "core.hooksPath", ".husky"]);
    let out = p.freecg(&["hooks", "install"]);
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success() && text.contains("hooks run"),
        "{text}"
    );
    assert!(!p.repo.join(".husky").exists());

    p.git(&["config", "--local", "--unset", "core.hooksPath"]);
    fs::create_dir_all(p.repo.join(".git/hooks")).unwrap();
    fs::write(p.hook("post-merge"), "#!/usr/bin/env python\n").unwrap();
    assert!(!p.freecg(&["hooks", "install"]).status.success());
    assert!(!p.hook("post-commit").exists());
}
