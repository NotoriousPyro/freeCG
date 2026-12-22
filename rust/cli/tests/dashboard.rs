// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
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

    let mut child = Command::new(env!("CARGO_BIN_EXE_freecg"))
        .args(["dashboard", "--repo"])
        .arg(&repo)
        .arg("--cache")
        .arg(&cache)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let address = line.trim().rsplit_once("127.0.0.1:").unwrap().1;
    let (port, token) = address.split_once("/#").unwrap();
    let app = Running {
        child,
        port: port.parse().unwrap(),
        token: token.into(),
    };

    // The page is public. Data needs the token and this server's own name.
    let (status, page) = app.send("/", "localhost", "");
    assert!(status == 200 && !page.contains(&app.token) && !page.contains("shop"));
    let data = "/api/repositories";
    assert_eq!(app.send(data, "127.0.0.1", "").0, 401);
    assert_eq!(app.send(data, "127.0.0.1", &"0".repeat(64)).0, 401);
    assert_eq!(app.send(data, "evil.example", &app.token).0, 403);
    assert_eq!(app.raw("POST / HTTP/1.1\r\nHost: x\r\n\r\n").0, 405);

    let known = app.get(data);
    assert_eq!(known["repositories"][0]["name"], "shop");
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

    drop(app);
    fs::remove_dir_all(root).unwrap();
}
