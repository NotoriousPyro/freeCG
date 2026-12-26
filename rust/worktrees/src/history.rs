// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What earlier commits said and which files they changed. Read-only.
use crate::{inventory::command, io, validate_sha};
use freecg_contracts::{Error, Result};
use std::{path::Path, process::Stdio};

/// Later commits say more about the code of today, and more of them add little.
const MOST: &str = "--max-count=4000";
/// A commit that changes more files says little about each.
const FILES: usize = 20;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Commit {
    pub message: String,
    pub files: Vec<String>,
}

/// The commits up to `head`, newest first. Merges and commits of many files are left
/// out. A shallow clone gives what it has. Nothing is downloaded.
pub fn commits(root: &Path, head: &str) -> Result<Vec<Commit>> {
    let output = command(root)
        .args(["-c", "core.quotepath=off", "log", MOST])
        .args(["--no-merges", "--no-renames", "--no-ext-diff"])
        .args(["--no-show-signature", "--no-color", "--encoding=UTF-8"])
        .args(["--name-only", "--format=%x01%x02%B%x03"])
        .args([&validate_sha(head)?, "--"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| io("git log", e))?;
    if !output.status.success() {
        return Err(Error::Storage("git log failed".into()));
    }
    Ok(parse(&String::from_utf8_lossy(&output.stdout)))
}

fn parse(log: &str) -> Vec<Commit> {
    let commit = |text: &str| {
        let (message, files) = text.rsplit_once('\x03')?;
        let files: Vec<String> = (files.lines().filter(|l| !l.is_empty()))
            .map(str::to_owned)
            .collect();
        // Lines such as "Co-authored-by: ..." name people and not code.
        let own = |line: &&str| match line.split_once(": ") {
            Some((key, _)) => !(key.to_ascii_lowercase().ends_with("-by") && !key.contains(' ')),
            None => true,
        };
        let message: Vec<&str> = message.lines().filter(own).collect();
        (1..=FILES).contains(&files.len()).then(|| Commit {
            message: message.join("\n"),
            files,
        })
    };
    log.split("\x01\x02").skip(1).filter_map(commit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_messages_and_files() {
        let many = "f\n".repeat(FILES + 1);
        let log = format!(
            "\x01\x02Fix the crash\n\nIt was late.\nCo-Authored-By: A <a@b.c>\n\x03\n\na/ö b.rs\nc.rs\n\
             \x01\x02Empty\n\x03\n\x01\x02Move all\n\x03\n{many}"
        );
        assert_eq!(
            parse(&log),
            [Commit {
                message: "Fix the crash\n\nIt was late.".into(),
                files: vec!["a/ö b.rs".into(), "c.rs".into()],
            }]
        );
    }
}
