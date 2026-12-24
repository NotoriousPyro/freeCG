// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{apply, hash, Manifest, Snapshot, CHUNK, MAX_BYTES, VERSION};
use base64::prelude::*;
use freecg_contracts::View;
use freecg_sqlite::SqliteReader;
use freecg_tls::{
    rustls::{pki_types::ServerName, ClientConfig, ClientConnection},
    Stream, Timed,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream, ToSocketAddrs},
    path::Path,
    sync::Arc,
    time::Duration,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    index: usize,
    data: String,
    hash: String,
}

/// A team server: one on this machine, or one that is reached with TLS.
#[derive(Clone)]
pub struct Server {
    host: String,
    port: u16,
    tls: Option<(ServerName<'static>, Arc<ClientConfig>)>,
}

impl Server {
    /// Without TLS, and therefore only on loopback.
    pub fn local(port: u16) -> Self {
        Self {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port,
            tls: None,
        }
    }

    /// `HOST:PORT`, always with TLS, or the port of a server on this machine.
    /// The certificate has to come from an authority in this PEM file, or
    /// without a file from one that the system trusts.
    /// Errors do not quote the address, since it may be a misplaced token.
    pub fn parse(address: &str, authorities: Option<&Path>) -> std::result::Result<Self, String> {
        let wrong = "a server is HOST:PORT, or the port of one on this machine";
        let port = |text: &str| text.parse().ok().filter(|port| *port > 0);
        if let Some(port) = port(address) {
            return match authorities {
                None => Ok(Self::local(port)),
                Some(_) => Err("a port on this machine is used without TLS. Give HOST:PORT".into()),
            };
        }
        let (host, end) = address.rsplit_once(':').ok_or(wrong)?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let name = ServerName::try_from(host.to_owned()).map_err(|_| wrong)?;
        Ok(Self {
            host: host.into(),
            port: port(end).ok_or(wrong)?,
            tls: Some((name, freecg_tls::client(authorities)?)),
        })
    }

    fn connect(&self) -> Result<Stream<ClientConnection>> {
        let addresses: Vec<_> = (self.host.as_str(), self.port).to_socket_addrs()?.collect();
        let each = PATIENCE / addresses.len().max(1) as u32;
        let mut found = Err(io::Error::from(io::ErrorKind::NotFound));
        for address in addresses {
            found = TcpStream::connect_timeout(&address, each);
            if found.is_ok() {
                break;
            }
        }
        let socket = found?;
        socket.set_nodelay(true)?;
        let socket = Timed::new(socket, PATIENCE);
        let Some((name, config)) = &self.tls else {
            return Ok(Stream::Plain(socket));
        };
        let connection = ClientConnection::new(config.clone(), name.clone())?;
        Stream::tls(connection, socket).map_err(|e| format!("no trusted connection: {e}").into())
    }
}

const PATIENCE: Duration = Duration::from_secs(10);
/// For one request and its reply, which can be 256 KiB.
const REPLY: Duration = Duration::from_secs(30);
/// Requests on one connection. The server ends it after 256.
const REQUESTS: usize = 250;

/// Requests to one server that share a connection while it lasts.
pub struct Session<'a> {
    server: &'a Server,
    token: String,
    open: Option<(BufReader<Stream<ClientConnection>>, usize)>,
}

impl<'a> Session<'a> {
    pub fn new(server: &'a Server) -> Result<Self> {
        // Neither the environment nor the peer may put the token in an error.
        let token = env::var("FREECG_TOKEN").map_err(|_| "FREECG_TOKEN is missing or invalid")?;
        Ok(Self {
            server,
            token,
            open: None,
        })
    }

    pub fn request(&mut self, request: Value, wire: &mut usize) -> Result<Value> {
        let frame = json!({"token":self.token,"request":request}).to_string() + "\n";
        if frame.len() > 16384 {
            return Err("request too large".into());
        }
        let used = self.open.take().filter(|(_, count)| *count < REQUESTS);
        // The server may have ended a connection that was used before.
        let again = used.and_then(|(mut stream, count)| {
            let data = exchange(&mut stream, &frame).ok()?;
            Some((stream, count, data))
        });
        let (stream, count, data) = match again {
            Some(done) => done,
            None => {
                let mut stream = BufReader::new(self.server.connect()?);
                let data = exchange(&mut stream, &frame)?;
                (stream, 0, data)
            }
        };
        *wire += data.len() + frame.len();
        let value: Value = serde_json::from_slice(&data).map_err(|_| "invalid reply")?;
        if value.get("error").is_some() {
            return Err("request rejected".into());
        }
        self.open = Some((stream, count + 1));
        Ok(value)
    }
}

fn exchange(stream: &mut BufReader<Stream<ClientConnection>>, frame: &str) -> Result<Vec<u8>> {
    stream.get_mut().limit(REPLY);
    stream.get_mut().write_all(frame.as_bytes())?;
    stream.get_mut().flush()?;
    let mut data = Vec::new();
    stream.take(262145).read_until(b'\n', &mut data)?;
    if data.last() != Some(&b'\n') {
        return Err("interrupted".into());
    }
    Ok(data)
}

pub fn request(server: &Server, request: Value, wire: &mut usize) -> Result<Value> {
    Session::new(server)?.request(request, wire)
}

fn load(db: &Connection, repo: &str, id: i64) -> Result<Snapshot> {
    let (bytes, digest): (Vec<u8>, String) = db.query_row(
        "SELECT graph,digest FROM versions WHERE id=? AND repo=?",
        params![id, repo],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let graph: Snapshot = serde_json::from_slice(&bytes)?;
    if graph.repository != repo || hash(&bytes) != digest {
        return Err("corrupt local snapshot".into());
    }
    Ok(graph)
}
fn verify(db: &Connection, root: &Path, id: i64) -> Result<std::path::PathBuf> {
    let expected: String = db.query_row("SELECT db_hash FROM versions WHERE id=?", [id], |r| {
        r.get(0)
    })?;
    let path = root.join(format!("{id}.sqlite"));
    if hash(&fs::read(&path)?) != expected {
        return Err("corrupt local database".into());
    }
    Ok(path)
}

pub struct Offline {
    pub graph: Snapshot,
    pub path: std::path::PathBuf,
    pub reader: SqliteReader,
}

/// Pin one verified version without creating or updating a cache.
pub fn offline(root: &Path, repo: &str) -> Result<Offline> {
    let db = Connection::open_with_flags(
        root.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let id: i64 = db
        .query_row("SELECT current FROM heads WHERE repo=?", [repo], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or("no active graph")?;
    let graph = load(&db, repo, id)?;
    let path = verify(&db, root, id)?;
    let view = View {
        repository: format!("{}:{}", repo, graph.stamp().map_err(|_| "stamp")?.digest),
        generation: graph.generation,
    };
    let reader = SqliteReader::open(&path, view).map_err(|_| "reader")?;

    Ok(Offline {
        graph,
        path,
        reader,
    })
}

pub enum Update {
    Rollback,
    Fetch {
        server: Server,
        generation: u64,
        refresh: bool,
    },
}

pub fn update(root: &Path, repo: &str, action: Update) -> Result<Value> {
    fs::create_dir_all(root)?;
    let mut db = Connection::open(root.join("state.sqlite"))?;
    db.execute_batch("PRAGMA synchronous=FULL;
 CREATE TABLE IF NOT EXISTS versions(id INTEGER PRIMARY KEY AUTOINCREMENT,repo TEXT,graph BLOB,digest TEXT,db_hash TEXT);
 CREATE TABLE IF NOT EXISTS heads(repo TEXT PRIMARY KEY,current INTEGER,previous INTEGER);
 CREATE TABLE IF NOT EXISTS chunks(k TEXT,i INTEGER,data BLOB,digest TEXT,PRIMARY KEY(k,i));")?;
    let current: Option<i64> = db
        .query_row("SELECT current FROM heads WHERE repo=?", [repo], |r| {
            r.get(0)
        })
        .optional()?;
    let Update::Fetch {
        server,
        generation,
        refresh,
    } = action
    else {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let previous: i64 =
            tx.query_row("SELECT previous FROM heads WHERE repo=?", [repo], |r| {
                r.get(0)
            })?;
        load(&tx, repo, previous)?;
        verify(&tx, root, previous)?;
        tx.execute(
            "UPDATE heads SET current=previous,previous=current WHERE repo=?",
            [repo],
        )?;
        tx.commit()?;
        return Ok(json!(true));
    };
    let old = if refresh {
        None
    } else {
        current.map(|id| load(&db, repo, id)).transpose()?
    };
    let base = old
        .as_ref()
        .map(Snapshot::stamp)
        .transpose()
        .map_err(|_| "stamp")?;
    let mut wire = 0;
    let mut session = Session::new(&server)?;
    let query = json!({"op":"sync","repository":repo,"generation":generation,"base":base});
    let m: Manifest = serde_json::from_value(session.request(query.clone(), &mut wire)?)
        .map_err(|_| "invalid manifest")?;
    if m.version != VERSION
        || m.repository != repo
        || m.target.generation != generation
        || m.bytes > MAX_BYTES
        || m.bytes == 0
        || m.base.is_some() && m.base != base
    {
        return Err("invalid manifest".into());
    }
    if Some(&m.target) == base.as_ref() && verify(&db, root, current.ok_or("no head")?).is_ok() {
        return Ok(json!({"unchanged":true,"bytes":0,"wire":wire}));
    }
    let k = hash(&serde_json::to_vec(&m)?);
    let mut bytes = Vec::with_capacity(m.bytes);
    let mut resumed = 0;
    for index in 0..m.bytes.div_ceil(CHUNK) {
        let len = CHUNK.min(m.bytes - bytes.len());
        let cached: Option<(Vec<u8>, String)> = db
            .query_row(
                "SELECT data,digest FROM chunks WHERE k=? AND i=?",
                params![k, index],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((data, _)) = cached.filter(|(d, h)| d.len() == len && hash(d) == *h) {
            bytes.extend(data);
            resumed += 1;
            continue;
        }
        let chunk: Chunk = serde_json::from_value(session.request(
            json!({"op":"sync","repository":repo,"generation":generation,"base":m.base,"checksum":m.checksum,"index":index}),
            &mut wire,
        )?)
        .map_err(|_| "bad chunk")?;
        let data = BASE64_STANDARD
            .decode(chunk.data)
            .map_err(|_| "bad chunk")?;
        if chunk.index != index || data.len() != len || hash(&data) != chunk.hash {
            return Err("bad chunk".into());
        }
        db.execute(
            "INSERT OR REPLACE INTO chunks VALUES(?,?,?,?)",
            params![k, index, data, chunk.hash],
        )?;
        bytes.extend(data);
    }
    // Building the database can take longer than the server waits.
    session.open = None;
    let graph = apply::reconstruct(repo, old.as_ref(), &m, &bytes).map_err(|_| "invalid graph")?;
    // Reserve a unique filename outside the activation transaction. Crashes
    // can leave unreferenced files but cannot recycle a partially written path.
    db.execute(
        "INSERT INTO versions(repo,graph,digest) VALUES(?,?,?)",
        params![repo, serde_json::to_vec(&graph)?, m.target.digest],
    )?;
    let id = db.last_insert_rowid();
    let path = root.join(format!("{id}.sqlite"));
    apply::materialize(&graph, &path).map_err(|_| "materialization")?;
    let digest = hash(&fs::read(path)?);
    let final_manifest: Manifest = serde_json::from_value(session.request(query, &mut wire)?)
        .map_err(|_| "invalid manifest")?;
    if final_manifest != m {
        return Err("publication changed".into());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let actual: Option<i64> = tx
        .query_row("SELECT current FROM heads WHERE repo=?", [repo], |r| {
            r.get(0)
        })
        .optional()?;
    if current != actual {
        return Err("concurrent sync".into());
    }
    tx.execute(
        "UPDATE versions SET db_hash=? WHERE id=?",
        params![digest, id],
    )?;
    tx.execute("INSERT INTO heads VALUES(?,?,?) ON CONFLICT(repo) DO UPDATE SET current=excluded.current,previous=excluded.previous",params![repo,id,current])?;
    tx.execute("DELETE FROM chunks WHERE k=?", [k])?;
    tx.commit()?;
    Ok(
        json!({"bytes":m.bytes,"wire":wire,"delta":m.base.is_some(),"resumed":resumed,"chunks":m.bytes.div_ceil(CHUNK)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(db: &Connection, root: &Path, generation: u64, previous: Option<i64>) {
        let graph = Snapshot {
            repository: "repo".into(),
            generation,
            files: Default::default(),
        };
        let bytes = serde_json::to_vec(&graph).unwrap();
        db.execute(
            "INSERT INTO versions(repo,graph,digest) VALUES('repo',?,?)",
            params![bytes, hash(&bytes)],
        )
        .unwrap();
        let id = db.last_insert_rowid();
        let path = root.join(format!("{id}.sqlite"));
        apply::materialize(&graph, &path).unwrap();
        db.execute(
            "UPDATE versions SET db_hash=? WHERE id=?",
            params![hash(&fs::read(path).unwrap()), id],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO heads VALUES('repo',?,?)",
            params![id, previous],
        )
        .unwrap();
    }

    #[test]
    fn only_a_port_is_used_without_tls() {
        let tls = |text: &str| Server::parse(text, None).map(|s| s.tls.is_some());
        assert_eq!(tls("7000"), Ok(false));
        for address in ["127.0.0.1:7000", "localhost:7000", "[::1]:7000", "a.example:1"] {
            assert_eq!(tls(address), Ok(true), "{address}");
        }
        for wrong in ["", "0", "70000", "a.example", "a.example:0", ":7000", "http://a:7000"] {
            let error = tls(wrong).unwrap_err();
            assert!(wrong.len() < 2 || !error.contains(wrong));
        }
        let missing = Path::new("no-such-file.pem");
        assert!(Server::parse("7000", Some(missing)).is_err());
        assert!(Server::parse("a.example:7000", Some(missing)).is_err());
    }

    #[test]
    fn offline_is_read_only_and_rollback_switches_heads() {
        let root = env::temp_dir().join(format!("freecg-client-{}", std::process::id()));
        assert!(offline(&root, "repo").is_err());
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        assert!(offline(&root, "repo").is_err());
        assert!(fs::read_dir(&root).unwrap().next().is_none());

        // The failed rollback leaves the empty catalog that seeding needs.
        assert!(update(&root, "repo", Update::Rollback).is_err());
        let db = Connection::open(root.join("state.sqlite")).unwrap();
        seed(&db, &root, 1, None);
        assert!(update(&root, "repo", Update::Rollback).is_err());
        assert_eq!(offline(&root, "repo").unwrap().graph.generation, 1);
        seed(&db, &root, 2, Some(1));
        let pinned = offline(&root, "repo").unwrap();
        assert_eq!(pinned.graph.generation, 2);
        update(&root, "repo", Update::Rollback).unwrap();
        assert_eq!(offline(&root, "repo").unwrap().graph.generation, 1);
        assert_eq!(pinned.graph.generation, 2);
        assert!(offline(&root, "other").is_err());
        fs::write(root.join("1.sqlite"), "corrupt").unwrap();
        assert!(offline(&root, "repo").is_err());
        drop((db, pinned));
        fs::remove_dir_all(root).unwrap();
    }
}
