// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! How many of the last commits leave what other files see of a script as it is?
//! history REPO [COMMITS]
use freecg_extraction::{local::Extractor, resolve::script::face::face, value::Value};
use freecg_worktrees::inventory::language;
use std::collections::BTreeMap;

fn main() {
    let mut args = std::env::args().skip(1);
    let repo = args.next().expect("REPO");
    let count = args.next().unwrap_or("300".into());
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-C", &repo])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let read = |rev: &str, path: &str| {
        let text = git(&["show", &format!("{rev}:{path}")]);
        let facts = Extractor::Native
            .extract_for_resolution(path, language(path)?, &text)
            .ok()?;
        face(&facts.into(), false)
    };
    let (mut commits, mut kept, mut files, mut same) = (0, 0, 0, 0);
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    let (mut other, mut large) = (0, 0);
    for commit in git(&["log", "--no-merges", "--format=%H", "-n", &count]).lines() {
        let list = git(&["diff-tree", "-r", "--no-commit-id", "--name-status", commit]);
        let list: Vec<_> = list
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, p)| language(p).is_some())
            .collect();
        if list.is_empty() {
            continue;
        }
        let script = |p: &str| {
            [".ts", ".tsx", ".js", ".jsx"]
                .iter()
                .any(|end| p.ends_with(end))
        };
        if list
            .iter()
            .any(|(status, path)| *status != "M" || !script(path))
        {
            other += 1;
            continue;
        }
        if list.len() > 5 {
            large += 1;
            continue;
        }
        commits += 1;
        let mut all = true;
        for (_, path) in list {
            files += 1;
            let (Some(a), Some(b)) = (read(&format!("{commit}^"), path), read(commit, path)) else {
                all = false;
                continue;
            };
            if a == b {
                same += 1;
                continue;
            }
            all = false;
            let keys = ["nodes", "sites", "decls", "rows", "top", "rest"];
            let odd: Vec<_> = keys
                .iter()
                .filter(|key| Value::ne(&a[**key], &b[**key]))
                .copied()
                .collect();
            *why.entry(odd.join("+")).or_default() += 1;
        }
        kept += usize::from(all);
    }
    println!("{repo}: {commits} commits that change one to five scripts, {kept} keep all links of others. {same} of {files} files keep their face. {large} larger and {other} other commits.");
    println!("  {why:?}");
}
