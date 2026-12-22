// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{apply, hash, Manifest, Snapshot, CHUNK, MAX_BYTES, VERSION};
use base64::prelude::*;
use freecg_contracts::View;
use freecg_sqlite::SqliteReader;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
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

pub fn request(port: u16, request: Value, wire: &mut usize) -> Result<Value> {
    let timeout = Duration::from_secs(10);
    let mut socket = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    // Neither the environment nor the peer may put the token in an error.
    let token = env::var("FREECG_TOKEN").map_err(|_| "FREECG_TOKEN is missing or invalid")?;
    let frame = json!({"token":token,"request":request}).to_string();
    if frame.len() >= 16384 {
        return Err("request too large".into());
    }
    writeln!(socket, "{frame}")?;
    let mut data = Vec::new();
    BufReader::new(socket)
        .take(262145)
        .read_until(b'\n', &mut data)?;
    if data.last() != Some(&b'\n') {
        return Err("interrupted".into());
    }
    *wire += data.len() + frame.len() + 1;
    let value: Value = serde_json::from_slice(&data).map_err(|_| "invalid reply")?;
    if value.get("error").is_some() {
        return Err("request rejected".into());
    }
    Ok(value)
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
        port: u16,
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
        port,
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
    let query = json!({"op":"sync","repository":repo,"generation":generation,"base":base});
    let m: Manifest = serde_json::from_value(request(port, query.clone(), &mut wire)?)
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
        let chunk: Chunk = serde_json::from_value(request(
            port,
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
    let final_manifest: Manifest =
        serde_json::from_value(request(port, query, &mut wire)?).map_err(|_| "invalid manifest")?;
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
