// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Private cache locations.
use std::{env, fs, path::Path, path::PathBuf};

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
