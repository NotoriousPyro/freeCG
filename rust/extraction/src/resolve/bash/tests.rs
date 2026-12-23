// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Recovering.extract_for_resolution(path, "bash", source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `source -kind-> target`, by the qualified names and lines of both.
fn links(files: &Files) -> Vec<String> {
    let name = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == id).unwrap();
        let text = |key: &str| node[key].as_str().unwrap().to_owned();
        match node["kind"].as_str().unwrap() {
            "file" => text("qualifiedName"),
            _ => format!("{}#{}", text("filePath"), text("qualifiedName")),
        }
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let end = |key: &str| name(e[key].as_str().unwrap());
            format!(
                "{} -{}-> {}",
                end("source"),
                e["kind"].as_str().unwrap(),
                end("target")
            )
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(links(&files(sources)), expected);
}

const LIB: (&str, &str) = (
    "lib/util.sh",
    "readonly VERSION=1\n# Print it.\nlog() { echo \"$1\"; }\nfunction my::die { log \"$@\"; exit 1; }\n",
);

#[test]
fn functions_come_from_sourced_files() {
    let sources = [
        LIB,
        (
            "bin/tool",
            r#"#!/usr/bin/env bash
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd -P)"
source "$DIR/../lib/util.sh"
. "${BASH_SOURCE%/*}/../lib/more.sh"
trap 'cleanup $?; log bye' EXIT
trap stop INT
cleanup() { rm -f x; }
stop() { :; }
main() {
  local out="$(log "$VERSION" | grep log)"
  if ! more; then my::die "log"; fi
  cat <<TXT
$(stop)
TXT
  $cmd stop; eval "stop"; command log; "$DIR/run.sh" a; bash ./scripts/go.sh -x
}
main "$@"
"#,
        ),
        ("bin/run.sh", "#!/bin/sh\nunknown\ngrep x\n"),
        ("lib/more.sh", "more() { log more; stop; }\ngrep() { :; }\n"),
        (
            "scripts/go.sh",
            "source \"$ROOT/lib/more.sh\"\nsource \"$ROOT/more.sh\"\nmore\n",
        ),
    ];
    check(
        &sources,
        &[
            "bin/tool -imports-> lib/util.sh",
            "bin/tool -imports-> lib/more.sh",
            "bin/tool -references-> bin/tool#cleanup",
            "bin/tool -references-> lib/util.sh#log",
            "bin/tool -references-> bin/tool#stop",
            "bin/tool -calls-> bin/tool#main",
            "bin/tool#main -references-> lib/util.sh#VERSION",
            "bin/tool#main -calls-> lib/util.sh#log",
            "bin/tool#main -calls-> lib/more.sh#grep",
            "bin/tool#main -calls-> lib/more.sh#more",
            "bin/tool#main -calls-> lib/util.sh#my::die",
            "bin/tool#main -calls-> bin/tool#stop",
            "bin/tool#main -calls-> bin/run.sh",
            "bin/tool#main -calls-> scripts/go.sh",
            "lib/more.sh#more -calls-> lib/util.sh#log",
            "lib/more.sh#more -calls-> bin/tool#stop",
            "lib/util.sh#my::die -calls-> lib/util.sh#log",
            "scripts/go.sh -imports-> lib/more.sh",
            "scripts/go.sh -calls-> lib/more.sh#more",
        ],
    );
}

#[test]
fn bats_tests_are_callers() {
    let sources = [
        LIB,
        (
            "test/a.bats",
            r#"#!/usr/bin/env bats
load helper
setup() { . "$(dirname "$BATS_TEST_DIRNAME")/lib/util.sh"; }
@test "it's \"one\" {" {
  mock() { :; }
  run mock a
  run -1 log 'x'
  ready
}
@test 'two' {
  mock
  mock() { log; }
  mock
}
"#,
        ),
        ("test/helper.bash", "ready() { :; }\n"),
    ];
    check(
        &sources,
        &[
            "lib/util.sh#my::die -calls-> lib/util.sh#log",
            "test/a.bats -imports-> test/helper.bash",
            "test/a.bats#setup -imports-> lib/util.sh",
            "test/a.bats#it's \\\"one\\\" { -calls-> test/a.bats#mock",
            "test/a.bats#it's \\\"one\\\" { -calls-> lib/util.sh#log",
            "test/a.bats#it's \\\"one\\\" { -calls-> test/helper.bash#ready",
            "test/a.bats#two -calls-> test/a.bats#mock",
            "test/a.bats#mock -calls-> lib/util.sh#log",
        ],
    );
}

#[test]
fn a_broken_function_hides_no_other() {
    let sources = [
        LIB,
        (
            "a.sh",
            "one() {\n  log\n}\nbad() {\n  [[ $x = *\"a \\`$y\\` b\"* ]] || log\n}\nX=1\none\ntwo() {\n  one\n}\ntwo\n",
        ),
    ];
    let found = links(&files(&sources));
    for link in [
        "#one -calls-> lib/util.sh#log",
        " -calls-> a.sh#one",
        "#two -calls-> a.sh#one",
    ] {
        assert!(
            found.contains(&format!("a.sh{link}")),
            "{link} in {found:?}"
        );
    }
}

#[test]
fn a_line_break_ends_a_command() {
    let source = "t() {\n  [ \"$(g -c n <<<\"$o\")\" -eq 0 ]\n  echo $'x' >>\"m\"\n  log a \\\n    my::die\n  [ \"$l\" == \"ok\" ]\n  my::die x\n}\n";
    check(
        &[LIB, ("a.sh", source)],
        &[
            "lib/util.sh#my::die -calls-> lib/util.sh#log",
            "a.sh#t -calls-> lib/util.sh#log",
            "a.sh#t -calls-> lib/util.sh#my::die",
        ],
    );
}

#[test]
fn stand_ins_of_tests_serve_no_other_file() {
    let sources = [
        ("lib.sh", "work() { tool; fetch; }\n"),
        ("helper.bash", "setup() { fetch() { :; }; }\n"),
        ("a.bats", ": lib.sh\n\\. ./lib.sh\nload helper\ntool() { :; }\n@test 'a' {\n  \\work\n  fetch\n}\n"),
    ];
    check(
        &sources,
        &[
            "a.bats -imports-> helper.bash",
            "a.bats -imports-> lib.sh",
            "a.bats#a -calls-> helper.bash#fetch",
            "a.bats#a -calls-> lib.sh#work",
        ],
    );
}

#[test]
fn functions_of_a_program_are_its_own() {
    let sources = [
        ("bin/tool", "#!/bin/sh\nskip() { :; }\nonly() { :; }\n"),
        ("lib/a.sh", "skip() { :; }\n"),
        ("b.sh", "skip\nonly\n"),
    ];
    check(&sources, &["b.sh -calls-> lib/a.sh#skip"]);
}

#[test]
fn an_edit_moves_a_link() {
    let mut all = files(&[
        ("a.sh", ". ./b.sh\nrun_it\n"),
        ("b.sh", "run_it() { :; }\n"),
        ("c.sh", "run_it() { :; }\n"),
    ]);
    assert_eq!(
        links(&all),
        ["a.sh -calls-> b.sh#run_it", "a.sh -imports-> b.sh"]
    );
    let new = files(&[("b.sh", "stop_it() { :; }\n")]);
    all.remove("b.sh");
    all.insert("b.sh".into(), new.at(0).1.clone());
    assert_eq!(
        links(&all),
        ["a.sh -calls-> c.sh#run_it", "a.sh -imports-> b.sh"]
    );
}
