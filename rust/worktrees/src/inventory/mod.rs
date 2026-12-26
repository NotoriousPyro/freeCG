// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Goal 05 inventory: hash the explicit native source slice of a
//! worktree.
//!
//! The slice is enumerated with `git ls-files -z --cached --others
//! --exclude-standard`, invoked directly (never through a shell) from the
//! checkout root. `-z` emits raw NUL-separated paths without quoting, so
//! output bytes map one-to-one onto repository paths.
//!
//! Only files selected by `language` are kept. Entries below `.git`,
//! `.spannercg` or `node_modules` (in any component) are excluded, and so is
//! everything the reference leaves out by default (see `scope`): dependency
//! and build directories, files over 2 MB and symlinked files. Tracked
//! files deleted from the working tree still appear under `--cached` but
//! have no bytes on disk, so they are skipped. Every component of every
//! candidate path is checked with `symlink_metadata`: a symlink or a
//! Windows junction (reparse point) anywhere in the path is rejected, as
//! are invalid paths, non-regular entries and any Git failure.
//! Cancellation is cooperative and checked before and after the
//! Git invocation and between files.
//!
//! Keys are deterministic slash-separated relative paths; values are
//! lowercase SHA-256 hex digests of the file bytes.

mod perl;
mod project;
mod scope;

use super::{io, mark, settled, Mark};
use crate::cache::Inventory;
use crate::GitIdentity;
use freecg_contracts::{Error, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

pub use project::{Project, FILES as PROJECT_FILES};
pub use scope::{left_out, Aside};
use scope::{Scope, MAX_FILE_SIZE};

/// Directory names excluded from the slice in any path component.
const EXCLUDED: [&str; 3] = [".git", ".spannercg", "node_modules"];

pub(crate) fn command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    // Git helpers do not need the service database or credential configuration.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("FREECG_")
        {
            cmd.env_remove(name);
        }
    }
    cmd.args([
        "--no-optional-locks",
        "--no-replace-objects",
        "-c",
        "core.fsmonitor=false",
    ])
    .current_dir(root)
    .env_remove("GIT_DIR")
    .env_remove("GIT_WORK_TREE")
    .env_remove("GIT_COMMON_DIR")
    .env_remove("GIT_INDEX_FILE")
    .env_remove("GIT_OBJECT_DIRECTORY")
    .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
    .env_remove("GIT_PREFIX")
    .env("GIT_NO_LAZY_FETCH", "1");
    cmd
}

/// Tracked files that end with one of these paths, whether they are indexed or not. Files
/// that Git does not know are not looked for, which takes long in a large project.
pub fn tracked<'a>(root: &Path, paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut cmd = command(root);
    cmd.args(["ls-files", "-z", "--"]);
    cmd.args(paths.map(|path| format!(":(top,glob)**/{path}")));
    let output = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output();
    let output = output.map(|o| o.stdout).unwrap_or_default();
    (output.split(|b| *b == 0).filter(|f| !f.is_empty()))
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect()
}

/// Read the exact committed source bytes, even from a dirty worktree.
pub fn committed(
    git: &GitIdentity,
    project: &Project,
    cancel: &AtomicBool,
    consume: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    let tree = Tree::read(git, project, cancel)?;
    blobs(git, tree.0.iter(), cancel, consume)
}

/// A digest of an inventory without the mark of compiler output that belongs to it:
/// `+` or `~` with the hash of that output, or `^` with that of the jars of libraries.
pub fn content(digest: &str) -> &str {
    digest.split(['+', '~', '^']).next().unwrap_or(digest)
}

/// Whether a digest has the mark of compiler output.
pub fn compiled(digest: &str) -> bool {
    digest.contains(['+', '~'])
}

/// The path of a file in which a build of Java, Kotlin or Scala can name libraries.
fn build_file(path: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(path).ok()?;
    let name = path.rsplit('/').next()?;
    let ends = |end: &&str| name.ends_with(*end);
    let own = matches!(
        name,
        "pom.xml" | "gradle.properties" | "gradle.lockfile" | "build.sc"
    ) || path.ends_with("gradle/verification-metadata.xml")
        || [".versions.toml", ".gradle", ".gradle.kts", ".sbt", ".mill"]
            .iter()
            .any(ends)
        || name.ends_with(".scala") && path.rsplit('/').nth(1) == Some("project");
    own.then(|| path.to_owned())
}

/// Whether a file with this name says that Lake builds its directory.
fn package(path: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(path).ok()?;
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    matches!(name, "lakefile.toml" | "lakefile.lean").then(|| directory.to_owned())
}

/// Blob IDs of the committed source files by path, the directories that Lake builds, and
/// the number of files whose content a partial clone has not downloaded. Then the files
/// in which a build can name libraries.
pub struct Tree(
    BTreeMap<String, String>,
    BTreeSet<String>,
    usize,
    BTreeSet<String>,
);

impl Tree {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// Whether both trees have the same content at a path.
    pub fn agrees(&self, other: &Self, path: &str) -> bool {
        self.0
            .get(path)
            .is_some_and(|id| other.0.get(path) == Some(id))
    }

    /// Directories that Lake builds.
    pub fn packages(&self) -> &BTreeSet<String> {
        &self.1
    }

    /// Files in which a build of Java, Kotlin or Scala can name libraries.
    pub fn build_files(&self) -> &BTreeSet<String> {
        &self.3
    }

    /// Committed files that this clone does not hold, so that they are not in the tree.
    pub fn absent(&self) -> usize {
        self.2
    }

    /// Number of paths that only one of the trees has or whose content differs.
    pub fn distance(&self, other: &Self) -> usize {
        let equal = (self.0.iter())
            .filter(|(path, id)| other.0.get(*path) == Some(id))
            .count();
        self.len() + other.len() - equal - self.common(other)
    }

    fn common(&self, other: &Self) -> usize {
        (self.0.keys())
            .filter(|path| other.0.contains_key(*path))
            .count()
    }

    /// Content digests of this tree, the one of `git`. Blobs that `known` also has
    /// keep the digest from `files`. The others go to `consume`.
    pub fn inventory(
        &self,
        git: &GitIdentity,
        (known, files): (&Self, &Inventory),
        cancel: &AtomicBool,
        mut consume: impl FnMut(&str, &[u8]) -> Result<()>,
    ) -> Result<Inventory> {
        let digests: HashMap<&str, &str> = (known.0.iter())
            .filter_map(|(path, id)| Some((id.as_str(), content(files.get(path)?))))
            .collect();
        let mut out = Inventory::new();
        let mut open = Vec::new();
        for (path, id) in &self.0 {
            match digests.get(id.as_str()) {
                Some(digest) => {
                    out.insert(path.clone(), (*digest).into());
                }
                None => open.push((path, id)),
            }
        }
        blobs(git, open.into_iter(), cancel, |path, bytes| {
            consume(path, bytes)?;
            out.insert(path.into(), format!("{:x}", Sha256::digest(bytes)));
            Ok(())
        })?;
        Ok(out)
    }

    pub fn read(git: &GitIdentity, project: &Project, cancel: &AtomicBool) -> Result<Self> {
        if git.status == crate::Status::Ambiguous
            || !matches!(git.head.len(), 40 | 64)
            || !git.head.bytes().all(|b| b.is_ascii_hexdigit())
            || git.key.commit != git.head
        {
            return Err(Error::WrongView);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if git.status == crate::Status::Unborn {
            return Ok(Self(BTreeMap::new(), BTreeSet::new(), 0, BTreeSet::new()));
        }
        // Older versions of Git end when they are asked for the size of a file that a
        // partial clone has not downloaded.
        let held = git.partial().then(|| held(git)).transpose()?;
        let output = command(&git.checkout_root)
            .args(["ls-tree", "-r", "-z"])
            .args(held.is_none().then_some("-l"))
            .arg(&git.head)
            .output()
            .map_err(|e| io("git ls-tree", e))?;
        succeeded("git ls-tree", &output)?;
        let mut absent = 0;
        let ignore = command(&git.checkout_root)
            .args(["cat-file", "blob", &format!("{}:.gitignore", git.head)])
            .stderr(Stdio::null())
            .output()
            .map_err(|e| io("git cat-file", e))?;
        let scope = Scope::new(
            if ignore.status.success() {
                &ignore.stdout[..]
            } else {
                &[]
            },
            project,
        )?;
        let mut tree = BTreeMap::<String, String>::new();
        let mut packages = BTreeSet::new();
        let mut builds = BTreeSet::new();
        for entry in output.stdout.split(|&c| c == 0).filter(|e| !e.is_empty()) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let split = entry
                .iter()
                .position(|b| *b == b'\t')
                .ok_or(Error::Corrupt)?;
            packages.extend(package(&entry[split + 1..]));
            builds.extend(build_file(&entry[split + 1..]));
            let Some(path) = classify_entry(&entry[split + 1..], project)? else {
                continue;
            };
            if scope.excludes(&path) {
                continue;
            }
            let header = std::str::from_utf8(&entry[..split]).map_err(|_| Error::Corrupt)?;
            let mut parts = header.split_ascii_whitespace();
            match (parts.next(), parts.next()) {
                (Some("100644" | "100755"), Some("blob")) => {}
                // A link's text is a path, not source. `scan` skips it too.
                (Some("120000"), Some("blob")) => continue,
                // A submodule, whose name has no extension either.
                (Some("160000"), Some("commit")) if unsure(&path) => continue,
                _ => return Err(Error::Unsupported),
            }
            let id = parts.next().ok_or(Error::Corrupt)?;
            if id.len() != git.head.len() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::Corrupt);
            }
            let size = match &held {
                // If the file is checked out, the scan of the disk finds it.
                Some(held) => match held.get(id) {
                    Some(size) => *size,
                    None => {
                        absent += 1;
                        continue;
                    }
                },
                None => (parts.next().and_then(|n| n.parse().ok())).ok_or(Error::Corrupt)?,
            };
            if size > MAX_FILE_SIZE {
                continue;
            }
            tree.insert(path, id.into());
        }
        let unsure: Vec<_> = (tree.iter().filter(|(path, _)| doubtful(path, project)))
            .map(|(path, id)| (path.clone(), id.clone()))
            .collect();
        if !unsure.is_empty() {
            let open = unsure.iter().map(|(path, id)| (path, id));
            blobs(git, open, cancel, |path, raw| {
                if !fits(path, raw) {
                    tree.remove(path);
                }
                Ok(())
            })?;
        }
        Ok(Self(tree, packages, absent, builds))
    }
}

/// What Git said about a failure, such as a folder of another user that it refuses to
/// read. That is no fault of the cache.
fn succeeded(what: &str, output: &std::process::Output) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    Err(Error::Storage(format!(
        "{what} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// The size of every object that this clone holds.
fn held(git: &GitIdentity) -> Result<HashMap<String, u64>> {
    let output = command(&git.checkout_root)
        .args(["cat-file", "--batch-all-objects", "--unordered"])
        .arg("--batch-check=%(objectname) %(objectsize)")
        .output()
        .map_err(|e| io("git cat-file", e))?;
    succeeded("git cat-file", &output)?;
    let text = std::str::from_utf8(&output.stdout).map_err(|_| Error::Corrupt)?;
    let object = |line: &str| {
        let (id, size) = line.split_once(' ')?;
        Some((id.to_owned(), size.parse().ok()?))
    };
    Ok(text.lines().filter_map(object).collect())
}

/// Read one blob at a time and release the Git process on every exit path.
fn blobs<'a>(
    git: &GitIdentity,
    entries: impl ExactSizeIterator<Item = (&'a String, &'a String)>,
    cancel: &AtomicBool,
    mut consume: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    if entries.len() == 0 {
        return Ok(());
    }
    let mut child = command(&git.checkout_root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| io("git cat-file", e))?;
    let result = (|| {
        let mut input = child.stdin.take().ok_or(Error::Unsupported)?;
        let mut blobs = BufReader::new(child.stdout.take().ok_or(Error::Unsupported)?);
        for (path, id) in entries {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            writeln!(input, "{id}").map_err(|e| io("request blob", e))?;
            let mut response = String::new();
            blobs
                .read_line(&mut response)
                .map_err(|e| io("blob header", e))?;
            let size: usize = response
                .trim_end()
                .strip_prefix(&format!("{id} blob "))
                .ok_or(Error::Corrupt)?
                .parse()
                .map_err(|_| Error::Corrupt)?;
            if size as u64 > MAX_FILE_SIZE {
                return Err(Error::Corrupt);
            }
            let mut raw = vec![0; size + 1];
            blobs.read_exact(&mut raw).map_err(|e| io("blob", e))?;
            if raw.pop() != Some(b'\n') {
                return Err(Error::Corrupt);
            }
            consume(path, &raw)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| io("git cat-file", e))?;
    result?;
    if !status.success() {
        return Err(Error::Corrupt);
    }
    Ok(())
}

/// Run `git ls-files -z --cached --others --exclude-standard` in `root`
/// without a shell and return its raw stdout bytes.
///
/// On Windows also the names of tracked symlinks. Git can check them out as text files
/// that hold a path, and nothing on the disk tells them from source.
fn ls_files(root: &Path, cancel: &AtomicBool) -> Result<(Vec<u8>, HashSet<Vec<u8>>)> {
    // Drain both pipes while the child is running. Waiting first can block
    // forever once a large path list fills the OS pipe buffer.
    let output = command(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .args(cfg!(windows).then_some("--stage"))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io("git ls-files", e))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if !output.status.success() {
        return Err(Error::Storage(format!(
            "git ls-files failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if !cfg!(windows) {
        return Ok((output.stdout, HashSet::new()));
    }
    let (mut names, mut links) = (Vec::with_capacity(output.stdout.len()), HashSet::new());
    for entry in output.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let (mode, name) = staged(entry);
        if mode == b"120000" {
            links.insert(name.to_vec());
        }
        names.extend_from_slice(name);
        names.push(0);
    }
    Ok((names, links))
}

/// The mode and name of an entry of `git ls-files --stage`. An untracked file has only a name.
fn staged(entry: &[u8]) -> (&[u8], &[u8]) {
    let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
        return (b"", entry);
    };
    let mut parts = entry[..tab].split(|b| *b == b' ');
    let (mode, id, stage) = (parts.next(), parts.next(), parts.next());
    let known = mode.is_some_and(|m| m.len() == 6 && m.iter().all(u8::is_ascii_digit))
        && id.is_some_and(|i| i.len() >= 40 && i.iter().all(u8::is_ascii_hexdigit))
        && stage.is_some_and(|s| s.len() == 1);
    if known && parts.next().is_none() {
        (&entry[..6], &entry[tab + 1..])
    } else {
        (b"", entry)
    }
}

/// Whether the name of a file does not say enough about its language.
fn doubtful(path: &str, project: &Project) -> bool {
    // A project can say itself what its extensions mean.
    let perl = |known: Option<&str>| known == Some("perl");
    unsure(path) || perl(language(path)) && perl(project.language(path))
}

/// Whether the content of such a file is of a language that is read.
fn fits(path: &str, raw: &[u8]) -> bool {
    match unsure(path) {
        true => script(raw),
        false => perl::is(raw),
    }
}

/// Whether only the first line of a file says that it is a script of a shell or of Perl. Names such as
/// `Makefile`, `LICENSE` and `README` never are one.
fn unsure(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let text = name.len() > 1 && name.bytes().take(2).all(|b| b.is_ascii_uppercase());
    !name.contains('.') && !name.ends_with("file") && !text && !routes(path)
}

/// Whether a file has the routes of a Play application.
fn routes(path: &str) -> bool {
    path == "conf/routes" || path.ends_with("/conf/routes")
}

/// How much of a file `script` needs.
const HEAD: usize = 1024;

/// Whether a file begins as a script of sh, bash, dash, ksh or Perl. The scripts that Autoconf and
/// Automake write into a project are no source of it.
fn script(raw: &[u8]) -> bool {
    let head = &raw[..raw.len().min(HEAD)];
    let first = head.split(|b| *b == b'\n').next().unwrap_or_default();
    let Some(program) = first.strip_prefix(b"#!") else {
        return false;
    };
    let mut words = program.split(|b| b.is_ascii_whitespace() || *b == b'/');
    let shell = |w: &[u8]| [&b"sh"[..], b"bash", b"dash", b"ksh", b"bats"].contains(&w);
    let made = |mark: &[u8]| head.windows(mark.len()).any(|w| w == mark);
    perl::named(first)
        || words.any(shell) && !made(b"Generated by GNU Autoconf") && !made(b"scriptversion=")
}

/// Read only the start of a file whose name does not say what it is. One that cannot be
/// read is no script, so that it does not stop the index.
fn begins(name: &str, path: &Path) -> bool {
    let size = if unsure(name) { HEAD } else { perl::HEAD };
    let mut head = Vec::with_capacity(HEAD);
    let read = fs::File::open(path).and_then(|f| f.take(size as u64).read_to_end(&mut head));
    read.is_ok() && fits(name, &head)
}

/// Shared classification for committed blobs, dirty files and overlay decoding.
/// Keep this list aligned with the supported subset of SpannerCG's src/extraction/grammars.ts.
pub fn language(path: &str) -> Option<&'static str> {
    // Play route files; the reference tracks them as YAML.
    if routes(path) || path.ends_with(".routes") {
        return Some("yaml");
    }
    // Aliases of Luau modules.
    if path.rsplit('/').next() == Some(".luaurc") {
        return Some("json");
    }
    if unsure(path) {
        return Some("bash");
    }
    match Path::new(path)
        .extension()?
        .to_str()?
        .to_lowercase()
        .as_str()
    {
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" | "xsjs" | "xsjslib" => Some("javascript"),
        "jsx" => Some("jsx"),
        "luau" => Some("luau"),
        "py" | "pyw" => Some("python"),
        // Its cells, see `freecg_extraction::notebook`.
        "ipynb" => Some("python"),
        "go" => Some("go"),
        "rs" => Some("rust"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "inl" | "ipp" | "tpp" => Some("cpp"),
        // CUDA and Metal, see `resolve/ccpp/dialect.rs` in `freecg-extraction`.
        "cu" | "cuh" | "metal" => Some("cpp"),
        "cs" => Some("csharp"),
        "kt" | "kts" => Some("kotlin"),
        "swift" => Some("swift"),
        "dart" => Some("dart"),
        "scala" | "sc" => Some("scala"),
        "php" | "module" | "install" | "theme" | "inc" => Some("php"),
        "rb" | "rake" | "ru" | "gemspec" | "thor" => Some("ruby"),
        "r" => Some("r"),
        "lua" => Some("lua"),
        "yaml" | "yml" => Some("yaml"),
        "nix" => Some("nix"),
        "cfm" | "cfc" => Some("cfml"),
        "cfs" => Some("cfscript"),
        "cbl" | "cob" | "cobol" | "cpy" => Some("cobol"),
        "m" | "mm" => Some("objc"),
        "ets" => Some("arkts"),
        "vb" => Some("vbnet"),
        "sol" => Some("solidity"),
        "erl" | "hrl" | "escript" => Some("erlang"),
        "ex" | "exs" => Some("elixir"),
        "hs" | "lhs" => Some("haskell"),
        // What a package manager writes about a package.
        "el" if ["-pkg.el", "-autoloads.el"]
            .iter()
            .any(|end| path.ends_with(end)) =>
        {
            None
        }
        "el" => Some("elisp"),
        "lean" => Some("lean"),
        "sql" => Some("sql"),
        // A part of Libtool that projects keep a copy of.
        "sh" if path.rsplit('/').next() == Some("ltmain.sh") => None,
        "sh" | "bash" | "bats" => Some("bash"),
        "html" | "htm" => Some("html"),
        "css" => Some("css"),
        "pl" | "pm" | "t" | "psgi" => Some("perl"),
        "ps1" | "psm1" | "psd1" => Some("powershell"),
        ext if ext.eq_ignore_ascii_case("app")
            || (ext.eq_ignore_ascii_case("src")
                && Path::new(path)
                    .file_stem()?
                    .to_str()?
                    .to_ascii_lowercase()
                    .ends_with(".app")) =>
        {
            Some("erlang")
        }
        // The versions of providers, written by a program.
        "hcl" => (!path.ends_with(".terraform.lock.hcl")).then_some("hcl"),
        "tf" | "tfvars" | "tofu" => Some("terraform"),
        "twig" => Some("twig"),
        ext if ["dfm", "fmx", "pas", "dpr", "dpk", "lpr"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s)) =>
        {
            Some("pascal")
        }
        // MSBuild files say which namespaces all files of a project see.
        "xml" | "csproj" | "vbproj" | "props" | "targets" => Some("xml"),
        "astro" => Some("astro"),
        "vue" => Some("vue"),
        "svelte" => Some("svelte"),
        "properties" => Some("properties"),
        "liquid" => Some("liquid"),
        "razor" | "cshtml" => Some("razor"),
        "json"
            if path.split('/').any(|s| {
                s.eq_ignore_ascii_case("templates") || s.eq_ignore_ascii_case("sections")
            }) =>
        {
            Some("liquid")
        }
        // Source folders and dependencies of Haskell packages.
        "cabal" => Some("properties"),
        "gradle" => Some("gradle"),
        // A version catalog of Gradle.
        "toml" if path.ends_with(".versions.toml") => Some("gradle"),
        // Names and dependencies of Rust crates.
        "toml" => (path.rsplit('/').next()? == "Cargo.toml").then_some("properties"),
        // What module names mean, see the resolution of scripts.
        "json" => {
            let name = path.rsplit('/').next()?;
            let config = name.starts_with("tsconfig") || name == "jsconfig.json";
            // The tree of a Rojo project.
            let rojo = name.ends_with(".project.json");
            (config || rojo || name == "package.json").then_some("json")
        }
        _ => None,
    }
}

/// Classify one raw NUL-separated `ls-files` entry.
///
/// `Ok(Some(name))` includes the entry as a deterministic slash path,
/// `Ok(None)` skips it (excluded directory or unsupported extension), and
/// `Err` rejects it (invalid path).
fn classify_entry(raw: &[u8], project: &Project) -> Result<Option<String>> {
    // Git lists an untracked nested repository as a directory. It is a
    // checkout of its own.
    if raw.len() > 1 && raw.ends_with(b"/") {
        return Ok(None);
    }
    let text = std::str::from_utf8(raw).map_err(|_| Error::Unsupported)?;
    if text.is_empty() || text.contains(['\\', '\0', ':']) {
        return Err(Error::Unsupported);
    }
    let mut components: Vec<&str> = Vec::new();
    for component in Path::new(text).components() {
        match component {
            Component::Normal(name) => components.push(name.to_str().ok_or(Error::Unsupported)?),
            _ => return Err(Error::Unsupported),
        }
    }
    let name = components.join("/");
    // Reject anything Path::components normalized away (`//`, `/./`,
    // trailing `/`), so only canonical slash paths survive.
    if components.is_empty() || name != text {
        return Err(Error::Unsupported);
    }
    if components
        .iter()
        .any(|c| EXCLUDED.iter().any(|x| x.eq_ignore_ascii_case(c)))
    {
        return Ok(None);
    }
    Ok(project.language(&name).map(|_| name))
}

/// Resolve `name` under `root`, rejecting a symlink or a Windows junction
/// (reparse point) in every component. `Ok(None)` means a tracked file
/// deleted from the working tree, or a file that is itself a symlink, whose
/// target may be outside the checkout. A non-regular final entry (for example a
/// gitlink directory) is an unsupported input. `checked` holds directories
/// already verified in this scan.
fn locate(
    root: &Path,
    name: &str,
    checked: &mut HashSet<String>,
) -> Result<Option<(PathBuf, fs::Metadata)>> {
    let mut full = root.to_path_buf();
    let mut meta = None;
    let mut end = 0;
    for part in name.split('/') {
        full.push(part);
        end += part.len();
        let directory = name.get(..end).filter(|_| end < name.len());
        end += 1;
        if directory.is_some_and(|d| checked.contains(d)) {
            continue;
        }
        let m = match full.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io("inventory", e)),
        };
        if m.is_symlink() {
            // Only the last component. Git never lists files below a link.
            return if directory.is_none() {
                Ok(None)
            } else {
                Err(Error::Corrupt)
            };
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return Err(Error::Corrupt);
            }
        }
        match directory {
            Some(d) => {
                checked.insert(d.into());
            }
            None => meta = Some(m),
        }
    }
    let meta = meta.ok_or(Error::Unsupported)?;
    if !meta.is_file() {
        return Err(Error::Unsupported);
    }
    Ok(Some((full, meta)))
}

/// The bytes that `expected` identifies, if `raw` is that content apart from
/// CRLF line endings. Git for Windows checks text out with CRLF by default,
/// which must not make every file differ from its committed blob.
pub fn matching(raw: Vec<u8>, expected: &str) -> Option<Vec<u8>> {
    let expected = content(expected);
    let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    if digest(&raw) == expected {
        return Some(raw);
    }
    if !raw.windows(2).any(|pair| pair == b"\r\n") {
        return None;
    }
    let mut unix = Vec::with_capacity(raw.len());
    for (i, byte) in raw.iter().enumerate() {
        if *byte != b'\r' || raw.get(i + 1) != Some(&b'\n') {
            unix.push(*byte);
        }
    }
    (digest(&unix) == expected).then_some(unix)
}

/// Append files that the project includes although Git ignores them.
fn included(root: &Path, scope: &Scope, out: &mut Vec<u8>, cancel: &AtomicBool) -> Result<()> {
    let mut pending = vec![String::new()];
    while let Some(directory) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let Ok(entries) = fs::read_dir(root.join(&directory)) else {
            continue;
        };
        for entry in entries {
            let entry = entry.map_err(|e| io("include", e))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if EXCLUDED.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let path = if directory.is_empty() {
                name
            } else {
                format!("{directory}/{name}")
            };
            let kind = entry.file_type().map_err(|e| io("include", e))?;
            if kind.is_dir() {
                // A nested repository is a checkout of its own.
                if !scope.prunes(&path) && !entry.path().join(".git").exists() {
                    pending.push(path);
                }
            } else if kind.is_file() && scope.includes(&path) {
                out.extend(path.as_bytes());
                out.push(0);
            }
        }
    }
    Ok(())
}

/// Digests from earlier scans, trusted while the mark of the file stays the same.
#[derive(Default)]
pub struct Seen {
    files: HashMap<String, (Mark, String)>,
    /// How many of them `save` has not written.
    unsaved: usize,
    /// Directories that Lake builds, from the last scan.
    pub packages: BTreeSet<String>,
    /// Files in which a build can name libraries, also from the last scan.
    pub builds: BTreeSet<String>,
    listed: Option<Listed>,
}

/// What Git listed in the last scan, and what came of it.
struct Listed {
    stdout: Vec<u8>,
    links: HashSet<Vec<u8>>,
    ignore: Vec<u8>,
    project: Project,
    names: Vec<String>,
    packages: BTreeSet<String>,
    builds: BTreeSet<String>,
}

impl Seen {
    /// Go on with another base. A digest depends on the file and its base digest.
    pub fn rebase(&mut self, old: &Inventory, new: &Inventory) {
        self.files.retain(|path, _| old.get(path) == new.get(path));
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether many files were read that the next process should not read again.
    pub fn is_worth_saving(&self) -> bool {
        self.unsaved >= 256
    }

    /// Write the digests for another process. `base` is that of the scans.
    pub fn save(&mut self, path: &Path, base: &Inventory) -> Result<()> {
        self.unsaved = 0;
        let mut out = Vec::from(SAVED);
        out.extend(identity(base));
        for (name, (mark, digest)) in &self.files {
            // Whether these are source depends on the settings of the project.
            if doubtful(name, &Project::default()) || digest.len() != 64 {
                continue;
            }
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(mark.iter().flat_map(|n| n.to_le_bytes()));
            out.extend(digest.as_bytes());
        }
        out.extend(Sha256::digest(&out));
        let part = path.with_extension(format!("{}.part", std::process::id()));
        let saved = fs::write(&part, out).and_then(|()| fs::rename(&part, path));
        saved.map_err(|e| {
            let _ = fs::remove_file(&part);
            io("times of files", e)
        })
    }

    /// Read what `save` wrote. Nothing is known if that is damaged or missing.
    pub fn load(path: &Path, base: &Inventory) -> Self {
        let files = fs::read(path).ok().and_then(|all| read(&all, base));
        Self {
            files: files.unwrap_or_default(),
            ..Self::default()
        }
    }
}

/// The start of a file that `Seen::save` writes.
const SAVED: [u8; 16] = *b"freecg seen 1\n\0\0";

fn identity(base: &Inventory) -> [u8; 32] {
    let mut all = Sha256::new();
    for (path, digest) in base {
        all.update(path);
        all.update([0]);
        all.update(digest);
        all.update([0]);
    }
    all.finalize().into()
}

fn read(all: &[u8], base: &Inventory) -> Option<HashMap<String, (Mark, String)>> {
    let (body, sum) = all.split_last_chunk::<32>()?;
    if Sha256::digest(body)[..] != sum[..] {
        return None;
    }
    let (own, mut rest) = body.strip_prefix(&SAVED)?.split_first_chunk::<32>()?;
    let same = *own == identity(base);
    let mut files = HashMap::new();
    while !rest.is_empty() {
        let (len, after) = rest.split_first_chunk()?;
        let (name, after) = after.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        let (numbers, after) = after.split_first_chunk::<48>()?;
        let (digest, after) = after.split_first_chunk::<64>()?;
        rest = after;
        let name = std::str::from_utf8(name).ok()?;
        let digest = std::str::from_utf8(digest).ok()?;
        // With another base the line endings can count in another way, but not for a file
        // that is equal to it.
        if same || base.get(name).is_some_and(|own| own == digest) {
            let mut mark = Mark::default();
            for (n, bytes) in mark.iter_mut().zip(numbers.as_chunks().0) {
                *n = i64::from_le_bytes(*bytes);
            }
            files.insert(name.to_owned(), (mark, digest.to_owned()));
        }
    }
    Some(files)
}

/// Scan the supported source slice of the worktree identified by
/// `git` and return path-to-SHA256 inventory. Read-only apart from running
/// `git ls-files`; cooperatively cancellable via `cancel`.
pub fn scan(git: &GitIdentity, cancel: &AtomicBool) -> Result<Inventory> {
    scan_against(
        git,
        &Project::default(),
        &Inventory::new(),
        &mut Seen::default(),
        cancel,
    )
}

/// Whether the mark of a file identifies its content from now on.
enum Stamp {
    /// They did before, and nothing was read.
    Same,
    Settled(Mark),
    Recent,
}

/// The digests of those files that exist and are not too large.
fn examine(
    root: &Path,
    project: &Project,
    names: &[String],
    base: &Inventory,
    seen: &HashMap<String, (Mark, String)>,
    cancel: &AtomicBool,
) -> Result<Vec<(String, String, Stamp)>> {
    let mut checked = HashSet::new();
    let mut found = Vec::with_capacity(names.len());
    for name in names {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        // The folder of a submodule is listed like a file.
        if unsure(name) && root.join(name).is_dir() {
            continue;
        }
        let Some((full, meta)) = locate(root, name, &mut checked)? else {
            continue;
        };
        if meta.len() > MAX_FILE_SIZE {
            continue;
        }
        let own = mark(&meta);
        if let Some((mark, digest)) = seen.get(name) {
            if *mark == own {
                found.push((name.clone(), digest.clone(), Stamp::Same));
                continue;
            }
        }
        if doubtful(name, project) && !begins(name, &full) {
            continue;
        }
        let read = SystemTime::now();
        let bytes = match fs::read(&full) {
            Ok(bytes) => bytes,
            // Deleted since it was listed.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(io("source", e)),
        };
        let mut digest = format!("{:x}", Sha256::digest(&bytes));
        if let Some(expected) = base.get(name).filter(|e| **e != digest) {
            if matching(bytes, expected).is_some() {
                digest.clone_from(expected);
            }
        }
        let stamp = if settled(&meta, read) {
            Stamp::Settled(own)
        } else {
            Stamp::Recent
        };
        found.push((name.clone(), digest, stamp));
    }
    Ok(found)
}

/// `examine` on several threads.
fn examine_all(
    root: &Path,
    project: &Project,
    names: &[String],
    base: &Inventory,
    seen: &HashMap<String, (Mark, String)>,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<(String, String, Stamp)>>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    // Neighbours share directories, which each thread checks once.
    let size = names.len().div_ceil(threads).max(64);
    std::thread::scope(|scope| {
        let work = |names| examine(root, project, names, base, seen, cancel);
        let mut parts = names.chunks(size);
        let first = parts.next();
        let rest: Vec<_> = parts.map(|part| scope.spawn(move || work(part))).collect();
        let first = first.map(work);
        let rest = rest
            .into_iter()
            .map(|part| part.join().map_err(|_| Error::Corrupt)?);
        first.into_iter().chain(rest).collect()
    })
}

/// As `scan`, but a file that differs from `base` only by CRLF line endings
/// keeps its `base` digest. `seen` must always be used with the same `base`.
pub fn scan_against(
    git: &GitIdentity,
    project: &Project,
    base: &Inventory,
    seen: &mut Seen,
    cancel: &AtomicBool,
) -> Result<Inventory> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let root = &git.checkout_root;
    if !root.is_absolute()
        || root.components().any(|c| {
            !matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
    {
        return Err(Error::Unsupported);
    }
    let known = &seen.files;
    let last = seen.listed.take();
    // A new list, or none if it is the last one.
    let (listed, found) = std::thread::scope(|scope| {
        // The list is mostly that of the last scan. Its files are checked while Git runs.
        let early = (last.as_ref()).map(|last| {
            scope.spawn(|| examine_all(root, project, &last.names, base, known, cancel))
        });
        let (mut stdout, links) = ls_files(root, cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let mut checked = HashSet::new();
        let ignore = match locate(root, ".gitignore", &mut checked)? {
            Some((path, _)) => fs::read(path).map_err(|e| io("gitignore", e))?,
            None => Vec::new(),
        };
        let scope = Scope::new(&ignore, project)?;
        if !project.include.is_empty() {
            included(root, &scope, &mut stdout, cancel)?;
        }
        let same = |last: &Listed| {
            last.stdout == stdout
                && last.links == links
                && last.ignore == ignore
                && last.project == *project
        };
        if let Some(early) = early.filter(|_| last.as_ref().is_some_and(same)) {
            let found = early.join().map_err(|_| Error::Corrupt)??;
            return Ok((None, found));
        }
        let mut names = BTreeSet::new();
        let mut packages = BTreeSet::new();
        let mut builds = BTreeSet::new();
        for raw in stdout.split(|b| *b == 0).filter(|raw| !raw.is_empty()) {
            packages.extend(package(raw));
            if links.contains(raw) {
                continue;
            }
            builds.extend(build_file(raw));
            // Git lists a path with merge conflicts once per stage, and
            // `included` can repeat a tracked path.
            if let Some(name) = classify_entry(raw, project)?.filter(|n| !scope.excludes(n)) {
                names.insert(name);
            }
        }
        let names: Vec<_> = names.into_iter().collect();
        let found = examine_all(root, project, &names, base, known, cancel)?;
        let listed = Listed {
            stdout,
            links,
            ignore,
            project: project.clone(),
            names,
            packages,
            builds,
        };
        Ok((Some(listed), found))
    })?;
    seen.listed = listed.or(last);
    if let Some(listed) = &seen.listed {
        seen.packages.clone_from(&listed.packages);
        seen.builds.clone_from(&listed.builds);
    }
    let mut inventory = Inventory::new();
    for part in found {
        for (name, digest, stamp) in part {
            match stamp {
                Stamp::Same => {}
                Stamp::Settled(mark) => {
                    seen.unsaved += 1;
                    seen.files.insert(name.clone(), (mark, digest.clone()));
                }
                Stamp::Recent => {
                    seen.files.remove(&name);
                }
            }
            inventory.insert(name, digest);
        }
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classified(raw: &str) -> Result<Option<String>> {
        classify_entry(raw.as_bytes(), &Project::default())
    }

    #[test]
    fn accepts_source_slice_extensions_as_slash_paths() {
        assert_eq!(classified("a.ts").unwrap().as_deref(), Some("a.ts"));
        assert_eq!(
            classified("src/app.tsx").unwrap().as_deref(),
            Some("src/app.tsx")
        );
        assert_eq!(
            classified("deep/nested/mod.luau").unwrap().as_deref(),
            Some("deep/nested/mod.luau")
        );
        for (path, expected) in [
            ("Main.lean", "lean"),
            ("lib/a.ex", "elixir"),
            ("mix.exs", "elixir"),
            ("src/A.hs", "haskell"),
            ("a.cabal", "properties"),
            ("run.sh", "bash"),
            ("lisp/a.el", "elisp"),
            ("a.bats", "bash"),
            ("bin/tool", "bash"),
            ("lib/A.pm", "perl"),
            ("t/a.t", "perl"),
            ("app.psgi", "perl"),
            ("build.ps1", "powershell"),
            ("My.PSM1", "powershell"),
            ("My.psd1", "powershell"),
            ("live/terragrunt.hcl", "hcl"),
            ("db/schema.sql", "sql"),
            ("main.erl", "erlang"),
            ("types.hrl", "erlang"),
            ("demo.escript", "erlang"),
            ("test.APP.SRC", "erlang"),
            ("test.app", "erlang"),
            ("Page.cfm", "cfml"),
            ("Table.cfc", "cfml"),
            ("Brush.cfs", "cfscript"),
            ("Ledger.cbl", "cobol"),
            ("Demo.cob", "cobol"),
            ("Test.cobol", "cobol"),
            ("item.cpy", "cobol"),
            ("Canvas.m", "objc"),
            ("Preview.mm", "objc"),
            ("Home.ets", "arkts"),
            ("Module.vb", "vbnet"),
            ("Unit.pas", "pascal"),
            ("App.dpr", "pascal"),
            ("Library.dpk", "pascal"),
            ("Tool.lpr", "pascal"),
            ("unit/Editor.DFM", "pascal"),
            ("Palette.Fmx", "pascal"),
            ("one.py", "python"),
            ("nb/One.ipynb", "python"),
            ("a/index.html", "html"),
            ("old.HTM", "html"),
            ("site.css", "css"),
            ("gui.pyw", "python"),
            ("two.go", "go"),
            ("lib.rs", "rust"),
            ("main.c", "c"),
            ("main.h", "c"),
            ("main.cc", "cpp"),
            ("main.cpp", "cpp"),
            ("main.cxx", "cpp"),
            ("lib.hpp", "cpp"),
            ("lib.hxx", "cpp"),
            ("lib.hh", "cpp"),
            ("lib.inl", "cpp"),
            ("lib.ipp", "cpp"),
            ("lib.tpp", "cpp"),
            ("sum.cu", "cpp"),
            ("sum.cuh", "cpp"),
            ("shade.metal", "cpp"),
            ("App.cs", "csharp"),
            ("App.csproj", "xml"),
            ("App.vbproj", "xml"),
            ("Directory.Build.props", "xml"),
            ("b/Cargo.toml", "properties"),
            ("a/build.gradle", "gradle"),
            ("a/build.gradle.kts", "kotlin"),
            ("gradle/libs.versions.toml", "gradle"),
            ("a.gemspec", "ruby"),
            ("config.ru", "ruby"),
            ("tasks.thor", "ruby"),
            ("calc.kt", "kotlin"),
            ("calc.kts", "kotlin"),
            ("calc.swift", "swift"),
            ("calc.dart", "dart"),
            ("calc.scala", "scala"),
            ("calc.sc", "scala"),
            ("calc.php", "php"),
            ("calc.rb", "ruby"),
            ("calc.lua", "lua"),
            ("calc.R", "r"),
            ("Runner.java", "java"),
            ("x.TS", "typescript"),
            ("a.js", "javascript"),
            ("a.jsx", "jsx"),
            ("b.mjs", "javascript"),
            ("b.cjs", "javascript"),
            ("a.xsjs", "javascript"),
            ("a.xsjslib", "javascript"),
            ("a.mts", "typescript"),
            ("a.cts", "typescript"),
        ] {
            assert_eq!(classified(path).unwrap().as_deref(), Some(path));
            assert_eq!(language(path), Some(expected));
        }
        assert_eq!(language("other.src"), None);
        // Non-ASCII UTF-8 names are valid and kept verbatim.
        assert_eq!(
            classified("src/caf\u{e9}.ts").unwrap().as_deref(),
            Some("src/caf\u{e9}.ts")
        );
    }

    #[test]
    fn skips_excluded_directories_in_any_component() {
        for skipped in [
            ".git/hooks/x.ts",
            "sub/.git/y.tsx",
            ".spannercg/state.ts",
            "sub/.spannercg/z.luau",
            "node_modules/pkg/index.ts",
            "sub/node_modules/w.tsx",
            "sub/node_modules/w.js",
        ] {
            assert_eq!(classified(skipped).unwrap(), None, "{skipped}");
        }
    }

    #[test]
    fn skips_unsupported_extensions_and_extensionless_names() {
        for skipped in [
            ".dfm",
            "Unit.pas.bak",
            "main.rs.bak",
            "README.md",
            "script.js.map",
            "a.tss",
            "Makefile",
            "m4/ltmain.sh",
            ".profile",
            "infra/.terraform.lock.hcl",
            ".ts",
        ] {
            assert_eq!(classified(skipped).unwrap(), None, "{skipped}");
        }
    }

    #[test]
    fn the_first_line_says_whether_a_file_is_a_shell_script() {
        for yes in [
            "#!/bin/sh\n",
            "#! /usr/bin/env bash\necho",
            "#!/bin/bash -e\n",
        ] {
            assert!(script(yes.as_bytes()), "{yes}");
        }
        for no in [
            "",
            "echo a",
            "#!/usr/bin/env python\n# bash\n",
            "#!/bin/sh\n# Guess values\n# Generated by GNU Autoconf 2.69\n",
            "#!/bin/sh\n# install\nscriptversion=2020-11-14.01\n",
        ] {
            assert!(!script(no.as_bytes()), "{no}");
        }
    }

    #[test]
    fn rejects_invalid_paths() {
        for bad in [
            "",
            ".",
            "..",
            "a/../b.ts",
            "/abs/a.ts",
            "a//b.ts",
            "a/./b.ts",
            "a\\b.ts",
            "a:b.ts",
            "C:/x.ts",
        ] {
            assert!(classified(bad).is_err(), "{bad:?}");
        }
        // Invalid UTF-8 bytes are an invalid path, not a lossy conversion.
        assert!(classify_entry(b"caf\xff.ts", &Project::default()).is_err());
    }

    #[test]
    fn matches_committed_content_checked_out_with_crlf() {
        let digest = |b: &[u8]| format!("{:x}", Sha256::digest(b));
        let unix = b"a\nb\rc\n".to_vec();
        let expected = digest(&unix);
        assert_eq!(matching(unix.clone(), &expected), Some(unix.clone()));
        assert_eq!(matching(b"a\r\nb\rc\r\n".to_vec(), &expected), Some(unix));
        assert_eq!(matching(b"a\r\nb\rd\r\n".to_vec(), &expected), None);
        assert_eq!(matching(b"a\nbc\n".to_vec(), &expected), None);
    }

    #[test]
    fn rejects_unsupported_scan_inputs_before_running_git() {
        let key = crate::IdentityKey {
            clone: String::new(),
            commit: "b4f30132ff1c80596efc96154861bfd3c344b17d".into(),
            schema: freecg_contracts::VERSION,
            extraction: String::new(),
            build: String::new(),
        };
        let git = GitIdentity {
            common_dir: PathBuf::from("repo/.git"),
            admin_dir: PathBuf::from("repo/.git"),
            checkout_root: PathBuf::from("relative/repo"),
            head: key.commit.clone(),
            status: crate::Status::Stable,
            key,
        };
        let cancel = AtomicBool::new(false);
        assert!(matches!(scan(&git, &cancel), Err(Error::Unsupported)));
        let cancel = AtomicBool::new(true);
        let git = GitIdentity {
            checkout_root: PathBuf::from("/abs/repo"),
            ..git
        };
        assert!(matches!(scan(&git, &cancel), Err(Error::Cancelled)));
    }
}
