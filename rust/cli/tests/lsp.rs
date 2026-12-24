// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Drives `freecg lsp` over pipes as an editor does.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

struct Base(PathBuf);

impl Base {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("freecg-lsp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        // A space, a percent sign and other scripts.
        fs::create_dir_all(base.join("my 100% \u{e9}\u{65e5}/src")).unwrap();
        fs::create_dir(base.join("cache")).unwrap();
        Self(base.canonicalize().unwrap())
    }

    fn repo(&self) -> PathBuf {
        self.0.join("my 100% \u{e9}\u{65e5}")
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.repo().join(file), text).unwrap();
    }

    fn commit(&self) {
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "one",
            ],
        ] {
            let git = Command::new("git")
                .current_dir(self.repo())
                .args(args)
                .status();
            assert!(git.unwrap().success());
        }
    }

    fn uri(&self, file: &str) -> String {
        let path = self.repo().join(file);
        let text = path.to_string_lossy();
        let text = text.trim_start_matches(r"\\?\").replace('\\', "/");
        let mut uri = String::from(if text.starts_with('/') {
            "file://"
        } else {
            "file:///"
        });
        for b in text.bytes() {
            match b {
                b'%' | b' ' | b'#' | 128.. => uri.push_str(&format!("%{b:02x}")),
                _ => uri.push(b as char),
            }
        }
        uri
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next: u64,
    notes: Vec<Value>,
}

impl Client {
    fn start(base: &Base) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freecg"))
            .arg("lsp")
            .arg("--cache")
            .arg(base.0.join("cache"))
            .current_dir(&base.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            next: 0,
            notes: Vec::new(),
        }
    }

    fn raw(&mut self, bytes: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(bytes).unwrap();
        input.flush().unwrap();
    }

    fn body(&mut self, body: &str) {
        self.raw(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
    }

    fn read(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0, "closed");
            match line.trim().strip_prefix("Content-Length: ") {
                Some(n) => length = n.parse().unwrap(),
                None if line == "\r\n" => break,
                None => panic!("{line}"),
            }
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn note(&mut self, method: &str, params: Value) {
        self.body(&json!({"jsonrpc":"2.0","method":method,"params":params}).to_string());
    }

    fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.body(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string());
        id
    }

    fn reply(&mut self) -> Value {
        loop {
            let message = self.read();
            if message.get("id").is_some() {
                return message;
            }
            self.notes.push(message);
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.ask(method, params);
        let reply = self.reply();
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    fn begin(&mut self, base: &Base) -> Value {
        let folders = json!([{"uri": base.uri(""), "name": "x"}]);
        let symbols = json!({"hierarchicalDocumentSymbolSupport": true});
        let params = json!({"processId": null, "rootUri": null, "workspaceFolders": folders,
            "capabilities": {"textDocument": {"documentSymbol": symbols}}});
        let found = self.request("initialize", params);
        self.note("initialized", json!({}));
        found
    }

    /// Answers can be empty until the first index is done.
    fn ready(&mut self) {
        let start = Instant::now();
        while self.request("workspace/symbol", json!({"query": "helper"})) == json!([]) {
            assert!(start.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `file line:column` of each place, with the end of the file name.
    fn places(&mut self, method: &str, uri: &str, line: u32, column: u32) -> Vec<String> {
        let found = self.request(
            method,
            json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": column},
                "context": {"includeDeclaration": true}}),
        );
        places(&found)
    }

    fn end(mut self) {
        assert_eq!(self.request("shutdown", Value::Null), Value::Null);
        self.note("exit", Value::Null);
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn places(found: &Value) -> Vec<String> {
    let place = |l: &Value| {
        let file = l["uri"].as_str().unwrap().rsplit('/').next().unwrap();
        let start = &l["range"]["start"];
        format!("{file} {}:{}", start["line"], start["character"])
    };
    found.as_array().into_iter().flatten().map(place).collect()
}

const TOOLS: &str = "/** Doc */\nexport function helper(n: number): number {\n  return n;\n}\nexport class Box {\n  open(): Box {\n    return this;\n  }\n}\n";
const MAIN: &str = "import { helper, Box } from './tools';\n\nexport function run(): void {\n  const s = '\u{1F600}\u{e9}' + helper(helper(1));\n  new Box()\n    .open();\n  const helped = other.helper(2);\n}\n";

const DEFINITION: &str = "textDocument/definition";
const REFERENCES: &str = "textDocument/references";

fn sample(name: &str) -> Base {
    let base = Base::new(name);
    base.write("src/tools.ts", TOOLS);
    base.write("src/main.ts", &MAIN.replace('\n', "\r\n"));
    base.commit();
    base
}

#[test]
fn an_editor_session() {
    let base = sample("session");
    let mut editor = Client::start(&base);
    let ready = editor.begin(&base);
    assert_eq!(ready["capabilities"]["positionEncoding"], "utf-16");
    editor.ready();
    let (main, tools) = (base.uri("src/main.ts"), base.uri("src/tools.ts"));

    // The emoji counts as two units.
    for column in [20, 26, 27, 30] {
        let found = editor.places(DEFINITION, &main, 3, column);
        assert_eq!(found, ["tools.ts 1:16"], "column {column}");
    }
    assert_eq!(editor.places(DEFINITION, &main, 0, 10), ["tools.ts 1:16"]);
    assert_eq!(editor.places(DEFINITION, &main, 4, 7), ["tools.ts 4:13"]);
    assert_eq!(editor.places(DEFINITION, &main, 5, 6), ["tools.ts 5:2"]);
    // A method of an unknown object, a local variable, a space and no place at all.
    for (line, column) in [(6, 24), (6, 10), (1, 0), (99, 5), (3, 999)] {
        let found = editor.places(DEFINITION, &main, line, column);
        assert!(found.is_empty(), "{line}:{column} {found:?}");
    }
    let found = editor.places(REFERENCES, &main, 3, 20);
    assert_eq!(
        found,
        [
            "main.ts 0:9",
            "main.ts 3:20",
            "main.ts 3:27",
            "tools.ts 1:16"
        ]
    );
    assert_eq!(editor.places(REFERENCES, &tools, 1, 17), found);

    let symbols = editor.request(
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": tools}}),
    );
    assert_eq!(symbols.as_array().unwrap().len(), 2, "{symbols}");
    assert_eq!(symbols[1]["name"], "Box");
    assert_eq!(symbols[1]["children"][0]["name"], "open");
    assert_eq!(
        symbols[1]["range"]["end"],
        json!({"line": 8, "character": 1})
    );

    let at = json!({"textDocument": {"uri": tools}, "position": {"line": 1, "character": 17}});
    let item = editor.request("textDocument/prepareCallHierarchy", at)[0].clone();
    assert_eq!(item["name"], "helper");
    let calls = editor.request("callHierarchy/incomingCalls", json!({ "item": item }));
    assert_eq!(calls[0]["from"]["name"], "run", "{calls}");
    assert_eq!(calls[0]["fromRanges"].as_array().unwrap().len(), 2);
    let item = calls[0]["from"].clone();
    let calls = editor.request("callHierarchy/outgoingCalls", json!({ "item": item }));
    assert!(calls.as_array().unwrap().len() >= 2, "{calls}");
    editor.end();
}

#[test]
fn unsaved_text_moves_places_or_hides_them() {
    let base = sample("unsaved");
    let mut editor = Client::start(&base);
    editor.begin(&base);
    editor.ready();
    let (main, tools) = (base.uri("src/main.ts"), base.uri("src/tools.ts"));
    let open = |uri: &str, text: &str| json!({"textDocument": {"uri": uri, "languageId": "typescript", "version": 1, "text": text}});
    editor.note("textDocument/didOpen", open(&main, MAIN));
    editor.note("textDocument/didOpen", open(&tools, TOOLS));
    assert_eq!(editor.places(DEFINITION, &main, 3, 20), ["tools.ts 1:16"]);

    let change = |uri: &str, text: String| json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": text}]});
    // Two lines above the use, one above the declaration.
    editor.note(
        "textDocument/didChange",
        change(&main, format!("// a\n// b\n{MAIN}")),
    );
    editor.note(
        "textDocument/didChange",
        change(&tools, format!("// c\n{TOOLS}")),
    );
    assert_eq!(editor.places(DEFINITION, &main, 5, 20), ["tools.ts 2:16"]);
    assert!(editor.places(DEFINITION, &main, 3, 20).is_empty());
    assert_eq!(
        editor.places(REFERENCES, &main, 5, 20),
        [
            "main.ts 2:9",
            "main.ts 5:20",
            "main.ts 5:27",
            "tools.ts 2:16"
        ]
    );
    // The line itself was changed, so nothing is known about it.
    let edited = MAIN.replace("helper(helper(1))", "1 + helper(helper(1))");
    editor.note("textDocument/didChange", change(&main, edited.clone()));
    assert!(editor.places(DEFINITION, &main, 3, 24).is_empty());
    assert_eq!(editor.places(DEFINITION, &main, 4, 7), ["tools.ts 5:13"]);
    // The changed declaration has no place.
    editor.note(
        "textDocument/didChange",
        change(&tools, TOOLS.replace("class Box", "class Crate")),
    );
    assert!(editor.places(DEFINITION, &main, 4, 7).is_empty());

    // Saved, so that the graph follows.
    base.write("src/main.ts", &edited);
    editor.note(
        "textDocument/didSave",
        json!({"textDocument": {"uri": main}}),
    );
    assert_eq!(editor.places(DEFINITION, &main, 3, 24), ["tools.ts 1:16"]);
    // Closed without saving: the file counts again.
    editor.note(
        "textDocument/didClose",
        json!({"textDocument": {"uri": tools}}),
    );
    assert_eq!(editor.places(DEFINITION, &main, 4, 7), ["tools.ts 4:13"]);
    editor.end();
}

#[test]
fn a_first_index_does_not_hold_up_requests() {
    let base = Base::new("first");
    base.write("src/main.ts", MAIN);
    let body = "export function f(a: number) { return g(a) + f(a); }\nfunction g(a: number) { return a; }\n";
    for n in 0..4000 {
        base.write(&format!("src/f{n}.ts"), &body.repeat(20));
    }
    base.write("src/tools.ts", TOOLS);
    base.commit();
    let mut editor = Client::start(&base);
    editor.begin(&base);
    let main = base.uri("src/main.ts");
    let start = Instant::now();
    let found = editor.places(DEFINITION, &main, 3, 20);
    let first = start.elapsed();
    assert!(first < Duration::from_secs(8), "{first:?}");
    if found.is_empty() {
        let said = &editor.notes[0]["params"]["message"];
        assert!(said.as_str().unwrap().contains("indexing"), "{said}");
        // A cancelled request is answered at once.
        let id = editor.ask(
            DEFINITION,
            json!({"textDocument": {"uri": main}, "position": {"line": 3, "character": 20}}),
        );
        editor.note("$/cancelRequest", json!({ "id": id }));
        let reply = editor.reply();
        assert_eq!(reply["id"], id);
        assert!(reply["error"]["code"] == -32800 || reply.get("result").is_some());
    }
    editor.ready();
    assert_eq!(editor.places(DEFINITION, &main, 3, 20), ["tools.ts 1:16"]);
    editor.end();
}

#[test]
fn malformed_messages_do_not_stop_it() {
    let base = sample("malformed");
    let mut editor = Client::start(&base);
    let early = json!({"textDocument": {"uri": "x"}});
    editor.ask(DEFINITION, early.clone());
    assert_eq!(editor.reply()["error"]["code"], -32002);
    editor.begin(&base);
    let mut fails = |bytes: &[u8], code: i32| {
        editor.raw(bytes);
        let reply = editor.reply();
        assert_eq!(reply["error"]["code"], code, "{reply}");
    };
    fails(b"Content-Length: 9\r\n\r\n{\"id\": 1,", -32700);
    fails(b"Content-Length: 4\r\n\r\n\xff\xfe\x00\x01", -32700);
    fails(b"Content-Length: many\r\n\r\n", -32700);
    fails(b"Nonsense\r\nmore\r\n\r\n", -32700);
    fails(
        b"\r\n\r\ncontent-length:2\r\nContent-Type: x\r\n\r\n[]",
        -32600,
    );
    fails(b"Content-Length: 16\r\n\r\n{\"id\":7,\"x\":\"y\"}", -32600);
    fails(
        b"Content-Length: 30\r\n\r\n{\"id\":\"a\",\"method\":\"no/such\"} ",
        -32601,
    );
    // Missing or odd parameters get an empty answer.
    for params in [
        Value::Null,
        json!([]),
        early,
        json!({"textDocument": {"uri": "file:///%zz"}, "position": {"line": -1, "character": 0}}),
        json!({"textDocument": {"uri": "untitled:1"}, "position": {"line": 0, "character": 0}}),
        json!({"textDocument": {"uri": base.uri("src/gone.ts")}, "position": {"line": 0, "character": 0}}),
        json!({"textDocument": {"uri": base.uri("src/main.ts")}, "position": {"line": 1e30, "character": "a"}}),
        json!({"textDocument": {"uri": base.uri("src/main.ts")}}),
    ] {
        for method in [
            DEFINITION,
            REFERENCES,
            "textDocument/documentSymbol",
            "textDocument/prepareCallHierarchy",
            "callHierarchy/incomingCalls",
            "callHierarchy/outgoingCalls",
            "workspace/symbol",
        ] {
            editor.request(method, params.clone());
        }
        for method in ["didOpen", "didChange", "didSave", "didClose"] {
            editor.note(&format!("textDocument/{method}"), params.clone());
        }
    }
    editor.ready();
    assert_eq!(
        editor.places(DEFINITION, &base.uri("src/main.ts"), 3, 20),
        ["tools.ts 1:16"]
    );
    editor.end();

    // Without `shutdown` the protocol wants a failure, and a closed pipe ends it too.
    let mut editor = Client::start(&base);
    editor.note("exit", Value::Null);
    assert_eq!(editor.child.wait().unwrap().code(), Some(1));
    let mut editor = Client::start(&base);
    editor.raw(b"Content-Length: 50\r\n\r\n{");
    editor.input = None;
    assert!(editor.child.wait().unwrap().success());
}
