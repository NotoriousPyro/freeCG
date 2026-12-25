// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Private cache locations.
use freecg_overlay::catalog::Catalog;
use freecg_worktrees::{discover, extraction_key, GitIdentity};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

const REPOSITORIES: &str = "freecg-repositories-v1";

/// The directory of the option, or the one that the user chose for all programs.
pub fn chosen(option: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    if option.is_some() {
        return Ok(option);
    }
    match env::var_os("FREECG_CACHE").filter(|dir| !dir.is_empty()) {
        Some(dir) if !Path::new(&dir).is_absolute() => {
            Err("FREECG_CACHE must be an absolute path".into())
        }
        dir => Ok(dir.map(PathBuf::from)),
    }
}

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

/// The folder of the log, see `freecg_contracts::log`.
pub const LOG: &str = "freecg-log-v1";

/// Log what this process does from now on.
pub fn log(cache: &Path) {
    const COMMANDS: [&str; 11] = [
        "mcp",
        "lsp",
        "index",
        "status",
        "report",
        "dashboard",
        "hooks",
        "search",
        "node",
        "callers",
        "callees",
    ];
    let command = env::args().nth(1).unwrap_or_default();
    let command = COMMANDS.into_iter().find(|known| *known == command);
    if let Ok(dir) = child(cache, LOG, true) {
        freecg_contracts::log::begin(dir, command.unwrap_or("other"));
    }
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

/// Seconds between notes about edits. A new commit is noted at once.
const EDITS: u64 = 60;

/// Note what the index of this clone holds now, for the dashboard. Counting
/// takes a moment in a large repository, so an unchanged index is skipped.
pub fn summarize(cache: &Path, git: &GitIdentity, head: &str, catalog: &Catalog, run_time: usize) {
    let Ok(dir) = child(cache, REPOSITORIES, true) else {
        return;
    };
    let name = extraction_key(&json!(git.key.clone));
    let file = dir.join(format!("{name}.json"));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let changed = &catalog.snapshot().changed;
    let edits: Vec<_> = (changed.iter())
        .map(|path| (path, catalog.snapshot().files.get(path)))
        .collect();
    let stamp = extraction_key(&json!([git.checkout_root, head, edits]));
    if let Some(Value::Object(old)) = note(&file).map(|mut n| n["index"].take()) {
        let recent = now.saturating_sub(old["time"].as_u64().unwrap_or(0)) < EDITS;
        if old["stamp"] == json!(stamp) || (old["commit"] == head && recent) {
            return;
        }
    }
    let Ok(totals) = catalog.totals() else { return };
    let mut languages = BTreeMap::<&str, usize>::new();
    for f in catalog.files() {
        *languages.entry(&f.language).or_default() += 1;
    }
    let text = json!({"clone": git.key.clone, "checkout": git.checkout_root, "index": {
        "stamp": stamp, "time": now, "commit": head, "changed": changed.len(),
        "files": catalog.files().len(), "symbols": totals.nodes,
        "relationships": totals.edges, "languages": languages,
        "incomplete": catalog.snapshot().degraded.len(),
        "unlinked": catalog.unlinked().unwrap_or(0), "run_time": run_time}});
    // Another process may read or write the note at the same time.
    let part = dir.join(format!("{name}.{}.part", process::id()));
    if fs::write(&part, text.to_string()).is_ok() && fs::rename(&part, &file).is_err() {
        let _ = fs::remove_file(&part);
    }
}

fn note(file: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// Whether this clone was indexed with this cache.
pub fn known(cache: &Path, git: &GitIdentity) -> bool {
    let name = extraction_key(&json!(git.key.clone));
    recorded(&cache.join(REPOSITORIES).join(format!("{name}.json"))).is_some()
}

/// What to tell a person before the first index of a clone with this cache.
pub fn first(cache: &Path, repo: &Path) -> Option<String> {
    let git = discover(repo, &Value::Null).ok()?;
    (!known(cache, &git)).then(|| {
        let shown = cache.display().to_string();
        format!(
            "freecg: there is no index of this project in {} yet, so it is built now. \
             If your agent uses another folder, stop this with Ctrl+C and pass --cache.",
            shown.trim_start_matches(r"\\?\")
        )
    })
}

/// What `summarize` noted last about this clone.
pub fn summary(cache: &Path, git: &GitIdentity) -> Option<Value> {
    let name = extraction_key(&json!(git.key.clone));
    let mut found = note(&cache.join(REPOSITORIES).join(format!("{name}.json")))?;
    Some(found["index"].take()).filter(Value::is_object)
}

/// The clone in a note, if a checkout of it still exists.
fn recorded(file: &Path) -> Option<GitIdentity> {
    if file.extension()? != "json" {
        return None;
    }
    let note = note(file)?;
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
