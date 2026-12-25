// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Git hooks that index a clone after an operation, before anyone asks. A hook starts a
//! process and returns, so that Git never waits.
use crate::{
    cache,
    workspace::{Traversal, Workspace},
};
use freecg_worktrees::{discover, extraction_key};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What Git runs after a commit, a switch, a merge or pull, and a rebase or amend.
const HOOKS: [&str; 4] = ["post-commit", "post-checkout", "post-merge", "post-rewrite"];
const BEGIN: &str = "# freeCG begin, `freecg hooks remove` takes this out";
const END: &str = "# freeCG end";
const SHELL: &str = "#!/bin/sh\n";
const STATE: &str = "freecg-hooks-v1";
/// A rebase or a script runs many operations in a row. Only the last one counts.
const REST: Duration = Duration::from_secs(2);

pub fn run(action: &str, cache: Option<PathBuf>, repo: &Path) -> Result<Value, String> {
    match action {
        "install" => change(repo, Some(&line(cache.as_deref())?)),
        "remove" => change(repo, None),
        "run" => start(cache.as_deref(), repo).map(|()| Value::Null),
        "work" => work(&crate::own(cache)?, repo).map(|()| Value::Null),
        _ => Err(crate::USAGE.into()),
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let out = Command::new("git").current_dir(repo).args(args).output();
    let out = out.map_err(|e| format!("git: {e}"))?;
    let text = String::from_utf8(out.stdout).map_err(|_| "git: a path is not UTF-8")?;
    let text = text.trim_end_matches(['\r', '\n']);
    Ok((out.status.success() && !text.is_empty()).then(|| text.into()))
}

fn quoted(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or("a path is not UTF-8")?;
    let path = path.trim_start_matches(r"\\?\");
    let path = match cfg!(windows) {
        true => path.replace('\\', "/"),
        false => path.into(),
    };
    Ok(format!("'{}'", path.replace('\'', r"'\''")))
}

/// The status of a hook can become that of the Git command, so it is always 0.
fn line(cache: Option<&Path>) -> Result<String, String> {
    let program = env::current_exe().map_err(|e| e.to_string())?;
    let mut line = format!("{} hooks run", quoted(&program)?);
    // Git may run without the variable, for example in an editor.
    if let Some(cache) = crate::cache::chosen(cache.map(Into::into))? {
        line += &format!(" --cache {}", quoted(&crate::own(Some(cache))?)?);
    }
    Ok(line + " </dev/null >/dev/null 2>&1 || :")
}

fn without(text: &str) -> Result<String, String> {
    let Some(begin) = text.find(BEGIN) else {
        return Ok(text.into());
    };
    let end = text[begin..]
        .find(END)
        .ok_or("a hook lacks the freeCG end line")?;
    let rest = &text[begin + end + END.len()..];
    Ok(text[..begin].to_owned() + rest.strip_prefix('\n').unwrap_or(rest))
}

/// Add our line to the hooks of a clone, or take it out. All of them are checked before
/// any is written.
fn change(repo: &Path, line: Option<&str>) -> Result<Value, String> {
    let dir = git(repo, &["rev-parse", "--git-path", "hooks"])?.ok_or("no Git checkout here")?;
    let dir = repo.join(dir);
    if let (Some(line), Some(other)) = (line, git(repo, &["config", "core.hooksPath"])?) {
        return Err(format!(
            "core.hooksPath is set to {other}, so another tool manages the hooks of this clone. \
             Nothing was changed. Add this line to its {} hooks:\n{line}",
            HOOKS.join(", ")
        ));
    }
    let mut writes = Vec::new();
    for hook in HOOKS {
        let path = dir.join(hook);
        let old = match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{hook}: {e}. Nothing was changed")),
        };
        let mut new = without(old.as_deref().unwrap_or(SHELL))?;
        if let Some(line) = line {
            // Before the rest, which can end early or read the input.
            let first = new.find('\n').map_or(new.len(), |at| at + 1);
            let shell = new[..first].trim_end();
            if !shell.starts_with("#!") || !shell.ends_with("sh") {
                return Err(format!(
                    "the {hook} hook is no shell script. Nothing was changed. Run this from it:\n{line}"
                ));
            }
            // Git also calls this one for single files, which move no branch.
            let when = match hook {
                "post-checkout" => "[ \"$3\" = 0 ] || ",
                _ => "",
            };
            if !new[..first].ends_with('\n') {
                new.push('\n');
            }
            let first = new.find('\n').map_or(new.len(), |at| at + 1);
            new.insert_str(first, &format!("{BEGIN}\n{when}{line}\n{END}\n"));
        }
        if old.as_deref() != Some(&new) {
            writes.push((hook, path, old.is_some(), new));
        }
    }
    let mut changed = Vec::new();
    for (hook, path, existed, text) in writes {
        let done = if text == SHELL {
            match existed {
                true => fs::remove_file(&path),
                false => continue,
            }
        } else {
            fs::create_dir_all(&dir).and_then(|()| fs::write(&path, text))
        };
        done.map_err(|e| format!("{hook}: {e}"))?;
        #[cfg(unix)]
        if !existed {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{hook}: {e}"))?;
        }
        changed.push(hook);
    }
    Ok(json!({"hooks": dir.display().to_string(), "changed": changed}))
}

/// Go on in a process of low priority that outlives the hook.
fn start(cache: Option<&Path>, repo: &Path) -> Result<(), String> {
    let program = env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        const IDLE: u32 = 0x40;
        // Without a console at all, each `git` that it starts would open a window.
        const NO_WINDOW: u32 = 0x0800_0000;
        const NEW_GROUP: u32 = 0x200;
        let mut command = Command::new(program);
        command.creation_flags(IDLE | NO_WINDOW | NEW_GROUP);
        command
    };
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("nice");
        command.args(["-n", "19"]).arg(program).process_group(0);
        command
    };
    command.args(["hooks", "work", "--repo"]).arg(repo);
    if let Some(cache) = cache {
        command.arg("--cache").arg(cache);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Index a checkout once its Git operations rest. One process does this for a checkout.
/// The others tell it that there is more and end.
fn work(cache: &Path, repo: &Path) -> Result<(), String> {
    let found = discover(repo, &Value::Null).map_err(|e| format!("Git checkout: {e:?}"))?;
    if !cache::known(cache, &found) {
        return Ok(());
    }
    let state = cache::child(cache, STATE, true)?;
    let name = extraction_key(&json!([found.admin_dir, found.checkout_root]));
    let asked = state.join(format!("{name}.asked"));
    let io = |e: std::io::Error| e.to_string();
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    let time = time.map_or(0, |d| d.as_nanos());
    fs::write(&asked, format!("{time}-{}", process::id())).map_err(io)?;
    let last = || fs::read(&asked).unwrap_or_default();
    let own = File::create(state.join(format!("{name}.lock"))).map_err(io)?;
    let all = File::create(state.join("all.lock")).map_err(io)?;
    loop {
        if own.try_lock().is_err() {
            return Ok(());
        }
        let mut seen = last();
        loop {
            thread::sleep(REST);
            let now = last();
            if now == seen {
                break;
            }
            seen = now;
        }
        // Two large projects at once may not fit into memory.
        all.lock().map_err(io)?;
        let done = Workspace::open(cache, repo, Traversal::Direct, &AtomicBool::new(false));
        all.unlock().map_err(io)?;
        own.unlock().map_err(io)?;
        // Whoever asked before the lock was free has ended.
        if last() == seen {
            return done.map(|_| ());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_lines_are_taken_out() {
        let block = format!("{BEGIN}\nrun\n{END}\n");
        assert_eq!(
            without(&format!("#!/bin/sh\n{block}theirs\n")).unwrap(),
            "#!/bin/sh\ntheirs\n"
        );
        assert_eq!(without("#!/bin/sh\ntheirs").unwrap(), "#!/bin/sh\ntheirs");
        assert!(without(BEGIN).is_err());
    }
}
