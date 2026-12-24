// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Branches, tags and linked worktrees of a clone. Read-only.
use crate::{inventory::command, io, validate_sha, GitIdentity, Status};
use freecg_contracts::{Error, Result};
use std::{path::PathBuf, process::Stdio};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Branch,
    Remote,
    Tag,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ref {
    pub kind: Kind,
    /// Name without its `refs/...` prefix.
    pub name: String,
    pub commit: String,
    /// Unix time of the commit or annotated tag.
    pub time: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    /// `None` on a detached HEAD.
    pub branch: Option<String>,
}

fn output(git: &GitIdentity, args: &[&str]) -> Result<Vec<u8>> {
    let output = command(&git.checkout_root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io(args[0], e))?;
    if !output.status.success() {
        return Err(Error::Storage(format!("git {} failed", args[0])));
    }
    Ok(output.stdout)
}

/// Every branch and tag that names a commit, newest first. Names that are not
/// UTF-8 are left out.
pub fn list(git: &GitIdentity) -> Result<Vec<Ref>> {
    let raw = output(
        git,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname)%00%(symref)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)%00%(creatordate:unix)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )?;
    let mut refs = Vec::new();
    for line in raw.split(|&b| b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let fields: Vec<_> = line.split('\0').collect();
        let [name, symref, kind, id, peeled_kind, peeled, time] = fields[..] else {
            continue;
        };
        // origin/HEAD only repeats another branch.
        if !symref.is_empty() {
            continue;
        }
        let commit = match (kind, peeled_kind) {
            ("commit", _) => id,
            (_, "commit") => peeled,
            _ => continue,
        };
        let (kind, name) = if let Some(name) = name.strip_prefix("refs/heads/") {
            (Kind::Branch, name)
        } else if let Some(name) = name.strip_prefix("refs/remotes/") {
            (Kind::Remote, name)
        } else if let Some(name) = name.strip_prefix("refs/tags/") {
            (Kind::Tag, name)
        } else {
            continue;
        };
        refs.push(Ref {
            kind,
            name: name.into(),
            commit: validate_sha(commit)?,
            time: time.parse().unwrap_or(0),
        });
    }
    Ok(refs)
}

/// The main checkout and every linked worktree that still exists.
pub fn worktrees(git: &GitIdentity) -> Result<Vec<Worktree>> {
    let raw = output(git, &["worktree", "list", "--porcelain"])?;
    let text = String::from_utf8_lossy(&raw);
    let mut found = Vec::new();
    for entry in text.replace("\r\n", "\n").split("\n\n") {
        let field = |name: &str| entry.lines().find_map(|line| line.strip_prefix(name));
        let Some(path) = field("worktree ").map(PathBuf::from) else {
            continue;
        };
        if path.join(".git").exists() {
            found.push(Worktree {
                path,
                branch: field("branch refs/heads/").map(str::to_owned),
            });
        }
    }
    Ok(found)
}

/// Bytes of a file at the identity's commit, or `None` if it has no such file.
pub fn blob(git: &GitIdentity, path: &str) -> Result<Option<Vec<u8>>> {
    validate_sha(&git.head)?;
    let output = command(&git.checkout_root)
        .args(["cat-file", "blob", &format!("{}:{path}", git.head)])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| io("git cat-file", e))?;
    Ok(output.status.success().then_some(output.stdout))
}

impl GitIdentity {
    /// The same clone at another commit. It describes committed content only,
    /// so the state of the checkout does not matter.
    pub fn at(&self, commit: &str) -> Result<Self> {
        if self.status == Status::Ambiguous {
            return Err(Error::WrongView);
        }
        let commit = validate_sha(commit)?;
        let mut git = self.clone();
        git.key.commit = commit.clone();
        git.head = commit;
        git.status = Status::Stable;
        Ok(git)
    }

    /// Whether the clone may lack content that it can still download.
    pub fn partial(&self) -> bool {
        let config = std::fs::read_to_string(self.common_dir.join("config")).unwrap_or_default();
        let config = config.to_ascii_lowercase();
        ["promisor", "partialclone"]
            .iter()
            .any(|word| config.contains(word))
    }
}
