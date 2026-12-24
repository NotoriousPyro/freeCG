// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

mod admin;
mod answers;
mod network;
mod transfer;
mod traversal;
use freecg_contracts::{Direction, Reader, Search, View};
use freecg_postgres::PgStore;
use freecg_server::files::FileStore;
use freecg_server::policy::{Access, Grant, Limits, Policy, Principal};
use freecg_server::store::{database, place, Place, TeamStore};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const MAX_INPUT: u64 = 16384;
const MAX_OUTPUT: usize = 262144;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List {},
    Sync {
        repository: String,
        generation: u64,
        base: Option<freecg_sync::Stamp>,
        index: Option<usize>,
        checksum: Option<String>,
    },
    Source {
        repository: String,
        generation: u64,
        path: String,
    },
    Search {
        repository: String,
        generation: u64,
        query: String,
        limit: usize,
    },
    Edges {
        repository: String,
        generation: u64,
        ids: Vec<String>,
        incoming: bool,
    },
    Nodes {
        repository: String,
        generation: u64,
        ids: Vec<String>,
    },
    /// Which backend serves edges of this view.
    Traversal {
        repository: String,
        generation: u64,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Permission {
    Graph(String),
    Explicit { repository: String, source: bool },
}

fn open_store() -> Result<TeamStore, Box<dyn std::error::Error>> {
    let config = match place("FREECG_DATABASE")? {
        Place::Files(folder) => {
            let store = FileStore::open(folder).map_err(|e| format!("store: {e:?}"))?;
            return Ok(TeamStore::Files(store));
        }
        Place::Postgres(config) => config,
    };
    let mut config = database(&config)?;
    config.limits(
        "-c statement_timeout=2000 -c default_transaction_read_only=on",
        Duration::from_secs(2),
    );
    Ok(TeamStore::Postgres(
        PgStore::connect(config).map_err(|_| "storage")?,
    ))
}

// Identity is supplied by the authenticated transport or trusted stdio launcher.
fn serve(
    input: &[u8],
    store: &mut Option<TeamStore>,
    id: String,
) -> Result<String, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let timeout = Duration::from_secs(5);
    let req: Request = serde_json::from_slice(input)?;

    let principal = Principal::authenticated(id.clone()).map_err(|_| "denied")?;
    let path = std::env::var_os("FREECG_GRANTS").ok_or("denied")?;
    let snapshot = std::fs::read(&path)?;
    let mut grants: std::collections::BTreeMap<String, Vec<Permission>> =
        serde_json::from_slice(&snapshot)?;
    let allowed = grants.remove(&id).ok_or("denied")?;
    if allowed.len() > 256 {
        return Err("limit".into());
    }
    let policy = Policy::new(Limits {
        connections: 1,
        request_bytes: MAX_INPUT as usize,
        work: 256,
        rows: 256,
        response_bytes: MAX_OUTPUT,
        timeout,
    });
    policy
        .replace(
            principal.clone(),
            allowed
                .into_iter()
                .map(|r| match r {
                    Permission::Graph(repository) => (repository, Grant::default()),
                    Permission::Explicit { repository, source } => (
                        repository,
                        Grant {
                            source,
                            publish: false,
                        },
                    ),
                })
                .collect(),
        )
        .map_err(|_| "denied")?;
    let conn = policy.connect(principal).map_err(|_| "busy")?;
    // Only connections persist. Re-read grants and pin the requested
    // visible generation on every frame, including after a rollback.
    if store.is_none() {
        *store = Some(open_store()?);
    }
    let store = store.as_ref().ok_or("storage")?;
    let cancel = AtomicBool::new(false);
    let output = match &req {
        Request::Sync {
            repository,
            generation,
            base,
            index,
            checksum,
        } => {
            let scope = conn
                .authorize(repository, Access::Graph)
                .map_err(|_| "denied")?;
            let mut budget = conn
                .begin(&scope, repository, Access::Graph, input.len(), &cancel)
                .map_err(|_| "denied")?;
            let view = View {
                repository: repository.clone(),
                generation: *generation,
            };
            let reader = store.pin(view.clone()).map_err(|_| "view")?;
            let body = transfer::response(reader, base.as_ref(), *index, checksum.as_deref())
                .map_err(|_| "sync")?;
            store.pin(view).map_err(|_| "stale")?;
            budget.charge(1, 1, body.len()).map_err(|_| "limit")?;
            body
        }
        Request::List {} => {
            let allowed = conn.discover().map_err(|_| "denied")?;
            let views = store.discover(&allowed).map_err(|_| "storage")?;
            serde_json::to_string(
                &views
                    .iter()
                    .map(|(v, time)| json!({"repository":v.repository,"generation":v.generation,"published":time}))
                    .collect::<Vec<_>>(),
            )?
        }
        Request::Traversal {
            repository,
            generation,
        } => {
            conn.authorize(repository, Access::Graph)
                .map_err(|_| "denied")?;
            let view = View {
                repository: repository.clone(),
                generation: *generation,
            };
            json!({ "traversal": traversal::describe(&view) }).to_string()
        }
        Request::Source {
            repository,
            generation,
            path,
        } => {
            use sha2::{Digest, Sha256};
            let scope = conn
                .authorize(repository, Access::Source)
                .map_err(|_| "denied")?;
            let mut budget = conn
                .begin(&scope, repository, Access::Source, input.len(), &cancel)
                .map_err(|_| "denied")?;
            let reader = store
                .pin(View {
                    repository: repository.clone(),
                    generation: *generation,
                })
                .map_err(|_| "view")?;
            let hash = reader
                .source_hash(path)
                .map_err(|_| "storage")?
                .ok_or("missing")?;
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid".into());
            }
            let root =
                std::path::PathBuf::from(std::env::var_os("FREECG_BODIES").ok_or("disabled")?);
            if !root.is_absolute() {
                return Err("disabled".into());
            }
            let mut body = Vec::new();
            std::fs::File::open(root.join(freecg_server::body_key(
                repository,
                *generation,
                &hash,
            )))?
            .take(131073)
            .read_to_end(&mut body)?;
            if body.len() > 131072 || format!("{:x}", Sha256::digest(&body)) != hash {
                return Err("corrupt".into());
            }
            let encoded = json!({"path":path,"content":std::str::from_utf8(&body)?,"sha256":hash})
                .to_string();
            budget.charge(1, 1, encoded.len()).map_err(|_| "limit")?;
            encoded
        }
        Request::Edges {
            repository,
            generation,
            ..
        }
        | Request::Nodes {
            repository,
            generation,
            ..
        }
        | Request::Search {
            repository,
            generation,
            ..
        } => {
            let scope = conn
                .authorize(repository, Access::Graph)
                .map_err(|_| "denied")?;
            let mut budget = conn
                .begin(&scope, repository, Access::Graph, input.len(), &cancel)
                .map_err(|_| "denied")?;
            let cost = match &req {
                Request::Search { query, limit, .. }
                    if query.len() <= 256 && (1..=50).contains(limit) =>
                {
                    *limit
                }
                Request::Edges { ids, .. } | Request::Nodes { ids, .. }
                    if (1..=64).contains(&ids.len()) =>
                {
                    ids.len()
                }
                _ => return Err("limit".into()),
            };
            budget.charge(cost, 0, 0).map_err(|_| "limit")?;
            let view = View {
                repository: repository.clone(),
                generation: *generation,
            };
            // This also checks that the generation is visible, so it comes first.
            let reader = store.pin(view.clone()).map_err(|_| "view")?;
            if let Some(answer) = answers::get(reader.published(), input) {
                budget.charge(0, 0, answer.len()).map_err(|_| "limit")?;
                answer.to_string()
            } else {
                let mut edge_count = None;
                let rows = match req {
                    Request::Search { query, limit, .. } => reader
                        .search(&view, &query, limit)
                        .map_err(|_| "search")?
                        .into_iter()
                        .map(|(id, score)| json!({"id":id,"score":score}))
                        .collect::<Vec<_>>(),
                    Request::Nodes { ids, .. } => reader
                        .nodes(&ids, &cancel)
                        .map_err(|_| "nodes")?
                        .into_iter()
                        .map(|slot| {
                            json!(slot.map(|n| json!({"id":n.id,"kind":n.kind,"name":n.name,
                        "file":n.file,"line":n.line,"column":n.column})))
                        })
                        .collect(),
                    Request::Edges { ids, incoming, .. } => {
                        let direction = if incoming {
                            Direction::Incoming
                        } else {
                            Direction::Outgoing
                        };
                        let slots = traversal::edges(&reader, &ids, direction, &cancel, 256)
                            .map_err(|_| "edges")?;
                        edge_count = Some(slots.iter().map(Vec::len).sum());
                        slots.into_iter().map(|slot|serde_json::Value::Array(
                        slot.into_iter().map(|e|json!({"source":e.source,"target":e.target,
                            "kind":e.kind,"line":e.line,"column":e.column,"provenance":e.provenance})).collect()
                    )).collect()
                    }
                    _ => unreachable!(),
                };
                let encoded = serde_json::to_string(&rows)?;
                budget
                    .charge(0, edge_count.unwrap_or(rows.len()), encoded.len())
                    .map_err(|_| "limit")?;
                answers::put(reader.published(), input, &encoded);
                encoded
            }
        }
    };
    if std::fs::read(&path)? != snapshot
        || output.len() > MAX_OUTPUT
        || started.elapsed() >= timeout
    {
        return Err("limit".into());
    }
    Ok(output)
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let persistent = match args.as_slice() {
        [] => false,
        [mode] if mode == "--session" => true,
        [mode, port] if mode == "--listen" => {
            if let Err(e) = network::listen(port) {
                eprintln!("service unavailable: {}", network::reason(&*e));
                std::process::exit(1)
            }
            return;
        }
        [mode, port] if mode == "health" => {
            if let Err(e) = network::health(port) {
                eprintln!("no answer: {e}");
                std::process::exit(1)
            }
            return;
        }
        args => match admin::run(args) {
            Some(Ok(())) => return,
            Some(Err(e)) => {
                eprintln!("freecg-server: {e}");
                std::process::exit(1)
            }
            None => {
                eprintln!("{}", admin::USAGE);
                std::process::exit(2)
            }
        },
    };
    let id = std::env::var("FREECG_PRINCIPAL").unwrap_or_default();
    let mut store = None;
    let mut reader = io::stdin().lock();
    let mut writer = io::stdout().lock();
    for _ in 0..if persistent { 256 } else { 1 } {
        let mut input = Vec::new();
        match reader
            .by_ref()
            .take(MAX_INPUT + 1)
            .read_until(b'\n', &mut input)
        {
            Ok(0) if persistent => return,
            Ok(_) if input.len() as u64 <= MAX_INPUT => {
                if let Ok(output) = serve(&input, &mut store, id.clone()) {
                    if writeln!(writer, "{output}")
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        return;
                    }
                    continue;
                }
            }
            _ => {}
        }
        let _ = writeln!(writer, r#"{{"error":"request rejected"}}"#);
        let _ = writer.flush();
        std::process::exit(1)
    }
}
