//! Goal 05 inventory: hash the explicit native source slice of a
//! worktree.
//!
//! The slice is enumerated with `git ls-files -z --cached --others
//! --exclude-standard`, invoked directly (never through a shell) from the
//! checkout root. `-z` emits raw NUL-separated paths without quoting, so
//! output bytes map one-to-one onto repository paths.
//!
//! Only files selected by `language` are kept. Entries below `.git`,
//! `.spannercg` or `node_modules` (in any component) are excluded. Tracked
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

use super::io;
use crate::cache::Inventory;
use crate::GitIdentity;
use freecg_contracts::{Error, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// Directory names excluded from the slice in any path component.
const EXCLUDED: [&str; 3] = [".git", ".spannercg", "node_modules"];

fn command(root: &Path) -> Command {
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

/// Read the exact committed source bytes, even from a dirty worktree.
/// Read one blob at a time and release the Git process on every exit path.
pub fn committed(
    git: &GitIdentity,
    cancel: &AtomicBool,
    mut consume: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    if git.status != crate::Status::Stable
        || !matches!(git.head.len(), 40 | 64)
        || !git.head.bytes().all(|b| b.is_ascii_hexdigit())
        || git.key.commit != git.head
    {
        return Err(Error::WrongView);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let output = command(&git.checkout_root)
        .args(["ls-tree", "-r", "-z", &git.head])
        .output()
        .map_err(|e| io("git ls-tree", e))?;
    if !output.status.success() {
        return Err(Error::WrongView);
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
        for entry in output.stdout.split(|&c| c == 0).filter(|e| !e.is_empty()) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let split = entry
                .iter()
                .position(|b| *b == b'\t')
                .ok_or(Error::Corrupt)?;
            let Some(path) = classify_entry(&entry[split + 1..])? else {
                continue;
            };
            let header = std::str::from_utf8(&entry[..split]).map_err(|_| Error::Corrupt)?;
            let mut parts = header.split(' ');
            if !matches!(parts.next(), Some("100644" | "100755")) || parts.next() != Some("blob") {
                return Err(Error::Unsupported);
            }
            let id = parts.next().ok_or(Error::Corrupt)?;
            if id.len() != git.head.len() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::Corrupt);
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
            if size > 64 * 1024 * 1024 {
                return Err(Error::Unsupported);
            }
            let mut raw = vec![0; size + 1];
            blobs.read_exact(&mut raw).map_err(|e| io("blob", e))?;
            if raw.pop() != Some(b'\n') {
                return Err(Error::Corrupt);
            }
            consume(&path, &raw)?;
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
fn ls_files(root: &Path, cancel: &AtomicBool) -> Result<Vec<u8>> {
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
    Ok(output.stdout)
}

/// Shared classification for committed blobs, dirty files and overlay decoding.
/// Keep this list aligned with the supported subset of src/extraction/grammars.ts.
pub fn language(path: &str) -> Option<&'static str> {
    match Path::new(path).extension()?.to_str()? {
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" | "xsjs" | "xsjslib" => Some("javascript"),
        "jsx" => Some("jsx"),
        "luau" => Some("luau"),
        "py" | "pyw" => Some("python"),
        "go" => Some("go"),
        "rs" => Some("rust"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => Some("cpp"),
        "cs" => Some("csharp"),
        "kt" | "kts" => Some("kotlin"),
        "swift" => Some("swift"),
        "dart" => Some("dart"),
        "scala" | "sc" => Some("scala"),
        "php" | "module" | "install" | "theme" | "inc" => Some("php"),
        "rb" | "rake" => Some("ruby"),
        "r" | "R" => Some("r"),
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
        "tf" | "tfvars" | "tofu" => Some("terraform"),
        "twig" => Some("twig"),
        ext if ["dfm", "fmx", "pas", "dpr", "dpk", "lpr"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s)) =>
        {
            Some("pascal")
        }
        "xml" => Some("xml"),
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
        _ => None,
    }
}

/// Classify one raw NUL-separated `ls-files` entry.
///
/// `Ok(Some(name))` includes the entry as a deterministic slash path,
/// `Ok(None)` skips it (excluded directory or unsupported extension), and
/// `Err` rejects it (invalid path).
fn classify_entry(raw: &[u8]) -> Result<Option<String>> {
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
    Ok(language(&name).map(|_| name))
}

/// Resolve `name` under `root`, rejecting a symlink or a Windows junction
/// (reparse point) in every component. `Ok(None)` means a tracked file
/// deleted from the working tree. A non-regular final entry (for example a
/// gitlink directory) is an unsupported input.
fn locate(root: &Path, name: &str) -> Result<Option<PathBuf>> {
    let mut full = root.to_path_buf();
    let mut meta = None;
    for part in name.split('/') {
        full.push(part);
        let m = match full.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io("inventory", e)),
        };
        if m.is_symlink() {
            return Err(Error::Corrupt);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return Err(Error::Corrupt);
            }
        }
        meta = Some(m);
    }
    if !meta.ok_or(Error::Unsupported)?.is_file() {
        return Err(Error::Unsupported);
    }
    Ok(Some(full))
}

/// Scan the supported source slice of the worktree identified by
/// `git` and return path-to-SHA256 inventory. Read-only apart from running
/// `git ls-files`; cooperatively cancellable via `cancel`.
pub fn scan(git: &GitIdentity, cancel: &AtomicBool) -> Result<Inventory> {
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
    let stdout = ls_files(root, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let mut inventory = Inventory::new();
    for raw in stdout.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let Some(name) = classify_entry(raw)? else {
            continue;
        };
        let Some(full) = locate(root, &name)? else {
            continue;
        };
        let bytes = fs::read(&full).map_err(|e| io("source", e))?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if inventory.insert(name, digest).is_some() {
            return Err(Error::Corrupt);
        }
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classified(raw: &str) -> Result<Option<String>> {
        classify_entry(raw.as_bytes())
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
            ("App.cs", "csharp"),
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
            ".ts",
            "x.TS",
        ] {
            assert_eq!(classified(skipped).unwrap(), None, "{skipped}");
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
            "a/",
            "a\\b.ts",
            "a:b.ts",
            "C:/x.ts",
        ] {
            assert!(classified(bad).is_err(), "{bad:?}");
        }
        // Invalid UTF-8 bytes are an invalid path, not a lossy conversion.
        assert!(classify_entry(b"caf\xff.ts").is_err());
    }

    #[test]
    fn rejects_unsupported_scan_inputs_before_running_git() {
        let key = crate::IdentityKey {
            clone: String::new(),
            commit: "b4f30132ff1c80596efc96154861bfd3c344b17d".into(),
            schema: freecg_contracts::VERSION,
            extraction: String::new(),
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
