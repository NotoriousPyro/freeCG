// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Private cache locations.
use freecg_worktrees::{discover, extraction_key, GitIdentity};
use serde_json::{json, Value};
use std::{env, fs, path::Path, path::PathBuf};

const REPOSITORIES: &str = "freecg-repositories-v1";

/// The platform's per-user cache directory, created on first use.
pub fn default() -> Result<PathBuf, String> {
    let absolute = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let parent = if cfg!(windows) {
        absolute("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        absolute("HOME").map(|home| home.join("Library/Caches"))
    } else {
        absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache")))
    }
    .ok_or("no user cache directory. Pass --cache DIR")?;
    let dir = parent.join("freecg");
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("cache directory: {e}"))?;
        // The cache holds extracted signatures and comments.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("cache directory: {e}"))?;
        }
    }
    existing(dir)
}

pub fn existing(cache: PathBuf) -> Result<PathBuf, String> {
    let cache = cache
        .canonicalize()
        .map_err(|e| format!("cache directory: {e}"))?;
    if !cache.is_dir() {
        return Err("cache must be an existing directory".into());
    }
    Ok(cache)
}

/// A real child directory of the cache, not a link to somewhere else.
pub fn child(cache: &Path, name: &str, create: bool) -> Result<PathBuf, String> {
    let root = cache.join(name);
    if create {
        match fs::create_dir(&root) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(format!("cache: {e}"))
            }
            _ => {}
        }
    }
    if root.is_dir() && root.canonicalize().ok().as_ref() == Some(&root) {
        return Ok(root);
    }
    Err("cache: no usable freeCG data".into())
}

/// Refuse a cache that would add files to the checkout or its Git metadata.
pub fn outside(cache: &Path, git: &GitIdentity) -> Result<(), String> {
    // On Windows `existing` returns another spelling of the same path.
    let inside = [&git.checkout_root, &git.common_dir, &git.admin_dir]
        .iter()
        .any(|dir| {
            cache.starts_with(dir) || dir.canonicalize().is_ok_and(|d| cache.starts_with(d))
        });
    if inside {
        return Err("cache must be outside the checkout and Git metadata".into());
    }
    Ok(())
}

/// Note that this clone has an index, for the dashboard's repository list. The
/// index itself does not need the note, so a failure is ignored.
pub fn remember(cache: &Path, git: &GitIdentity) {
    let Ok(dir) = child(cache, REPOSITORIES, true) else {
        return;
    };
    let file = dir.join(format!("{}.json", extraction_key(&json!(git.key.clone))));
    if recorded(&file).is_none() {
        let note = json!({"clone": git.key.clone, "checkout": git.checkout_root});
        let _ = fs::write(file, note.to_string());
    }
}

/// The clone in a note, if a checkout of it still exists.
fn recorded(file: &Path) -> Option<GitIdentity> {
    let note: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    let clone = note["clone"].as_str()?;
    // The noted checkout may be a linked worktree that is gone by now.
    let found = [
        Some(Path::new(note["checkout"].as_str()?)),
        Path::new(clone).parent(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path| discover(path, &Value::Null).ok())
    .find(|git| git.key.clone == clone);
    found
}

/// Every clone that was indexed with this cache and still exists.
pub fn repositories(cache: &Path) -> Vec<GitIdentity> {
    let Ok(dir) = child(cache, REPOSITORIES, false) else {
        return Vec::new();
    };
    (fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|entry| recorded(&entry.path()))
        .collect()
}
