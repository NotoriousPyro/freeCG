// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Apply random edits to a checkout and its linked worktree. After every step
//! the graph of the running process must equal a fresh index of a commit with
//! the same content: nodes, edges, metadata, order, files and warnings.
use freecg_contracts::{Direction, Error};
use freecg_overlay::checkout::{committed, config, Checkout, Extractor, Snapshot};
use freecg_worktrees::{discover, inventory::Project};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

static LIVE: AtomicBool = AtomicBool::new(false);
const EXTRACTOR: Extractor = Extractor::Recovering;

/// SplitMix64, so that a seed means the same edits everywhere.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
    fn of<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        items.get(self.below(items.len()))
    }
    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
}

pub fn git(root: &Path, args: &[&str], index: Option<&Path>) -> String {
    let mut command = Command::new("git");
    command.current_dir(root).args([
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.safecrlf=false",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "gc.auto=0",
    ]);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = command.args(args).output().expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// One checkout as a running server holds it.
struct Side {
    root: PathBuf,
    cache: PathBuf,
    staging: PathBuf,
    project: Project,
    checkout: Checkout,
    snapshot: Snapshot,
    /// Files with broken syntax, and what they were.
    broken: Vec<(String, Vec<u8>)>,
    /// How often HEAD moved and the open baseline still served.
    followed: usize,
    /// Projects of so many files are linked in part.
    large: Option<usize>,
    /// How often that was possible.
    partial: usize,
}

fn backup(staging: &Path) -> PathBuf {
    let path = staging.join("backup.db");
    let _ = fs::remove_file(&path);
    path
}

fn open(
    cache: &Path,
    staging: &Path,
    root: &Path,
    large: Option<usize>,
) -> (Project, Checkout, Snapshot) {
    let project = Project::load(root);
    let config = config(&EXTRACTOR, &project);
    let (own, extractor) = (project.clone(), EXTRACTOR);
    let backup = backup(staging);
    let found = Checkout::attach(cache, root, &backup, &config, &LIVE, extractor, own);
    let (mut checkout, _) = found.expect("attach");
    if let Some(files) = large {
        checkout = checkout.with_large(files);
    }
    let snapshot = checkout.sync(&LIVE).expect("sync");
    (project, checkout, snapshot)
}

impl Side {
    fn new(cache: &Path, staging: &Path, root: &Path, large: Option<usize>) -> Self {
        fs::create_dir_all(staging).unwrap();
        let (project, checkout, snapshot) = open(cache, staging, root, large);
        Self {
            root: root.into(),
            cache: cache.into(),
            staging: staging.into(),
            project,
            checkout,
            snapshot,
            broken: Vec::new(),
            followed: 0,
            large,
            partial: 0,
        }
    }

    fn restart(&mut self) {
        let (project, checkout, snapshot) =
            open(&self.cache, &self.staging, &self.root, self.large);
        (self.project, self.checkout, self.snapshot) = (project, checkout, snapshot);
    }

    /// As `Workspace::refresh` of the command line.
    fn refresh(&mut self) {
        if Project::load(&self.root) != self.project {
            return self.restart();
        }
        match self.checkout.refresh(&self.snapshot, &LIVE) {
            Ok(None) => {}
            Ok(Some(snapshot)) => self.snapshot = snapshot,
            Err(Error::WrongView) if self.checkout.follow(&LIVE).expect("follow") => {
                self.snapshot = self.checkout.sync(&LIVE).expect("sync");
                self.followed += 1;
            }
            Err(Error::WrongView) => self.restart(),
            Err(e) => panic!("refresh: {e:?}"),
        }
    }

    /// The state of the checkout as a commit on no branch.
    fn commit(&self) -> String {
        let index = self.staging.join("index");
        let _ = fs::remove_file(&index);
        git(&self.root, &["read-tree", "HEAD"], Some(&index));
        git(&self.root, &["add", "-A"], Some(&index));
        let tree = git(&self.root, &["write-tree"], Some(&index));
        git(
            &self.root,
            &["commit-tree", "-m", "state", "-p", "HEAD", &tree],
            None,
        )
    }

    fn check(&self, snapshot: &Snapshot, fresh_cache: &Path) -> Result<(), String> {
        let sha = self.commit();
        if snapshot.libraries > 0 {
            return self.check_with_jars(snapshot, &sha, fresh_cache);
        }
        let config = config(&EXTRACTOR, &self.project);
        let identity = discover(&self.root, &config).and_then(|git| git.at(&sha));
        let identity = identity.expect("identity");
        assert_eq!(Project::committed(&identity).unwrap(), self.project);
        fs::create_dir_all(fresh_cache).unwrap();
        let backup = backup(&self.staging);
        let fresh = committed(
            fresh_cache,
            &identity,
            &backup,
            &config,
            &LIVE,
            EXTRACTOR,
            self.project.clone(),
        );
        let fresh = fresh.expect("fresh index");
        let entries = fs::read_dir(fresh_cache).unwrap().flatten();
        for name in entries.map(|e| e.file_name().to_string_lossy().into_owned()) {
            assert!(!name.starts_with("commit-"), "{name} is not a full build");
        }
        let result = compare(snapshot, &fresh);
        drop(fresh);
        forget(fresh_cache);
        result
    }

    /// The view of a commit uses no library jars, so this needs a checkout of it.
    fn check_with_jars(
        &self,
        snapshot: &Snapshot,
        sha: &str,
        fresh_cache: &Path,
    ) -> Result<(), String> {
        let root = self.staging.join("fresh");
        let path = root.to_str().unwrap();
        git(
            &self.root,
            &["worktree", "add", "-q", "--detach", path, sha],
            None,
        );
        fs::create_dir_all(fresh_cache).unwrap();
        let (_, checkout, fresh) = open(fresh_cache, &self.staging, &root, None);
        assert!(fresh.changed.is_empty(), "not a full build");
        let result = compare(snapshot, &fresh);
        drop((checkout, fresh));
        forget(fresh_cache);
        git(&self.root, &["worktree", "remove", "--force", path], None);
        result
    }
}

/// Keep the decoded files. The graph itself must be new every time.
fn forget(fresh_cache: &Path) {
    for entry in fs::read_dir(fresh_cache).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("freecg-v1-")
        {
            let path = entry.path();
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        }
    }
}

fn compare(own: &Snapshot, fresh: &Snapshot) -> Result<(), String> {
    fn same<T: PartialEq + std::fmt::Debug>(what: &str, a: &T, b: &T) -> Result<(), String> {
        if a == b {
            return Ok(());
        }
        let short = |v: &T| format!("{v:?}").chars().take(1500).collect::<String>();
        Err(format!("{what}\n own   {}\n fresh {}", short(a), short(b)))
    }
    same("files", &own.files, &fresh.files)?;
    same("warnings", &own.degraded, &fresh.degraded)?;
    let ids = fresh.ids(&LIVE).unwrap();
    let have = own.ids(&LIVE).unwrap();
    if have != ids {
        let missing: Vec<_> = ids.iter().filter(|id| !have.contains(id)).take(5).collect();
        let extra: Vec<_> = have.iter().filter(|id| !ids.contains(id)).take(5).collect();
        return Err(format!("ids: missing {missing:?} extra {extra:?}"));
    }
    let (a, b) = (own.reader(), fresh.reader());
    for batch in ids.chunks(512) {
        let nodes = [a, b].map(|r| r.nodes(batch, &LIVE).unwrap());
        for (x, y) in nodes[0].iter().zip(&nodes[1]) {
            same("node", x, y)?;
        }
        for direction in [Direction::Incoming, Direction::Outgoing] {
            let lists = [a, b].map(|r| r.edges(batch, direction, &LIVE).unwrap());
            for (id, (x, y)) in batch.iter().zip(lists[0].iter().zip(&lists[1])) {
                same(&format!("{direction:?} edges of {id}"), x, y)?;
            }
        }
    }
    Ok(())
}

struct Patterns {
    declaration: Regex,
    import: Regex,
    base: Regex,
    call: Regex,
    of_type: Regex,
}

impl Patterns {
    fn new() -> Self {
        let regex = |text| Regex::new(text).unwrap();
        Self {
            declaration: regex(
                r"\b(?:fn|func|def|function|class|interface|struct|trait|enum|type|object|module|void|theorem|lemma|abbrev|structure|inductive|int|public [\w<>\[\]]+|const)\s+([A-Za-z_]\w{2,})",
            ),
            import: regex(
                r"^\s*(?:import|from|use|using|require|require_relative|include|#include|const \w+ = require|mod|pub use|export \{|export \*|part)\b.*",
            ),
            base: regex(
                r"\b(?:class|interface|struct|trait|impl|object)\s+\w+(?:<[^>\n]*>)?\s*(?:\(|<|:|extends|implements|for|with)\s*(\w{3,})",
            ),
            call: regex(r"\w+\s*\("),
            of_type: regex(r"\b([A-Z][a-z]\w{2,})\b"),
        }
    }
}

pub const KINDS: [&str; 19] = [
    "body", "rename", "add", "new-file", "delete", "move", "import", "base", "break", "repair",
    "settings", "branch", "commit", "revert", "named", "comment", "change", "drop", "type",
];

/// Everything an edit needs to know.
struct Editor<'a> {
    random: &'a mut Random,
    patterns: &'a Patterns,
    branches: &'a [String],
}

impl Editor<'_> {
    fn file(&mut self, side: &Side) -> Option<(String, String)> {
        let files: Vec<_> = side.snapshot.files.keys().collect();
        for _ in 0..20 {
            let name = *self.random.of(&files)?;
            // Big files take long to break and say no more than others.
            let text = fs::read_to_string(side.root.join(name)).unwrap_or_default();
            if (1..200_000).contains(&text.len()) {
                return Some((name.clone(), text));
            }
        }
        None
    }

    /// A random match of a pattern in some file.
    fn site(&mut self, side: &Side, pattern: &Regex) -> Option<(String, String, Vec<String>)> {
        for _ in 0..12 {
            let (name, text) = self.file(side)?;
            let found: Vec<Vec<String>> = text
                .lines()
                .filter_map(|line| pattern.captures(line))
                .map(|c| c.iter().flatten().map(|m| m.as_str().into()).collect())
                .collect();
            if let Some(found) = self.random.of(&found) {
                return Some((name, text, found.clone()));
            }
        }
        None
    }

    /// Returns whether anything was done.
    fn apply(&mut self, side: &mut Side, kind: &str) -> Option<()> {
        let patterns = self.patterns;
        let write = |root: &Path, name: &str, text: &str| {
            let path = root.join(name.trim_start_matches('/'));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        match kind {
            "body" => {
                let (name, text) = self.file(side)?;
                let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
                let calls: Vec<_> = (0..lines.len())
                    .filter(|i| patterns.call.is_match(lines[*i]) && lines[*i].ends_with('\n'))
                    .collect();
                let at = *self.random.of(&calls)?;
                match self.random.below(4) {
                    0 => lines.insert(at, "\n"),
                    1 => drop(lines.remove(at)),
                    _ => lines.insert(at, lines[at]),
                }
                write(&side.root, &name, &lines.concat());
            }
            // Another parameter or type, or another name in the declaration alone.
            "change" => {
                let (name, text) = self.file(side)?;
                let mut lines: Vec<String> =
                    text.split_inclusive('\n').map(str::to_owned).collect();
                let sites = (0..lines.len()).filter(|i| patterns.declaration.is_match(&lines[*i]));
                let at = *self.random.of(&sites.collect::<Vec<_>>())?;
                let old = patterns.declaration.captures(&lines[at])?.get(1)?;
                let (start, end) = (old.start(), old.end());
                let line = lines[at].clone();
                lines[at] = match (line.find("()"), self.random.below(3)) {
                    (Some(place), 0) => format!("{}(more){}", &line[..place], &line[place + 2..]),
                    (None, 0) if line.contains('(') => line.replacen('(', "(more, ", 1),
                    _ => {
                        let number = self.random.below(9);
                        format!(
                            "{}{}Other{number}{}",
                            &line[..start],
                            &line[start..end],
                            &line[end..]
                        )
                    }
                };
                write(&side.root, &name, &lines.concat());
            }
            // A declaration without what comes after it.
            "drop" => {
                let (name, text) = self.file(side)?;
                let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
                let sites = (0..lines.len()).filter(|i| patterns.declaration.is_match(lines[*i]));
                let start = *self.random.of(&sites.collect::<Vec<_>>())?;
                let indent = |l: &str| l.len() - l.trim_start().len();
                let own = indent(lines[start]);
                let next = (start + 1..lines.len())
                    .find(|i| !lines[*i].trim().is_empty() && indent(lines[*i]) <= own);
                let mut end = next.unwrap_or(lines.len());
                if next.is_some_and(|i| lines[i].trim_start().starts_with(['}', ')'])) {
                    end += 1;
                }
                lines.drain(start..end);
                write(&side.root, &name, &lines.concat());
            }
            // Above a declaration, or more of a comment that is there.
            "comment" => {
                let (name, text) = self.file(side)?;
                let mut lines: Vec<String> =
                    text.split_inclusive('\n').map(str::to_owned).collect();
                let sites = (0..lines.len()).filter(|i| patterns.declaration.is_match(&lines[*i]));
                let at = *self.random.of(&sites.collect::<Vec<_>>())?;
                let hash = [".py", ".rb", ".gd", ".sh"]
                    .iter()
                    .any(|end| name.ends_with(end));
                let old = at.checked_sub(1).map(|i| lines[i].trim_start().to_owned());
                let mark = if hash { "#" } else { "//" };
                if old.is_some_and(|old| old.starts_with(mark)) {
                    let line = lines[at - 1].trim_end().to_owned();
                    lines[at - 1] = format!("{line} More of it.\n");
                } else {
                    let own = &lines[at];
                    let indent = &own[..own.len() - own.trim_start().len()];
                    let new = match self.random.below(3) {
                        _ if hash => format!("{indent}# New words.\n"),
                        0 => format!("{indent}/// New words.\n"),
                        1 => format!("{indent}// New words.\n"),
                        _ => format!("{indent}/** New words. */\n"),
                    };
                    lines.insert(at, new);
                }
                write(&side.root, &name, &lines.concat());
            }
            // One place names another type. It can be in code or in a comment.
            "type" => {
                let (name, text) = self.file(side)?;
                let places: Vec<_> = patterns.of_type.find_iter(&text).collect();
                let old = self.random.of(&places)?.range();
                let new = match self.site(side, &patterns.of_type) {
                    Some((_, _, other)) if self.random.chance(2) => other.last()?.clone(),
                    _ => self.random.of(&places)?.as_str().to_owned(),
                };
                let text = format!("{}{new}{}", &text[..old.start], &text[old.end..]);
                write(&side.root, &name, &text);
            }
            "rename" => {
                let (name, text, found) = self.site(side, &patterns.declaration)?;
                let old = found.last()?;
                // Half of the time the new name exists somewhere already.
                let new = match self.site(side, &patterns.declaration) {
                    Some((_, _, other)) if self.random.chance(2) => other.last()?.clone(),
                    _ => format!("{old}Renamed{}", self.random.below(9)),
                };
                let word = Regex::new(&format!(r"\b{old}\b")).unwrap();
                let limit = if self.random.chance(2) { 1 } else { 0 };
                let text = word.replacen(&text, limit, new.as_str());
                write(&side.root, &name, &text);
            }
            "add" => {
                let (name, text) = self.file(side)?;
                let extension = |p: &str| p.rsplit('.').next().unwrap_or_default().to_owned();
                let (_, other) = (0..30)
                    .filter_map(|_| self.file(side))
                    .find(|(other, _)| extension(other) == extension(&name))?;
                let lines: Vec<_> = other.split_inclusive('\n').collect();
                let starts: Vec<_> = (0..lines.len())
                    .filter(|i| patterns.declaration.is_match(lines[*i]))
                    .collect();
                let start = *self.random.of(&starts)?;
                let indent = |l: &str| l.len() - l.trim_start().len();
                let end = (start + 1..lines.len())
                    .find(|i| {
                        !lines[*i].trim().is_empty() && indent(lines[*i]) <= indent(lines[start])
                    })
                    .unwrap_or(lines.len());
                let end = (end + 1).min(lines.len());
                let glue = if text.ends_with('\n') { "" } else { "\n" };
                let mut added = lines[start..end].concat();
                // Names that no other file has, most of the time.
                if !self.random.chance(3) {
                    let found = lines[start..end].iter();
                    let found = found.filter_map(|line| patterns.declaration.captures(line));
                    let names: BTreeSet<String> = found.map(|c| c[1].into()).collect();
                    for old in names {
                        let new = format!("{old}Fresh{}", self.random.below(500));
                        let word = Regex::new(&format!(r"\b{old}\b")).unwrap();
                        added = word.replace_all(&added, new.as_str()).into_owned();
                    }
                }
                let mut own: Vec<&str> = text.split_inclusive('\n').collect();
                let places = (0..own.len()).filter(|i| {
                    let line = own[*i];
                    patterns.declaration.is_match(line) && indent(line) == indent(lines[start])
                });
                let places: Vec<usize> = places.collect();
                let place = self.random.of(&places).copied();
                match place.filter(|_| self.random.chance(2)) {
                    Some(at) => {
                        own.insert(at, &added);
                        write(&side.root, &name, &own.concat());
                    }
                    None => write(&side.root, &name, &format!("{text}{glue}{added}\n")),
                }
            }
            "new-file" => {
                let (name, text) = self.file(side)?;
                let (folder, _) = self.file(side)?;
                let folder = folder.rsplit_once('/').map_or("", |(d, _)| d);
                let base = name.rsplit('/').next()?;
                let number = self.random.below(5);
                write(&side.root, &format!("{folder}/n{number}{base}"), &text);
            }
            // A file together with others that name it.
            "named" => {
                let (name, text) = self.file(side)?;
                let base = name.rsplit('/').next()?;
                let number = self.random.below(4);
                let target = match self.random.below(3) {
                    0 => name.clone(),
                    _ => format!("named/n{number}{base}"),
                };
                match self.random.below(4) {
                    0 => drop(fs::remove_file(side.root.join(&target))),
                    _ => write(&side.root, &target, &text),
                }
                let page = format!("<a href=\"{target}\">x</a>\n<a href=\"{name}\">y</a>\n");
                write(&side.root, &format!("names{number}.html"), &page);
                let script = format!("#!/bin/sh\nrun() {{ . ./{target}; }}\nrun {name}\n");
                write(&side.root, &format!("names{number}.sh"), &script);
            }
            "delete" => {
                let (name, _) = self.file(side)?;
                fs::remove_file(side.root.join(name)).unwrap();
            }
            "move" => {
                let (name, text) = self.file(side)?;
                let (folder, _) = self.file(side)?;
                let folder = folder.rsplit_once('/').map_or("", |(d, _)| d);
                let base = name.rsplit('/').next()?;
                let target = if self.random.chance(2) {
                    format!("{folder}/{base}")
                } else {
                    format!("{folder}/moved{base}")
                };
                fs::remove_file(side.root.join(&name)).unwrap();
                write(&side.root, &target, &text);
            }
            "import" => {
                let (name, text, found) = self.site(side, &patterns.import)?;
                let new = match self.random.below(3) {
                    0 => String::new(),
                    _ => self.site(side, &patterns.import)?.2.first()?.clone(),
                };
                write(&side.root, &name, &text.replacen(found.first()?, &new, 1));
            }
            "base" => {
                let (name, text, found) = self.site(side, &patterns.base)?;
                let (_, _, other) = self.site(side, &patterns.declaration)?;
                let (whole, base) = (found.first()?, found.last()?);
                let head = whole.strip_suffix(base.as_str())?;
                let new = format!("{head}{}", other.last()?);
                write(&side.root, &name, &text.replacen(whole, &new, 1));
            }
            "break" => {
                let (name, text) = self.file(side)?;
                let marks: Vec<_> = text.match_indices(['{', '(', ')', '}', ':', '"']).collect();
                let (at, mark) = *self.random.of(&marks)?;
                let mut new = text.clone();
                match self.random.below(3) {
                    0 => new.truncate(at),
                    1 => new.insert_str(at, "{(("),
                    _ => new.replace_range(at..at + mark.len(), ""),
                }
                side.broken.push((name.clone(), text.into_bytes()));
                write(&side.root, &name, &new);
            }
            "repair" => {
                let (name, bytes) = side.broken.pop()?;
                let path = side.root.join(name);
                fs::create_dir_all(path.parent()?).unwrap();
                fs::write(path, bytes).unwrap();
            }
            "settings" => {
                let path = side.root.join("freecg.json");
                let (name, _) = self.file(side)?;
                let folder = name.rsplit_once('/').map_or("none", |(d, _)| d);
                let extension = name.rsplit('.').next()?;
                match self.random.below(3) {
                    0 => drop(fs::remove_file(path)),
                    1 => fs::write(path, format!(r#"{{"exclude":["{folder}/"]}}"#)).unwrap(),
                    _ => fs::write(
                        path,
                        format!(r#"{{"exclude":["**/*test*"],"extensions":{{".x{extension}":"python"}}}}"#),
                    )
                    .unwrap(),
                }
            }
            "branch" => {
                let branch = self.random.of(self.branches)?;
                git(&side.root, &["checkout", "-qf", "--detach", branch], None);
                if self.random.chance(2) {
                    git(&side.root, &["clean", "-fdq"], None);
                }
                side.broken.clear();
            }
            "commit" => {
                git(&side.root, &["add", "-A"], None);
                let args = ["commit", "-qm", "step", "--allow-empty", "--no-verify"];
                git(&side.root, &args, None);
            }
            "revert" => {
                git(&side.root, &["checkout", "-qf", "--", "."], None);
                git(&side.root, &["clean", "-fdq"], None);
                side.broken.clear();
            }
            _ => unreachable!("{kind}"),
        }
        Some(())
    }
}

/// Run on a disposable clone. `scratch` must be outside of it, and new.
pub fn run(
    repo: &Path,
    scratch: &Path,
    seed: u64,
    steps: usize,
    large: Option<usize>,
) -> Result<String, String> {
    let mut random = Random(seed);
    let patterns = Patterns::new();
    fs::create_dir_all(scratch).unwrap();
    let scratch = scratch.canonicalize().unwrap();
    let plain = scratch.to_string_lossy().replace(r"\\?\", "");
    let scratch = PathBuf::from(plain);
    for (key, value) in [("core.autocrlf", "false"), ("core.hooksPath", "none")] {
        git(repo, &["config", key, value], None);
    }
    // A commit of the edited files must hold their exact bytes.
    let attributes = repo.join(".git/info/attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(attributes, "* -text -eol -ident -filter\n").unwrap();
    git(repo, &["read-tree", "--empty"], None);
    git(repo, &["reset", "-q", "--hard"], None);
    let start = git(repo, &["rev-parse", "HEAD"], None);
    git(repo, &["checkout", "-qf", "--detach", &start], None);
    let linked = scratch.join("linked");
    let linked_name = linked.to_string_lossy().into_owned();
    let add = ["worktree", "add", "-q", "--detach", &linked_name, &start];
    git(repo, &add, None);
    let (cache, fresh) = (scratch.join("cache"), scratch.join("fresh"));
    fs::create_dir_all(&cache).unwrap();

    let mut sides = [
        Side::new(&cache, &scratch.join("a"), repo, large),
        Side::new(&cache, &scratch.join("b"), &linked, large),
    ];
    // Two more commits to switch to, some edits away from the first.
    let mut branches = vec![start];
    for _ in 0..2 {
        for kind in ["rename", "delete", "add", "base", "move", "body", "import"] {
            let known = branches.clone();
            let mut editor = Editor {
                random: &mut random,
                patterns: &patterns,
                branches: &known,
            };
            editor.apply(&mut sides[0], kind);
            sides[0].refresh();
        }
        branches.push(sides[0].commit());
    }

    let mut counts = BTreeMap::<&str, usize>::new();
    for step in 0..steps {
        let side = &mut sides[usize::from(random.chance(4))];
        let mut done = Vec::new();
        let edits = if random.chance(6) {
            1 + random.below(5)
        } else {
            1
        };
        for _ in 0..edits {
            // Edits of content are the usual case. A switch costs a new baseline.
            let kind = match random.below(36) {
                n @ 0..=14 => KINDS[n],
                15..=17 => "body",
                18 => "rename",
                19 => "add",
                20 => "import",
                21 => "base",
                22 | 23 => "comment",
                24..=26 => "change",
                27..=29 => "drop",
                30..=33 => "type",
                _ => "repair",
            };
            let mut editor = Editor {
                random: &mut random,
                patterns: &patterns,
                branches: &branches,
            };
            if editor.apply(side, kind).is_some() {
                done.push(kind);
            }
        }
        let how = random.below(12);
        let mut results = Vec::new();
        if how == 2 {
            side.checkout.rest().unwrap();
            done.push("rest");
        }
        match how {
            0 => {
                // A new process finds what the last one left.
                side.restart();
                done.push("restart");
            }
            1 => {
                // A second process on the same checkout, at the same time.
                let (root, cache, large) = (side.root.clone(), side.cache.clone(), side.large);
                let staging = side.staging.join("other");
                fs::create_dir_all(&staging).unwrap();
                let other = std::thread::scope(|scope| {
                    let other = scope.spawn(|| open(&cache, &staging, &root, large));
                    side.refresh();
                    other.join().unwrap()
                });
                results.push(side.check(&other.2, &fresh));
                done.push("second-process");
            }
            _ => side.refresh(),
        }
        results.push(side.check(&side.snapshot, &fresh));
        side.partial += usize::from(side.snapshot.partial);
        for kind in &done {
            *counts.entry(kind).or_default() += 1;
        }
        for result in results {
            result
                .map_err(|e| format!("{} seed {seed} step {step} {done:?}: {e}", repo.display()))?;
        }
    }
    let followed: usize = sides.iter().map(|side| side.followed).sum();
    let partial: usize = sides.iter().map(|side| side.partial).sum();
    drop(sides);
    Ok(format!(
        "{steps} steps, seed {seed}, followed {followed}, partial {partial}, {counts:?}"
    ))
}
