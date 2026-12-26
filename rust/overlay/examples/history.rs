// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What do past commits change that other files see? Every file of a commit counts as one
//! edit. `added` are those that only add declarations, where links of others stay if nothing
//! mentions the names.
//! history REPO [COMMITS]
use freecg_extraction::{
    files::Doc,
    local::Extractor,
    resolve::{
        kept::less,
        script::face::{face, same},
    },
};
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
    let read = |path: &str, text: &str| -> Option<Doc> {
        let facts = Extractor::Recovering.extract_for_resolution(path, language(path)?, text);
        Some(facts.ok()?.into())
    };
    let mut all: BTreeMap<&str, usize> = BTreeMap::new();
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    let log = git(&[
        "log",
        "--no-merges",
        "--no-renames",
        "--diff-filter=M",
        "--raw",
        "--no-abbrev",
        "--format=",
        "-n",
        &count,
    ]);
    for line in log.lines() {
        let Some((head, path)) = line.split_once('\t') else {
            continue;
        };
        let blobs: Vec<&str> = head.split(' ').collect();
        if language(path).is_none() {
            continue;
        }
        let [old, text] = [blobs[2], blobs[3]].map(|blob| git(&["cat-file", "blob", blob]));
        let (Some(old), Some(new)) = (read(path, &old), read(path, &text)) else {
            continue;
        };
        if face(&old, false).is_none() {
            continue;
        }
        let again = |path: &str, edit: &dyn Fn(&str) -> Option<String>| read(path, &edit(&text)?);
        let kind = if same(&old, &new) {
            "unseen"
        } else if less(path, (&old, &new), &again).is_some_and(|(doc, _)| same(&old, &doc)) {
            "added"
        } else {
            let (a, b) = (face(&old, false).unwrap(), face(&new, false));
            let b = b.unwrap_or_default();
            let odd = a.as_object().unwrap().iter();
            let odd: Vec<_> = odd
                .filter(|(key, v)| b[*key] != **v)
                .map(|(k, _)| k)
                .collect();
            *why.entry(odd.join("+")).or_default() += 1;
            if std::env::var_os("SHOW").is_some() {
                println!("{} {} {path}", blobs[2], blobs[3]);
            }
            "seen"
        };
        *all.entry(kind).or_default() += 1;
    }
    println!("{repo}: {all:?}\n  {why:?}");
}
