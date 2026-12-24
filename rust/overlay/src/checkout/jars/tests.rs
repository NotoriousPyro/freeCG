// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! An invented library. `Box.of(tool).get().start()` has a link only if a jar says what
//! `get` gives back.
use super::*;
use std::process::Command;
use std::sync::atomic::AtomicUsize;

#[path = "../../../../extraction/src/jars/tests/write.rs"]
mod write;
use write::{class, jar_of, method, Method};

static GO: AtomicBool = AtomicBool::new(false);
const EXTRACTOR: Extractor = Extractor::Recovering;
const USE: &str = "import lib.Box;\nclass Use {\n  void run(Tool tool) {\n    Box.of(tool).get().start();\n    tool.stop();\n  }\n}\n";
const TOOL: &str = "class Tool {\n  void start() {}\n  void stop() {}\n}\n";
const LINK: &str = "run > start";
const OTHER: &str = "run > stop";

fn build(version: &str) -> String {
    format!("dependencies {{\n  implementation(\"org.lib:lib:{version}\")\n}}\n")
}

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

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        // On macOS this folder is behind a link, which the cache refuses.
        let temp = match cfg!(windows) {
            true => std::env::temp_dir(),
            false => std::env::temp_dir().canonicalize().unwrap(),
        };
        let root = temp.join(format!("freecg-libraries-{}-{next}", std::process::id()));
        let own = Self {
            repo: root.join("main"),
            cache: root.join("cache"),
            root,
        };
        fs::create_dir_all(&own.repo).unwrap();
        fs::create_dir_all(own.cache.join("test-maven")).unwrap();
        own.git(&["init", "-q", "-b", "main"]);
        own.git(&["config", "core.autocrlf", "false"]);
        own.write("build.gradle.kts", &build("1.0"));
        own.write("src/Tool.java", TOOL);
        own.write("src/Use.java", USE);
        own.commit("first");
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

    fn commit(&self, name: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", name]);
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn jar(&self, version: &str) -> PathBuf {
        let name = format!("test-maven/org/lib/lib/{version}/lib-{version}.jar");
        self.cache.join(name)
    }

    /// What a build downloads. `get` gives what the box holds, or an `Object`.
    fn download(&self, version: &str, typed: bool) {
        let mut library = class(
            "lib/Box",
            vec![
                Method {
                    generic: typed.then_some("()TT;"),
                    ..method("get", "()Ljava/lang/Object;")
                },
                Method {
                    generic: Some("<T:Ljava/lang/Object;>(TT;)Llib/Box<TT;>;"),
                    flags: 9,
                    ..method("of", "(Ljava/lang/Object;)Llib/Box;")
                },
            ],
        );
        library.generic = Some("<T:Ljava/lang/Object;>Ljava/lang/Object;");
        let path = self.jar(version);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, jar_of(&[library])).unwrap();
    }

    fn attach(&self, cache: &Path) -> (Checkout, usize) {
        let project = inventory::Project::default();
        let config = config(&EXTRACTOR, &project);
        let backup = self.root.join("backup.db");
        let _ = fs::remove_file(&backup);
        Checkout::attach(cache, &self.repo, &backup, &config, &GO, EXTRACTOR, project).unwrap()
    }

    /// What a new process shows.
    fn cold(&self) -> Vec<String> {
        links(&self.attach(&self.cache).0.sync(&GO).unwrap())
    }

    /// The same from a cache that knows nothing but the jars.
    fn fresh(&self) -> Vec<String> {
        let kept = self.root.join("kept");
        let _ = fs::remove_dir_all(self.root.join("old"));
        fs::create_dir_all(self.root.join("old")).unwrap();
        fs::rename(&self.cache, &kept).unwrap();
        fs::create_dir(&self.cache).unwrap();
        fs::rename(kept.join("test-maven"), self.cache.join("test-maven")).unwrap();
        let found = self.cold();
        fs::rename(self.cache.join("test-maven"), kept.join("test-maven")).unwrap();
        fs::remove_dir_all(&self.cache).unwrap();
        fs::rename(&kept, &self.cache).unwrap();
        found
    }
}

/// Links between methods.
fn links(snapshot: &Snapshot) -> Vec<String> {
    let ids = snapshot.ids(&GO).unwrap();
    let nodes = snapshot.reader().nodes(&ids, &GO).unwrap();
    let nodes = nodes.into_iter().flatten();
    let name: BTreeMap<_, _> = nodes.map(|n| (n.id, n.name)).collect();
    let edges = snapshot.reader().edges(&ids, Direction::Outgoing, &GO);
    let edges = edges.unwrap().into_iter().flatten();
    let calls = edges.filter(|e| &*e.kind == "calls");
    let mut out: Vec<_> = calls
        .map(|e| format!("{} > {}", name[&e.source], name[&e.target]))
        .collect();
    out.sort();
    out
}

fn next(checkout: &Checkout, snapshot: &mut Snapshot) -> Vec<String> {
    match checkout.refresh(snapshot, &GO) {
        Ok(None) => {}
        Ok(Some(new)) => *snapshot = new,
        Err(Error::Conflict) => *snapshot = checkout.sync(&GO).unwrap(),
        Err(e) => panic!("{e:?}"),
    }
    links(snapshot)
}

#[test]
fn a_jar_that_comes_and_goes_changes_the_links() {
    let p = Project::new();
    let (checkout, _) = p.attach(&p.cache);
    let mut snapshot = checkout.sync(&GO).unwrap();
    assert_eq!(
        (links(&snapshot), snapshot.libraries),
        (vec![OTHER.into()], 0)
    );

    p.download("1.0", true);
    let with = next(&checkout, &mut snapshot);
    assert_eq!(
        (with.clone(), snapshot.libraries),
        (vec![LINK.into(), OTHER.into()], 1)
    );
    assert!(snapshot.changed.is_empty());
    assert!(checkout.refresh(&snapshot, &GO).unwrap().is_none());
    assert_eq!(p.cold(), with);
    assert_eq!(p.fresh(), with);

    // Another content in its place.
    p.download("1.0", false);
    assert_eq!(next(&checkout, &mut snapshot), [OTHER]);
    assert_eq!(p.cold(), [OTHER]);
    p.download("1.0", true);
    assert_eq!(next(&checkout, &mut snapshot), with);

    // One that is damaged is as none.
    fs::write(p.jar("1.0"), b"PK").unwrap();
    assert_eq!(next(&checkout, &mut snapshot), [OTHER]);
    assert_eq!(p.cold(), [OTHER]);
    p.download("1.0", true);
    assert_eq!(p.cold(), with);
    fs::remove_file(p.jar("1.0")).unwrap();
    assert_eq!(next(&checkout, &mut snapshot), [OTHER]);
    assert_eq!(
        (p.cold(), p.fresh()),
        (vec![OTHER.into()], vec![OTHER.into()])
    );
}

#[test]
fn an_edit_keeps_the_types_of_the_jars() {
    let p = Project::new();
    p.download("1.0", true);
    let (checkout, _) = p.attach(&p.cache);
    let mut snapshot = checkout.sync(&GO).unwrap();
    // The baseline has them already.
    assert!(snapshot.reused && snapshot.replaced.is_empty());
    assert_eq!(links(&snapshot), [LINK, OTHER]);
    p.write("src/Use.java", &USE.replace("    tool.stop();\n", ""));
    assert_eq!(next(&checkout, &mut snapshot), [LINK]);
    assert_eq!(snapshot.changed, ["src/Use.java"]);
    assert_eq!(
        (p.cold(), p.fresh()),
        (vec![LINK.into()], vec![LINK.into()])
    );
    // A new first file takes over the mark.
    p.write("src/A.java", "class A {}\n");
    assert_eq!(next(&checkout, &mut snapshot), [LINK]);
    p.commit("second");
    assert_eq!(
        (p.cold(), p.fresh()),
        (vec![LINK.into()], vec![LINK.into()])
    );
}

#[test]
fn a_build_file_decides_which_jar_counts() {
    let p = Project::new();
    p.download("1.0", false);
    p.download("2.0", true);
    let (checkout, _) = p.attach(&p.cache);
    let mut snapshot = checkout.sync(&GO).unwrap();
    assert_eq!(links(&snapshot), [OTHER]);
    p.write("build.gradle.kts", &build("2.0"));
    assert_eq!(next(&checkout, &mut snapshot), [LINK, OTHER]);
    assert_eq!(p.cold(), [LINK, OTHER]);
    p.write("build.gradle.kts", &build("3.+"));
    assert_eq!(next(&checkout, &mut snapshot), [OTHER]);
    p.git(&["checkout", "-q", "."]);
    fs::remove_file(p.repo.join("build.gradle.kts")).unwrap();
    assert_eq!(next(&checkout, &mut snapshot), [OTHER]);
    assert_eq!(p.cold(), [OTHER]);
}

#[test]
fn graphs_for_others_use_no_jars() {
    let p = Project::new();
    p.download("1.0", true);
    assert_eq!(p.cold(), [LINK, OTHER]);
    // A baseline that is made without a checkout's jars has its own key.
    let project = inventory::Project::default();
    let config = config(&EXTRACTOR, &project);
    let git = discover(&p.repo, &config).unwrap();
    assert!(cache::pin(&p.cache, &git).unwrap().is_none());
}
