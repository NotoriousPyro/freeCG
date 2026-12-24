// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The program as a team uses it: other machines over TLS, and several
//! servers on one store. All ports are on loopback.
use freecg_contracts::{View, NATIVE_SCOPE};
use freecg_server::files::FileStore;
use freecg_sync::client::{request, Server, Session};
use freecg_tls::{
    rustls::{ClientConnection, ServerConnection},
    Identity, Stream, Timed,
};
use rcgen::{date_time_ymd, BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

const TOKEN: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// A directory with a store, certificates and the files of a server.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        // The client reads its token from the environment. All tests set the same.
        std::env::set_var("FREECG_TOKEN", TOKEN);
        let root = std::env::temp_dir().join(format!("freecg-team-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("store")).unwrap();
        let folder = Self(root);
        folder.allow(&json!({ freecg_sync::hash(TOKEN.as_bytes()): "alice" }));
        folder.write("grants.json", r#"{"alice":["shop"]}"#);
        folder
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Replace a file in one step, as an operator has to.
    fn write(&self, name: &str, text: &str) {
        fs::write(self.path("part"), text).unwrap();
        fs::rename(self.path("part"), self.path(name)).unwrap();
    }

    fn allow(&self, tokens: &Value) {
        self.write("tokens.json", &tokens.to_string());
    }

    /// A new authority in `NAME-ca.pem`, and its certificate for this host in
    /// `NAME.pem` with the key in `NAME.key`.
    fn certify(&self, name: &str, host: &str, until: i32) {
        let mut params = CertificateParams::new([]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        let key = KeyPair::generate().unwrap();
        self.write(
            &format!("{name}-ca.pem"),
            &params.self_signed(&key).unwrap().pem(),
        );
        let issuer = Issuer::new(params, key);
        let mut params = CertificateParams::new([host.to_owned()]).unwrap();
        params.not_before = date_time_ymd(2000, 1, 1);
        params.not_after = date_time_ymd(until, 1, 1);
        let key = KeyPair::generate().unwrap();
        let certificate = params.signed_by(&key, &issuer).unwrap();
        self.write(&format!("{name}.pem"), &certificate.pem());
        self.write(&format!("{name}.key"), &key.serialize_pem());
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_freecg-server"));
        for name in ["DATABASE", "BODIES", "TLS_CERT", "TLS_KEY", "CONNECTIONS"] {
            command.env_remove(format!("FREECG_{name}"));
        }
        command
            .env("FREECG_STORE", self.path("store"))
            .env("FREECG_TOKENS", self.path("tokens.json"))
            .env("FREECG_GRANTS", self.path("grants.json"));
        command
    }

    fn secured(&self, name: &str) -> Command {
        let mut command = self.command();
        command
            .env("FREECG_TLS_CERT", self.path(&format!("{name}.pem")))
            .env("FREECG_TLS_KEY", self.path(&format!("{name}.key")));
        command
    }

    /// Publish a graph whose functions `f0` to `f9` have this file.
    fn publish(&self, store: &FileStore, generation: u64) {
        let path = self.path(&format!("{generation}.db"));
        let db = Connection::open(&path).unwrap();
        freecg_sqlite::layout::create(&db).unwrap();
        let file = format!("g{generation}.rs");
        let commit = format!("c{generation}");
        for (key, value) in [
            ("freecg_commit", commit.as_str()),
            ("freecg_scope", NATIVE_SCOPE),
        ] {
            db.execute(
                "INSERT INTO project_metadata(key,value,updated_at) VALUES(?,?,0)",
                [key, value],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO files(path,content_hash,language,size,modified_at,indexed_at)
             VALUES(?,'h','rust',1,0,0)",
            [&file],
        )
        .unwrap();
        for n in 0..10 {
            db.execute(
                "INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,
                    end_line,start_column,end_column,updated_at)
                 VALUES(?1,'function',?1,?1,?2,'rust',1,1,0,1,0)",
                [&format!("f{n}"), &file],
            )
            .unwrap();
        }
        drop(db);
        let view = View {
            repository: "shop".into(),
            generation,
        };
        store
            .publish(&path, &view, generation - 1, &commit, || true)
            .unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Running {
    child: Child,
    port: u16,
}

impl Running {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .args(["--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().parse().unwrap();
        Self { child, port }
    }

    fn list(&self, authority: &Path) -> Result<Value, String> {
        let server = Server::parse(&format!("127.0.0.1:{}", self.port), Some(authority))?;
        request(&server, json!({"op": "list"}), &mut 0).map_err(|e| e.to_string())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_certificate_is_checked_before_the_token_is_sent() {
    let folder = Folder::new("check");
    folder.certify("good", "127.0.0.1", 2090);
    folder.certify("name", "other.example", 2090);
    folder.certify("old", "127.0.0.1", 2001);
    let running = Running::start(&mut folder.secured("good"));
    assert_eq!(running.list(&folder.path("good-ca.pem")), Ok(json!([])));

    // The other side reports what it got from the client.
    let attempt = |certificate: &str, authority: Option<&str>| {
        let file = |end: &str| folder.path(&format!("{certificate}.{end}"));
        let identity = Identity::load(file("pem"), file("key")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let other = std::thread::spawn(move || {
            let socket = Timed::new(listener.accept().unwrap().0, Duration::from_secs(5));
            let tls = ServerConnection::new(identity.config()).unwrap();
            let mut line = String::new();
            if let Ok(stream) = Stream::tls(tls, socket) {
                let _ = BufReader::new(stream).read_line(&mut line);
            }
            line
        });
        let authority = authority.map(|name| folder.path(&format!("{name}-ca.pem")));
        let server = Server::parse(&address, authority.as_deref()).unwrap();
        let error = request(&server, json!({"op": "list"}), &mut 0).unwrap_err();
        (error.to_string(), other.join().unwrap())
    };
    let (_, seen) = attempt("good", Some("good"));
    assert!(seen.contains(TOKEN));
    for (certificate, authority, reason) in [
        ("name", Some("name"), "not valid for name"),
        ("old", Some("old"), "expired"),
        ("good", Some("name"), "UnknownIssuer"),
        ("good", None, "UnknownIssuer"),
    ] {
        let (error, seen) = attempt(certificate, authority);
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains(TOKEN));
        assert_eq!(seen, "", "{certificate} {authority:?}");
    }
}

#[test]
fn plain_and_tls_do_not_mix() {
    let folder = Folder::new("mix");
    folder.certify("good", "127.0.0.1", 2090);
    let secured = Running::start(&mut folder.secured("good"));
    let mut socket = TcpStream::connect(("127.0.0.1", secured.port)).unwrap();
    writeln!(
        socket,
        "{}",
        json!({"token": TOKEN, "request": {"op": "list"}})
    )
    .unwrap();
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    assert!(answer.len() < 10, "an alert at most");
    let plain = Running::start(&mut folder.command());
    let list = |server: &Server| request(server, json!({"op": "list"}), &mut 0);
    assert!(list(&Server::local(secured.port)).is_err());
    assert_eq!(list(&Server::local(plain.port)).unwrap(), json!([]));
    let error = plain.list(&folder.path("good-ca.pem")).unwrap_err();
    assert!(!error.contains(TOKEN), "{error}");

    let health = |port: u16| {
        let mut command = folder.command();
        let output = command.args(["health", &format!("0.0.0.0:{port}")]);
        output.output().unwrap().status.success()
    };
    assert!(health(plain.port) && health(secured.port));
    let port = plain.port;
    drop(plain);
    assert!(!health(port));
}

#[test]
fn it_refuses_to_serve_other_machines_without_tls() {
    let folder = Folder::new("refuse");
    folder.certify("good", "127.0.0.1", 2090);
    folder.certify("other", "127.0.0.1", 2090);
    let refused = |command: &mut Command, address: &str| {
        let output = command.args(["--listen", address]).output().unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    };
    // Each is refused before a port is opened.
    let error = refused(&mut folder.command(), "0.0.0.0:0");
    assert!(error.contains("needs TLS"), "{error}");
    let mut half = folder.command();
    half.env("FREECG_TLS_CERT", folder.path("good.pem"));
    assert!(refused(&mut half, "0").contains("both"));
    let mut wrong = folder.secured("good");
    wrong.env("FREECG_TLS_KEY", folder.path("other.key"));
    assert!(refused(&mut wrong, "0").contains("together"));
}

#[test]
fn silent_clients_do_not_block_the_others() {
    let folder = Folder::new("silent");
    folder.certify("good", "127.0.0.1", 2090);
    let authority = folder.path("good-ca.pem");
    let running = Running::start(folder.secured("good").env("FREECG_CONNECTIONS", "1"));
    let connect = || TcpStream::connect(("127.0.0.1", running.port)).unwrap();
    let mut silent: Vec<_> = (0..6).map(|_| connect()).collect();
    // One stops in the middle of the handshake, others after it.
    silent[0].write_all(&[22, 3, 1, 2, 0, 1]).unwrap();
    let trust = freecg_tls::client(Some(&authority)).unwrap();
    let greeted: Vec<_> = (0..3)
        .map(|_| {
            let tls = ClientConnection::new(trust.clone(), "127.0.0.1".try_into().unwrap());
            let socket = Timed::new(connect(), Duration::from_secs(5));
            Stream::tls(tls.unwrap(), socket).unwrap()
        })
        .collect();
    let started = Instant::now();
    assert_eq!(running.list(&authority), Ok(json!([])));
    assert!(started.elapsed() < Duration::from_secs(3));
    // They are not kept for long.
    silent[1]
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    assert!(!matches!(silent[1].read(&mut [0]), Ok(1..)));
    assert!(started.elapsed() < Duration::from_secs(13));
    drop(greeted);
}

#[test]
fn a_renewed_certificate_needs_no_restart() {
    let folder = Folder::new("renew");
    folder.certify("live", "127.0.0.1", 2090);
    let authority = folder.path("live-ca.pem");
    let before = folder.path("before.pem");
    fs::copy(&authority, &before).unwrap();
    let running = Running::start(&mut folder.secured("live"));
    assert!(running.list(&authority).is_ok());
    folder.certify("live", "127.0.0.1", 2091);
    assert!(running.list(&authority).is_ok());
    assert!(running.list(&before).is_err());
    // A half written file changes nothing.
    folder.write("live.key", "-----BEGIN PRIVATE KEY-----\n");
    assert!(running.list(&authority).is_ok());
}

#[test]
fn two_servers_on_one_store_agree() {
    const LAST: u64 = 25;
    let folder = Folder::new("two");
    let store = FileStore::open(folder.path("store")).unwrap();
    folder.publish(&store, 1);
    let servers = [(); 2].map(|_| Running::start(&mut folder.command()));
    let (newest, done) = (AtomicU64::new(1), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let clients: Vec<_> = (0..4)
            .map(|n| {
                let port = servers[n % 2].port;
                let (newest, done) = (&newest, &done);
                scope.spawn(move || {
                    let server = Server::local(port);
                    let mut session = Session::new(&server).unwrap();
                    let (mut before, mut read) = (0, 0);
                    while !done.load(Ordering::SeqCst) {
                        let least = newest.load(Ordering::SeqCst);
                        let listed = session.request(json!({"op": "list"}), &mut 0).unwrap();
                        let generation = listed[0]["generation"].as_u64().unwrap();
                        // What one server has shown, the other shows as well.
                        assert!(generation >= least.max(before));
                        before = generation;
                        let ids: Vec<_> = (0..10).map(|n| format!("f{n}")).collect();
                        let nodes = json!({"op": "nodes", "repository": "shop",
                            "generation": generation, "ids": ids});
                        // Only a generation that was replaced since may be refused.
                        match session.request(nodes, &mut 0) {
                            Ok(nodes) => {
                                let file = format!("g{generation}.rs");
                                let nodes = nodes.as_array().unwrap();
                                assert_eq!(nodes.len(), 10);
                                assert!(nodes.iter().all(|n| n["file"] == *file));
                                read += 1;
                            }
                            Err(e) => {
                                assert_eq!(e.to_string(), "request rejected");
                                let now = session.request(json!({"op": "list"}), &mut 0).unwrap();
                                assert!(now[0]["generation"].as_u64().unwrap() > generation);
                            }
                        }
                    }
                    (before, read)
                })
            })
            .collect();
        for generation in 2..=LAST {
            folder.publish(&store, generation);
            newest.store(generation, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200));
        done.store(true, Ordering::SeqCst);
        for client in clients {
            let (generation, read) = client.join().unwrap();
            assert!(generation == LAST && read > 0);
        }
    });

    // A revoked token fails on both at once, also on an open connection.
    let sides = servers.each_ref().map(|s| Server::local(s.port));
    let mut open = sides.each_ref().map(|s| Session::new(s).unwrap());
    let list = |session: &mut Session| session.request(json!({"op": "list"}), &mut 0);
    assert!(open.iter_mut().all(|s| list(s).is_ok()));
    folder.allow(&json!({}));
    assert!(open.iter_mut().all(|s| list(s).is_err()));
    assert!(sides
        .iter()
        .all(|s| request(s, json!({"op": "list"}), &mut 0).is_err()));
}
