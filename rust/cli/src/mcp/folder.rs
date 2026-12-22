// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A workspace folder that is not in a Git checkout but holds some. Its
//! `freecg.json` names them in `checkouts`. A checkout never gets here, so a
//! cloned project cannot lead to other folders.
use freecg_worktrees::discover;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

const FILE: &str = "freecg.json";
const MAX_SIZE: u64 = 1024 * 1024;
/// Entries read, and checkouts named, if nothing is configured.
const MAX_LOOK: usize = 1000;
const MAX_NAMED: usize = 8;

fn root(path: &Path) -> Option<PathBuf> {
    Some(discover(path, &Value::Null).ok()?.checkout_root)
}

fn plain(name: &str) -> String {
    let name = name.replace('\\', "/");
    let name = name.trim_start_matches("./").trim_end_matches('/');
    name.to_owned()
}

/// The names in `checkouts`, or none without a usable file.
fn names(folder: &Path) -> Result<Vec<String>, String> {
    let path = folder.join(FILE);
    match fs::metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_SIZE => {}
        _ => return Ok(Vec::new()),
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("{FILE}: {e}"))?;
    let text = text.trim_start_matches('\u{feff}');
    let value: Value = serde_json::from_str(text).map_err(|e| format!("{FILE}: {e}"))?;
    let bad = || format!("{FILE}: `checkouts` must be a list of paths");
    match value.get("checkouts") {
        None => Ok(Vec::new()),
        Some(list) => (list.as_array().ok_or_else(bad)?.iter())
            .map(|n| n.as_str().filter(|n| !n.is_empty()).map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(bad),
    }
}

/// Checkouts directly in the folder, for the agent to choose from.
fn nested(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<String> = (entries.take(MAX_LOOK))
        .map(|e| e.path())
        .filter(|p| p.join(".git").exists() && root(p).is_some())
        .map(|p| p.display().to_string())
        .collect();
    found.sort();
    found.truncate(MAX_NAMED);
    found
}

/// The first configured checkout that exists, and a line that says so.
pub fn first(folder: &Path) -> Result<(PathBuf, String), String> {
    let none = "no Git checkout with a commit was found at or above that path";
    let names = names(folder)?;
    if names.is_empty() {
        let nested = nested(folder);
        let none = match folder.join(FILE).is_file() {
            true => format!("{none}. The {FILE} there has no list `checkouts`"),
            false => none.to_owned(),
        };
        return Err(match nested.is_empty() {
            true => none,
            false => format!(
                "{none}. Checkouts in it, to pass as projectPath: {}",
                nested.join(", ")
            ),
        });
    }
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for name in &names {
        match root(&folder.join(name)) {
            Some(root) => found.push((name.as_str(), root)),
            None => missing.push(name.as_str()),
        }
    }
    let lost = match missing.is_empty() {
        true => String::new(),
        false => format!(" No Git checkout at: {}.", missing.join(", ")),
    };
    let Some((name, root)) = found.first().cloned() else {
        return Err(format!("{none}. {FILE} names checkouts.{lost}"));
    };
    let others: Vec<&str> = found[1..].iter().map(|(name, _)| *name).collect();
    let more = match others.is_empty() {
        true => String::new(),
        false => format!(" Others, to pass as projectPath: {}.", others.join(", ")),
    };
    // One checkout with nothing amiss needs no words.
    let note = match more.is_empty() && lost.is_empty() {
        true => String::new(),
        false => format!("Checkout: {name}.{more}{lost}\n\n"),
    };
    Ok((root, note))
}

/// The configured checkout with this name.
pub fn named(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let absolute = "projectPath must be absolute";
    if root(folder).is_some() {
        return Err(absolute.into());
    }
    let names = names(folder)?;
    if names.is_empty() {
        return Err(absolute.into());
    }
    let Some(found) = names.iter().find(|n| plain(n) == plain(name)) else {
        return Err(format!(
            "{absolute} or one of the checkouts in {FILE}: {}",
            names.join(", ")
        ));
    };
    root(&folder.join(found)).ok_or_else(|| format!("no Git checkout at {found}"))
}
