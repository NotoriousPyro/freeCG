// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use base64::prelude::*;
use freecg_contracts::{Edge, Node};
use freecg_sync::{export::Export, hash, FileGraph, Snapshot, CHUNK};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

struct Running {
    child: Child,
    port: u16,
    token: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    fn start(command: &mut Command) -> Self {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let address = line.trim().rsplit_once("127.0.0.1:").unwrap().1;
        let (port, token) = address.split_once("/#").unwrap();
        Self {
            child,
            port: port.parse().unwrap(),
            token: token.into(),
        }
    }

    fn raw(&self, request: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.into())
    }

    fn send(&self, path: &str, host: &str, token: &str) -> (u16, String) {
        self.raw(&format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{}\r\nX-Freecg-Token: {token}\r\n\r\n",
            self.port
        ))
    }

    fn get(&self, path: &str) -> Value {
        let (status, body) = self.send(path, "127.0.0.1", &self.token);
        assert_eq!(status, 200, "{path}: {body}");
        serde_json::from_str(&body).unwrap()
    }

    fn open(&self, at: &str) -> Value {
        for _ in 0..300 {
            let reply = self.get(&format!("/api/open?{at}"));
            if reply["state"] == "ready" {
                return reply;
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("{at} was not indexed");
    }
}

fn encode(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02x}")).collect()
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn browses_branches_tags_and_edits() {
    let root = std::env::temp_dir().join(format!("freecg-dashboard-{}", std::process::id()));
    let (repo, cache) = (root.join("shop"), root.join("cache"));
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let source = |name: &str| {
        format!(
            "export function {name}(){{return 1;}}\nexport function run(){{return {name}();}}\n"
        )
    };
    fs::write(repo.join("a.ts"), source("oldPrice")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "one"]);
    git(&repo, &["tag", "-am", "first", "v1"]);
    git(&repo, &["checkout", "-qb", "topic"]);
    fs::write(repo.join("a.ts"), source("topicPrice")).unwrap();
    git(&repo, &["commit", "-qam", "two"]);
    git(&repo, &["checkout", "-q", "main"]);

    let app = Running::start(
        Command::new(env!("CARGO_BIN_EXE_freecg"))
            .args(["dashboard", "--repo"])
            .arg(&repo)
            .arg("--cache")
            .arg(&cache),
    );

    // The page is public. Data needs the token and this server's own name.
    let (status, page) = app.send("/", "localhost", "");
    assert!(status == 200 && !page.contains(&app.token) && !page.contains("shop"));
    let data = "/api/repositories";
    assert_eq!(app.send(data, "127.0.0.1", "").0, 401);
    assert_eq!(app.send(data, "127.0.0.1", &"0".repeat(64)).0, 401);
    assert_eq!(app.send(data, "evil.example", &app.token).0, 403);
    assert_eq!(app.raw("POST / HTTP/1.1\r\nHost: x\r\n\r\n").0, 405);

    let known = app.get(data);
    let shop = &known["repositories"][0];
    assert_eq!(shop["name"], "shop");
    assert!(shop["index"].is_null() && shop["branch"] == "main");
    let id = known["start"].as_str().unwrap();
    let refs = app.get(&format!("/api/refs?repo={id}"))["refs"].clone();
    let find = |key: &str| {
        let row = (refs.as_array().unwrap().iter())
            .find(|r| r["key"].as_str().unwrap().starts_with(key))
            .unwrap_or_else(|| panic!("{key} in {refs}"));
        format!("repo={id}&view={}", encode(row["view"].as_str().unwrap()))
    };
    let (disk, topic, tag) = (find("disk:"), find("branch:topic"), find("tag:v1"));
    assert_eq!(
        app.send(&format!("/api/search?{topic}&q=x"), "127.0.0.1", &app.token)
            .0,
        409
    );
    let outside = format!("/api/open?repo={id}&view={}", encode("disk:/"));
    assert_eq!(app.send(&outside, "127.0.0.1", &app.token).0, 404);

    let search = |at: &str, q: &str| -> Vec<Value> {
        let found = app.get(&format!("/api/search?{at}&q={q}"));
        found["symbols"].as_array().unwrap().clone()
    };
    app.open(&topic);
    app.open(&tag);
    let first = app.open(&disk);
    assert_eq!(first["changed"], 0);
    let index = |app: &Running| app.get(data)["repositories"][0].clone();
    let noted = index(&app);
    assert_eq!(noted["index"]["commit"], noted["head"]);
    assert_eq!(noted["index"]["files"], 1);
    assert_eq!(noted["index"]["incomplete"], 0);
    assert_eq!(noted["index"]["languages"]["typescript"], 1);
    assert!(noted["index"]["symbols"].as_u64().unwrap() >= 2);
    assert_eq!(search(&topic, "topicPrice")[0]["name"], "topicPrice");
    assert_eq!(search(&tag, "oldPrice")[0]["name"], "oldPrice");
    let hit = &search(&topic, "topicPrice")[0];
    let at = encode(hit["id"].as_str().unwrap());
    let symbol = app.get(&format!("/api/symbol?{topic}&id={at}"));
    assert_eq!(symbol["incoming"]["rows"][0]["symbol"]["name"], "run");
    assert!(symbol["source"][0].as_str().unwrap().contains("topicPrice"));
    let run = encode(
        symbol["incoming"]["rows"][0]["symbol"]["id"]
            .as_str()
            .unwrap(),
    );
    let caller = app.get(&format!("/api/symbol?{topic}&id={run}"));
    assert_eq!(caller["references"][0]["line"], 2);
    assert_eq!(caller["references"][0]["id"], hit["id"]);
    let file = app.get(&format!("/api/file?{tag}&path=a.ts"));
    assert_eq!(file["source"], source("oldPrice"));
    assert_eq!(file["references"][0]["name"], "oldPrice");
    let overview = app.get(&format!("/api/overview?{tag}"));
    assert!(overview["html"].as_str().unwrap().contains("oldPrice"));

    // An uncommitted edit appears on disk only.
    fs::write(repo.join("a.ts"), source("draftPrice")).unwrap();
    let mut now = app.open(&disk);
    for _ in 0..50 {
        if now["changed"] == 1 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        now = app.open(&disk);
    }
    assert_ne!(now["stamp"], first["stamp"]);
    assert_eq!(search(&disk, "draftPrice")[0]["name"], "draftPrice");
    assert!(search(&tag, "draftPrice")
        .iter()
        .all(|s| s["name"] != "draftPrice"));

    // The overview tells that the index is behind until something uses it.
    git(&repo, &["commit", "-qam", "three"]);
    let behind = index(&app);
    assert_ne!(behind["index"]["commit"], behind["head"]);
    app.open(&disk);
    for _ in 0..100 {
        let now = index(&app);
        if now["index"]["commit"] == now["head"] {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        app.open(&disk);
    }
    let now = index(&app);
    assert_eq!(now["index"]["commit"], now["head"]);
    assert_eq!(now["index"]["changed"], 0);

    drop(app);
    fs::remove_dir_all(root).unwrap();
}

const SECRET: &str = "team-secret";

/// `run` calls `NAME` in a file with Windows line endings.
fn published(repository: &str, generation: u64, name: &str) -> (Snapshot, String) {
    let text = format!("function {name}(){{}}\r\nfunction run(){{ {name}(); }}\r\n");
    let node = |id: &str, line: u32| Node {
        id: id.into(),
        kind: "function".into(),
        name: id.into(),
        file: "a.ts".into(),
        line,
        column: 0,
        attributes: json!({"qualified_name": id, "language": "typescript", "end_line": line,
            "end_column": 20, "is_exported": 0, "is_async": 0, "is_static": 0, "is_abstract": 0})
        .to_string(),
    };
    let call = Edge {
        source: "run".into(),
        target: name.into(),
        kind: "calls".into(),
        line: Some(2),
        column: None,
        metadata: None,
        provenance: None,
    };
    let file = FileGraph {
        content_hash: hash(text.as_bytes()),
        scip_doc_hash: None,
        language: "typescript".into(),
        size: text.len() as u64,
        nodes: vec![node(name, 1), node("run", 2)],
        edges: vec![call],
    };
    let graph = Snapshot {
        repository: repository.into(),
        generation,
        files: [("a.ts".to_owned(), file)].into(),
    };
    (graph, text)
}

type Graphs = Arc<Mutex<Vec<(Snapshot, String)>>>;

/// Speaks the protocol of freecg-server. `rust/sync/test.cjs` uses the real one.
fn team_server(graphs: Graphs) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            let request = &frame["request"];
            let graphs = graphs.lock().unwrap();
            let wanted = (graphs.iter()).find(|(g, _)| {
                request["repository"] == g.repository && request["generation"] == g.generation
            });
            let reply = match (request["op"].as_str().unwrap(), wanted) {
                _ if frame["token"] != SECRET => json!({"error": "request rejected"}),
                ("list", _) => (graphs.iter())
                    .map(|(g, _)| json!({"repository": g.repository, "generation": g.generation}))
                    .collect(),
                ("sync", Some((graph, _))) => {
                    let export = Export::build(graph, None).unwrap();
                    match request["index"].as_u64() {
                        None => json!(export.manifest),
                        Some(i) => {
                            assert!(export.bytes.len() <= CHUNK);
                            let data = export.chunk(i as usize).unwrap();
                            json!({"index": i, "data": BASE64_STANDARD.encode(data), "hash": hash(data)})
                        }
                    }
                }
                ("source", Some((graph, text))) if graph.repository != "secret" => {
                    json!({"path": "a.ts", "content": text, "sha256": hash(text.as_bytes())})
                }
                _ => json!({"error": "request rejected"}),
            };
            writeln!(stream.get_mut(), "{reply}").unwrap();
        }
    });
    port
}

#[test]
fn browses_a_team_server() {
    let root = std::env::temp_dir().join(format!("freecg-team-{}", std::process::id()));
    fs::create_dir_all(root.join("cache")).unwrap();
    let graphs: Graphs = Arc::new(Mutex::new(vec![
        published("secret", 1, "hidden"),
        published("shop@main", 4, "mainPrice"),
        published("shop@v1", 2, "oldPrice"),
    ]));
    let server = team_server(graphs.clone()).to_string();
    let command = |token: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_freecg"));
        command
            .current_dir(&root)
            .args(["dashboard", "--server", &server, "--cache", "cache"])
            .env("FREECG_TOKEN", token);
        command
    };
    let refused = command("wrong").output().unwrap();
    assert!(!refused.status.success());
    let message = String::from_utf8(refused.stderr).unwrap();
    assert!(message.contains("team server") && !message.contains("wrong"));

    let app = Running::start(&mut command(SECRET));
    let known = app.get("/api/repositories");
    assert!(!known.to_string().contains(SECRET));
    let ids: Vec<_> = (known["repositories"].as_array().unwrap().iter())
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["server:secret", "server:shop"]);
    let refs = || app.get("/api/refs?repo=server:shop")["refs"].clone();
    let at = |row: &Value| {
        let view = encode(row["view"].as_str().unwrap());
        format!("repo=server:shop&view={view}")
    };
    let before = refs();
    assert_eq!(before[0]["name"], "main");
    assert_eq!(before[1]["name"], "v1");
    let (main, old) = (at(&before[0]), at(&before[1]));
    assert_eq!(app.open(&main)["files"], 1);
    app.open(&old);
    let symbol = app.get(&format!("/api/symbol?{main}&id=mainPrice"));
    assert_eq!(symbol["incoming"]["rows"][0]["symbol"]["name"], "run");
    assert_eq!(symbol["source"][0], "function mainPrice(){}");
    let found = app.get(&format!("/api/search?{old}&q=oldPrice"));
    assert_eq!(found["symbols"][0]["name"], "oldPrice");
    let overview = app.get(&format!("/api/overview?{old}"));
    assert!(overview["html"].as_str().unwrap().contains("oldPrice"));

    // The graph is readable without permission for its source.
    let hidden = format!("repo=server:secret&view={}", encode("server:1:secret"));
    app.open(&hidden);
    let file = app.get(&format!("/api/file?{hidden}&path=a.ts"));
    assert!(file["source"].is_null() && file["symbols"][0]["name"] == "hidden");
    let mixed = format!(
        "/api/open?repo=server:shop&view={}",
        encode("server:1:secret")
    );
    assert_eq!(app.send(&mixed, "127.0.0.1", &app.token).0, 404);

    // A new publication is another view.
    graphs.lock().unwrap()[1] = published("shop@main", 5, "newPrice");
    let now = at(&refs()[0]);
    assert_ne!(now, main);
    app.open(&now);
    let found = app.get(&format!("/api/search?{now}&q=newPrice"));
    assert_eq!(found["symbols"][0]["name"], "newPrice");

    drop(app);
    fs::remove_dir_all(root).unwrap();
}
