use base64::prelude::*;
use freecg_contracts::{Reader, View};
use freecg_sqlite::SqliteReader;
use freecg_sync::{apply, hash, Manifest, Snapshot, CHUNK, MAX_BYTES, VERSION};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
    sync::atomic::AtomicBool,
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

fn request(port: u16, request: Value, wire: &mut usize) -> Result<Value> {
    let timeout = Duration::from_secs(10);
    let mut socket = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    let frame = json!({"token":env::var("FREECG_TOKEN")?,"request":request}).to_string();
    writeln!(socket, "{frame}")?;
    let mut data = Vec::new();
    BufReader::new(socket)
        .take(262145)
        .read_until(b'\n', &mut data)?;
    if data.last() != Some(&b'\n') {
        return Err("interrupted".into());
    }
    *wire += data.len() + frame.len() + 1;
    let value: Value = serde_json::from_slice(&data)?;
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

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [mode, dir, repo, options @ ..] = args.as_slice() else {
        return Err("expected mode cache repository".into());
    };
    let root = Path::new(dir);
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
    if mode == "rollback" {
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
        println!("true");
        return Ok(());
    }
    if mode == "offline" {
        let id = current.ok_or("no active graph")?;
        let graph = load(&db, repo, id)?;
        let path = verify(&db, root, id)?;
        let view = View {
            repository: format!("{}:{}", repo, graph.stamp().map_err(|_| "stamp")?.digest),
            generation: graph.generation,
        };
        let reader = SqliteReader::open(&path, view).map_err(|_| "reader")?;
        let cancel = AtomicBool::new(false);
        #[cfg(feature = "native")]
        if let [checkout] = options {
            let inventory = graph
                .files
                .iter()
                .map(|(p, f)| (p.clone(), f.content_hash.clone()))
                .collect();
            let extractor = freecg_overlay::checkout::Extractor::local()?;
            let local = freecg_overlay::checkout::Checkout::synced(
                root,
                Path::new(checkout),
                &extractor.config(),
                reader,
                inventory,
            )
            .and_then(|checkout| checkout.with_extractor(extractor))
            .map_err(|_| "checkout")?;
            let state = local.sync(&cancel).map_err(|e| format!("overlay {e:?}"))?;
            let nodes = state
                .reader()
                .nodes(&state.ids, &cancel)
                .map_err(|_| "nodes")?;
            println!(
                "{}",
                json!({"generation":graph.generation,"changed":state.changed,"nodes":nodes,"reused":state.reused})
            );
            return Ok(());
        }
        let ids = reader.ids(&cancel).map_err(|_| "ids")?;
        let nodes = reader.nodes(&ids, &cancel).map_err(|_| "nodes")?;
        println!(
            "{}",
            json!({"generation":graph.generation,"path":path,"nodes":nodes})
        );
        return Ok(());
    }
    let [port, generation] = options else {
        return Err("expected port generation".into());
    };
    if !matches!(mode.as_str(), "fetch" | "refresh") {
        return Err("unknown mode".into());
    }
    let port = port.parse()?;
    let generation: u64 = generation.parse()?;
    let old = if mode == "refresh" {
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
    let m: Manifest = serde_json::from_value(request(port, query.clone(), &mut wire)?)?;
    if m.version != VERSION
        || m.repository != *repo
        || m.target.generation != generation
        || m.bytes > MAX_BYTES
        || m.bytes == 0
        || m.base.is_some() && m.base != base
    {
        return Err("invalid manifest".into());
    }
    if Some(&m.target) == base.as_ref() && verify(&db, root, current.ok_or("no head")?).is_ok() {
        println!("{}", json!({"unchanged":true,"bytes":0,"wire":wire}));
        return Ok(());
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
        )?)?;
        let data = BASE64_STANDARD.decode(chunk.data)?;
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
    let final_manifest: Manifest = serde_json::from_value(request(port, query, &mut wire)?)?;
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
    println!(
        "{}",
        json!({"bytes":m.bytes,"wire":wire,"delta":m.base.is_some(),"resumed":resumed,"chunks":m.bytes.div_ceil(CHUNK)})
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
