// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::files::Files;
use crate::local::Extractor;
use crate::value::Value;

fn read(path: &str, source: &str) -> (String, Value) {
    let language = match path.rsplit('.').next() {
        Some("xml") => "xml",
        Some("kts" | "kt") => "kotlin",
        Some("java") => "java",
        Some("properties") => "properties",
        _ => "gradle",
    };
    let file = Extractor::Recovering.extract_for_resolution(path, language, source);
    (path.to_owned(), file.unwrap())
}

fn files(sources: &[(&str, &str)]) -> Files {
    let files = sources.iter().map(|(path, source)| read(path, source));
    files.collect()
}

/// Links as `file:line owner > file:line name kind` in the order of their text.
fn links(files: &Files) -> Vec<String> {
    let mut places = std::collections::HashMap::new();
    for (path, file) in files.iter() {
        for node in file["nodes"].as_array().into_iter().flatten() {
            let name = node["name"].as_str().unwrap();
            let name = if node["kind"] == "file" { "-" } else { name };
            places.insert(
                node["id"].as_str().unwrap(),
                (path, name, format!("{path}:{} {name}", node["startLine"])),
            );
        }
    }
    let mut out: Vec<_> = super::edges(files)
        .iter()
        .map(|e| {
            let (from, to) = (
                &places[e.source.as_str().unwrap()],
                &places[e.target.as_str().unwrap()],
            );
            let kind = e.kind.as_str().unwrap();
            format!("{}:{} {} > {} {kind}", from.0, e.line, from.1, to.2)
        })
        .collect();
    out.sort();
    out
}

const ROOT: &str = "<?xml version=\"1.0\"?>
<project xmlns=\"http://maven.apache.org/POM/4.0.0\">
  <groupId>org.x</groupId>
  <artifactId>top</artifactId>
  <version>${revision}</version>
  <modules>
    <module>core</module>
    <module>app</module>
  </modules>
  <properties>
    <revision>2.0</revision>
    <!-- <lib>${revision}</lib> -->
    <lib>1.1</lib>
  </properties>
  <dependencyManagement><dependencies>
    <dependency>
      <groupId>${project.groupId}</groupId>
      <artifactId>core</artifactId>
      <version>${project.version}</version>
    </dependency>
    <dependency>
      <groupId>org.x</groupId>
      <artifactId>app</artifactId>
      <version>1.0</version>
    </dependency>
  </dependencies></dependencyManagement>
</project>
";

const CORE: &str = "<project>
  <parent>
    <groupId>org.x</groupId>
    <artifactId>top</artifactId>
    <version>${revision}</version>
  </parent>
  <artifactId>core</artifactId>
</project>
";

const APP: &str = "<project>
  <parent>
    <groupId>org.x</groupId>
    <artifactId>top</artifactId>
    <version>${revision}</version>
  </parent>
  <artifactId>app</artifactId>
  <dependencies>
    <dependency>
      <groupId>org.x</groupId>
      <artifactId>core</artifactId>
      <exclusions><exclusion><groupId>org.x</groupId><artifactId>top</artifactId></exclusion></exclusions>
    </dependency>
    <dependency>
      <groupId>org.lib</groupId>
      <artifactId>lib</artifactId>
      <version>${lib}</version>
    </dependency>
    <dependency>
      <groupId>org.x</groupId>
      <artifactId>core</artifactId>
      <version>1.0</version>
    </dependency>
  </dependencies>
  <profiles><profile><id>a</id><dependencies><dependency>
      <groupId>org.x</groupId>
      <artifactId>core</artifactId>
      <version>2.0</version>
  </dependency></dependencies></profile></profiles>
</project>
";

#[test]
fn modules_of_maven_need_each_other() {
    let mut files = files(&[
        ("app/pom.xml", APP),
        ("core/pom.xml", CORE),
        ("pom.xml", ROOT),
    ]);
    let expected = [
        "app/pom.xml:11 app > core/pom.xml:1 core imports",
        "app/pom.xml:17 app > pom.xml:13 lib references",
        "app/pom.xml:27 app > core/pom.xml:1 core imports",
        "app/pom.xml:4 app > pom.xml:2 top imports",
        "app/pom.xml:5 app > pom.xml:11 revision references",
        "core/pom.xml:4 core > pom.xml:2 top imports",
        "core/pom.xml:5 core > pom.xml:11 revision references",
        "pom.xml:18 top > core/pom.xml:1 core references",
        "pom.xml:5 top > pom.xml:11 revision references",
        "pom.xml:7 top > core/pom.xml:1 core references",
        "pom.xml:8 top > app/pom.xml:1 app references",
    ];
    assert_eq!(links(&files), expected);

    // After an edit the module has another name, and no one needs it.
    let (path, file) = read(
        "core/pom.xml",
        &CORE.replace("<artifactId>core<", "<artifactId>base<"),
    );
    files.insert(path, file);
    let after = links(&files);
    assert!(after.contains(&"pom.xml:7 top > core/pom.xml:1 base references".into()));
    assert!(
        !after.iter().any(|l| l.ends_with("base imports")),
        "{after:?}"
    );
}

/// A pom with a property outside of profiles, uses of it, and profiles.
fn profiled(plain: &str, profiles: &[(&str, &str)]) -> String {
    let profiles = profiles.iter().map(|(when, body)| {
        let when = if when.is_empty() {
            String::new()
        } else {
            format!("<activation>{when}</activation>")
        };
        format!("<profile>{when}<properties>{body}</properties></profile>\n")
    });
    format!(
        "<project><groupId>g</groupId><artifactId>a</artifactId>\n<name>${{p}}</name>\n\
         <properties>{plain}</properties>\n<profiles>\n{}</profiles></project>",
        profiles.collect::<String>()
    )
}

/// The lines of the declarations that uses of `p` lead to: `use > declaration`.
fn uses(source: &str) -> Vec<String> {
    let links = links(&files(&[("pom.xml", source)]));
    let short = |l: &String| {
        let l = l.replace("pom.xml:", "").replace(" references", "");
        l.replace(" a > ", " > ").replace(" p", "")
    };
    links.iter().map(short).collect()
}

#[test]
fn a_property_means_the_declaration_of_a_plain_build() {
    let (p1, p2) = ("<p>1</p>", "<p>2</p>");
    let default = "<activeByDefault>true</activeByDefault>";
    let jdk = "<jdk>[17,)</jdk>";
    let given = "<property><name>x</name></property>";
    let absent = "<property><name>!x</name></property>";
    let system = "<property><name>!java.vendor</name></property>";
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: [Case; 14] = [
        // One that needs an option or a machine does not win.
        (p1, &[("", p2)], &["2 > 3"]),
        (p1, &[(given, p2)], &["2 > 3"]),
        (p1, &[(jdk, p2)], &["2 > 3"]),
        (p1, &[(system, p2)], &["2 > 3"]),
        (p1, &[(&format!("{jdk}{given}"), p2)], &["2 > 3"]),
        // One that is active for sure does.
        (p1, &[(default, p2)], &["2 > 5"]),
        (p1, &[(absent, p2)], &["2 > 5"]),
        (p1, &[(&format!("{given}{default}"), p2)], &["2 > 5"]),
        // Another active one turns off those by default, and the JDK could do that.
        (p1, &[(default, p2), (absent, "")], &["2 > 3"]),
        (p1, &[(default, p2), (jdk, "")], &[]),
        // Nothing holds without the profile.
        ("", &[("", p1)], &[]),
        ("", &[(jdk, p1)], &[]),
        // A use in a profile has the value of that profile, unless a later one can win.
        (p1, &[("", "<p>2</p><q>${p}</q>")], &["2 > 3", "5 > 5"]),
        (p1, &[(jdk, "<p>2</p><q>${p}</q>"), (jdk, p2)], &["2 > 3"]),
    ];
    for (plain, profiles, expected) in cases {
        let source = profiled(plain, profiles);
        assert_eq!(uses(&source), expected, "{source}");
    }
}

#[test]
fn a_name_with_a_property_has_the_value_of_a_plain_build() {
    let root = |second: &str| {
        let own = "<groupId>g</groupId><artifactId>top</artifactId><version>1</version>";
        let profiles = "<profile><id>s</id><activation><jdk>17</jdk></activation>";
        format!(
            "<project>{own}\n<modules><module>lib</module><module>app</module></modules>\n\
             <properties><s>2.12</s></properties>\n<profiles>{profiles}\n\
             <properties><s>{second}</s></properties></profile></profiles></project>"
        )
    };
    let parent =
        "<parent><groupId>g</groupId><artifactId>top</artifactId><version>1</version></parent>";
    let lib = format!("<project>{parent}\n<artifactId>lib_${{s}}</artifactId></project>");
    let need = "<dependency><groupId>g</groupId>\n<artifactId>lib_2.12</artifactId></dependency>";
    let app = format!(
        "<project>{parent}\n<artifactId>app</artifactId>\n<dependencies>{need}</dependencies></project>"
    );
    let mut files = files(&[
        ("app/pom.xml", &app),
        ("lib/pom.xml", &lib),
        ("pom.xml", &root("2.12")),
    ]);
    let wanted = "app/pom.xml:4 app > lib/pom.xml:1 lib_${s} imports".to_owned();
    assert!(links(&files).contains(&wanted), "{:?}", links(&files));
    // Also if the profile has another value, and not after an edit of the plain one.
    for (source, found) in [
        (root("2.13"), true),
        (root("2.13").replace("<s>2.12", "<s>2.11"), false),
    ] {
        let (path, file) = read("pom.xml", &source);
        files.insert(path, file);
        assert_eq!(links(&files).contains(&wanted), found);
    }
}

#[test]
fn a_pom_keeps_its_file_and_other_xml_gets_nothing() {
    let (_, pom) = read("pom.xml", ROOT);
    let kinds = |file: &Value| {
        let nodes = file["nodes"].as_array().unwrap().iter();
        nodes
            .map(|n| n["kind"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(&pom), ["file", "module", "property", "property"]);
    assert_eq!(pom["nodes"][1]["qualifiedName"], "org.x:top");
    let (_, other) = read("a.xml", ROOT);
    assert_eq!(kinds(&other), ["file"]);
    // Cut off anywhere, a file does not stop the index.
    for end in 0..ROOT.len() {
        read("pom.xml", &ROOT[..end]);
    }
}

const SETTINGS: &str = "pluginManagement { includeBuild(\"build-logic\") }
rootProject.name = \"my-app\"
include(\":core\", \"libs:http-client\")
include(\":tool\")
project(\":tool\").projectDir = file(\"extra/tool\")
project(\":libs:http-client\").name = \"http\"
listOf(\"a\", \"b\").forEach { include(\":$it\") }
";

const CATALOG: &str = "[versions]
okio = \"3.0\" # used below
[libraries]
okio = { module = \"com.x:okio\", version.ref = \"okio\" }
okio-fake = \"com.x:fake:1\"
[bundles]
io = [\"okio\", \"okio-fake\"]
[plugins]
site = { id = \"com.x.site\", version.ref = \"okio\" }
";

const CORE_KTS: &str = "plugins {
  id(\"my.conventions\")
  alias(libs.plugins.site)
  id(\"com.other\") version \"1\"
}
dependencies {
  api(project(\":tool\"))
  api(projects.libs.http) // projects.core
  implementation(libs.okio.fake)
  implementation(libs.bundles.io)
  implementation(\"com.x:okio:${libs.versions.okio.get()}\")
  testImplementation(project(\":gone\"))
}
val make by tasks.registering(Copy::class) { dependsOn(tasks.named(\"prepare\")) }
tasks.register<Copy>(\"prepare\")
tasks.jar { dependsOn(make) }
tasks.named(\"check\") { finalizedBy(\"prepare\") }
val token: String by project
subprojects { tasks.jar { dependsOn(make) } }
";

const CONVENTIONS: &str = "plugins { `java-library` }
tasks.register(\"docs\") { mustRunAfter(\"prepare\") }
val libs = extensions.getByType(VersionCatalogsExtension::class.java).named(\"libs\")
dependencies { \"api\"(libs.findLibrary(\"okio-fake\").get()) }
";

#[test]
fn scripts_of_kotlin_name_projects_tasks_and_aliases() {
    let files = files(&[
        ("build-logic/settings.gradle.kts", ""),
        (
            "build-logic/src/main/kotlin/my.conventions.gradle.kts",
            CONVENTIONS,
        ),
        ("core/build.gradle.kts", CORE_KTS),
        ("extra/tool/build.gradle.kts", ""),
        ("gradle.properties", "# a\ntoken=secret\n"),
        ("gradle/libs.versions.toml", CATALOG),
        ("libs/http-client/http.gradle.kts", ""),
        ("settings.gradle.kts", SETTINGS),
    ]);
    let found = links(&files);
    let expected = [
        "build-logic/src/main/kotlin/my.conventions.gradle.kts:2 docs > core/build.gradle.kts:15 prepare references",
        "build-logic/src/main/kotlin/my.conventions.gradle.kts:4 - > gradle/libs.versions.toml:5 okio-fake references",
        "core/build.gradle.kts:10 - > gradle/libs.versions.toml:7 io references",
        "core/build.gradle.kts:11 - > gradle/libs.versions.toml:2 okio references",
        "core/build.gradle.kts:14 make > core/build.gradle.kts:15 prepare calls",
        "core/build.gradle.kts:16 - > core/build.gradle.kts:14 make calls",
        "core/build.gradle.kts:17 - > core/build.gradle.kts:15 prepare calls",
        "core/build.gradle.kts:18 - > gradle.properties:2 token references",
        "core/build.gradle.kts:19 - > core/build.gradle.kts:14 make calls",
        "core/build.gradle.kts:2 - > build-logic/src/main/kotlin/my.conventions.gradle.kts:1 - imports",
        "core/build.gradle.kts:3 - > gradle/libs.versions.toml:9 site references",
        "core/build.gradle.kts:7 - > settings.gradle.kts:4 tool imports",
        "core/build.gradle.kts:8 - > settings.gradle.kts:3 http imports",
        "core/build.gradle.kts:9 - > gradle/libs.versions.toml:5 okio-fake references",
        "gradle/libs.versions.toml:4 okio > gradle/libs.versions.toml:2 okio references",
        "gradle/libs.versions.toml:7 io > gradle/libs.versions.toml:4 okio references",
        "gradle/libs.versions.toml:7 io > gradle/libs.versions.toml:5 okio-fake references",
        "gradle/libs.versions.toml:9 site > gradle/libs.versions.toml:2 okio references",
        "settings.gradle.kts:1 - > build-logic/settings.gradle.kts:1 - imports",
        "settings.gradle.kts:3 core > core/build.gradle.kts:1 - references",
        "settings.gradle.kts:3 http > libs/http-client/http.gradle.kts:1 - references",
        "settings.gradle.kts:4 tool > extra/tool/build.gradle.kts:1 - references",
    ];
    assert_eq!(found, expected);
    // The value of a property can be a secret.
    let nodes = files.get("gradle.properties").unwrap()["nodes"].to_string();
    assert!(!nodes.contains("secret"));
}

/// The nodes of a build must not become the owners of what Kotlin finds in the same script.
#[test]
fn uses_in_a_script_stay_with_kotlin() {
    let files = files(&[
        (
            "build.gradle.kts",
            "tasks.register<Greet>(\"greet\") {\n  text = Names.first\n}\n",
        ),
        (
            "buildSrc/src/main/kotlin/Greet.kt",
            "open class Greet\nobject Names { val first = \"a\" }\n",
        ),
    ]);
    let script = &files.get("build.gradle.kts").unwrap()["nodes"];
    let made = |n: &&Value| n["language"] == "gradle";
    let nodes = || script.as_array().unwrap().iter();
    assert_eq!(nodes().filter(made).count(), 1);
    let own = &nodes().find(|n| n["kind"] == "file").unwrap()["id"];
    let edges = crate::resolve::resolve(&files).edges;
    let from: Vec<_> = edges.iter().map(|e| e["source"] == *own).collect();
    assert!(from.len() >= 2 && from.iter().all(|own| *own), "{from:?}");
}

const GROOVY: &str = "apply from: \"$rootDir/gradle/extra.gradle\"
apply plugin: 'my.plugin'
def pattern = ~/it's/
subprojects {
  task all(type: Copy) {}
}
project(':a') {
  dependencies {
    implementation project(':b')
    implementation libs.okio
    testImplementation(project(path: ':b', configuration: 'test')) { transitive = false }
  }
  task version() { doLast { println 'dependsOn x' } }
  jar { dependsOn version, 'all' }
  jar.finalizedBy tasks.named('all')
}
project(':b') {
  tasks.create(name: 'version', dependsOn: ':a:version')
  jar.dependsOn 'version'
}
configure(project(':a')) { evaluationDependsOn(':b') }
/* project(':b') */
";

#[test]
fn scripts_of_groovy_keep_the_projects_of_a_file_apart() {
    let files = files(&[
        ("build.gradle", GROOVY),
        ("buildSrc/build.gradle", "gradlePlugin { plugins { my { id = 'my.plugin'\n implementationClass = 'x.MyPlugin' } } }"),
        ("buildSrc/src/main/java/x/MyPlugin.java", "package x;\nclass MyPlugin {}\n"),
        ("gradle/extra.gradle", "ext { libs = [okio: 'a:b:1'] }"),
        ("settings.gradle", "include 'a',\n  'b'\n"),
    ]);
    let expected = [
        "build.gradle:1 - > gradle/extra.gradle:1 - imports",
        "build.gradle:11 project(:a) > settings.gradle:2 b imports",
        "build.gradle:14 project(:a) > build.gradle:13 version calls",
        "build.gradle:14 project(:a) > build.gradle:5 all calls",
        "build.gradle:15 project(:a) > build.gradle:5 all calls",
        "build.gradle:17 - > settings.gradle:2 b references",
        "build.gradle:18 version > build.gradle:13 version calls",
        "build.gradle:19 project(:b) > build.gradle:18 version calls",
        "build.gradle:2 - > buildSrc/src/main/java/x/MyPlugin.java:2 MyPlugin imports",
        "build.gradle:21 - > settings.gradle:1 a references",
        "build.gradle:21 project(:a) > settings.gradle:2 b references",
        "build.gradle:7 - > settings.gradle:1 a references",
        "build.gradle:9 project(:a) > settings.gradle:2 b imports",
        "settings.gradle:1 : > build.gradle:1 - references",
    ];
    assert_eq!(links(&files), expected);
    for end in 0..GROOVY.len() {
        read("build.gradle", &GROOVY[..end]);
        read("build.gradle.kts", &GROOVY[..end]);
    }
    read("build.gradle", &"a { ".repeat(5000));
}
