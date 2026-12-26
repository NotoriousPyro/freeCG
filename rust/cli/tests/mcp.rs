// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Drives `freecg mcp` over stdio through an edit, a merge conflict, a linked
//! worktree and malformed input.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn start(repo: &Path, cache: &Path, traversal: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .arg("mcp")
            .arg("--repo")
            .arg(repo)
            .arg("--cache")
            .arg(cache)
            .args(["--traversal", traversal])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", cache)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            next: 0,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).unwrap(), 0, "closed");
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string());
        let reply = self.read();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    /// Text of a tool result, and whether the tool reported an error.
    fn call(&mut self, tool: &str, arguments: Value) -> (String, bool) {
        let reply = self.request(
            "tools/call",
            json!({"name": format!("freecg_{tool}"), "arguments": arguments}),
        );
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        // Every answer ends with the version.
        let version = concat!("\n\nfreeCG ", env!("CARGO_PKG_VERSION"));
        let text = text.strip_suffix(version).expect("a version");
        (text.to_owned(), result["isError"] == true)
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> String {
        let (text, error) = self.call(tool, arguments);
        assert!(!error, "{tool}: {text}");
        text
    }
}

fn git(repo: &Path, cache: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", cache)
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn serves_a_changing_checkout() {
    changing_checkout("direct");
}

#[test]
fn serves_a_changing_checkout_from_a_snapshot() {
    changing_checkout("csr-wait");
}

fn changing_checkout(traversal: &str) {
    let root = std::env::temp_dir().join(format!("freecg-mcp-{}-{traversal}", std::process::id()));
    let (repo, linked, cache) = (root.join("main"), root.join("linked"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    let run = |args: &[&str]| assert!(git(&repo, &cache, args), "{args:?}");
    let source = |value: &str| {
        format!("export function sum(x:number){{return x+{value};}}\nexport function total(){{return sum(1);}}\n")
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "--local", "user.name", "Test"]);
    run(&["config", "--local", "user.email", "test@example.com"]);
    fs::write(repo.join("a.ts"), source("1")).unwrap();
    run(&["add", "a.ts"]);
    run(&["commit", "-qm", "one"]);
    run(&["worktree", "add", "-qb", "topic", "../linked"]);

    let mut mcp = Client::start(&repo, &cache, traversal);
    let hello = mcp.request("initialize", json!({"capabilities": {}}));
    assert_eq!(hello["result"]["serverInfo"]["name"], "freecg");
    mcp.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let instructions = hello["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("Call `freecg_explore` before"));
    let tools = mcp.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"][0]["name"], "freecg_explore");
    for tool in tools["result"]["tools"].as_array().unwrap() {
        assert!(tool["name"].as_str().unwrap().starts_with("freecg_"));
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }

    // Protocol errors leave the server running.
    mcp.send("{not json");
    assert_eq!(mcp.read()["error"]["code"], -32700);
    assert_eq!(mcp.request("nope", json!({}))["error"]["code"], -32601);
    assert_eq!(
        mcp.request("tools/call", json!({"name": "rm"}))["error"]["code"],
        -32602
    );
    assert!(mcp.call("search", json!({"query": 7})).1);
    assert!(
        mcp.call("search", json!({"query":"sum","projectPath":"relative"}))
            .1
    );
    assert_eq!(mcp.request("ping", json!({}))["result"], json!({}));

    assert!(mcp.ok("search", json!({"query":"sum"})).contains("a.ts:1"));
    assert!(mcp.ok("callers", json!({"symbol":"sum"})).contains("total"));
    assert!(mcp.ok("callees", json!({"symbol":"total"})).contains("sum"));
    assert!(mcp.ok("impact", json!({"symbol":"sum"})).contains("total"));
    assert!(mcp.ok("files", json!({})).contains("a.ts"));
    let answer = mcp.ok("explore", json!({"query":"total sum", "maxFiles": 1}));
    for part in [
        "**Exploration: total sum**\n\nFound 2 symbols across 1 file.",
        "- `sum` (a.ts:1) — 1 caller in `a.ts`",
        "**`a.ts`** — ",
        "2\texport function total(){return sum(1);}",
    ] {
        assert!(answer.contains(part), "{part}: {answer}");
    }
    assert!(mcp.call("explore", json!({"query": ""})).1);
    // A path is only text to search for. It never opens a file.
    assert_eq!(
        mcp.ok("explore", json!({"query":"../../zzqq.txt"})),
        "No relevant code found for \"../../zzqq.txt\""
    );

    // An uncommitted edit is visible at once, and only in its own worktree.
    let edited = format!("// moved\n{}", source("1").replace("total", "renamed"));
    fs::write(
        repo.join("a.ts"),
        edited + "export function twice(){\n  sum(1);\n  return sum(2);\n}\n",
    )
    .unwrap();
    let callers = mcp.ok("callers", json!({"symbol":"sum"}));
    assert!(
        callers.contains("twice (function) - a.ts:4, used on lines 5, 6"),
        "{callers}"
    );
    assert!(
        callers.contains("renamed") && !callers.contains("total"),
        "{callers}"
    );
    assert!(mcp
        .ok("node", json!({"symbol":"sum","includeCode":true}))
        .contains("x+1"));
    let answer = mcp.ok("explore", json!({"query":"sum renamed"}));
    assert!(
        answer.contains("1\t// moved\n2\texport function sum") && !answer.contains("total"),
        "{answer}"
    );
    let other = mcp.ok("explore", json!({"query":"sum total","projectPath":linked}));
    assert!(other.contains("1\texport function sum"), "{other}");
    let other = mcp.ok("callers", json!({"symbol":"sum","projectPath":linked}));
    assert!(
        other.contains("total") && !other.contains("renamed"),
        "{other}"
    );

    // Git lists a conflicted path once per stage. Queries keep working.
    fs::write(repo.join("a.ts"), source("2")).unwrap();
    run(&["commit", "-qam", "two"]);
    fs::write(linked.join("a.ts"), source("3")).unwrap();
    assert!(git(&linked, &cache, &["commit", "-qam", "three"]));
    assert!(!git(&repo, &cache, &["merge", "topic"]));
    assert!(fs::read_to_string(repo.join("a.ts"))
        .unwrap()
        .contains("<<<<<<<"));
    assert!(mcp.ok("search", json!({"query":"total"})).contains("a.ts"));
    fs::write(repo.join("a.ts"), source("4")).unwrap();
    run(&["add", "a.ts"]);
    run(&["commit", "-qm", "merged"]);
    assert!(mcp
        .ok("node", json!({"symbol":"sum","includeCode":true}))
        .contains("x+4"));
    mcp.ok("callers", json!({"symbol":"sum"}));
    let status = mcp.ok("status", json!({}));
    if traversal == "direct" {
        assert!(!status.contains("Traversal"), "{status}");
    } else {
        assert!(status.contains("csr, snapshot built in"), "{status}");
        assert!(status.contains(" 0 from the store"), "{status}");
        assert!(!status.contains("; 0 reads"), "{status}");
    }

    drop(mcp.input.take());
    assert!(mcp.child.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
}

/// The lines of each file in an `explore` answer, which must be those of the
/// file, and the rest of its blocks, which must be gap markers.
fn check_lines(repo: &Path, answer: &str) -> usize {
    // An answer at its ceiling is cut within a block.
    let answer = answer.split("\n\n... (output truncated").next().unwrap();
    let (mut file, mut fenced, mut count) = (Vec::new(), false, 0);
    for line in answer.split('\n') {
        if let Some(rest) = line.strip_prefix("**`").filter(|_| !fenced) {
            let path = rest.split_once("`**").unwrap().0;
            let text = fs::read_to_string(repo.join(path)).unwrap();
            file = text.split('\n').map(str::to_owned).collect();
        } else if line.starts_with("```") {
            fenced = !fenced;
        } else if fenced && !line.starts_with("... (gap") {
            let (number, text) = line.split_once('\t').expect(line);
            assert_eq!(text, file[number.parse::<usize>().unwrap() - 1], "{line}");
            count += 1;
        }
    }
    count
}

#[test]
fn explore_shows_exact_lines_and_names_the_gaps() {
    let root = std::env::temp_dir().join(format!("freecg-explore-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    let run = |args: &[&str]| assert!(git(&repo, &cache, args), "{args:?}");
    run(&["init", "-q", "-b", "main"]);
    // Tabs, trailing spaces and methods that are far apart.
    let mut store = String::from("export class ParcelStore {\n\tlimit = 3;  \n\n");
    for name in [
        "openStore",
        "packParcel",
        "weighParcel",
        "sendParcel",
        "closeStore",
    ] {
        store += &format!("\t{name}(x: number) {{\n");
        for i in 0..60 {
            store += &format!("\t\tx += {i} * this.limit;   // {name} step\n");
        }
        store += "\t\treturn x;\n\t}\n\n";
    }
    store += "}\n";
    fs::write(repo.join("store.ts"), &store).unwrap();
    fs::write(
        repo.join("main.ts"),
        "import { ParcelStore } from './store';\n\nexport function shipOrder(s: ParcelStore) {\n    const packLater = () => {\n        return s.packParcel(1);\n    };\n    return s.sendParcel(packLater());\n}\n",
    )
    .unwrap();
    run(&["add", "."]);
    run(&[
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-qm",
        "one",
    ]);
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));

    // Symbols that are named, then a question.
    let named = mcp.ok(
        "explore",
        json!({"query": "shipOrder ParcelStore.packParcel sendParcel packLater nowhereAtAll"}),
    );
    assert!(check_lines(&repo, &named) > 120, "{named}");
    for part in [
        "\tpackParcel(x: number) {",
        "\tsendParcel(x: number) {",
        "weighParcel:",
        "- `sendParcel` (store.ts:",
        "shipOrder (main.ts:7)",
        "No definition in the index: nowhereAtAll.",
    ] {
        assert!(named.contains(part), "{part}: {named}");
    }
    assert!(!named.contains("weighParcel step"), "{named}");
    let asked = mcp.ok(
        "explore",
        json!({"query": "how is a parcel weighed before it is sent"}),
    );
    assert!(check_lines(&repo, &asked) > 20, "{asked}");

    assert!(!named.contains("run time"), "{named}");
    // A plain word between names is a name as well.
    let plain = mcp.ok(
        "explore",
        json!({"query": "shipOrder sendParcel packLater elsewhere"}),
    );
    assert!(
        plain.contains("No definition in the index: elsewhere."),
        "{plain}"
    );
    fs::write(
        repo.join("plugin.js"),
        "export function load(name){ return import(name); }\n",
    )
    .unwrap();
    let note = "Note: plugin.js:1 picks what to call at run time, so this may have uses that are not listed.";
    for tool in ["callers", "impact"] {
        let answer = mcp.ok(tool, json!({"symbol": "sendParcel"}));
        assert!(answer.ends_with(note), "{answer}");
    }
    let answer = mcp.ok("explore", json!({"query": "sendParcel"}));
    assert!(answer.ends_with(note), "{answer}");
    let answer = mcp.ok("callees", json!({"symbol": "sendParcel"}));
    assert!(!answer.contains("run time"), "{answer}");
    fs::remove_file(repo.join("plugin.js")).unwrap();

    // Uncommitted edits move the lines.
    fs::write(repo.join("store.ts"), format!("// new\n\n{store}")).unwrap();
    let named = mcp.ok(
        "explore",
        json!({"query": "shipOrder packParcel sendParcel"}),
    );
    assert!(check_lines(&repo, &named) > 120, "{named}");
    drop(mcp);

    // Vibe cuts what is longer than 4,000 tokens, so it gets less at a time.
    let long = json!({"query": "openStore packParcel weighParcel sendParcel closeStore"});
    let mut sizes = Vec::new();
    for client in ["claude-code", "mistral-vibe"] {
        let mut mcp = Client::start(&repo, &cache, "direct");
        let hello = json!({"capabilities": {}, "clientInfo": {"name": client, "version": "1"}});
        mcp.request("initialize", hello);
        let answer = mcp.ok("explore", long.clone());
        assert!(check_lines(&repo, &answer) > 60, "{answer}");
        assert!(!answer.contains("output truncated"), "{answer}");
        sizes.push(json!(answer).to_string().len());
    }
    assert!(sizes[0] > 13_000 && sizes[1] < 16_000, "{sizes:?}");
    let _ = fs::remove_dir_all(root);
}

/// A path is the most exact thing that a query can hold. Its parts can look
/// like symbols that many other files define.
#[test]
fn explore_shows_the_file_that_a_query_names() {
    let root = std::env::temp_dir().join(format!("freecg-paths-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(repo.join("rules")).unwrap();
    fs::create_dir(repo.join("proofs")).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q", "-b", "main"]));
    for i in 0..6 {
        let text = format!(
            "namespace Item{i}\ndef IsFast {{α : Type}} [LT α] (f : α) : Prop := True\ntheorem H1 (n : Nat) : IsFast n := by trivial\ntheorem Speed (n : Nat) : IsFast n := H1 n\nend Item{i}\n"
        );
        fs::write(repo.join(format!("proofs/item-{i}.lean")), text).unwrap();
    }
    let named = "rules/Speed.R2.H1.lean";
    fs::write(
        repo.join(named),
        "namespace Rules\ndef IsFast (n : Nat) : Prop := n > 1\ntheorem two_is_fast : IsFast 2 := by decide\nend Rules\n",
    )
    .unwrap();
    // Its name differs in one part only.
    fs::write(
        repo.join("rules/Speed.R1.H1.lean"),
        "namespace Rules\ntheorem H1 : True := trivial\ntheorem main : True := H1\nend Rules\n",
    )
    .unwrap();
    let mut long = String::new();
    for name in ["openStore", "packParcel", "sendParcel"] {
        long += &format!("export function {name}(x: number) {{\n");
        long += &format!("  x += 1; // {name} step\n").repeat(300);
        long += "  return x;\n}\n\n";
    }
    fs::write(repo.join("long.ts"), long).unwrap();
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let mut ask = |query: &str| {
        let answer = mcp.ok("explore", json!({"query": query, "maxFiles": 2}));
        check_lines(&repo, &answer);
        assert!(!answer.contains("Dynamic boundaries"), "{answer}");
        answer
    };
    for query in [
        "how does rules/Speed.R2.H1.lean use IsFast".to_owned(),
        "Item1.IsFast Item2.Speed rules/Speed.R2.H1.lean".into(),
        "what is proved in Speed.R2.H1.lean".into(),
        "rules/Speed.R2.H1.lean H1 main".into(),
        format!("{}/{named}", repo.display()).replace('\\', "/"),
    ] {
        let answer = ask(&query);
        let at = answer.find("**`").expect("a file");
        assert!(
            answer[at..].starts_with(&format!("**`{named}`")),
            "{query}: {answer}"
        );
        assert!(answer.contains("theorem two_is_fast"), "{query}: {answer}");
    }
    // Names of a library, and a file in a folder that no index looks into.
    let lost = ask("Data.List.ofFnGet Data.List.extGet Data.Set.cardFun");
    let note = "No definition in the index: Data.List.ofFnGet, Data.List.extGet, Data.Set.cardFun.";
    assert!(
        lost.contains(note) || lost.starts_with("No relevant code"),
        "{lost}"
    );
    let lost = ask("useOf.ofFnGet useOf.extGet useOf.cardFun two_is_fast");
    assert!(
        lost.contains("No definition in the index: useOf.ofFnGet"),
        "{lost}"
    );
    fs::create_dir_all(repo.join("web/build")).unwrap();
    fs::write(repo.join("web/build/plan.ts"), "export const plan = 1;\n").unwrap();
    let answer = ask("two_is_fast web/build/plan.ts");
    assert!(
        answer.starts_with("`web/build/plan.ts` exists but is not in the index"),
        "{answer}"
    );
    // Files of another kind, and one that is not there.
    for (name, text) in [
        ("web/limits.json", "{}\n"),
        ("web/paint.vcxproj", "<Project/>\n"),
    ] {
        fs::write(repo.join(name), text).unwrap();
        assert!(git(&repo, &cache, &["add", name]));
    }
    let answer = ask("two_is_fast limits.json paint.vcxproj:3 color_wheel.ts");
    for part in [
        "Not in the index, but in the project: `web/limits.json`, `web/paint.vcxproj`.",
        "No file that is indexed or tracked by Git has the name `color_wheel.ts`.",
        "two_is_fast",
    ] {
        assert!(answer.contains(part), "{part}: {answer}");
    }
    assert!(!answer.contains("No definition in the index"), "{answer}");
    assert!(ask("limits.json").ends_with("Read what you need of it."));
    // It can be a method, so nothing is said about a file.
    let answer = ask("two_is_fast response.json");
    assert!(!answer.contains("has the name"), "{answer}");
    // A document that is not there is no symbol either.
    let answer = ask("two_is_fast docs/paint.md");
    let note = "No file that is indexed or tracked by Git has the name `docs/paint.md`.";
    assert!(answer.contains(note), "{answer}");
    // A file can be named without its ending, alone or before one of its functions.
    for name in ["paint_run", "paint_log"] {
        let text = format!("def main():\n    print('{name}')\n\n\ndef only_{name}():\n    pass\n");
        fs::write(repo.join(format!("web/{name}.py")), text).unwrap();
    }
    for query in [
        "paint_run.main",
        "paint_run two_is_fast",
        "paint_run.main paint_log.main",
    ] {
        let answer = ask(query);
        assert!(
            answer.contains("**`web/paint_run.py`**"),
            "{query}: {answer}"
        );
        assert!(
            !answer.contains("No definition in the index"),
            "{query}: {answer}"
        );
    }
    // The main part of a long script is in no function.
    let body = |i| {
        format!(
            "def step{i}(a):\n    b = a + {i}\n{}    return b\n\n\n",
            "    b += 1\n".repeat(30)
        )
    };
    let steps: String = (0..60).map(body).collect();
    let main = "for stage in range(3):\n    colour = step1(stage)\n    print(colour)\n";
    fs::write(
        repo.join("web/script.py"),
        format!("stages = []\n\n{steps}{main}\n{steps}"),
    )
    .unwrap();
    for query in [
        "script.py stage colour",
        "script.py step3 colour",
        "how does script.py choose the colour of its stages",
    ] {
        let answer = ask(query);
        assert!(
            answer.contains("colour = step1(stage)"),
            "{query}: {answer}"
        );
    }
    // A long file is shown where the query points.
    let answer = ask("long.ts:650");
    assert!(answer.contains("sendParcel step"), "{answer}");
    assert!(!answer.contains("openStore step"), "{answer}");
    let answer = ask("how does long.ts pack a parcel");
    assert!(answer.contains("packParcel(x: number)"), "{answer}");
    drop(mcp);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_question_finds_the_words_inside_of_functions() {
    let root = std::env::temp_dir().join(format!("freecg-mcp-{}-words", std::process::id()));
    let (repo, cache) = (root.join("repo"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    let run = |args: &[&str]| assert!(git(&repo, &cache, args), "{args:?}");
    let source = |name: &str, text: &str| {
        format!("export function {name}(x: number) {{\n  if (x > 1) throw new Error('{text}');\n  return x;\n}}\n")
    };
    let put = |file: &str, name: &str, text: &str| {
        fs::write(repo.join(file), source(name, text)).unwrap();
    };
    let message = "the parcel is too heavy for a drone";
    put("a.ts", "first", message);
    put("b.ts", "second", "nothing here");
    put("c.ts", "third", "nothing there");
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "--local", "user.name", "Test"]);
    run(&["config", "--local", "user.email", "test@example.com"]);
    run(&["add", "-A"]);
    run(&["commit", "-qm", "one"]);

    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let mut shown = || {
        let question = json!({"query": "why are heavy parcels refused by drones"});
        let answer = mcp.ok("explore", question);
        let shown = ["a.ts", "b.ts", "c.ts", "d.ts"].into_iter();
        let shown: Vec<_> = shown
            .filter(|file| answer.contains(&format!("**`{file}`**")))
            .collect();
        shown
    };
    assert_eq!(shown(), ["a.ts"]);
    // An edit moves the words to another file, and a new file has them too.
    put("a.ts", "first", "nothing here");
    put("b.ts", "second", message);
    assert_eq!(shown(), ["b.ts"]);
    put("d.ts", "fourth", message);
    assert_eq!(shown(), ["b.ts", "d.ts"]);
    // The next edit keeps the words of the files changed before.
    put("c.ts", "third", "nothing at all");
    assert_eq!(shown(), ["b.ts", "d.ts"]);
    fs::remove_file(repo.join("d.ts")).unwrap();
    run(&["checkout", "-q", "--", "."]);
    assert_eq!(shown(), ["a.ts"]);
    // Many files share the room, so that all that fit the question are there.
    for i in 0..7 {
        put(&format!("more{i}.ts"), &format!("more{i}"), message);
    }
    let question = json!({"query": "why are heavy parcels refused by drones"});
    let answer = mcp.ok("explore", question);
    for i in 0..7 {
        assert!(answer.contains(&format!("**`more{i}.ts`**")), "{answer}");
    }
    // What has no room is named with its best symbols.
    for i in 7..12 {
        put(&format!("more{i}.ts"), &format!("more{i}"), message);
    }
    let question = json!({"query": "why are heavy parcels refused by drones"});
    let answer = mcp.ok("explore", question);
    let (source, list) = answer.split_once("**Not shown above").expect(&answer);
    for i in 0..12 {
        let shown = source.contains(&format!("**`more{i}.ts`**"));
        let listed = (list.lines()).any(|l| l == format!("- more{i}.ts: more{i}:1"));
        assert!(shown != listed, "{i}: {answer}");
    }
    drop(mcp.input.take());
    mcp.child.wait().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn files_set_aside_give_way_to_the_rest() {
    let root = std::env::temp_dir().join(format!("freecg-aside-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(repo.join("new")).unwrap();
    fs::create_dir(repo.join("old")).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q", "-b", "main"]));
    fs::write(
        repo.join("new/parcel.rs"),
        "pub fn weigh_parcel(x: u32) -> u32 {\n    x + 1\n}\n\npub fn openStore() -> u32 {\n    weigh_parcel(2)\n}\n",
    )
    .unwrap();
    fs::write(
        repo.join("old/parcel.ts"),
        "export function weighParcel(x: number) {\n  return x + 1;\n}\n\nexport function openStore() {\n  return weighParcel(2);\n}\n\nexport function onlyOld() {\n  return openStore();\n}\n",
    )
    .unwrap();
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let mut ask = |tool: &str, query: &str| mcp.ok(tool, json!({ "query": query }));

    let question = "how is a parcel weighed";
    assert!(ask("explore", question).contains("old/parcel.ts"));
    assert!(ask("explore", "openStore").contains("old/parcel.ts"));

    // The running server applies the setting to its next answer.
    fs::write(repo.join("freecg.json"), r#"{"aside": ["old/"]}"#).unwrap();
    for query in [question, "openStore"] {
        let answer = ask("explore", query);
        assert!(answer.contains("new/parcel.rs"), "{answer}");
        assert!(!answer.contains("old/parcel.ts"), "{answer}");
    }
    // What exists only there, or is asked for by path, is still found.
    for query in ["onlyOld", "openStore old/parcel.ts", "openStore in old/"] {
        let answer = ask("explore", query);
        assert!(answer.contains("old/parcel.ts"), "{query}: {answer}");
    }
    let found = ask("search", "openStore");
    let at = |file: &str| {
        found
            .find(file)
            .unwrap_or_else(|| panic!("{file}: {found}"))
    };
    assert!(at("new/parcel.rs") < at("old/parcel.ts"), "{found}");
    drop(mcp.input.take());
    mcp.child.wait().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_session_indexes_before_its_first_question() {
    let root = std::env::temp_dir().join(format!("freecg-early-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q", "-b", "main"]));
    fs::write(repo.join("a.ts"), "export function early() {}\n").unwrap();
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    mcp.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let index = cache.join("freecg-local-v1");
    let began = std::time::Instant::now();
    while !index.is_dir() {
        assert!(began.elapsed().as_secs() < 60, "nothing was indexed");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // It answers other requests meanwhile, and sees a later edit.
    mcp.request("tools/list", json!({}));
    fs::write(repo.join("b.ts"), "export function late() {}\n").unwrap();
    for (name, file) in [("early", "a.ts"), ("late", "b.ts")] {
        let found = mcp.ok("search", json!({ "query": name }));
        assert!(found.contains(file), "{found}");
    }
    drop(mcp.input.take());
    mcp.child.wait().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn names_that_attributes_of_lean_make_are_found() {
    let root = std::env::temp_dir().join(format!("freecg-made-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q", "-b", "main"]));
    let text = "namespace Fin\n/-- Splits a product. -/\n@[to_additive]\ntheorem prod_univ_last (n : Nat) : n = n := rfl\n@[to_additive (attr := simp) lonely_sum]\ntheorem prod_alone : True := trivial\nend Fin\n";
    fs::write(repo.join("Fin.lean"), text).unwrap();
    assert!(git(&repo, &cache, &["add", "."]));
    let name = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    assert!(git(
        &repo,
        &cache,
        &[&name[..], &["commit", "-qm", "one"]].concat()
    ));
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    // Once from the commit and once from an edited file.
    for _ in 0..2 {
        for name in ["Fin.sum_univ_last", "sum_univ_last"] {
            let answer = mcp.ok("explore", json!({ "query": name }));
            assert!(answer.contains("theorem prod_univ_last"), "{answer}");
            let note = "`sum_univ_last` is made from `Fin.prod_univ_last` (Fin.lean:3)";
            assert!(answer.contains(note), "{answer}");
            assert!(!answer.contains("No definition"), "{answer}");
            let node = mcp.ok("node", json!({ "symbol": name }));
            assert!(node.contains("prod_univ_last"), "{node}");
        }
        let found = mcp.ok("search", json!({"query": "lonely_sum"}));
        assert!(found.contains("prod_alone"), "{found}");
        assert!(!found.contains("Nothing is named"), "{found}");
        let found = mcp.ok("search", json!({"query": "ALON"}));
        assert!(found.contains("Nothing is named `ALON`"), "{found}");
        let none = mcp.ok("explore", json!({"query": "Fin.sum_univ_first"}));
        assert!(!none.contains("is made from"), "{none}");
        fs::write(repo.join("Fin.lean"), format!("{text}-- edited\n")).unwrap();
    }
    drop(mcp.input.take());
    mcp.child.wait().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_plain_folder_names_its_checkouts() {
    let root = std::env::temp_dir().join(format!("freecg-folder-{}", std::process::id()));
    let (work, cache) = (root.join("work"), root.join("cache"));
    fs::create_dir_all(&cache).unwrap();
    for (path, name) in [
        ("work/app", "inApp"),
        ("work/deep/api", "inApi"),
        ("lib", "inLib"),
    ] {
        let repo = root.join(path);
        fs::create_dir_all(&repo).unwrap();
        assert!(git(&repo, &cache, &["init", "-q", "-b", "main"]));
        fs::write(
            repo.join("a.ts"),
            format!("export function {name}() {{}}\n"),
        )
        .unwrap();
    }
    let mut mcp = Client::start(&work, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let search = |name: &str| json!({ "query": name });
    let at = |name: &str, path: &str| json!({ "query": name, "projectPath": path });

    // Nothing is chosen silently.
    let (text, error) = mcp.call("search", search("inApp"));
    assert!(error && text.contains("to pass as projectPath: "), "{text}");
    assert!(text.contains("app") && !text.contains("deep"), "{text}");
    let (text, error) = mcp.call("search", at("inApp", "app"));
    assert!(error && text.contains("must be absolute"), "{text}");

    let config = |text: &str| fs::write(work.join("freecg.json"), text).unwrap();
    config(r#"{"checkouts": ["app"]}"#);
    let text = mcp.ok("search", search("inApp"));
    assert!(
        text.contains("a.ts") && !text.contains("Checkout: "),
        "{text}"
    );

    config(r#"{"checkouts": ["gone", "app", "deep/api/", "../lib"]}"#);
    let text = mcp.ok("search", search("inApp"));
    let note = "Checkout: app. Others, to pass as projectPath: deep/api/, ../lib. No Git checkout at: gone.\n";
    assert!(text.starts_with(note) && text.contains("a.ts"), "{text}");
    for (name, path) in [("inApi", "deep/api"), ("inLib", "../lib")] {
        let text = mcp.ok("search", at(name, path));
        assert!(
            text.contains("a.ts") && !text.contains("Checkout: "),
            "{text}"
        );
    }
    let (text, error) = mcp.call("search", at("inApp", "other"));
    assert!(error && text.contains("one of the checkouts"), "{text}");
    config(r#"{"checkout": "app"}"#);
    let (text, error) = mcp.call("search", search("inApp"));
    assert!(error && text.contains("has no list `checkouts`"), "{text}");
    config("{\"checkouts\": \"app\"}");
    let (text, error) = mcp.call("search", search("inApp"));
    assert!(error && text.contains("must be a list"), "{text}");

    // A checkout cannot lead elsewhere.
    fs::write(
        work.join("app/freecg.json"),
        r#"{"checkouts": ["../../lib"]}"#,
    )
    .unwrap();
    let app = work.join("app");
    let text = mcp.ok("search", at("inLib", app.to_str().unwrap()));
    assert!(!text.contains("a.ts"), "{text}");
    drop(mcp.input.take());
    mcp.child.wait().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// The Lean compiler tells what `x.area` means, as soon as Lake has built the module.
#[test]
fn a_running_server_sees_a_lean_build() {
    let root = std::env::temp_dir().join(format!("freecg-lean-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    let lib = repo.join(".lake/build/lib/lean/App");
    for folder in [&repo.join("App"), &cache] {
        fs::create_dir_all(folder).unwrap();
    }
    let shape = "structure Box where\n  side : Nat\ndef Box.area (b : Box) : Nat := b.side\n";
    fs::write(repo.join("App/Shape.lean"), shape).unwrap();
    let shape = shape.to_owned() + "theorem Box.fine (b : Box) : b.area = b.side := rfl\n";
    fs::write(repo.join("App/Shape.lean"), shape).unwrap();
    let using = "import App.Shape\ndef total (x) := x.area\n";
    fs::write(repo.join("App/Use.lean"), using).unwrap();
    fs::write(repo.join("lakefile.toml"), "name = \"app\"\n").unwrap();
    fs::write(repo.join(".gitignore"), "/.lake\n").unwrap();
    assert!(git(&repo, &cache, &["init", "-q"]));
    let mut mcp = Client::start(&repo, &cache, "direct");
    let callers = mcp.ok("callers", json!({"symbol": "Box.area"}));
    assert!(
        callers.contains("- fine (theorem) - App/Shape.lean:4"),
        "{callers}"
    );
    let found = mcp.ok("search", json!({"query": "fine"}));
    assert!(found.contains("**fine** (theorem)"), "{found}");
    let label = "Lean files with links from the compiler";
    assert!(!mcp.ok("status", json!({})).contains(label));
    assert!(!mcp
        .ok("callers", json!({"symbol": "area"}))
        .contains("total"));
    fs::create_dir_all(&lib).unwrap();
    let ilean = r#"{"version":6,"module":"App.Use","references":[[0,"App.Shape","Box.area"],{"definition":null,"usages":[[1,19,1,23,"total"]]}],"decls":{}}"#;
    fs::write(lib.join("Use.ilean"), ilean).unwrap();
    let trace = r#"{"schemaVersion":"2025-09-10","outputs":{"i":"dda597059f83c9e6.ilean"}}"#;
    fs::write(lib.join("Use.trace"), trace).unwrap();
    let callers = mcp.ok("callers", json!({"symbol": "area"}));
    assert!(callers.contains("total"), "{callers}");
    let status = mcp.ok("status", json!({}));
    assert!(status.contains(&format!("**{label}:** 1 of 2")), "{status}");
    fs::write(repo.join("App/Use.lean"), format!("-- edited\n{using}")).unwrap();
    assert!(!mcp
        .ok("callers", json!({"symbol": "area"}))
        .contains("total"));
    drop(mcp.input.take());
    assert!(mcp.child.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
}

/// Two exact names mean these two, however many others are spelled like them.
#[test]
fn explore_shows_exact_names_and_not_their_siblings() {
    let root = std::env::temp_dir().join(format!("freecg-exact-{}", std::process::id()));
    let (repo, cache) = (root.join("repo"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q"]));
    let cart = "namespace Shop.Cart\n\ndef total (n : Nat) : Nat := n\n\n\
                theorem or (n : Nat) : total n = n := rfl\n\nend Shop.Cart\n";
    fs::write(repo.join("Cart.lean"), cart).unwrap();
    for i in 0..40 {
        let near = format!(
            "namespace Shop.Cart\n\ndef total_{i} (n : Nat) : Nat := n\n\n\
             theorem or_{i} (n : Nat) : n = n := rfl\n\nend Shop.Cart\n"
        );
        fs::write(repo.join(format!("Near{i}.lean")), near).unwrap();
    }
    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let both = mcp.ok("explore", json!({"query": "Shop.Cart.total Shop.Cart.or"}));
    assert!(both.contains("theorem or (n"), "{both}");
    assert!(!both.contains("Near"), "{both}");
    let half = mcp.ok(
        "explore",
        json!({"query": "Shop.Cart.or Shop.Cart.lost_one"}),
    );
    assert!(half.contains("theorem or (n"), "{half}");
    assert!(half.contains("Shop.Cart.lost_one"), "{half}");
    assert!(!half.contains("Near"), "{half}");
    let none = mcp.ok("explore", json!({"query": "Shop.Cart.lost_one"}));
    let note = "**No definition in the index: Shop.Cart.lost_one.**";
    assert!(none.contains(note), "{none}");
    drop(mcp);
    let _ = fs::remove_dir_all(root);
}

/// A name with another owner is another theorem in Lean, and so is one with a prime.
#[test]
fn explore_tells_lean_names_of_libraries_from_its_own() {
    let root = std::env::temp_dir().join(format!("freecg-library-{}", std::process::id()));
    let (repo, cache) = (root.join("repo"), root.join("cache"));
    let library = repo.join(".lake/packages/parts");
    fs::create_dir_all(&library).unwrap();
    fs::create_dir(&cache).unwrap();
    assert!(git(&repo, &cache, &["init", "-q"]));
    assert!(git(&library, &cache, &["init", "-q"]));
    fs::write(repo.join(".gitignore"), ".lake\n").unwrap();
    let own = "namespace Shop\n\ntheorem le_pack_iff (n : Nat) : n = n := rfl\n\nend Shop\n";
    fs::write(repo.join("Own.lean"), own).unwrap();
    let pair = "theorem one_le_pack (n : Nat) : n = n := rfl\n\n";
    fs::write(repo.join("Plain.lean"), pair).unwrap();
    fs::write(repo.join("Prime.lean"), pair.replace("pack", "pack'")).unwrap();
    fs::write(repo.join("tool.py"), "def describe_target():\n    pass\n").unwrap();
    fs::write(
        library.join("Parts.lean"),
        "theorem Nat.le_pack_iff (n : Nat) : n = n := rfl\n",
    )
    .unwrap();

    let mut mcp = Client::start(&repo, &cache, "direct");
    mcp.request("initialize", json!({"capabilities": {}}));
    let query = "Nat.le_pack_iff Nat.pack_exp' one_le_pack' describe_target";
    let answer = mcp.ok("explore", json!({"query": query}));
    let missing = "No definition in the index: Nat.le_pack_iff, Nat.pack_exp'.";
    assert!(answer.contains(missing), "{answer}");
    assert!(answer.contains("`Prime.lean`"), "{answer}");
    assert!(answer.contains("`tool.py`"), "{answer}");
    assert!(!answer.contains("`Own.lean`"), "{answer}");
    assert!(answer.contains("NAME is one of parts."), "{answer}");
    let answer = mcp.ok(
        "explore",
        json!({"query": "Nat.le_pack_iff", "projectPath": library}),
    );
    assert!(answer.contains("theorem Nat.le_pack_iff"), "{answer}");
    let answer = mcp.ok("explore", json!({"query": "Shop.le_pack_iff"}));
    assert!(answer.contains("`Own.lean`"), "{answer}");
    assert!(!answer.contains("NAME is one of"), "{answer}");
    drop(mcp);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_question_finds_the_file_that_a_like_commit_changed() {
    let root = std::env::temp_dir().join(format!("freecg-mcp-past-{}", std::process::id()));
    let (repo, cache) = (root.join("repo"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    let run = |args: &[&str]| assert!(git(&repo, &cache, args), "{args:?}");
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "--local", "user.name", "Test"]);
    run(&["config", "--local", "user.email", "test@example.com"]);
    let paint = |n: u32| format!("export function paint(){{\n  return {n};\n}}\n");
    fs::write(repo.join("paint.ts"), paint(1)).unwrap();
    fs::write(repo.join("sound.ts"), "export function play(){}\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-qm", "Start"]);

    // No file has a word of the question.
    let question = json!({"query": "why does my monitor flicker at night"});
    let mut mcp = Client::start(&repo, &cache, "direct");
    let answer = mcp.ok("explore", question.clone());
    assert!(answer.starts_with("No relevant code"), "{answer}");

    // A running server reads the new commit.
    fs::write(repo.join("paint.ts"), paint(2)).unwrap();
    run(&["commit", "-qam", "Stop the flickering of some monitors"]);
    let answer = mcp.ok("explore", question);
    assert!(answer.contains("**`paint.ts`**"), "{answer}");
    assert!(!answer.contains("sound.ts"), "{answer}");

    drop(mcp.input.take());
    assert!(mcp.child.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
}
