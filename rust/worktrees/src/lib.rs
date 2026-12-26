// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Goal 05: read-only Git discovery and identity for worktrees.
//!
//! Discovery reads the on-disk layout. The optional inventory scan uses Git
//! to enumerate tracked and non-ignored untracked source paths.
//!
//! Discovery resolves four facts from a starting directory:
//!
//! - the common directory (shared object/ref store, `<repo>/.git` for a
//!   main worktree, or the path recorded in `commondir` for linked ones),
//! - the administrative worktree directory (`<common>/worktrees/<name>`
//!   for linked worktrees, the `.git` directory itself otherwise),
//! - the checkout root (the directory that owns the `.git` entry),
//! - the exact HEAD commit id, resolving symbolic refs through loose refs
//!   and then `packed-refs`.
//!
//! Identity keys are exposed per reuse level so caches can share entries by
//! clone, commit, schema version and extraction configuration without
//! conflating them.
//!
//! Lifetime and invalidation: every value returned here is a point-in-time
//! snapshot read from disk. Nothing is cached inside this crate. A
//! [`GitIdentity`] is invalidated by any of: HEAD or ref movement, worktree
//! add/remove/move/prune, relocation of the common directory, or a change
//! to the extraction configuration. Callers must re-discover instead of
//! holding a snapshot across such events.

#![forbid(unsafe_code)]
pub mod cache;
pub mod history;
pub mod inventory;
pub mod refs;

use freecg_contracts::{Error, VERSION};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Conservative classification of a discovered worktree.
///
/// The distinction is deliberately pessimistic: anything that cannot be
/// confirmed stable on disk alone is reported as [`Status::Ambiguous`] or
/// [`Status::InProgress`] rather than assumed healthy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    /// Layout cross-checks passed and no in-progress operation markers exist.
    Stable,
    /// The worktree looks moved or recreated: the administrative directory
    /// does not point back at this checkout's `.git` entry. Treat identity
    /// derived from it as untrustworthy until re-discovered elsewhere.
    Ambiguous,
    /// HEAD names a branch without a commit yet. The commit id is all zeros.
    Unborn,
    /// An in-progress operation marker (merge, cherry-pick, rebase, ...)
    /// exists in the common directory. Conservatively treated as dirty.
    ///
    /// Note: content-level dirtiness (staged or unstaged edits) cannot be
    /// detected without running Git, so `Stable` means "no markers found",
    /// not "clean".
    InProgress,
}

/// Clone-level key: the canonical common directory. Two discoveries share a
/// clone key exactly when they read the same object and ref store.
pub type CloneKey = String;
/// Commit-level key: the exact HEAD commit id.
pub type CommitKey = String;
/// Extraction-level key: SHA-256 over the canonical JSON form of the
/// extraction configuration.
pub type ExtractionKey = String;

/// Composite identity key. Reuse is decided per component: equal clone keys
/// share repository state, equal commit keys share graph content, the schema
/// key pins the contracts version, and equal extraction keys share extraction
/// settings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityKey {
    pub clone: CloneKey,
    pub commit: CommitKey,
    pub schema: u32,
    pub extraction: ExtractionKey,
    /// Digest of the compiler output that a baseline used as well, else empty.
    pub build: String,
}

impl IdentityKey {
    /// Stable fingerprint over all components, for logs and manifests.
    pub fn fingerprint(&self) -> String {
        let mut text = format!(
            "{}\n{}\n{}\n{}",
            self.clone, self.commit, self.schema, self.extraction
        );
        if !self.build.is_empty() {
            text.push('\n');
            text.push_str(&self.build);
        }
        sha256_hex(text.as_bytes())
    }
}

/// A point-in-time, read-only snapshot of one worktree's Git identity.
///
/// See the module documentation for lifetime and invalidation rules: this
/// value goes stale as soon as HEAD, refs, worktree layout or extraction
/// configuration change, and must then be re-discovered.
#[derive(Clone, Debug)]
pub struct GitIdentity {
    /// Canonical common directory (shared refs and objects).
    pub common_dir: PathBuf,
    /// Administrative directory holding HEAD and the `gitdir` back-pointer
    /// for this worktree.
    pub admin_dir: PathBuf,
    /// Directory that owns the `.git` entry the discovery started from.
    pub checkout_root: PathBuf,
    /// Exact HEAD commit id (40 or 64 hex chars).
    pub head: CommitKey,
    /// Conservative layout/dirtiness classification.
    pub status: Status,
    /// Composite key for reuse by clone, commit, schema and extraction.
    pub key: IdentityKey,
}

/// Size, times and number of a file. On Unix every write changes one of them, also one that
/// sets the time back. Windows gives no such time here.
type Mark = [i64; 6];

#[cfg(unix)]
fn mark(meta: &std::fs::Metadata) -> Mark {
    use std::os::unix::fs::MetadataExt;
    let (size, number) = (meta.size() as i64, meta.ino() as i64);
    let changed = [meta.ctime(), meta.ctime_nsec()];
    let written = [meta.mtime(), meta.mtime_nsec()];
    [size, written[0], written[1], changed[0], changed[1], number]
}

#[cfg(windows)]
fn mark(meta: &std::fs::Metadata) -> Mark {
    use std::os::windows::fs::MetadataExt;
    let times = [meta.last_write_time(), meta.creation_time()];
    [
        meta.file_size() as i64,
        times[0] as i64,
        times[1] as i64,
        0,
        0,
        0,
    ]
}

/// Whether a file was last changed so long before `now` that a second write would show.
/// Coarse file clocks could hide one soon after the first.
fn settled(meta: &std::fs::Metadata, now: std::time::SystemTime) -> bool {
    let long = std::time::Duration::from_secs(2);
    let old = |time| now.duration_since(time).is_ok_and(|age| age > long);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = u64::try_from(meta.ctime()).unwrap_or(0);
        let part = u32::try_from(meta.ctime_nsec()).unwrap_or(0);
        let changed = std::time::Duration::new(seconds, part);
        if !old(std::time::UNIX_EPOCH + changed) {
            return false;
        }
    }
    meta.modified().is_ok_and(old)
}

fn io(context: &str, e: std::io::Error) -> Error {
    Error::Storage(format!("{context}: {e}"))
}

fn corrupt(context: &str) -> Error {
    Error::Storage(format!("corrupt git layout: {context}"))
}

/// Lexically normalize: drop `.` and resolve `..` against normal components.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Strip the Windows verbatim `\\?\` prefix that `canonicalize` returns, so
/// discovered paths compare equal to ordinary absolute paths.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::VerbatimDisk(disk) => {
                let mut out = PathBuf::from(format!("{}:", disk as char));
                out.extend(path.components().skip(1).map(|c| c.as_os_str()));
                out
            }
            _ => path,
        },
        _ => path,
    }
}

/// Walk upward from `start` to find the nearest `.git` entry.
fn find_git_entry(start: &Path) -> Result<(PathBuf, bool), Error> {
    let mut dir = normalize(&strip_verbatim(
        start.canonicalize().map_err(|e| io("start dir", e))?,
    ));
    loop {
        let candidate = dir.join(".git");
        if candidate.symlink_metadata().is_ok() {
            let is_dir = candidate.is_dir();
            return Ok((dir, is_dir));
        }
        if !dir.pop() {
            return Err(Error::Storage(format!(
                "not a git repository (no .git found at or above {})",
                start.display()
            )));
        }
    }
}

/// The directory that all worktrees of a checkout share.
fn common_dir(checkout_root: &Path) -> Option<PathBuf> {
    let (root, git_is_dir) = find_git_entry(checkout_root).ok()?;
    Some(resolve_dirs(&root, git_is_dir).ok()?.1)
}

/// Resolve the administrative and common directories for a checkout root.
fn resolve_dirs(checkout_root: &Path, git_is_dir: bool) -> Result<(PathBuf, PathBuf), Error> {
    let admin_dir = if git_is_dir {
        checkout_root.join(".git")
    } else {
        let dot_git =
            fs::read_to_string(checkout_root.join(".git")).map_err(|e| io("read .git file", e))?;
        let target = dot_git
            .strip_prefix("gitdir:")
            .ok_or_else(|| corrupt(".git file lacks 'gitdir:' prefix"))?
            .trim();
        let p = Path::new(target);
        if p.is_absolute() {
            normalize(p)
        } else {
            normalize(&checkout_root.join(p))
        }
    };
    if !admin_dir.is_dir() {
        return Err(corrupt("administrative git directory missing"));
    }
    // An absolute gitdir can use a Windows short name or a directory alias
    // even when the checkout was discovered through its canonical path.
    let admin_dir = strip_verbatim(
        admin_dir
            .canonicalize()
            .map_err(|e| io("canonical gitdir", e))?,
    );
    let common_dir = match fs::read_to_string(admin_dir.join("commondir")) {
        Ok(text) => {
            let p = Path::new(text.trim());
            normalize(&if p.is_absolute() {
                p.to_path_buf()
            } else {
                admin_dir.join(p)
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => admin_dir.clone(),
        Err(e) => return Err(io("commondir", e)),
    };
    if !common_dir.is_dir() {
        return Err(corrupt("common directory missing"));
    }
    let common_dir = if common_dir == admin_dir {
        common_dir
    } else {
        strip_verbatim(
            common_dir
                .canonicalize()
                .map_err(|e| io("canonical commondir", e))?,
        )
    };
    Ok((admin_dir, common_dir))
}

/// Read the exact HEAD commit id from the administrative directory,
/// resolving symbolic refs via loose refs then packed-refs in the common dir.
/// The flag is true for a branch without a commit.
fn read_head(admin_dir: &Path, common_dir: &Path) -> Result<(CommitKey, bool), Error> {
    let head = fs::read_to_string(admin_dir.join("HEAD")).map_err(|e| io("read HEAD", e))?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        if !reference.starts_with("refs/")
            || reference.contains(['\\', ':'])
            || reference
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(corrupt("invalid symbolic HEAD"));
        }
        let loose = common_dir.join(reference);
        match fs::read_to_string(&loose) {
            Ok(sha) => return Ok((validate_sha(sha.trim())?, false)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(io("loose ref", e)),
        }
        if common_dir.join("reftable").exists() {
            return Err(corrupt("the reftable format is not supported"));
        }
        let packed = match fs::read_to_string(common_dir.join("packed-refs")) {
            Ok(packed) => packed,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(io("read packed-refs", e)),
        };
        for line in packed.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            let mut parts = line.split_whitespace();
            if let (Some(sha), Some(name)) = (parts.next(), parts.next()) {
                if name == reference {
                    return Ok((validate_sha(sha)?, false));
                }
            }
        }
        return Ok(("0".repeat(40), true));
    }
    Ok((validate_sha(head)?, false))
}

fn validate_sha(sha: &str) -> Result<CommitKey, Error> {
    let ok = (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if ok {
        Ok(sha.to_ascii_lowercase())
    } else {
        Err(corrupt("HEAD is not a commit id"))
    }
}

/// Conservative cross-checks: the admin dir must point back at this
/// checkout's `.git` entry, and no in-progress operation markers may exist.
fn classify(checkout_root: &Path, git_is_dir: bool, admin_dir: &Path) -> Status {
    if !git_is_dir {
        match fs::read_to_string(admin_dir.join("gitdir")) {
            Ok(back) => {
                let expected = normalize(&checkout_root.join(".git"));
                let actual = normalize(Path::new(back.trim()));
                if actual != expected {
                    return Status::Ambiguous;
                }
            }
            Err(_) => return Status::Ambiguous,
        }
    }
    const MARKERS: &[&str] = &[
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_LOG",
        "AUTO_MERGE",
        "rebase-apply",
        "rebase-merge",
    ];
    for marker in MARKERS {
        if admin_dir.join(marker).exists() {
            return Status::InProgress;
        }
    }
    Status::Stable
}

/// Canonical extraction key: SHA-256 over the canonical JSON encoding.
/// `serde_json::Value` keeps object keys ordered, so equal configurations
/// always produce equal keys regardless of input order.
pub fn extraction_key(config: &serde_json::Value) -> ExtractionKey {
    sha256_hex(serde_json::to_string(config).unwrap_or_default().as_bytes())
}

/// Discover the Git identity of the worktree containing `start`.
///
/// `extraction_config` participates only in the identity key; discovery
/// itself never reads it from disk. Read-only: performs no writes and runs
/// no Git commands.
pub fn discover(
    start: impl AsRef<Path>,
    extraction_config: &serde_json::Value,
) -> Result<GitIdentity, Error> {
    let (checkout_root, git_is_dir) = find_git_entry(start.as_ref())?;
    let (admin_dir, common_dir) = resolve_dirs(&checkout_root, git_is_dir)?;
    let (head, unborn) = read_head(&admin_dir, &common_dir)?;
    let mut status = classify(&checkout_root, git_is_dir, &admin_dir);
    if unborn && status == Status::Stable {
        status = Status::Unborn;
    }
    let key = IdentityKey {
        clone: common_dir.to_str().ok_or(Error::Unsupported)?.to_owned(),
        commit: head.clone(),
        schema: VERSION,
        extraction: extraction_key(extraction_config),
        build: String::new(),
    };
    Ok(GitIdentity {
        common_dir,
        admin_dir,
        checkout_root,
        head,
        status,
        key,
    })
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(data))
}

/// Compare a complete caller-supplied inventory of indexable files to the
/// committed hashes. A mismatch requires an overlay or a clean rebuild.
/// This checks bytes without loading any parser. Recheck before publishing.
pub fn matches_baseline(
    checkout: &GitIdentity,
    key: &IdentityKey,
    manifest: &std::collections::BTreeMap<String, String>,
    inventory: &[PathBuf],
) -> Result<bool, Error> {
    if checkout.status != Status::Stable
        || &checkout.key != key
        || inventory.len() != manifest.len()
    {
        return Ok(false);
    }
    let mut seen = std::collections::BTreeSet::new();
    for rel in inventory {
        let mut full = checkout.checkout_root.clone();
        for part in rel.components() {
            let Component::Normal(name) = part else {
                return Ok(false);
            };
            full.push(name);
            let meta = full.symlink_metadata().map_err(|e| io("inventory", e))?;
            if meta.is_symlink() {
                return Ok(false);
            }
        }
        let name = rel
            .to_str()
            .ok_or(Error::Unsupported)?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !seen.insert(name.clone()) {
            return Ok(false);
        }
        let Some(expected) = manifest.get(&name) else {
            return Ok(false);
        };
        if full.is_dir() || sha256_hex(&fs::read(full).map_err(|e| io("source", e))?) != *expected {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Synthetic fixture directory; removed on drop. No git binary involved.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "freecg-wt-test-{}-{}-{}",
                std::process::id(),
                name,
                id
            ));
            fs::create_dir(&dir).unwrap();
            Fixture(strip_verbatim(dir.canonicalize().unwrap()))
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, contents: &str) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, contents).unwrap();
            p
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SHA: &str = "b4f30132ff1c80596efc96154861bfd3c344b17d";

    fn config() -> serde_json::Value {
        json!({"language": "rust", "depth": 2})
    }

    /// Main worktree: `.git` is a directory, HEAD is a symbolic ref with a
    /// loose ref file. Discovery works from a nested subdirectory too.
    #[test]
    fn main_worktree_from_nested_dir() {
        let f = Fixture::new("main");
        let git = f.path().join("repo").join(".git");
        f.write("repo/.git/HEAD", "ref: refs/heads/main\n");
        f.write("repo/.git/refs/heads/main", &format!("{SHA}\n"));
        f.write("repo/src/lib.rs", "// x\n");

        let id = discover(f.path().join("repo/src"), &config()).unwrap();
        assert_eq!(id.checkout_root, git.parent().unwrap().to_path_buf());
        assert_eq!(id.common_dir, git);
        assert_eq!(id.admin_dir, git);
        assert_eq!(id.head, SHA);
        assert_eq!(id.status, Status::Stable);
        assert_eq!(id.key.clone, git.to_string_lossy());
        assert_eq!(id.key.commit, SHA);
        assert_eq!(id.key.schema, VERSION);
    }

    #[cfg(unix)]
    #[test]
    fn administrative_alias_shares_the_main_checkout_key() {
        let f = Fixture::new("alias");
        f.write("repo/.git/HEAD", &format!("{SHA}\n"));
        f.write("repo/.git/worktrees/linked/HEAD", &format!("{SHA}\n"));
        f.write("repo/.git/worktrees/linked/commondir", "../..\n");
        std::os::unix::fs::symlink(f.path().join("repo"), f.path().join("alias")).unwrap();
        f.write("linked/.git", "gitdir: ../alias/.git/worktrees/linked\n");
        let main = discover(f.path().join("repo"), &config()).unwrap();
        let linked = discover(f.path().join("linked"), &config()).unwrap();
        assert_eq!(linked.key, main.key);
        assert_eq!(linked.admin_dir, main.common_dir.join("worktrees/linked"));
    }

    /// Detached HEAD: HEAD holds the raw commit id.
    #[test]
    fn detached_head() {
        let f = Fixture::new("detached");
        f.write("repo/.git/HEAD", &format!("{SHA}\n"));
        let id = discover(f.path().join("repo"), &config()).unwrap();
        assert_eq!(id.head, SHA);
        assert_eq!(id.status, Status::Stable);
    }

    /// Symbolic HEAD with no loose ref falls back to packed-refs.
    #[test]
    fn head_via_packed_refs() {
        let f = Fixture::new("packed");
        f.write("repo/.git/HEAD", "ref: refs/heads/feature\n");
        f.write(
            "repo/.git/packed-refs",
            &format!("# pack-refs with: peeled fully-peeled sorted\n{SHA} refs/heads/feature\n"),
        );
        let id = discover(f.path().join("repo"), &config()).unwrap();
        assert_eq!(id.head, SHA);
    }

    /// Linked worktree: `.git` file points at `<common>/worktrees/wt`, which
    /// points back. Common dir comes from `commondir`.
    #[test]
    fn linked_worktree() {
        let f = Fixture::new("linked");
        let common = f.path().join("main/.git");
        let admin = common.join("worktrees/wt1");
        f.write("main/.git/HEAD", "ref: refs/heads/main\n");
        f.write("main/.git/refs/heads/main", &format!("{SHA}\n"));
        f.write("wt1/.git", &format!("gitdir: {}\n", admin.display()));
        f.write(
            "main/.git/worktrees/wt1/gitdir",
            &format!("{}\n", f.path().join("wt1/.git").display()),
        );
        f.write("main/.git/worktrees/wt1/HEAD", "ref: refs/heads/wt1\n");
        f.write("main/.git/refs/heads/wt1", &format!("{SHA}\n"));
        f.write("main/.git/worktrees/wt1/commondir", "../..\n");

        let id = discover(f.path().join("wt1"), &config()).unwrap();
        assert_eq!(id.checkout_root, f.path().join("wt1"));
        assert_eq!(id.admin_dir, admin);
        assert_eq!(id.common_dir, common);
        assert_eq!(id.head, SHA);
        assert_eq!(id.status, Status::Stable);
    }

    /// Moved/recreated worktree: the admin dir points at a different
    /// checkout, so the identity is conservatively Ambiguous.
    #[test]
    fn moved_worktree_is_ambiguous() {
        let f = Fixture::new("moved");
        let common = f.path().join("main/.git");
        let admin = common.join("worktrees/wt1");
        f.write("wt1/.git", &format!("gitdir: {}\n", admin.display()));
        f.write(
            "main/.git/worktrees/wt1/gitdir",
            &format!("{}\n", f.path().join("elsewhere/.git").display()),
        );
        f.write("main/.git/worktrees/wt1/HEAD", &format!("{SHA}\n"));
        f.write("main/.git/worktrees/wt1/commondir", "../..\n");

        let id = discover(f.path().join("wt1"), &config()).unwrap();
        assert_eq!(id.status, Status::Ambiguous);
    }

    /// In-progress merge marker in the common dir is conservatively
    /// reported as InProgress (dirty), never as Stable.
    #[test]
    fn merge_marker_is_in_progress() {
        let f = Fixture::new("merge");
        f.write("repo/.git/HEAD", &format!("{SHA}\n"));
        f.write("repo/.git/MERGE_HEAD", &format!("{SHA}\n"));
        let id = discover(f.path().join("repo"), &config()).unwrap();
        assert_eq!(id.status, Status::InProgress);
    }

    /// Outside any repository discovery fails without writing anything.
    #[test]
    fn not_a_repository() {
        let f = Fixture::new("empty");
        let err = discover(f.path(), &config()).unwrap_err();
        assert!(matches!(err, Error::Storage(_)));
    }

    /// Malformed HEAD is corrupt. A branch without a commit is not.
    #[test]
    fn malformed_head_rejected() {
        let f = Fixture::new("badhead");
        f.write("repo/.git/HEAD", "ref: refs/heads/main\n");
        let id = discover(f.path().join("repo"), &config()).unwrap();
        assert_eq!((id.status, id.head), (Status::Unborn, "0".repeat(40)));
        for head in ["ref: refs/heads/../main\n", "not a commit\n", ""] {
            f.write("repo/.git/HEAD", head);
            let err = discover(f.path().join("repo"), &config()).unwrap_err();
            assert!(matches!(err, Error::Storage(_)), "{head}");
        }
        // Reftable repositories keep a placeholder in HEAD.
        f.write("repo/.git/HEAD", "ref: refs/heads/.invalid\n");
        f.write("repo/.git/reftable/tables.list", "");
        assert!(discover(f.path().join("repo"), &config()).is_err());
    }

    /// Key reuse: identical inputs give identical keys at every level;
    /// changing the commit or the extraction config changes only its level.
    #[test]
    fn key_reuse_by_level() {
        let f = Fixture::new("keys");
        f.write("repo/.git/HEAD", &format!("{SHA}\n"));
        let a = discover(
            f.path().join("repo"),
            &json!({"language": "rust", "depth": 2}),
        )
        .unwrap();
        let b = discover(
            f.path().join("repo"),
            &json!({"depth": 2, "language": "rust"}),
        )
        .unwrap();
        assert_eq!(a.key, b.key, "canonical JSON makes config order irrelevant");
        assert_eq!(a.key.fingerprint(), b.key.fingerprint());

        f.write("repo/.git/HEAD", &format!("{:040x}", 0xdeadbeefu32));
        let c = discover(
            f.path().join("repo"),
            &json!({"language": "rust", "depth": 2}),
        )
        .unwrap();
        assert_eq!(a.key.clone, c.key.clone, "clone key survives commit moves");
        assert_ne!(a.key.commit, c.key.commit);
        assert_ne!(a.key.fingerprint(), c.key.fingerprint());

        let d = discover(
            f.path().join("repo"),
            &json!({"language": "rust", "depth": 3}),
        )
        .unwrap();
        assert_eq!(c.key.commit, d.key.commit, "same HEAD, commit key reused");
        assert_ne!(c.key.extraction, d.key.extraction);
    }

    /// SHA-256 known-answer check for the internal key derivation.
    #[test]
    fn sha256_known_answer() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex(b"").len(), 64);
    }
}
