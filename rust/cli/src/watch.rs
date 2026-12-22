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
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

/// Covers inputs that are not watched, such as a global Git ignore file.
const MAX_AGE: Duration = Duration::from_secs(60);

/// Size and time of the index and `info/exclude`, which select files too.
type Stamp = [Option<(u64, SystemTime)>; 2];

pub struct Watch {
    changed: Arc<AtomicBool>,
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
            || project.language(&name).is_some()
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
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if event.map_or(true, |e| relevant(&root, &project, &e)) {
                flag.store(true, Ordering::Release);
            }
        })
        .ok()?;
        watcher
            .watch(&git.checkout_root, RecursiveMode::Recursive)
            .ok()?;
        Some(Self {
            changed,
            stamp: stamp(git),
            scanned: Some(Instant::now()),
            _watcher: watcher,
        })
    }

    /// False if a scan is due. The caller must then scan or call `expire`.
    pub fn quiet(&mut self, git: &GitIdentity) -> bool {
        let stamp = stamp(git);
        let quiet = !self.changed.swap(false, Ordering::AcqRel)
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
