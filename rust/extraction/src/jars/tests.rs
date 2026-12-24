// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
use super::named::{libraries, Library};
use super::{caches::Caches, store, Jar, Set};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub mod write;
use write::{class, jar, jar_of, method, Class, Method};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("freecg-jars-{}-{next}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        path
    }

    fn set(&self, classes: &[Class]) -> Set {
        let path = self.write("lib.jar", &jar_of(classes));
        Set(vec![Arc::new(Jar::read(&path).unwrap())])
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `Box<T>` with `T get()` and `static <T> Box<T> of(T)`, and functions of a Kotlin file.
fn library() -> Vec<Class> {
    let mut library = class(
        "lib/Box",
        vec![
            Method {
                generic: Some("()TT;"),
                ..method("get", "()Ljava/lang/Object;")
            },
            Method {
                generic: Some("<T:Ljava/lang/Object;>(TT;)Llib/Box<TT;>;"),
                flags: 9,
                ..method("of", "(Ljava/lang/Object;)Llib/Box;")
            },
            method("unused", "()Llib/Never;"),
        ],
    );
    library.generic = Some("<T:Ljava/lang/Object;>Ljava/lang/Object;");
    let mut functions = class(
        "lib/BoxKt",
        vec![Method {
            generic: Some("<T:Ljava/lang/Object;>(Llib/Box<TT;>;)TT;"),
            flags: 9,
            first: Some("$this$open"),
            ..method("open", "(Llib/Box;)Ljava/lang/Object;")
        }],
    );
    functions.kotlin = Some(2);
    vec![library, functions, class("lib/Never", vec![])]
}

const JAVA: &str = "import lib.Box;
class Use {
  void run(Tool tool) {
    Box.of(tool).get().start();
    get();
  }
}
";
const TOOL: (&str, &str) = ("Tool.java", "class Tool {\n  void start() {}\n}\n");

fn links(sources: &[(&str, &str)], set: &Set) -> Vec<String> {
    let lines = crate::resolve::jvm::resolved_with(sources, set).into_iter();
    lines.filter(|line| line.contains(" calls ")).collect()
}

#[test]
fn a_type_from_a_jar_leads_to_the_project() {
    let folder = Folder::new();
    let set = folder.set(&library());
    let java = [("Use.java", JAVA), TOOL];
    let start = "4 calls Box.of(tool).get().start > Tool.java:2";
    assert!(
        links(&java, &set).contains(&start.to_owned()),
        "{:?}",
        links(&java, &set)
    );
    assert!(!links(&java, &Set::default()).contains(&start.to_owned()));
    // Nothing of the jar is a target.
    let targets = links(&java, &set);
    assert!(targets
        .iter()
        .all(|line| line.ends_with("> -") || line.ends_with("> Tool.java:2")));

    let kotlin =
        "import lib.Box\nimport lib.open\nfun run(box: Box<Tool>) {\n  box.open().start()\n}\n";
    let kotlin = [("Use.kt", kotlin), TOOL];
    let found = links(&kotlin, &set);
    assert!(
        found.contains(&"4 calls start > Tool.java:2".to_owned()),
        "{found:?}"
    );
}

#[test]
fn a_class_of_the_project_counts_before_that_of_a_jar() {
    let folder = Folder::new();
    let set = folder.set(&library());
    let own = "package lib;\npublic class Box<T> {\n  public T get() { return null; }\n  public static <T> Box<T> of(T t) { return null; }\n}\n";
    let sources = [("Use.java", JAVA), TOOL, ("lib/Box.java", own)];
    assert_eq!(links(&sources, &set), links(&sources, &Set::default()));
}

#[test]
fn only_what_the_project_names_is_read() {
    let folder = Folder::new();
    let set = folder.set(&library());
    let mut wanted = super::Wanted::default();
    wanted.paths.insert("lib.Box");
    wanted.names.extend(["Box", "get"]);
    let found = super::reach(&set, &wanted, &|_, _, _| false);
    let names: Vec<_> = found
        .iter()
        .flat_map(|f| &f.1.types)
        .map(|t| &*t.name)
        .collect();
    assert_eq!(names, ["Box"]);
    let members: Vec<_> = found
        .iter()
        .flat_map(|f| &f.1.members)
        .map(|m| &*m.name)
        .collect();
    assert_eq!(members, ["get"]);
    assert!(super::reach(&set, &wanted, &|_, name, _| name == "Box").is_empty());
}

#[test]
fn damaged_jars_do_no_harm() {
    let folder = Folder::new();
    let good = jar_of(&library());
    // A cheap series of numbers that are the same in every run.
    let mut seed = 7u64;
    let mut next = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    for round in 0..600 {
        let mut data = good.clone();
        if round % 4 == 0 {
            data.truncate(next(good.len()));
        } else {
            for _ in 0..=next(4) {
                let at = next(data.len());
                data[at] = [0, 1, 0x7f, 0x80, 0xff, next(256) as u8][next(6)];
            }
        }
        let path = folder.write("bad.jar", &data);
        if let Some(jar) = Jar::read(&path) {
            let set = Set(vec![Arc::new(jar)]);
            links(&[("Use.java", JAVA), TOOL], &set);
        }
    }
    assert!(Jar::read(&folder.0).is_none());
    assert!(Jar::read(&folder.write("empty.jar", b"")).is_none());
}

#[test]
fn deep_and_endless_classes_do_no_harm() {
    let folder = Folder::new();
    // Each class is inside the next one, and the last inside the first.
    let count = 20_000;
    let name = |at: usize| format!("lib/A{at}");
    let mut text = String::new();
    for at in 0..count {
        let outer = name((at + 1) % count);
        let own = name(at);
        text += &format!("Cc\t{own}\t{outer}\tA\tL{outer};\nm\tgo\t()L{outer};\n");
    }
    text += "Cc\tlib/Top\t-\tTop\tLlib/A0;\n";
    let set = Set(vec![Arc::new(Jar::of(text))]);
    let source = "import lib.Top;\nclass Use {\n  void run(Top top) { top.go().go().go(); }\n}\n";
    links(&[("Use.java", source)], &set);

    let nested = format!(
        "()Llib/Box<{}Llib/Box;{};",
        "Llib/Box<".repeat(5000),
        ">;".repeat(5000)
    );
    let nested: &'static str = nested.leak();
    let set = folder.set(&[class(
        "lib/Box",
        vec![Method {
            generic: Some(nested),
            ..method("get", "()Llib/Box;")
        }],
    )]);
    links(&[("Use.java", JAVA)], &set);
}

#[test]
fn members_that_share_a_long_signature_do_no_harm() {
    let long = format!("({})V", "I".repeat(8000));
    let mut data = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61, 0, 5, 7, 0, 2];
    for text in ["A", "f", &long] {
        data.push(1);
        data.extend((text.len() as u16).to_be_bytes());
        data.extend(text.as_bytes());
    }
    // Public, class 1, without a base, interfaces and fields.
    data.extend([0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
    let read = |count: u16| {
        let methods = [0, 1, 0, 3, 0, 4, 0, 0].repeat(count.into());
        let data = [&data[..], &count.to_be_bytes(), &methods, &[0, 0]].concat();
        let mut text = String::new();
        (super::class::read(&data, &mut text), text.len())
    };
    assert!(matches!(read(2), (Some(()), 16_000..)));
    let (all, len) = read(60_000);
    assert!(all.is_none() && len < 9 << 20);
}

#[test]
fn a_jar_is_read_once() {
    let folder = Folder::new();
    let path = folder.write("lib.jar", &jar_of(&library()));
    let kept = store::Store::new(folder.0.join("jars"));
    let stamp = store::stamp(&path).unwrap();
    let hash = kept.hash(&path, stamp).unwrap();
    // With the same size and time it is not opened again.
    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, vec![0; stamp.0 as usize]).unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    assert_eq!(kept.hash(&path, stamp).as_ref(), Some(&hash));
    let read = kept.load(&path, stamp, &hash).unwrap();
    assert!(read.text().contains("lib/Box"));
    assert!(kept.load(&path, stamp, "other").is_none());

    // A file that is no jar is not tried again either.
    let bad = folder.write("bad.jar", b"PK");
    let stamp = store::stamp(&bad).unwrap();
    assert!(kept.hash(&bad, stamp).is_none() && kept.hash(&bad, stamp).is_none());
    // One with other files than classes has no lines.
    let other = folder.write("other.jar", &jar(&[("a.txt".into(), b"a".to_vec())]));
    assert_eq!(Jar::read(&other).unwrap().text(), "");
}

fn named(files: &[(&str, &str)]) -> Vec<String> {
    let files: Vec<_> = files
        .iter()
        .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
        .collect();
    let show = |l: Library| format!("{}:{}:{}", l.group, l.name, l.version);
    libraries(&files).into_iter().map(show).collect()
}

#[test]
fn build_files_name_libraries_with_exact_versions() {
    let catalog = r#"
[versions]
box = "1.2"
rich = { strictly = "2.0" }
range = "1.+"
[libraries]
a = { module = "org.a:a", version.ref = "box" }
b = { group = "org.b", name = "b", version = "3" }
c = "org.c:c:4.0"
d = { module = "org.d:d", version.ref = "rich" }
e = { module = "org.e:e", version.ref = "range" }
f = { module = "org.f:f" }
g = { group = '\\server\share', name = "g", version = "1" }
h = { group = "C:/other", name = "h", version = "1" }
i = { module = "org.i:x/y", version = "1" }
"#;
    assert_eq!(
        named(&[("gradle/libs.versions.toml", catalog)]),
        ["org.a:a:1.2", "org.b:b:3", "org.c:c:4.0", "org.d:d:2.0"]
    );
    let gradle = r#"
val boxVersion = "1.5"
dependencies {
  implementation("org.a:a:$boxVersion")
  testImplementation 'org.b:b:2.0'
  implementation("org.c:c:$unknown")
  implementation group: 'org.d', name: 'd', version: '7'
  implementation("org.e:e:[1.0,2.0)")
  implementation("../../x:y:1.0")
}
"#;
    assert_eq!(
        named(&[("build.gradle.kts", gradle)]),
        ["org.a:a:1.5", "org.b:b:2.0", "org.d:d:7"]
    );
    let sbt = "scalaVersion := \"2.13.16\"\nval cats = \"2.9.0\"\nlibraryDependencies ++= Seq(\n  \"org.a\" %% \"a\" % cats,\n  \"org.b\" % \"b\" % \"1.0\")\n";
    assert_eq!(
        named(&[("build.sbt", sbt)]),
        ["org.a:a_2.13:2.9.0", "org.b:b:1.0"]
    );
    let pom = "<project><groupId>g</groupId><artifactId>own</artifactId><version>1</version>
<properties><a.version>1.1</a.version></properties>
<dependencies>
<dependency><groupId>org.a</groupId><artifactId>a</artifactId><version>${a.version}</version></dependency>
<dependency><groupId>org.b</groupId><artifactId>b</artifactId></dependency>
</dependencies></project>";
    assert_eq!(named(&[("pom.xml", pom)]), ["org.a:a:1.1"]);
    let lock = "# a comment\norg.a:a:1.0=compileClasspath\norg.a:a:1.10=testCompileClasspath\norg.a:a:1.9=x\nempty=\n";
    assert_eq!(named(&[("gradle.lockfile", lock)]), ["org.a:a:1.10"]);
}

#[test]
fn every_cache_is_searched() {
    let folder = Folder::new();
    folder.write("m2/org/a/a/1/a-1.jar", b"");
    folder.write(
        "gradle/caches/modules-2/files-2.1/org.b/b/1/0abc/b-1.jar",
        b"",
    );
    folder.write("ivy/cache/org.c/c/jars/c-1.jar", b"");
    folder.write(
        "coursier/https/repo1.maven.org/maven2/org/d/d-jvm/1/d-jvm-1.jar",
        b"",
    );
    let at = |name: &str| Some(folder.0.join(name));
    let caches = Caches::new(at("m2"), at("gradle"), at("ivy"), at("coursier"));
    for (name, found) in [
        ("a", "a-1.jar"),
        ("b", "b-1.jar"),
        ("c", "c-1.jar"),
        ("d", "d-jvm-1.jar"),
    ] {
        let library = Library {
            group: format!("org.{name}"),
            name: name.into(),
            version: "1".into(),
        };
        let paths = caches.find(&library);
        assert_eq!(paths.len(), 1, "{name}");
        assert_eq!(paths[0].file_name().unwrap(), found);
        let other = Library {
            version: "2".into(),
            ..library
        };
        assert!(caches.find(&other).is_empty());
    }
}
