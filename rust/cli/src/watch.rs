// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tells whether a checkout can have changed since the last scan.
//!
//! Windows only, where a scan is slow. Elsewhere Git and stat calls are cheap,
//! Linux needs one watch per directory and macOS reports changes with a delay,
//! so an edit followed at once by a query could be missed.
use freecg_worktrees::{inventory::Project, GitIdentity};
use notify::{
    event::{EventKind, ModifyKind},
    Event, RecommendedWatcher, RecursiveMode, Watcher,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

/// Covers inputs that are not watched, such as a global Git ignore file.
const MAX_AGE: Duration = Duration::from_secs(60);

/// Longest wait for the watcher to catch up. A scan follows if it does not.
const CATCH_UP: Duration = Duration::from_millis(250);

/// Size and time of the index and `info/exclude`, which select files too.
type Stamp = [Option<(u64, SystemTime)>; 2];

pub struct Watch {
    changed: Arc<AtomicBool>,
    /// A file inside the checkout that is seldom written.
    marker: PathBuf,
    marked: Receiver<()>,
    stamp: Stamp,
    scanned: Option<Instant>,
    _watcher: RecommendedWatcher,
}

fn stamp(git: &GitIdentity) -> Stamp {
    [
        git.admin_dir.join("index"),
        git.common_dir.join("info/exclude"),
    ]
    .map(|path| {
        let meta = fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    })
}

fn relevant(root: &Path, project: &Project, event: &Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    let rename = match event.kind {
        EventKind::Access(_) => return false,
        EventKind::Modify(ModifyKind::Name(_)) => true,
        EventKind::Modify(_) => false,
        _ => true,
    };
    event.paths.iter().any(|path| {
        let Some(name) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
            return true;
        };
        let name = name.replace('\\', "/");
        if name
            .split('/')
            .any(|part| matches!(part, ".git" | "node_modules" | ".spannercg"))
        {
            return false;
        }
        name == ".gitignore"
            // The Lean compiler has built a module.
            || name.ends_with(".trace") && name.contains(".lake/build/lib/")
            // A name without an extension can be a script or a directory.
            || project.language(&name).is_some() && !path.is_dir()
            // A directory can bring or take source files. A write inside one
            // also touches it, which its own event reports.
            || match fs::symlink_metadata(path) {
                Ok(meta) => rename && !meta.is_file(),
                Err(_) => true,
            }
    })
}

impl Watch {
    pub fn start(git: &GitIdentity, project: &Project) -> Option<Self> {
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        let root: PathBuf = git.checkout_root.clone();
        let project = project.clone();
        // `.git` is a file in a linked worktree.
        let mut marker = root.join(".git");
        if marker.is_dir() {
            marker.push("config");
        }
        let (sender, marked) = channel();
        let mark = marker.clone();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let is_mark = event.as_ref().is_ok_and(|e| e.paths.contains(&mark));
            if event.map_or(true, |e| relevant(&root, &project, &e)) {
                flag.store(true, Ordering::Release);
            }
            if is_mark {
                let _ = sender.send(());
            }
        })
        .ok()?;
        watcher
            .watch(&git.checkout_root, RecursiveMode::Recursive)
            .ok()?;
        Some(Self {
            changed,
            marker,
            marked,
            stamp: stamp(git),
            scanned: Some(Instant::now()),
            _watcher: watcher,
        })
    }

    /// Wait until the watcher has reported everything up to now. Events arrive
    /// in order on another thread, so an edit just before a query could still
    /// be on its way. Writing back the modification time of a file changes
    /// nothing, but its event comes after those of all earlier edits.
    fn caught_up(&self) -> bool {
        while self.marked.try_recv().is_ok() {}
        let touch = || {
            let file = fs::OpenOptions::new().write(true).open(&self.marker)?;
            file.set_modified(file.metadata()?.modified()?)
        };
        touch().is_ok() && self.marked.recv_timeout(CATCH_UP).is_ok()
    }

    /// False if a scan is due. The caller must then scan or call `expire`.
    pub fn quiet(&mut self, git: &GitIdentity) -> bool {
        let stamp = stamp(git);
        let caught_up = self.caught_up();
        let quiet = !self.changed.swap(false, Ordering::AcqRel)
            && caught_up
            && stamp == self.stamp
            && self.scanned.is_some_and(|at| at.elapsed() < MAX_AGE);
        if !quiet {
            self.stamp = stamp;
            self.scanned = Some(Instant::now());
        }
        quiet
    }

    pub fn expire(&mut self) {
        self.scanned = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, Flag, RemoveKind, RenameMode};

    #[test]
    fn an_edit_is_seen_at_once() {
        let root = std::env::temp_dir().join(format!("freecg-seen-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        for args in [&["init", "-q"][..], &["config", "core.bare", "false"]] {
            let git = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .status();
            assert!(git.unwrap().success());
        }
        let git = freecg_worktrees::discover(&root, &serde_json::Value::Null).unwrap();
        let mut watch = Watch::start(&git, &Project::default()).unwrap();
        watch.quiet(&git);
        let (mut slow, mut missed) = (0, 0);
        for i in 0..300 {
            slow += usize::from(!watch.quiet(&git));
            fs::write(root.join("a.ts"), format!("let x = {i};")).unwrap();
            missed += usize::from(watch.quiet(&git));
            // The write can be reported twice.
            for _ in 0..20 {
                if watch.quiet(&git) {
                    break;
                }
            }
        }
        assert_eq!(missed, 0, "edits missed");
        assert!(slow < 30, "{slow} checks of 300 without a change scanned");
        drop(watch);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_possible_source_changes_matter() {
        let root = std::env::temp_dir().join(format!("freecg-watch-{}", std::process::id()));
        fs::create_dir_all(root.join("dir")).unwrap();
        fs::write(root.join("notes.md"), "").unwrap();
        let sees = |kind: EventKind, name: &str| {
            let event = Event::new(kind).add_path(root.join(name));
            relevant(&root, &Project::default(), &event)
        };
        let write = EventKind::Modify(ModifyKind::Any);
        assert!(sees(write, "a.ts") && sees(write, ".gitignore"));
        assert!(!sees(write, "notes.md") && !sees(write, "dir"));
        assert!(!sees(write, ".git/x.ts") && !sees(write, "dir/node_modules/a.ts"));
        assert!(sees(write, ".lake/build/lib/lean/A/B.trace"));
        fs::write(root.join("B.trace"), "").unwrap();
        assert!(!sees(write, "B.trace"));
        fs::create_dir_all(root.join(".lake/build/lib")).unwrap();
        fs::write(root.join(".lake/build/lib/B.olean"), "").unwrap();
        assert!(!sees(write, ".lake/build/lib/B.olean"));
        assert!(sees(EventKind::Create(CreateKind::Any), "dir"));
        assert!(sees(
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            "dir"
        ));
        assert!(sees(EventKind::Remove(RemoveKind::Any), "gone"));
        assert!(relevant(
            &root,
            &Project::default(),
            &Event::new(EventKind::Other).set_flag(Flag::Rescan)
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
