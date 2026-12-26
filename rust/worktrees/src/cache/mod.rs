// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Immutable, first-writer-wins baselines. The host supplies an existing private
//! local directory outside all repositories, with no untrusted concurrent changes.
//! Only cooperating writers may manage this namespace. Published directories
//! are never replaced. `prune` removes those that no worktree uses and no process
//! has pinned. Open SQLite read-only/immutable.
//!
//! The input is a closed rollback-journal SQLite backup, never a live database. The
//! producer must check SQLite integrity, schema and committed inventory before
//! publication. Git layout stability alone cannot establish clean source bytes.

use super::{io, strip_verbatim, GitIdentity, IdentityKey, Status};
use freecg_contracts::{Error, Result, VERSION};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DB: &str = "baseline.sqlite";
const MANIFEST: &str = "manifest.json";
const OWNER: &str = "freecg-stage-v1";

pub type Inventory = BTreeMap<String, String>;

/// Retains the verified file handle. Keep the pin alive for the reader's lifetime.
#[derive(Debug)]
pub struct Pin {
    path: PathBuf,
    _file: File,
    /// Shared lock, so that nobody removes the baseline.
    _use: File,
    pub key: IdentityKey,
    pub files: Inventory,
    pub sha256: String,
}

impl Pin {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn check<T>(result: std::io::Result<T>) -> Result<T> {
    result.map_err(|e| io("baseline cache", e))
}

// Reject junctions as well as symlinks. Never interpret a metadata error as absence.
fn present(path: &Path, directory: bool) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        other => check(other)?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::Corrupt);
        }
    }
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(Error::Corrupt);
    }
    Ok(true)
}

fn hex(s: &str, size: usize) -> bool {
    s.len() == size && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn location(root: &Path, git: &GitIdentity) -> Result<PathBuf> {
    let key = &git.key;
    // HEAD stays exact during a merge or rebase, and only its content counts.
    if git.status == Status::Ambiguous
        || key.schema != VERSION
        || git.head != key.commit
        || git.common_dir.to_str() != Some(key.clone.as_str())
        || !(hex(&key.commit, 40) || hex(&key.commit, 64))
        || !hex(&key.extraction, 64)
        || !(key.build.is_empty() || hex(&key.build, 64))
    {
        return Err(Error::WrongView);
    }
    if !root.is_absolute() || root.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Unsupported);
    }
    for dir in root.ancestors() {
        if !present(dir, true)? {
            return Err(Error::Unsupported);
        }
    }
    let root = strip_verbatim(check(root.canonicalize())?);
    if [&git.checkout_root, &git.admin_dir, &git.common_dir]
        .iter()
        .any(|p| root.starts_with(p))
    {
        return Err(Error::Unsupported);
    }
    Ok(root.join(format!("freecg-v1-{}", key.fingerprint())))
}

fn validate_files(files: &Inventory) -> Result<()> {
    for (name, digest) in files {
        if !hex(super::inventory::content(digest), 64)
            || name.contains(['\\', '\0', ':'])
            || name.split('/').any(|s| matches!(s, "" | "." | ".."))
        {
            return Err(Error::Corrupt);
        }
    }
    Ok(())
}

fn manifest(key: &IdentityKey, files: &Inventory, digest: &str) -> Result<Vec<u8>> {
    let mut body = json!({
        "format": 1, "clone": key.clone, "commit": key.commit,
        "schema": key.schema, "extraction": key.extraction,
        "files": files, "sqlite_sha256": digest
    });
    if !key.build.is_empty() {
        body["build"] = json!(key.build);
    }
    let checksum = super::sha256_hex(body.to_string().as_bytes());
    serde_json::to_vec(&json!({"body": body, "sha256": checksum})).map_err(|_| Error::Corrupt)
}

// Check SQLite framing and page count, then hash every byte including the header.
fn digest(file: &mut File) -> Result<String> {
    let mut header = [0u8; 100];
    file.read_exact(&mut header).map_err(|_| Error::Corrupt)?;
    let page = match u16::from_be_bytes([header[16], header[17]]) {
        1 => 65536,
        n if n >= 512 && n.is_power_of_two() => u64::from(n),
        _ => return Err(Error::Corrupt),
    };
    let pages = u32::from_be_bytes(header[28..32].try_into().unwrap());
    if &header[..16] != b"SQLite format 3\0"
        // WAL readers can create sidecars in an otherwise immutable directory.
        || header[18..20] != [1, 1]
        || header[21..24] != [64, 32, 32]
        || header[24..28] != header[92..96]
        || page * u64::from(pages) != check(file.metadata())?.len()
    {
        return Err(Error::Corrupt);
    }
    let mut hash = Sha256::new();
    hash.update(header);
    let mut buffer = [0; 65536];
    loop {
        let n = check(file.read(&mut buffer))?;
        if n == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..n]);
    }
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in check(fs::read_dir(dir))? {
        let path = check(entry)?.path();
        if ![DB, MANIFEST, OWNER]
            .iter()
            .any(|name| path == dir.join(name))
            || !present(&path, false)?
        {
            return Err(Error::Corrupt);
        }
        paths.push(path);
    }
    Ok(paths)
}

/// `known` is the digest of a database that was read a moment ago.
/// The digest of the database. All of it was read once, and is again if it has changed
/// since: reading many gigabytes takes most of the time that a new process needs.
fn checked(dir: &Path, file: &mut File) -> Result<String> {
    let path = dir.with_extension("checked");
    let meta = check(file.metadata())?;
    let mark = json!(super::mark(&meta));
    if let Some(known) = load(&path).filter(|known| known["mark"] == mark) {
        if let Some(digest) = known["sha256"].as_str() {
            return Ok(digest.into());
        }
    }
    let settled = super::settled(&meta, std::time::SystemTime::now());
    let digest = digest(file)?;
    if settled {
        // Without it the next process reads all again.
        let _ = save(&path, &json!({"mark": mark, "sha256": digest}));
    }
    Ok(digest)
}

fn verify(dir: &Path, key: &IdentityKey, used: File, known: Option<&str>) -> Result<Pin> {
    if !present(dir, true)?
        || entries(dir)?.len() != 3
        || check(fs::read(dir.join(OWNER)))? != key.fingerprint().as_bytes()
    {
        return Err(Error::Corrupt);
    }
    let path = dir.join(DB);
    let mut file = check(File::open(&path))?;
    let sha256 = match known {
        Some(digest) => digest.to_owned(),
        None => checked(dir, &mut file)?,
    };
    let raw = check(fs::read(dir.join(MANIFEST)))?;
    let mut doc: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| Error::Corrupt)?;
    let inventory = doc.pointer_mut("/body/files").ok_or(Error::Corrupt)?;
    let files: Inventory = serde_json::from_value(inventory.take()).map_err(|_| Error::Corrupt)?;
    validate_files(&files)?;
    if raw != manifest(key, &files, &sha256)? {
        return Err(Error::Corrupt);
    }
    Ok(Pin {
        path,
        _file: file,
        _use: used,
        key: key.clone(),
        files,
        sha256,
    })
}

/// Whether there is a baseline. Only `pin` checks it.
pub fn has(root: &Path, git: &GitIdentity) -> Result<bool> {
    present(&location(root, git)?, true)
}

/// A miss is distinct from a corrupt generation. Never use a partial stage.
pub fn pin(root: &Path, git: &GitIdentity) -> Result<Option<Pin>> {
    let dir = location(root, git)?;
    if !present(&dir, true)? {
        return Ok(None);
    }
    let used = lock_file(&dir, "use")?;
    check(used.lock_shared())?;
    // It could have been removed before the lock.
    if !present(&dir, true)? {
        return Ok(None);
    }
    let pin = verify(&dir, &git.key, used, None)?;
    note(&dir, &git.key)?;
    Ok(Some(pin))
}

fn lock_file(dir: &Path, extension: &str) -> Result<File> {
    let path = dir.with_extension(extension);
    present(&path, false)?;
    check(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path),
    )
}

fn writer(dir: &Path) -> Result<File> {
    let lock = lock_file(dir, "lock")?;
    check(lock.lock())?;
    Ok(lock)
}

/// Wait until no other process makes this baseline. Look for it again afterwards.
/// The lock ends with the file or its process. It is not the one that `publish` takes.
pub fn turn(root: &Path, git: &GitIdentity, cancel: &AtomicBool) -> Result<File> {
    let lock = lock_file(&location(root, git)?, "turn")?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(io("baseline cache", e)),
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Replace a small JSON file as a whole.
fn save(path: &Path, data: &serde_json::Value) -> Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    check(fs::write(&part, data.to_string()))?;
    let saved = fs::rename(&part, path);
    if saved.is_err() {
        let _ = fs::remove_file(part);
        // Windows refuses while another process reads or replaces the file.
        if path.is_file() {
            return Ok(());
        }
    }
    check(saved)
}

fn load(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Say next to a baseline what it holds. Its name alone does not tell.
fn note(dir: &Path, key: &IdentityKey) -> Result<()> {
    let path = dir.with_extension("note");
    if present(&path, false)? {
        return Ok(());
    }
    let mut data = json!({"clone": key.clone, "commit": key.commit, "schema": key.schema, "extraction": key.extraction});
    if !key.build.is_empty() {
        data["build"] = json!(key.build);
    }
    save(&path, &data)
}

/// Files in the cache root with an extension, with their content.
fn listed(root: &Path, extension: &str) -> Result<Vec<(PathBuf, serde_json::Value)>> {
    let mut found = Vec::new();
    for entry in check(fs::read_dir(root))? {
        let path = check(entry)?.path();
        if path.extension().is_some_and(|e| e == extension) {
            found.extend(load(&path).map(|data| (path, data)));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// Identities of all baselines of a clone.
fn baselines(root: &Path, git: &GitIdentity) -> Result<Vec<GitIdentity>> {
    let known = |(path, data): (PathBuf, serde_json::Value)| {
        let text = |key: &str| data[key].as_str();
        let mut own = git.at(text("commit")?).ok()?;
        own.key.extraction = text("extraction")?.into();
        own.key.build = text("build").unwrap_or_default().into();
        let same = text("clone")? == own.key.clone && data["schema"] == own.key.schema;
        let dir = location(root, &own).ok()?;
        // The root can have another spelling, such as a short name on Windows.
        let named = dir.with_extension("note").file_name() == path.file_name();
        (same && named && dir.is_dir()).then_some(own)
    };
    Ok(listed(root, "note")?
        .into_iter()
        .filter_map(known)
        .collect())
}

/// The files that a baseline says it holds. `pin` checks that they are the ones.
pub fn stated(root: &Path, git: &GitIdentity) -> Result<Option<Inventory>> {
    let manifest = load(&location(root, git)?.join(MANIFEST));
    let files = manifest.and_then(|mut m| Some(m.pointer_mut("/body/files")?.take()));
    Ok(files.and_then(|files| serde_json::from_value(files).ok()))
}

/// Commits of this clone that have a baseline with the same extraction.
pub fn candidates(root: &Path, git: &GitIdentity) -> Result<Vec<GitIdentity>> {
    let mut found = baselines(root, git)?;
    found.retain(|other| other.key.extraction == git.key.extraction);
    Ok(found)
}

/// Record which baseline a worktree reads.
pub fn record(root: &Path, git: &GitIdentity, used: &IdentityKey) -> Result<()> {
    let name = super::sha256_hex(
        json!([git.admin_dir, git.checkout_root])
            .to_string()
            .as_bytes(),
    );
    let path = root.join(format!("worktree-{name}.uses"));
    present(&path, false)?;
    let data = json!({"clone": git.key.clone, "admin": git.admin_dir,
        "checkout": git.checkout_root, "baseline": used.fingerprint()});
    if load(&path).as_ref() == Some(&data) {
        return Ok(());
    }
    save(&path, &data)
}

/// Remove the baselines of this clone that no worktree uses. One that a process
/// has pinned stays until another call. Returns the fingerprint and database
/// digest of each removed baseline.
pub fn prune(root: &Path, git: &GitIdentity) -> Result<Vec<(String, String)>> {
    let known = baselines(root, git)?;
    if known.len() < 2 {
        return Ok(Vec::new());
    }
    let mut used = std::collections::BTreeSet::new();
    for (path, data) in listed(root, "uses")? {
        if data["clone"] != git.key.clone {
            continue;
        }
        let checkout = data["checkout"].as_str().map(Path::new);
        let alive = checkout
            .and_then(|c| super::discover(c, &serde_json::Value::Null).ok())
            .is_some_and(|now| {
                json!(now.admin_dir) == data["admin"]
                    && json!(now.checkout_root) == data["checkout"]
            });
        if alive {
            used.extend(data["baseline"].as_str().map(str::to_owned));
        } else {
            let _ = fs::remove_file(path);
        }
    }
    // Older versions recorded nothing. They read the baseline of HEAD.
    let heads: Vec<_> = super::refs::worktrees(git)?
        .iter()
        .filter_map(|w| {
            Some(
                super::discover(&w.path, &serde_json::Value::Null)
                    .ok()?
                    .head,
            )
        })
        .collect();
    let mut removed = Vec::new();
    for own in known {
        let name = own.key.fingerprint();
        // Each new build makes another one for the same commit.
        if used.contains(&name) || own.key.build.is_empty() && heads.contains(&own.head) {
            continue;
        }
        let dir = location(root, &own)?;
        let (publisher, reader) = (lock_file(&dir, "lock")?, lock_file(&dir, "use")?);
        if publisher.try_lock().is_err() || reader.try_lock().is_err() {
            continue;
        }
        let manifest = load(&dir.join(MANIFEST));
        let stage = dir.with_extension("stage");
        // Never leave half a baseline at its place. An open file stops the move
        // on Windows, also for an older version that takes no lock.
        if discard(&stage, &own.key).is_err() || fs::rename(&dir, &stage).is_err() {
            continue;
        }
        let _ = fs::remove_file(dir.with_extension("note"));
        let _ = fs::remove_file(dir.with_extension("checked"));
        // `checkout/links.rs`
        let _ = fs::remove_file(dir.with_extension("links"));
        let _ = discard(&stage, &own.key);
        let digest = manifest.and_then(|m| Some(m["body"]["sqlite_sha256"].as_str()?.to_owned()));
        removed.push((name, digest.unwrap_or_default()));
    }
    Ok(removed)
}

// Caller holds the persistent per-key OS lock. A crash releases the lock.
// Preflight the whole directory before unlinking anything. Remove owner last.
fn discard(stage: &Path, key: &IdentityKey) -> Result<bool> {
    if !present(stage, true)? {
        return Ok(false);
    }
    let paths = entries(stage)?;
    let owner = stage.join(OWNER);
    if !paths.is_empty() {
        if !present(&owner, false)? {
            return Err(Error::Corrupt);
        }
        let marker = check(fs::read(&owner))?;
        let fingerprint = key.fingerprint();
        // A crash during marker creation can leave only a prefix, before any data.
        if marker != fingerprint.as_bytes()
            && !(paths.len() == 1 && fingerprint.as_bytes().starts_with(&marker))
        {
            return Err(Error::Corrupt);
        }
        for path in paths {
            if path != owner {
                check(fs::remove_file(path))?;
            }
        }
        check(fs::remove_file(owner))?;
    }
    check(fs::remove_dir(stage))?;
    Ok(true)
}

/// Reap this key's abandoned stage only. Waits for a live publisher.
pub fn cleanup(root: &Path, git: &GitIdentity) -> Result<bool> {
    let dir = location(root, git)?;
    let _guard = writer(&dir)?;
    discard(&dir.with_extension("stage"), &git.key)
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = check(File::create_new(path))?;
    check(file.write_all(data))?;
    check(file.sync_all())
}

/// Copy a completed host backup into a fresh sibling stage. The host must
/// keep the input stable and outside this cache. Concurrent publishers with
/// matching inventories reuse the first verified generation.
pub fn publish(root: &Path, git: &GitIdentity, files: &Inventory, backup: &Path) -> Result<Pin> {
    store(root, git, files, backup, None)
}

/// As `publish`, but take the backup itself. This writes the database once. It is
/// only copied if it is on another file system. `digest` is that of the backup, from
/// `digest_of`.
pub fn adopt(
    root: &Path,
    git: &GitIdentity,
    files: &Inventory,
    backup: &Path,
    digest: &str,
) -> Result<Pin> {
    store(root, git, files, backup, Some(digest))
}

/// The digest that a baseline records of its database.
pub fn digest_of(database: &Path) -> Result<String> {
    digest(&mut check(File::open(database))?)
}

fn store(
    root: &Path,
    git: &GitIdentity,
    files: &Inventory,
    backup: &Path,
    take: Option<&str>,
) -> Result<Pin> {
    let dir = location(root, git)?;
    validate_files(files)?;
    let source = strip_verbatim(check(backup.canonicalize())?);
    if source.starts_with(dir.parent().ok_or(Error::Unsupported)?)
        || source.starts_with(&git.checkout_root)
        || source.starts_with(&git.common_dir)
        || source.starts_with(&git.admin_dir)
    {
        return Err(Error::Unsupported);
    }
    let stage = dir.with_extension("stage");
    let _guard = writer(&dir)?;
    discard(&stage, &git.key)?;
    if let Some(existing) = pin(root, git)? {
        return if &existing.files == files {
            Ok(existing)
        } else {
            Err(Error::Conflict)
        };
    }
    if !present(backup, false)? {
        return Err(Error::Corrupt);
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = backup.as_os_str().to_owned();
        sidecar.push(suffix);
        if present(Path::new(&sidecar), false)? {
            return Err(Error::Corrupt);
        }
    }
    let mut input = check(File::open(backup))?;
    let expected = match take {
        Some(digest) => digest.to_owned(),
        None => {
            let digest = digest(&mut input)?;
            check(std::io::Seek::rewind(&mut input))?;
            digest
        }
    };
    check(fs::create_dir(&stage))?;
    let result = (|| {
        write_new(&stage.join(OWNER), git.key.fingerprint().as_bytes())?;
        let database = stage.join(DB);
        let moved = take.is_some() && {
            let file = check(OpenOptions::new().write(true).open(backup))?;
            check(file.sync_all())?;
            drop((
                file,
                std::mem::replace(&mut input, check(File::open(backup))?),
            ));
            fs::rename(backup, &database).is_ok()
        };
        if !moved {
            let mut output = check(File::create_new(&database))?;
            check(std::io::copy(&mut input, &mut output))?;
            check(output.sync_all())?;
        }
        drop(input);
        write_new(
            &stage.join(MANIFEST),
            &manifest(&git.key, files, &expected)?,
        )?;
        let used = lock_file(&dir, "use")?;
        check(used.lock_shared())?;
        // This closes the database, which has to move.
        let Pin { _use: used, .. } = verify(&stage, &git.key, used, None)?;
        check(fs::rename(&stage, &dir))?;
        let pin = verify(&dir, &git.key, used, Some(&expected))?;
        note(&dir, &git.key)?;
        Ok(pin)
    })();
    if result.is_err() {
        let _ = discard(&stage, &git.key);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        git: GitIdentity,
        backup: PathBuf,
        files: Inventory,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let base = std::env::temp_dir().join(format!(
                "freecg-cache-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&base).unwrap();
            let base = strip_verbatim(base.canonicalize().unwrap());
            let root = base.join("private");
            fs::create_dir(&root).unwrap();
            let repo = base.join("repo");
            fs::create_dir_all(repo.join(".git")).unwrap();
            fs::write(repo.join(".git/HEAD"), "a".repeat(40)).unwrap();
            let git = crate::discover(&repo, &json!({})).unwrap();
            let files = Inventory::from([("src/a.rs".into(), "b".repeat(64))]);
            let backup = base.join("closed.db");
            // Synthetic single-page SQLite framing, not an engine integrity test.
            let mut bytes = [0u8; 512];
            bytes[..16].copy_from_slice(b"SQLite format 3\0");
            bytes[16..24].copy_from_slice(&[2, 0, 1, 1, 0, 64, 32, 32]);
            bytes[31] = 1;
            bytes[100] = 13;
            bytes[105] = 2;
            fs::write(&backup, bytes).unwrap();
            Self {
                base,
                root,
                git,
                backup,
                files,
            }
        }

        fn publish(&self) -> Result<Pin> {
            publish(&self.root, &self.git, &self.files, &self.backup)
        }

        fn stage(&self) -> PathBuf {
            location(&self.root, &self.git)
                .unwrap()
                .with_extension("stage")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.base).unwrap();
        }
    }

    #[test]
    fn a_turn_waits_for_the_one_before() {
        let f = Fixture::new();
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        let first = turn(&f.root, &f.git, &go).unwrap();
        let second = turn(&f.root, &f.git, &stop);
        assert!(matches!(second, Err(Error::Cancelled)));
        // Publishing is no part of it.
        f.publish().unwrap();
        drop(first);
        turn(&f.root, &f.git, &stop).unwrap();
    }

    #[test]
    fn writers_share_one_generation_and_never_replace_a_pin() {
        let f = Fixture::new();
        let barrier = std::sync::Barrier::new(2);
        let run = || {
            barrier.wait();
            f.publish().unwrap()
        };
        let (a, b) = std::thread::scope(|s| {
            let other = s.spawn(run);
            (run(), other.join().unwrap())
        });
        assert_eq!(a.path(), b.path());
        assert_eq!(a.files, f.files);
        assert_eq!(
            a.sha256,
            super::super::sha256_hex(&fs::read(&f.backup).unwrap())
        );
        assert!(matches!(
            publish(&f.root, &f.git, &Inventory::new(), &f.backup),
            Err(Error::Conflict)
        ));
        assert!(!cleanup(&f.root, &f.git).unwrap());
        assert!(a.path().is_file());
        let mut other = f.git.clone();
        other.key.extraction = "c".repeat(64);
        assert!(pin(&f.root, &other).unwrap().is_none());
        other.status = Status::Ambiguous;
        assert!(matches!(pin(&f.root, &other), Err(Error::WrongView)));
        assert!(publish(&f.git.checkout_root, &f.git, &f.files, &f.backup).is_err());
    }

    #[test]
    fn reject_closed_wal_backup_even_without_sidecars() {
        let f = Fixture::new();
        let mut bytes = fs::read(&f.backup).unwrap();
        bytes[18..20].copy_from_slice(&[2, 2]);
        fs::write(&f.backup, bytes).unwrap();
        assert!(matches!(f.publish(), Err(Error::Corrupt)));
    }

    #[test]
    fn reject_sidecars_tampering_and_invalid_manifests() {
        let f = Fixture::new();
        let wal = f.base.join("closed.db-wal");
        fs::write(&wal, b"live").unwrap();
        assert!(matches!(f.publish(), Err(Error::Corrupt)));
        assert_eq!(fs::read(&wal).unwrap(), b"live");
        fs::remove_file(wal).unwrap();
        let path = f.publish().unwrap().path().to_owned();
        let mut bytes = fs::read(&path).unwrap();
        bytes[511] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(f.publish(), Err(Error::Corrupt)));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::copy(&f.backup, &path).unwrap();
        fs::write(path.with_file_name(MANIFEST), b"[]").unwrap();
        assert!(matches!(pin(&f.root, &f.git), Err(Error::Corrupt)));
    }

    #[test]
    fn a_database_is_read_again_only_after_a_change() {
        let f = Fixture::new();
        let path = f.publish().unwrap().path().to_owned();
        let checked = path.parent().unwrap().with_extension("checked");
        // Too soon after the last change to trust its time.
        pin(&f.root, &f.git).unwrap().unwrap();
        assert!(!checked.exists());
        // The clock of a virtual machine can jump back.
        let start = std::time::SystemTime::now();
        while start.elapsed().is_ok_and(|time| time.as_millis() < 2500) || start.elapsed().is_err()
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let first = pin(&f.root, &f.git).unwrap().unwrap();
        assert_eq!(load(&checked).unwrap()["sha256"], first.sha256);
        let again = pin(&f.root, &f.git).unwrap().unwrap();
        assert_eq!(again.sha256, first.sha256);
        drop((first, again));
        let mut bytes = fs::read(&path).unwrap();
        bytes[511] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(pin(&f.root, &f.git), Err(Error::Corrupt)));
        fs::copy(&f.backup, &path).unwrap();
        fs::write(&checked, b"{").unwrap();
        pin(&f.root, &f.git).unwrap().unwrap();
    }

    #[test]
    fn abandoned_stage_is_invisible_and_cleanup_fails_closed() {
        let f = Fixture::new();
        let stage = f.stage();
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join(OWNER), f.git.key.fingerprint()).unwrap();
        fs::write(stage.join(DB), b"incomplete").unwrap();
        fs::write(stage.join("foreign"), b"preserve").unwrap();
        assert!(pin(&f.root, &f.git).unwrap().is_none());
        assert!(cleanup(&f.root, &f.git).is_err());
        assert_eq!(fs::read(stage.join(DB)).unwrap(), b"incomplete");
        fs::remove_file(stage.join("foreign")).unwrap();
        f.publish().unwrap();
        assert!(!stage.exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuse_linked_stage_and_linked_payload() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let stage = f.stage();
        symlink(&f.base, &stage).unwrap();
        assert!(cleanup(&f.root, &f.git).is_err());
        fs::remove_file(&stage).unwrap();
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join(OWNER), f.git.key.fingerprint()).unwrap();
        symlink(&f.backup, stage.join(DB)).unwrap();
        assert!(cleanup(&f.root, &f.git).is_err());
        assert!(stage.join(DB).is_symlink());
        assert!(f.backup.is_file());
    }
}
