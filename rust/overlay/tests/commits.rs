// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A commit shown as a difference to an older baseline answers like a baseline of its own.
use freecg_contracts::{Direction, Error};
use freecg_overlay::{
    catalog::Catalog,
    checkout::{committed, config, Checkout, Extractor, RunTimeName},
};
use freecg_worktrees::{discover, inventory::Project};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

static GO: AtomicBool = AtomicBool::new(false);

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    cache: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn unique(root: &Path, name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    root.join(format!("{name}-{}", NEXT.fetch_add(1, Ordering::Relaxed)))
}

impl Fixture {
    fn new(crlf: bool) -> Self {
        let name = format!("freecg-commits-{}", std::process::id());
        let temp = std::env::temp_dir();
        // On macOS this folder is behind a link, which the cache refuses.
        let temp = match cfg!(windows) {
            true => temp,
            false => temp.canonicalize().unwrap(),
        };
        let root = unique(&temp, &name);
        let (repo, cache) = (root.join("main"), root.join("cache"));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir(&cache).unwrap();
        let own = Self { root, repo, cache };
        own.git(&["init", "-q", "-b", "main"]);
        own.git(&[
            "config",
            "core.autocrlf",
            if crlf { "true" } else { "false" },
        ]);
        for i in 0..30 {
            let next = (i + 1) % 30;
            own.write(
                &format!("py/m{i}.py"),
                &format!("from py.m{next} import work{next}\n\n\ndef work{i}(x):\n    \"\"\"First line.\n\n    Second line of {i}.\"\"\"\n    return work{next}(x)\n"),
            );
        }
        own.write(
            "web/a.ts",
            "import { b } from './b';\nexport function a() { return b() + shared(); }\n",
        );
        own.write("web/b.ts", "export function b() { return 1; }\n");
        own.write("run/c.rb", "def one(o, x)\n  o.send(x)\nend\n");
        own.commit("first");
        own
    }

    fn git_in(&self, folder: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(folder)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("none"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
    }

    fn attach(&self, cache: &Path, checkout: &Path) -> (Checkout, usize) {
        let project = Project::load(checkout);
        let config = config(&Extractor::Recovering, &project);
        let build = unique(&self.root, "build");
        fs::create_dir(&build).unwrap();
        Checkout::attach(
            cache,
            checkout,
            &build.join("base.db"),
            &config,
            &GO,
            Extractor::Recovering,
            project,
        )
        .unwrap()
    }

    fn at(&self, cache: &Path, commit: &str) -> Catalog {
        let project = Project::default();
        let config = config(&Extractor::Recovering, &project);
        let git = discover(&self.repo, &config).unwrap().at(commit).unwrap();
        let build = unique(&self.root, "build");
        fs::create_dir(&build).unwrap();
        let backup = build.join("base.db");
        let extractor = Extractor::Recovering;
        let view = committed(cache, &git, &backup, &config, &GO, extractor, project).unwrap();
        Catalog::new(view, &self.repo, &GO).unwrap()
    }

    /// The view of a checkout from a cache without any baseline.
    fn fresh(&self, checkout: &Path) -> View {
        let cache = unique(&self.root, "fresh");
        fs::create_dir(&cache).unwrap();
        view(&self.attach(&cache, checkout).0, checkout)
    }

    fn baselines(&self) -> usize {
        let entries = fs::read_dir(&self.cache).unwrap().flatten();
        entries.filter(|e| e.path().is_dir()).count()
    }
}

/// Everything that an answer can come from.
#[derive(Debug, PartialEq)]
struct View {
    graph: Vec<String>,
    places: Vec<RunTimeName>,
}

fn all(catalog: &Catalog) -> Vec<String> {
    let snapshot = catalog.snapshot();
    let ids = snapshot.ids(&GO).unwrap();
    let mut out = vec![
        format!("{:?}", snapshot.files),
        format!("{:?}", snapshot.degraded),
        format!("{:?}", snapshot.changed),
        format!("{:?}", catalog.files()),
        format!("{:?}", catalog.totals().unwrap()),
        format!("{:?}", catalog.unlinked().unwrap()),
        format!("{ids:?}"),
    ];
    assert_eq!(catalog.totals().unwrap().nodes, ids.len());
    let reader = catalog.reader();
    for node in reader.nodes(&ids, &GO).unwrap() {
        out.push(format!("{:?}", node.unwrap()));
    }
    for side in [Direction::Incoming, Direction::Outgoing] {
        for edges in reader.edges(&ids, side, &GO).unwrap() {
            out.push(format!("{edges:?}"));
        }
    }
    for file in catalog.files() {
        let nodes = catalog.in_file(&file.path).unwrap();
        assert_eq!(file.nodes, nodes.len(), "{}", file.path);
        out.push(format!("{nodes:?}"));
    }
    out
}

fn view(checkout: &Checkout, root: &Path) -> View {
    let snapshot = checkout.sync(&GO).unwrap();
    let places = checkout.run_time_names(&snapshot, &GO).unwrap();
    let graph = all(&Catalog::new(snapshot, root, &GO).unwrap());
    View { graph, places }
}

fn equal(found: &View, expected: &View, step: &str) {
    for (own, other) in found.graph.iter().zip(&expected.graph) {
        assert_eq!(own, other, "{step}");
    }
    assert!(found == expected, "{step}: {:?}", found.places);
}

fn series(crlf: bool) {
    let f = Fixture::new(crlf);
    let (mut warm, parsed) = f.attach(&f.cache, &f.repo);
    assert_eq!(parsed, 33);
    // A running process, a new one and the view of the commit agree with a full build.
    let mut check = |step: &str| {
        let expected = f.fresh(&f.repo);
        assert!(matches!(warm.sync(&GO), Err(Error::WrongView)) || step == "dirty");
        assert!(warm.follow(&GO).unwrap(), "{step}");
        equal(
            &view(&warm, &f.repo),
            &expected,
            &format!("{step}, running"),
        );
        let (cold, parsed) = f.attach(&f.cache, &f.repo);
        assert_eq!(parsed, 0, "{step}");
        equal(
            &view(&cold, &f.repo),
            &expected,
            &format!("{step}, new process"),
        );
        if step != "dirty" {
            let (head, none) = (f.git(&["rev-parse", "HEAD"]), unique(&f.root, "none"));
            fs::create_dir(&none).unwrap();
            assert_eq!(
                all(&f.at(&f.cache, &head)),
                all(&f.at(&none, &head)),
                "{step}"
            );
        }
        assert_eq!(f.baselines(), 1, "{step}");
    };
    f.write(
        "py/m3.py",
        "from py.m4 import work4\n\n\ndef work3(x):\n    # A longer body\n    return work4(x)\n",
    );
    f.commit("body");
    check("body");
    f.write("web/c.ts", "export function shared() { return 2; }\n");
    f.write("web/a.ts", "import { b } from './b';\nimport { shared } from './c';\nexport function a() { return b() + shared(); }\n");
    f.commit("add");
    check("add");
    f.git(&["mv", "py/m7.py", "py/moved.py"]);
    fs::remove_file(f.repo.join("py/m9.py")).unwrap();
    f.write("run/d.rb", "def two(o, x)\n  o.public_send(x)\nend\n");
    f.commit("move and delete");
    check("move and delete");
    f.write(
        "py/m1.py",
        "def work1(x):\n    \"\"\"Edited.\n\n    Twice.\"\"\"\n    return x\n",
    );
    f.write("web/new.ts", "import { a } from './a';\na();\n");
    check("dirty");
    f.commit("the edits in view");
    check("the edits in view");
    f.write("broken.py", "def broken(:\n");
    f.commit("syntax error");
    check("syntax error");
    f.git(&["switch", "-q", "-c", "side", "HEAD~4"]);
    check("branch");
    f.write("web/b.ts", "export class Box { open() { return 1; } }\nexport function b() { return new Box().open(); }\n");
    f.commit("on the branch");
    check("on the branch");
    for name in ["main", "side", "main"] {
        f.git(&["switch", "-q", name]);
        check(name);
    }
}

#[test]
fn a_series_of_commits_equals_full_builds() {
    series(false);
}

#[test]
fn a_series_of_commits_with_crlf_checkouts_equals_full_builds() {
    series(true);
}

/// A commit of the edits in view changes no row, so it writes no row.
#[test]
fn a_commit_of_the_edits_in_view_reuses_the_delta() {
    let f = Fixture::new(false);
    let (mut own, _) = f.attach(&f.cache, &f.repo);
    f.write(
        "web/b.ts",
        "export function b() { return 5; }\nexport function c() {}\n",
    );
    let before = own.sync(&GO).unwrap();
    assert_eq!((before.reused, before.changed.len()), (false, 1));
    f.commit("same");
    assert!(own.follow(&GO).unwrap());
    let after = own.sync(&GO).unwrap();
    assert_eq!((after.reused, after.changed.len()), (true, 0));
    assert_eq!(after.reader().view(), before.reader().view());
}

/// Each step is a new process that finds what the ones before it have linked.
#[test]
fn the_first_edit_of_a_process_uses_known_links() {
    let own = Fixture::new(false);
    let sync = |step: &str| {
        let checkout = own.attach(&own.cache, &own.repo).0.with_large(1);
        let snapshot = checkout.sync(&GO).unwrap();
        assert!(!snapshot.reused, "{step}");
        let partial = snapshot.partial;
        let found = view(&checkout, &own.repo);
        equal(&found, &own.fresh(&own.repo), step);
        partial
    };
    own.attach(&own.cache, &own.repo);
    let ts = "import { b } from './b';\n";
    let body = |n: u32| format!("{ts}export function a() {{ b(); return b() + {n}; }}\n");
    own.write("web/a.ts", &body(1));
    assert!(sync("the baseline has links"));
    own.write(
        "web/b.ts",
        "export function b() { return 1; }\nexport class Fresh {}\n",
    );
    assert!(sync("nobody asks for this name"));
    own.write(
        "web/b.ts",
        "export function b(n = 1) { return n; }\nexport class Fresh {}\n",
    );
    assert!(sync("few files mention this"));
    own.write("web/fresh.ts", "export class More {}\n");
    assert!(!sync("a new file"));
    own.write("web/a.ts", &body(2));
    assert!(sync("the last view has links"));
    let files = || {
        fs::read_dir(&own.cache)
            .unwrap()
            .flatten()
            .map(|e| e.path())
    };
    let links = || files().filter(|path| path.extension().is_some_and(|e| e == "links"));
    assert_eq!(links().count(), 2);
    for path in links() {
        let mut bytes = fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        fs::write(path, bytes).unwrap();
    }
    own.write("web/a.ts", &body(3));
    assert!(!sync("both are damaged"));
    own.write("web/a.ts", &body(4));
    assert!(sync("one is written again"));
}

#[test]
fn only_one_of_two_at_once_makes_the_baseline() {
    let f = Fixture::new(false);
    let start = std::sync::Barrier::new(2);
    let run = || {
        start.wait();
        f.attach(&f.cache, &f.repo).1
    };
    let (a, b) = std::thread::scope(|s| {
        let other = s.spawn(run);
        (run(), other.join().unwrap())
    });
    assert_eq!((a.min(b), a.max(b) > 0, f.baselines()), (0, true, 1));
}

#[test]
fn linked_worktrees_share_one_baseline_until_they_drift_apart() {
    let f = Fixture::new(false);
    let (first, _) = f.attach(&f.cache, &f.repo);
    let other = f.root.join("other");
    f.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        other.to_str().unwrap(),
    ]);
    fs::write(
        other.join("web/b.ts"),
        "export function b() { return a(); }\n",
    )
    .unwrap();
    f.git_in(&other, &["commit", "-qam", "side"]);
    let (second, parsed) = f.attach(&f.cache, &other);
    assert_eq!((parsed, f.baselines()), (0, 1));
    assert_eq!(view(&second, &other), f.fresh(&other));
    assert_eq!(view(&first, &f.repo), f.fresh(&f.repo));
    // More than the limit. The main worktree still needs the first baseline.
    for i in 0..25 {
        let text = format!("def work{i}(x):\n    return other{i}(x)\n");
        fs::write(other.join(format!("py/m{i}.py")), text).unwrap();
    }
    f.git_in(&other, &["commit", "-qam", "many"]);
    drop(second);
    let (second, parsed) = f.attach(&f.cache, &other);
    assert!(parsed > 0);
    assert_eq!(f.baselines(), 2);
    assert_eq!(view(&second, &other), f.fresh(&other));
    assert_eq!(view(&first, &f.repo), f.fresh(&f.repo));
    // The main worktree goes on to the same commit. Its old baseline is open, then unused.
    f.git(&["merge", "-q", "side"]);
    let (moved, parsed) = f.attach(&f.cache, &f.repo);
    assert_eq!((parsed, f.baselines()), (0, 2));
    assert_eq!(view(&moved, &f.repo), f.fresh(&f.repo));
    drop((first, moved));
    let git = discover(&f.repo, &Value::Null).unwrap();
    assert_eq!(
        freecg_worktrees::cache::prune(&f.cache, &git)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(f.baselines(), 1);
    assert_eq!(view(&second, &other), f.fresh(&other));
}

#[test]
fn a_lost_base_commit_or_other_settings_need_a_new_baseline() {
    let f = Fixture::new(false);
    drop(f.attach(&f.cache, &f.repo));
    f.write("web/b.ts", "export function b() { return 7; }\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-q", "--amend", "-m", "again"]);
    f.git(&["reflog", "expire", "--expire=now", "--all"]);
    f.git(&["gc", "-q", "--prune=now"]);
    let (own, parsed) = f.attach(&f.cache, &f.repo);
    // Unchanged files still come from the extraction cache.
    assert_eq!((parsed, f.baselines()), (1, 1));
    assert_eq!(view(&own, &f.repo), f.fresh(&f.repo));
    drop(own);
    f.write("freecg.json", "{\"exclude\": [\"run/\"]}\n");
    let (own, _) = f.attach(&f.cache, &f.repo);
    assert_eq!(view(&own, &f.repo), f.fresh(&f.repo));
    assert_eq!(
        f.baselines(),
        2,
        "the old one is still that of HEAD for older versions"
    );
}

/// Walk the first parents of a throwaway clone and back, for example with
/// `FREECG_HISTORY=clone FREECG_COMMITS=20 cargo test --release -- --ignored history`.
#[test]
#[ignore = "needs a clone that it can change"]
fn history_of_a_real_repository_equals_full_builds() {
    let repo = PathBuf::from(std::env::var("FREECG_HISTORY").unwrap());
    let count: usize = std::env::var("FREECG_COMMITS").unwrap().parse().unwrap();
    let name = format!("freecg-history-{}", std::process::id());
    let root = unique(&std::env::temp_dir(), &name);
    let cache = root.join("cache");
    fs::create_dir_all(&cache).unwrap();
    let f = Fixture { root, repo, cache };
    let head = f.git(&["rev-parse", "HEAD"]);
    let list = f.git(&[
        "rev-list",
        "--first-parent",
        "-n",
        &count.to_string(),
        &head,
    ]);
    let mut own = f.attach(&f.cache, &f.repo).0;
    let (mut kept, mut built) = (0, 0);
    for commit in list.lines().chain(list.lines().rev()).skip(1) {
        f.git(&["checkout", "-qf", "--detach", commit]);
        if own.follow(&GO).unwrap() {
            kept += 1;
        } else {
            own = f.attach(&f.cache, &f.repo).0;
            built += 1;
        }
        // Files are not parsed again, only resolved and written.
        let cache = unique(&f.root, "fresh");
        fs::create_dir(&cache).unwrap();
        for entry in fs::read_dir(&f.cache).unwrap().flatten() {
            if entry.file_name().to_string_lossy().starts_with("extract-") {
                fs::copy(entry.path(), cache.join(entry.file_name())).unwrap();
            }
        }
        let fresh = view(&f.attach(&cache, &f.repo).0, &f.repo);
        equal(&view(&own, &f.repo), &fresh, commit);
        fs::remove_dir_all(cache).unwrap();
    }
    println!(
        "{kept} followed, {built} attached again, {} baselines",
        f.baselines()
    );
}

/// A partial clone lacks the content of files that nobody has checked out.
#[test]
fn a_partial_clone_answers_from_what_it_has() {
    let f = Fixture::new(false);
    f.write(
        "a/one.ts",
        "export function one() { return two(); }\nfunction two() {}\n",
    );
    f.write("b/three.ts", "export function three() {}\n");
    f.commit("both");
    f.git(&["config", "uploadpack.allowFilter", "true"]);
    let part = f.root.join("part");
    let url = format!("file:///{}", f.repo.display()).replace('\\', "/");
    let url = url.replace("file:////", "file:///");
    let clone = ["clone", "-q", "--no-checkout", "--filter=blob:none", &url];
    f.git_in(&f.root, &[&clone[..], &[part.to_str().unwrap()]].concat());
    f.git_in(&part, &["sparse-checkout", "set", "--no-cone", "/a/"]);
    f.git_in(&part, &["checkout", "-q"]);
    let names = |checkout: &Path| {
        let (own, _) = f.attach(&f.cache, checkout);
        let snapshot = own.sync(&GO).unwrap();
        let catalog = Catalog::new(snapshot, checkout, &GO).unwrap();
        let files: Vec<_> = catalog.files().iter().map(|f| f.path.clone()).collect();
        files
    };
    assert_eq!(names(&part), ["a/one.ts"]);
    // A commit has to be whole.
    let project = Project::default();
    let config = config(&Extractor::Recovering, &project);
    let git = discover(&part, &config).unwrap();
    let show = |name: &str| {
        let extractor = Extractor::Recovering;
        let backup = f.root.join(name);
        let project = Project::default();
        let view = committed(&f.cache, &git, &backup, &config, &GO, extractor, project)?;
        Ok::<_, Error>(view.files.len())
    };
    let missing = show("first.db").unwrap_err();
    assert!(
        format!("{missing:?}").contains("partial clone"),
        "{missing:?}"
    );
    // What is downloaded later counts from then on.
    f.git_in(&part, &["sparse-checkout", "disable"]);
    let whole = names(&f.repo).len();
    assert!(whole > 1);
    assert_eq!(names(&part).len(), whole);
    assert_eq!(show("second.db").unwrap(), whole);
}
