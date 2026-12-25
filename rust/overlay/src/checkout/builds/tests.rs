// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Invented builds. `x.area` has a link only if the compiler said what `x` is.
use super::*;
use std::process::Command;
use std::sync::atomic::AtomicUsize;

static GO: AtomicBool = AtomicBool::new(false);
const EXTRACTOR: Extractor = Extractor::Recovering;

const SHAPE: &str = "structure Box where\n  side : Nat\ndef Box.area (b : Box) : Nat := b.side\n";
const USE: &str = "import App.Shape\ndef make := 1\ndef total (x) := x.area + make\n";
/// The place of `area` in `USE`: row, first and last column.
const AREA: (&str, &str, [usize; 3]) = ("App.Shape", "Box.area", [2, 19, 23]);
const LINK: &str = "App/Use.lean:total > App/Shape.lean:area compiler";

struct Project {
    root: PathBuf,
    repo: PathBuf,
    cache: PathBuf,
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Made {
    Here,
    /// The trace does not say from what source.
    Elsewhere,
}

type Use<'a> = (&'a str, &'a str, [usize; 3]);

fn ilean(module: &str, uses: &[Use<'_>], version: u32) -> String {
    let mut references = Vec::new();
    for (of, name, [row, from, to]) in uses {
        references.push(json!([0, of, name]));
        references.push(json!({"definition": null, "usages": [[row, from, row, to, "total"]]}));
    }
    json!({"version": version, "module": module, "references": references,
        "directImports": [], "decls": {}})
    .to_string()
}

fn past(path: &Path, seconds: u64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    let time = SystemTime::now() - Duration::from_secs(seconds);
    file.set_modified(time).unwrap();
}

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        // On macOS this folder is behind a link, which the cache refuses.
        let temp = match cfg!(windows) {
            true => std::env::temp_dir(),
            false => std::env::temp_dir().canonicalize().unwrap(),
        };
        let root = temp.join(format!("freecg-builds-{}-{next}", std::process::id()));
        let own = Self {
            repo: root.join("main"),
            cache: root.join("cache"),
            root,
        };
        fs::create_dir_all(&own.repo).unwrap();
        fs::create_dir(&own.cache).unwrap();
        own.git(&["init", "-q", "-b", "main"]);
        own.git(&["config", "core.autocrlf", "false"]);
        own.write(".gitignore", "/.lake\n");
        own.write("lakefile.toml", "name = \"app\"\n");
        own.write("App/Shape.lean", SHAPE);
        own.write("App/Use.lean", USE);
        own.git(&["add", "-A"]);
        own.git(&["commit", "-qm", "first"]);
        own
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(&self.repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("none"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    }

    fn write(&self, name: &str, text: &str) {
        write(&self.repo, name, text);
    }

    /// Commit files that nothing changes later.
    fn more(&self, count: usize) {
        for i in 0..count {
            self.write(&format!("App/M{i}.lean"), USE);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "more"]);
    }

    fn attach(&self, cache: &Path, repo: &Path) -> (Checkout, usize) {
        let project = inventory::Project::default();
        let config = config(&EXTRACTOR, &project);
        let backup = self.root.join("backup.db");
        let _ = fs::remove_file(&backup);
        Checkout::attach(cache, repo, &backup, &config, &GO, EXTRACTOR, project).unwrap()
    }

    /// Links and number of files with facts, from a new process.
    fn cold(&self) -> (Vec<String>, usize) {
        let (checkout, _) = self.attach(&self.cache, &self.repo);
        seen(&checkout.sync(&GO).unwrap())
    }

    /// The same from a cache that knows nothing.
    fn fresh(&self, repo: &Path) -> (Vec<String>, usize) {
        let cache = self.root.join("fresh");
        let _ = fs::remove_dir_all(&cache);
        fs::create_dir(&cache).unwrap();
        let (checkout, _) = self.attach(&cache, repo);
        seen(&checkout.sync(&GO).unwrap())
    }

    fn baselines(&self) -> usize {
        let entries = fs::read_dir(&self.cache).unwrap().flatten();
        entries.filter(|e| e.path().is_dir()).count()
    }
}

fn write(repo: &Path, name: &str, text: &str) {
    let path = repo.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// What Lake writes when it builds a module.
fn build(repo: &Path, module: &str, uses: &[Use<'_>], made: Made) {
    let path = format!("{}.lean", module.replace('.', "/"));
    let place = format!(".lake/build/lib/lean/{}", module.replace('.', "/"));
    let data = ilean(module, uses, 6);
    write(repo, &format!("{place}.ilean"), &data);
    let mut trace = json!({"schemaVersion": TRACE,
        "outputs": {"i": format!("{}.ilean", lake(data.as_bytes()))}});
    if made == Made::Here {
        let source = lake_text(&fs::read(repo.join(&path)).unwrap());
        trace["inputs"] = json!([["deps", []], [repo.join(&path), source]]);
    }
    write(repo, &format!("{place}.trace"), &trace.to_string());
}

/// Links between declarations, with those that the compiler named marked.
fn seen(snapshot: &Snapshot) -> (Vec<String>, usize) {
    let ids = snapshot.ids(&GO).unwrap();
    let nodes = snapshot.reader().nodes(&ids, &GO).unwrap();
    let name: BTreeMap<_, _> = nodes
        .into_iter()
        .flatten()
        .map(|n| {
            let name = n.name;
            (n.id, format!("{}:{name}", n.file))
        })
        .collect();
    let edges = snapshot.reader().edges(&ids, Direction::Outgoing, &GO);
    let mut out: Vec<_> = (edges.unwrap().into_iter().flatten())
        .filter(|e| !matches!(&*e.kind, "contains" | "imports"))
        .map(|e| {
            let compiler = format!("{:?}", e.metadata).contains("compiler");
            let end = if compiler { " compiler" } else { "" };
            format!("{} > {}{end}", name[&e.source], name[&e.target])
        })
        .collect();
    out.sort();
    out.dedup();
    (out, snapshot.compiled)
}

/// What a running server shows next.
fn next(checkout: &Checkout, snapshot: &mut Snapshot) -> (Vec<String>, usize) {
    match checkout.refresh(snapshot, &GO) {
        Ok(None) => {}
        Ok(Some(new)) => *snapshot = new,
        Err(Error::Conflict) => *snapshot = checkout.sync(&GO).unwrap(),
        Err(e) => panic!("{e:?}"),
    }
    seen(snapshot)
}

fn has(found: &(Vec<String>, usize), link: &str) -> bool {
    found.0.iter().any(|l| l == link)
}

#[test]
fn a_build_adds_what_only_types_tell() {
    for made in [Made::Here, Made::Elsewhere] {
        let p = Project::new();
        let (checkout, _) = p.attach(&p.cache, &p.repo);
        let mut snapshot = checkout.sync(&GO).unwrap();
        let without = seen(&snapshot);
        assert!(without
            .0
            .contains(&"App/Use.lean:total > App/Use.lean:make".into()));
        assert!(!without.0.iter().any(|l| l.contains("compiler")));
        assert_eq!(without.1, 0);
        build(&p.repo, "App.Use", &[AREA], made);
        let with = next(&checkout, &mut snapshot);
        assert!(has(&with, LINK), "{with:?}");
        assert!(has(&with, "App/Use.lean:total > App/Use.lean:make"));
        assert_eq!((with.0.len(), with.1), (without.0.len() + 1, 1));
        assert!(checkout.refresh(&snapshot, &GO).unwrap().is_none());
        assert!(snapshot.changed.is_empty());
        assert_eq!(p.cold(), with);
        assert_eq!(p.fresh(&p.repo), with);
        // Without the build all is as before.
        fs::remove_dir_all(p.repo.join(".lake")).unwrap();
        assert_eq!(next(&checkout, &mut snapshot), without);
        assert_eq!(p.cold(), without);
    }
}

#[test]
fn an_edited_file_has_no_facts_until_it_is_built_again() {
    for made in [Made::Here, Made::Elsewhere] {
        let p = Project::new();
        build(&p.repo, "App.Use", &[AREA], made);
        build(&p.repo, "App.Shape", &[], made);
        let (checkout, _) = p.attach(&p.cache, &p.repo);
        let mut snapshot = checkout.sync(&GO).unwrap();
        let with = seen(&snapshot);
        assert!(has(&with, LINK) && with.1 == 2, "{with:?}");
        // The places still hold the names, but the compiler did not see this.
        let edited = USE
            .replace("(x) :=", "(x) := ")
            .replace("+ make", "+ make + 1");
        for text in [&*USE.replace("+ make", "+ make + 1"), &edited] {
            p.write("App/Use.lean", text);
            let after = next(&checkout, &mut snapshot);
            assert!(!has(&after, LINK) && after.1 == 1, "{after:?}");
            assert_eq!(p.cold(), after);
            assert_eq!(p.fresh(&p.repo), after);
        }
        build(
            &p.repo,
            "App.Use",
            &[("App.Shape", "Box.area", [2, 20, 24])],
            made,
        );
        assert_eq!(next(&checkout, &mut snapshot), with);
        assert_eq!(p.fresh(&p.repo), with);
    }
}

#[test]
fn a_target_is_found_by_name_after_it_moved() {
    let p = Project::new();
    build(&p.repo, "App.Use", &[AREA], Made::Here);
    let (checkout, _) = p.attach(&p.cache, &p.repo);
    let mut snapshot = checkout.sync(&GO).unwrap();
    p.write("App/Shape.lean", &format!("-- new\n\n{SHAPE}"));
    assert!(has(&next(&checkout, &mut snapshot), LINK));
    p.write("App/Shape.lean", "import App.Area\n");
    p.write("App/Area.lean", SHAPE);
    let moved = "App/Use.lean:total > App/Area.lean:area compiler";
    assert!(has(&next(&checkout, &mut snapshot), moved));
    p.write("App/Area.lean", &SHAPE.replace("area", "size"));
    let gone = next(&checkout, &mut snapshot);
    assert!(!gone.0.iter().any(|l| l.contains("compiler")), "{gone:?}");
    assert_eq!(gone, p.fresh(&p.repo));
}

#[test]
fn damaged_and_unknown_files_are_left_out() {
    let p = Project::new();
    let without = p.fresh(&p.repo);
    let (own, trace) = (
        ".lake/build/lib/lean/App/Use.ilean",
        ".lake/build/lib/lean/App/Use.trace",
    );
    let hash_too = |data: &str| {
        p.write(own, data);
        let hash = lake(data.as_bytes());
        let source = lake_text(USE.as_bytes());
        let trace_text = json!({"schemaVersion": TRACE, "outputs": {"i": format!("{hash}.ilean")},
            "inputs": [["/x/App/Use.lean", source]]});
        p.write(trace, &trace_text.to_string());
    };
    let good = ilean("App.Use", &[AREA], 6);
    let half = &good[..good.len() / 2];
    let cases: [(&str, &dyn Fn()); 6] = [
        ("another file", &|| p.write(own, half)),
        ("cut", &|| hash_too(half)),
        ("version", &|| hash_too(&ilean("App.Use", &[AREA], 99))),
        ("no file", &|| fs::remove_file(p.repo.join(own)).unwrap()),
        ("no trace", &|| fs::remove_file(p.repo.join(trace)).unwrap()),
        ("broken trace", &|| p.write(trace, "{\"outputs\"")),
    ];
    for (what, damage) in cases {
        let _ = fs::remove_dir_all(p.repo.join(".lake"));
        build(&p.repo, "App.Use", &[AREA], Made::Here);
        damage();
        assert_eq!(p.fresh(&p.repo), without, "{what}");
    }
    // While a server runs.
    let _ = fs::remove_dir_all(p.repo.join(".lake"));
    let (checkout, _) = p.attach(&p.cache, &p.repo);
    let mut snapshot = checkout.sync(&GO).unwrap();
    build(&p.repo, "App.Use", &[AREA], Made::Here);
    p.write(own, half);
    assert_eq!(next(&checkout, &mut snapshot), without);
    assert!(checkout.refresh(&snapshot, &GO).unwrap().is_none());
    build(&p.repo, "App.Use", &[AREA], Made::Here);
    assert!(has(&next(&checkout, &mut snapshot), LINK));
}

#[test]
fn a_download_must_be_of_this_source() {
    let p = Project::new();
    let without = p.fresh(&p.repo);
    // Names of another version of the file are elsewhere.
    build(
        &p.repo,
        "App.Use",
        &[("App.Shape", "Box.area", [2, 18, 22])],
        Made::Elsewhere,
    );
    assert_eq!(p.fresh(&p.repo), without);
    build(
        &p.repo,
        "App.Use",
        &[("App.Shape", "Box.area", [7, 0, 4])],
        Made::Elsewhere,
    );
    assert_eq!(p.fresh(&p.repo), without);
    // The file was written after it.
    build(&p.repo, "App.Use", &[AREA], Made::Elsewhere);
    past(&p.repo.join(".lake/build/lib/lean/App/Use.trace"), 3600);
    assert_eq!(p.fresh(&p.repo), without);
    past(&p.repo.join("App/Use.lean"), 7200);
    assert!(has(&p.fresh(&p.repo), LINK));
}

#[test]
fn worktrees_share_a_cache_but_not_a_build() {
    let p = Project::new();
    p.more(30);
    let other = p.root.join("other");
    p.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        other.to_str().unwrap(),
    ]);
    let plain = p.fresh(&other);
    let modules: Vec<_> = (0..30).map(|i| format!("App.M{i}")).collect();
    for module in &modules {
        build(&p.repo, module, &[AREA], Made::Here);
    }
    let built = p.fresh(&p.repo);
    assert_eq!((built.1, plain.1), (30, 0));
    assert_eq!(built.0.len(), plain.0.len() + 30);
    // In both orders, and with both open.
    for first in [&p.repo, &other] {
        let cache = p.root.join("shared");
        let _ = fs::remove_dir_all(&cache);
        fs::create_dir(&cache).unwrap();
        let second = if first == &p.repo { &other } else { &p.repo };
        let open: Vec<_> = [first, second, first, second]
            .into_iter()
            .map(|repo| (repo, p.attach(&cache, repo).0))
            .collect();
        for (repo, checkout) in &open {
            let expected = if *repo == &p.repo { &built } else { &plain };
            assert_eq!(&seen(&checkout.sync(&GO).unwrap()), expected);
        }
    }
    // The view of a commit has no build.
    let (project, id) = (inventory::Project::default(), &["rev-parse", "HEAD"]);
    let config = config(&EXTRACTOR, &project);
    p.git(id);
    let git = discover(&p.repo, &config).unwrap();
    let git = git.at(&git.head).unwrap();
    let backup = p.root.join("commit.db");
    let view = committed(&p.cache, &git, &backup, &config, &GO, EXTRACTOR, project).unwrap();
    assert_eq!(seen(&view), plain);
}

#[test]
fn a_large_build_gets_a_baseline_of_its_own_when_it_is_done() {
    let p = Project::new();
    p.more(30);
    let (checkout, _) = p.attach(&p.cache, &p.repo);
    let mut snapshot = checkout.sync(&GO).unwrap();
    let without = seen(&snapshot);
    for i in 0..30 {
        build(&p.repo, &format!("App.M{i}"), &[AREA], Made::Here);
    }
    // More can follow at any moment.
    assert_eq!(next(&checkout, &mut snapshot), without);
    for i in 0..30 {
        past(
            &p.repo.join(format!(".lake/build/lib/lean/App/M{i}.trace")),
            100,
        );
    }
    let result = checkout.refresh(&snapshot, &GO);
    assert!(matches!(result, Err(Error::WrongView)));
    let mut checkout = checkout;
    assert!(!checkout.follow(&GO).unwrap());
    drop((checkout, snapshot));
    let (checkout, parsed) = p.attach(&p.cache, &p.repo);
    let mut snapshot = checkout.sync(&GO).unwrap();
    let with = seen(&snapshot);
    assert_eq!((parsed, with.1, p.baselines()), (30, 30, 2));
    assert!(snapshot.replaced.is_empty());
    assert_eq!(with.0.len(), without.0.len() + 30);
    // A few modules are a difference to that baseline.
    for i in 0..3 {
        p.write(&format!("App/M{i}.lean"), &format!("-- edited\n{USE}"));
    }
    assert_eq!(next(&checkout, &mut snapshot).1, 27);
    for i in 0..3 {
        let area = ("App.Shape", "Box.area", [3, 19, 23]);
        build(&p.repo, &format!("App.M{i}"), &[area], Made::Here);
    }
    assert_eq!(next(&checkout, &mut snapshot), with);
    assert_eq!((p.attach(&p.cache, &p.repo).1, p.baselines()), (0, 2));
}

#[test]
fn the_short_way_of_large_projects_agrees() {
    let p = Project::new();
    p.more(6);
    for i in 0..6 {
        build(&p.repo, &format!("App.M{i}"), &[AREA], Made::Here);
    }
    let checkout = p.attach(&p.cache, &p.repo).0.with_large(1);
    let mut snapshot = checkout.sync(&GO).unwrap();
    let mut partial = 0;
    let mut step = |what: &str| {
        let found = next(&checkout, &mut snapshot);
        partial += usize::from(snapshot.partial);
        assert_eq!(found, p.fresh(&p.repo), "{what}");
        found
    };
    p.write("App/M1.lean", &format!("-- edited\n{USE}"));
    assert_eq!(step("a user").1, 5);
    p.write("App/Shape.lean", &format!("-- edited\n{SHAPE}"));
    step("the target");
    p.write("App/Shape.lean", &SHAPE.replace("area", "size"));
    assert!(!step("another name")
        .0
        .iter()
        .any(|l| l.contains("compiler")));
    p.write("App/Shape.lean", SHAPE);
    step("back");
    build(
        &p.repo,
        "App.M1",
        &[("App.Shape", "Box.area", [3, 19, 23])],
        Made::Here,
    );
    assert_eq!(step("built").1, 6);
    build(
        &p.repo,
        "App.M2",
        &[("App.Shape", "Box.side", [2, 19, 23])],
        Made::Here,
    );
    assert!(step("other facts")
        .0
        .iter()
        .any(|l| l.contains("M2.lean:total > App/Shape.lean:side")));
    assert!(partial > 2, "{partial}");
}

/// The first baseline has the facts of packages that are only below the root.
#[test]
fn large_packages_below_the_root_do_not_become_a_difference() {
    let p = Project::new();
    p.write("tool/lakefile.toml", "name = \"app\"\n");
    p.write("tool/App/Shape.lean", SHAPE);
    let modules: Vec<_> = (0..30).map(|i| format!("App.N{i}")).collect();
    for module in &modules {
        p.write(&format!("tool/{}.lean", module.replace('.', "/")), USE);
    }
    p.write(".gitignore", ".lake\n");
    p.git(&["add", "-A"]);
    p.git(&["commit", "-qm", "tool"]);
    let make = || {
        for module in &modules {
            build(&p.repo.join("tool"), module, &[AREA], Made::Here);
        }
    };
    make();
    let (checkout, parsed) = p.attach(&p.cache, &p.repo);
    let snapshot = checkout.sync_near(&GO).unwrap().unwrap();
    assert_eq!((parsed, snapshot.compiled), (33, 30));
    assert!(snapshot.replaced.is_empty());
    // With a baseline from before the build, the first scan finds it.
    fs::remove_dir_all(p.repo.join("tool/.lake")).unwrap();
    let cache = p.root.join("second");
    fs::create_dir(&cache).unwrap();
    assert_eq!(seen(&p.attach(&cache, &p.repo).0.sync(&GO).unwrap()).1, 0);
    make();
    for module in &modules {
        let name = module.replace('.', "/");
        past(
            &p.repo
                .join(format!("tool/.lake/build/lib/lean/{name}.trace")),
            100,
        );
    }
    assert!(p
        .attach(&cache, &p.repo)
        .0
        .sync_near(&GO)
        .unwrap()
        .is_none());
    let snapshot = p.attach(&cache, &p.repo).0.sync_near(&GO).unwrap().unwrap();
    assert_eq!((snapshot.replaced.len(), snapshot.compiled), (0, 30));
}

#[test]
fn a_package_below_the_root_is_found() {
    let p = Project::new();
    p.write("tool/lakefile.lean", "import Lake\n");
    p.write("tool/src/Kit/Shape.lean", SHAPE);
    p.write("tool/src/Kit/Use.lean", &USE.replace("App", "Kit"));
    p.write("tool/src/Kit.lean", "import Kit.Shape\nimport Kit.Use\n");
    p.write("tool/.gitignore", ".lake\n");
    let area = ("Kit.Shape", "Box.area", [2, 19, 23]);
    let repo = p.repo.join("tool");
    // Lake names the source by its place.
    build(&repo.join("src"), "Kit.Use", &[area], Made::Here);
    fs::rename(repo.join("src/.lake"), repo.join(".lake")).unwrap();
    let found = p.fresh(&p.repo);
    let link = "tool/src/Kit/Use.lean:total > tool/src/Kit/Shape.lean:area compiler";
    assert!(has(&found, link), "{found:?}");
}

/// From another implementation, which agrees with the traces of 160 built modules.
const KNOWN: [(&str, &str); 3] = [
    ("", "21c42906adea99f5"),
    ("def a := 1\n", "8c9c2336978886db"),
    ("theorem long_name : True := trivial\n", "2d66d1c51400010d"),
];

#[test]
fn hashes_are_those_of_lake() {
    for (text, hash) in KNOWN {
        assert_eq!(lake_text(text.as_bytes()), hash, "{text:?}");
    }
    assert_eq!(lake_text(b"a\r\nb"), lake_text(b"a\nb"));
    assert_ne!(lake(b"a\r\nb"), lake(b"a\nb"));
}

#[test]
fn a_trace_must_name_this_source() {
    let trace = |inputs: Value, version: &str| {
        let mut trace =
            json!({"schemaVersion": version, "outputs": {"i": "00112233445566aa.ilean"}});
        if !inputs.is_null() {
            trace["inputs"] = inputs;
        }
        trace.to_string()
    };
    let (own, hash) = ("A/B.lean", Some("00112233445566aa".to_owned()));
    let source = Some("ffeeddccbbaa9988".to_owned());
    for name in ["/x/A/B.lean", "C:\\x\\A\\B.lean"] {
        let text = trace(json!([["deps", []], [name, source]]), TRACE);
        assert_eq!(read(text.as_bytes(), own), (source.clone(), hash.clone()));
    }
    let other = trace(json!([["/x/AA/B.lean", source]]), TRACE);
    assert_eq!(read(other.as_bytes(), own), (None, None));
    assert_eq!(
        read(trace(Value::Null, TRACE).as_bytes(), own),
        (None, hash)
    );
    assert_eq!(
        read(trace(Value::Null, "2030").as_bytes(), own),
        (None, None)
    );
    assert_eq!(read(b"12345", own), (None, None));
    assert_eq!(read(b"{", own), (None, None));
}

#[test]
fn sources_can_be_below_a_directory() {
    let package = Package {
        root: "sub/".into(),
        lib: "sub/lib/".into(),
        tops: ["App".to_owned()].into(),
    };
    let module = |path| package.module(path);
    assert_eq!(module("sub/App/A.lean").as_deref(), Some("sub/lib/App/A"));
    assert_eq!(module("sub/App.lean").as_deref(), Some("sub/lib/App"));
    assert_eq!(
        module("sub/src/x/App/A.lean").as_deref(),
        Some("sub/lib/App/A")
    );
    assert_eq!(module("sub/Other/A.lean"), None);
    assert_eq!(module("App/A.lean"), None);
}

/// Edits of a real project that was built, in a copy that this changes:
/// `FREECG_BUILT=DIR cargo test -p freecg-overlay --all-features -- --ignored built_project`
#[test]
#[ignore = "needs a built project"]
fn both_ways_agree_in_a_built_project() {
    let repo = PathBuf::from(std::env::var_os("FREECG_BUILT").unwrap());
    let repo = freecg_worktrees::discover(&repo, &Value::Null)
        .unwrap()
        .checkout_root;
    let p = Project::new();
    let open = |name: &str, large: usize| {
        let cache = p.root.join(name);
        fs::create_dir(&cache).unwrap();
        let checkout = p.attach(&cache, &repo).0.with_large(large);
        let snapshot = checkout.sync(&GO).unwrap();
        (checkout, snapshot)
    };
    let (mut part, mut whole) = (open("part", 1), open("whole", usize::MAX));
    assert!(part.1.compiled > 0);
    let graph = |snapshot: &Snapshot| {
        let ids = snapshot.ids(&GO).unwrap();
        let edges = snapshot
            .reader()
            .edges(&ids, Direction::Outgoing, &GO)
            .unwrap();
        let edges: Vec<_> = edges.iter().flatten().map(|e| format!("{e:?}")).collect();
        (ids, edges)
    };
    let mut paths: Vec<_> = part
        .1
        .files
        .keys()
        .filter(|p| p.ends_with(".lean"))
        .cloned()
        .collect();
    let mut seed = 7_usize;
    let mut random = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below.max(1)
    };
    let mut partial = 0;
    for step in 0..60 {
        let path = paths.swap_remove(random(paths.len()));
        let old = fs::read_to_string(repo.join(&path)).unwrap();
        let mut lines: Vec<String> = old.lines().map(str::to_owned).collect();
        let starts = ["theorem ", "def ", "lemma ", "structure ", "abbrev "];
        let named = |l: &String| starts.iter().any(|s| l.starts_with(s));
        let own: Vec<usize> = (0..lines.len()).filter(|i| named(&lines[*i])).collect();
        let at = own.get(random(own.len())).copied().unwrap_or(0);
        match step % 4 {
            0 => lines.insert(0, "-- edited".into()),
            1 => lines[at] = lines[at].replacen(' ', " new_", 1),
            2 => drop(lines.drain(at..(at + 5).min(lines.len()))),
            _ => lines.push("theorem zz_added : True := trivial".into()),
        }
        fs::write(repo.join(&path), lines.join("\n")).unwrap();
        for back in [false, true] {
            if back {
                fs::write(repo.join(&path), &old).unwrap();
            }
            for (checkout, snapshot) in [&mut part, &mut whole] {
                next(checkout, snapshot);
            }
            partial += usize::from(part.1.partial);
            assert!(!whole.1.partial);
            assert!(part.1.files == whole.1.files && part.1.compiled == whole.1.compiled);
            assert!(graph(&part.1) == graph(&whole.1), "{step} {path} {back}");
        }
        assert!(part.1.replaced.is_empty(), "{path}");
    }
    println!(
        "{partial} of 60 edits in part, {} files with facts",
        part.1.compiled
    );
}

/// The id of a node has its line, so two on one line can trade places and keep theirs.
#[test]
fn nodes_that_trade_places_keep_the_links_of_others() {
    let p = Project::new();
    p.write(
        "web/a.ts",
        "import { one } from './b';\none();\nexport function use() { one(); }\n",
    );
    let two = "export function one() {} export function two() {}\n";
    p.write("web/b.ts", two);
    let checkout = p.attach(&p.cache, &p.repo).0.with_large(1);
    let mut snapshot = checkout.sync(&GO).unwrap();
    for text in [
        "// a comment\nexport const x = 1;\n",
        two,
        "export function two() {} export function one() {}\n",
        two,
        "export function two() {} export function gone() {}\n",
        two,
    ] {
        p.write("web/b.ts", text);
        assert_eq!(next(&checkout, &mut snapshot), p.fresh(&p.repo), "{text}");
        let used = seen(&snapshot).0;
        let calls = used
            .iter()
            .any(|link| link.contains("use") && link.contains("one"));
        assert_eq!(calls, text.contains(" one()"), "{text} {used:?}");
    }
}

#[test]
fn a_file_that_goes_during_the_work_is_no_error() {
    let p = Project::new();
    let (checkout, _) = p.attach(&p.cache, &p.repo);
    p.write("App/Later.lean", USE);
    let files = checkout.scan(&GO).unwrap();
    fs::remove_file(p.repo.join("App/Later.lean")).unwrap();
    // The caller looks at the files again then.
    assert!(matches!(checkout.at(files, &GO), Err(Error::Conflict)));
    checkout.sync(&GO).unwrap();
}
