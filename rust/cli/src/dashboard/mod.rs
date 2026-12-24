// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A local web page over every clone in the cache: pick a repository and a
//! branch, tag or checkout, then search it. Repositories on a team server can
//! be listed too.
//!
//! The server listens on loopback only. Other programs and web pages on this
//! machine can reach that too, so every data request needs the random token
//! from the printed address, and the Host header must name this server. The
//! page itself holds no data. All requests are read-only.
mod http;
mod team;
mod views;

use crate::{cache, report, workspace::Workspace};
use freecg_contracts::{Direction, Error};
use freecg_overlay::catalog::{Catalog, Filter, Symbol};
use freecg_sync::client::Server;
use freecg_worktrees::{
    discover, extraction_key,
    refs::{self, Kind},
    GitIdentity,
};
use http::{Reply, Request};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, Write},
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
};
use views::{View, Views};

const CONNECTIONS: usize = 64;
/// Longest lists and source excerpt sent for one symbol.
const LINKS: usize = 300;
const LINES: usize = 400;

struct Dashboard {
    cache: PathBuf,
    token: String,
    port: u16,
    /// Clone and checkout that the command was started in.
    start: Option<(String, PathBuf)>,
    /// A team server.
    server: Option<Server>,
    views: Arc<Views>,
}

fn id(git: &GitIdentity) -> String {
    extraction_key(&json!(git.key.clone))
}

pub fn serve(
    cache: PathBuf,
    repo: Option<PathBuf>,
    port: u16,
    server: Option<Server>,
) -> Result<(), String> {
    // Report a wrong port or token here and not in the page.
    if let Some(server) = &server {
        team::list(server)?;
    }
    let explicit = repo.is_some();
    let start = match discover(repo.unwrap_or_else(|| ".".into()), &Value::Null) {
        Ok(git) => {
            cache::outside(&cache, &git)?;
            cache::remember(&cache, &git);
            Some((id(&git), git.checkout_root))
        }
        Err(_) if explicit => return Err("--repo is not in a Git checkout".into()),
        Err(_) => None,
    };
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|e| format!("random token: {e}"))?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|e| format!("listen: {e}"))?;
    let port = (listener.local_addr())
        .map_err(|e| format!("listen: {e}"))?
        .port();
    // The browser never sends the part after #.
    // One write, and no panic: a launcher may stop reading after the address.
    let _ = write!(
        io::stdout(),
        "freeCG dashboard: http://127.0.0.1:{port}/#{token}\n\
         Keep this address private. Press Ctrl+C to stop.\n"
    );
    let dashboard = Arc::new(Dashboard {
        views: Arc::new(Views::new(cache.clone())),
        cache,
        token,
        port,
        start,
        server,
    });
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if active.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let guard = Active(active.clone());
        let dashboard = dashboard.clone();
        thread::spawn(move || {
            let _guard = guard;
            http::handle(stream, |request| dashboard.answer(request));
        });
    }
    Ok(())
}

struct Active(Arc<AtomicUsize>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn failed(e: Error) -> Reply {
    Reply::error(500, &format!("query: {e:?}"))
}

impl Dashboard {
    fn answer(&self, request: &Request) -> Reply {
        let hosts = ["127.0.0.1", "localhost"].map(|name| format!("{name}:{}", self.port));
        // Another site can point its own host name at this address.
        if !hosts.contains(&request.host) {
            return Reply::error(403, "unknown host");
        }
        match request.path.as_str() {
            "/" => return Reply::text("text/html", include_str!("page.html").into()),
            "/app.js" => return Reply::text("text/javascript", include_str!("app.js").into()),
            "/logo.svg" => {
                let logo = include_str!("../../../../plugin/assets/logo.svg");
                return Reply::text("image/svg+xml", logo.into());
            }
            "/style.css" => {
                let style = report::style() + include_str!("page.css");
                return Reply::text("text/css", style);
            }
            _ => {}
        }
        if !same(&request.token, &self.token) {
            return Reply::error(401, "open the address that freecg dashboard printed");
        }
        match request.path.as_str() {
            "/api/repositories" => self.repositories(),
            "/api/refs" => self.refs(request),
            "/api/open" => self.open(request),
            "/api/overview" => self.with(request, |view| {
                let cancel = AtomicBool::new(false);
                match report::body(view.catalog(), &cancel) {
                    Ok(html) => Reply::json(json!({ "html": html })),
                    Err(e) => failed(e),
                }
            }),
            "/api/search" => self.with(request, |view| {
                search(view.catalog(), request.get("q"), request.get("kind"))
                    .map_or_else(failed, Reply::json)
            }),
            "/api/symbol" => self.with(request, |view| match symbol(view, request.get("id")) {
                Ok(Some(found)) => Reply::json(found),
                Ok(None) => Reply::error(404, "this version has no such symbol"),
                Err(e) => failed(e),
            }),
            "/api/file" => self.with(request, |view| match file(view, request.get("path")) {
                Ok(Some(found)) => Reply::json(found),
                Ok(None) => Reply::error(404, "this version has no such indexed file"),
                Err(e) => failed(e),
            }),
            _ => Reply::error(404, "not found"),
        }
    }

    fn repositories(&self) -> Reply {
        let known = cache::repositories(&self.cache);
        let mut rows: Vec<_> = (known.iter())
            .map(|git| {
                // `.git` lies in the main checkout. A bare clone has its own name.
                let main = match git.common_dir.file_name() {
                    Some(name) if name == ".git" => git.common_dir.parent(),
                    _ => None,
                };
                let path = main.unwrap_or(&git.common_dir);
                let name = path.file_name().unwrap_or(path.as_os_str());
                (name.to_string_lossy().into_owned(), path.to_owned(), git)
            })
            .collect();
        rows.sort_by(|a, b| (a.0.to_lowercase(), &a.1).cmp(&(b.0.to_lowercase(), &b.1)));
        let describe = |(name, path, git): &(String, PathBuf, &GitIdentity)| {
            let worktrees = refs::worktrees(git).unwrap_or_default();
            let here = (worktrees.iter()).find(|w| {
                discover(&w.path, &Value::Null).is_ok_and(|g| g.checkout_root == git.checkout_root)
            });
            json!({"id": id(git), "name": name, "path": path, "head": git.head,
                "branch": here.and_then(|w| w.branch.as_ref()), "checkouts": worktrees.len(),
                "index": cache::summary(&self.cache, git)})
        };
        // Each one asks Git a few questions, which is slow on Windows.
        let mut rows: Vec<_> = thread::scope(|scope| {
            let running: Vec<_> = (rows.iter())
                .map(|row| scope.spawn(|| describe(row)))
                .collect();
            running.into_iter().filter_map(|t| t.join().ok()).collect()
        });
        let mut warning = None;
        match self.server.as_ref().map(team::list) {
            Some(Ok(published)) => {
                let mut names: BTreeMap<_, Vec<_>> = BTreeMap::new();
                for p in &published {
                    names.entry(team::split(&p.name).0).or_default().push(p);
                }
                rows.extend(names.into_iter().map(|(name, versions)| {
                    let time = versions.iter().filter_map(|p| p.time).max();
                    json!({"id": format!("server:{name}"), "name": format!("{name} (team server)"),
                        "path": "Published on the team server",
                        "versions": versions.len(), "published": time.map(|t| t / 1000)})
                }));
            }
            Some(Err(message)) => warning = Some(message),
            None => {}
        }
        Reply::json(json!({
            "repositories": rows,
            "warning": warning,
            "start": self.start.as_ref().map(|s| &s.0),
            "version": env!("CARGO_PKG_VERSION"),
        }))
    }

    fn repository(&self, request: &Request) -> Result<GitIdentity, Reply> {
        let wanted = request.get("repo");
        (cache::repositories(&self.cache).into_iter())
            .find(|git| id(git) == wanted)
            .ok_or_else(|| Reply::error(404, "this repository is not in the cache any more"))
    }

    /// Published versions of one repository. A new generation is a new view.
    fn published(&self, repository: &str) -> Reply {
        let Some(server) = &self.server else {
            return Reply::error(404, "this dashboard has no team server");
        };
        let published = match team::list(server) {
            Ok(published) => published,
            Err(message) => return Reply::error(502, &message),
        };
        let refs: Vec<_> = (published.iter())
            .filter_map(|p| {
                let (name, version) = team::split(&p.name);
                (name == repository).then(|| {
                    json!({"group": "server", "key": format!("server:{}", p.name),
                        "name": version.unwrap_or("published version"),
                        "view": format!("server:{}:{}", p.generation, p.name)})
                })
            })
            .collect();
        Reply::json(json!({ "refs": refs }))
    }

    fn refs(&self, request: &Request) -> Reply {
        if let Some(name) = request.get("repo").strip_prefix("server:") {
            return self.published(name);
        }
        let git = match self.repository(request) {
            Ok(git) => git,
            Err(reply) => return reply,
        };
        let (worktrees, refs) = match (refs::worktrees(&git), refs::list(&git)) {
            (Ok(worktrees), Ok(refs)) => (worktrees, refs),
            (Err(e), _) | (_, Err(e)) => return failed(e),
        };
        let started = |path: &Path| {
            let start = self.start.as_ref();
            // Git and the operating system can spell one path differently.
            start
                .is_some_and(|s| discover(path, &Value::Null).is_ok_and(|g| g.checkout_root == s.1))
        };
        let disk = worktrees.iter().map(|w| {
            let path = w.path.to_string_lossy();
            let folder = w.path.file_name().map_or(path.clone(), |n| n.to_string_lossy());
            let branch = w.branch.as_deref().unwrap_or("detached HEAD");
            json!({"group": "disk", "key": format!("disk:{path}"), "name": format!("{branch} ({folder})"),
                "view": format!("disk:{path}"), "start": started(&w.path)})
        });
        let named = refs.iter().map(|r| {
            let group = match r.kind {
                Kind::Branch => "branch",
                Kind::Remote => "remote",
                Kind::Tag => "tag",
            };
            json!({"group": group, "key": format!("{group}:{}", r.name), "name": r.name,
                "view": format!("commit:{}", r.commit), "time": r.time})
        });
        Reply::json(json!({ "refs": disk.chain(named).collect::<Vec<_>>() }))
    }

    /// Start indexing a view, or report how it is doing. The page polls this.
    fn open(&self, request: &Request) -> Reply {
        let (repo, view) = (request.get("repo"), request.get("view"));
        let target = || {
            if let Some(name) = repo.strip_prefix("server:") {
                let wanted = (view.strip_prefix("server:"))
                    .and_then(|v| v.split_once(':'))
                    .and_then(|(n, full)| Some((n.parse().ok()?, full)))
                    .filter(|(_, full)| team::split(full).0 == name);
                return match (&self.server, wanted) {
                    (Some(server), Some((generation, full))) => {
                        Ok(views::Target::Team(server.clone(), full.into(), generation))
                    }
                    _ => Err(Reply::error(404, "no such published version")),
                };
            }
            let git = self.repository(request)?;
            if let Some(commit) = view.strip_prefix("commit:") {
                git.at(commit)
                    .map_err(|_| Reply::error(400, "not a commit"))?;
                return Ok(views::Target::Commit(git.checkout_root, commit.into()));
            }
            // Only open checkouts that belong to this clone.
            let known = refs::worktrees(&git).map_err(failed)?;
            view.strip_prefix("disk:")
                .and_then(|path| known.into_iter().find(|w| w.path.to_string_lossy() == path))
                .map(|w| views::Target::Disk(w.path))
                .ok_or_else(|| Reply::error(404, "this checkout is gone"))
        };
        self.views.open(&format!("{repo} {view}"), target)
    }

    fn with(&self, request: &Request, run: impl FnOnce(&View) -> Reply) -> Reply {
        let key = format!("{} {}", request.get("repo"), request.get("view"));
        match self.views.get(&key) {
            Some(view) => run(&views::lock(&view)),
            None => Reply::error(409, "not indexed yet"),
        }
    }
}

fn brief(n: &Symbol) -> Value {
    json!({"id": n.id, "name": n.name, "kind": n.kind, "file": n.file, "line": n.line,
        "qualified": n.shown_name(), "signature": n.detail.signature})
}

fn search(catalog: &Catalog, query: &str, kind: &str) -> Result<Value, Error> {
    let query = query.trim();
    let filter = Filter {
        kinds: (!kind.is_empty())
            .then(|| kind.to_owned())
            .into_iter()
            .collect(),
        ..Filter::default()
    };
    let rows = catalog.search(query, 50, &filter)?;
    let symbols: Vec<_> = rows.iter().map(|(n, _)| brief(n)).collect();
    let wanted = query.to_lowercase();
    let files: Vec<_> = (catalog.files().iter())
        .filter(|f| {
            kind.is_empty() && !wanted.is_empty() && f.path.to_lowercase().contains(&wanted)
        })
        .take(10)
        .map(|f| &f.path)
        .collect();
    Ok(json!({"symbols": symbols, "files": files}))
}

/// The other ends of a symbol's links, grouped by kind and symbol.
fn links(catalog: &Catalog, id: &str, direction: Direction) -> Result<Value, Error> {
    let cancel = AtomicBool::new(false);
    let incoming = direction == Direction::Incoming;
    let edges = catalog
        .reader()
        .edges(&[id.to_owned()], direction, &cancel)?;
    let mut found: BTreeMap<(String, String), (Option<u32>, usize)> = BTreeMap::new();
    for e in edges.into_iter().flatten().filter(|e| e.kind != "contains") {
        let other = if incoming { e.source } else { e.target };
        let row = found.entry((e.kind, other)).or_insert((e.line, 0));
        row.0 = row.0.min(e.line).or(e.line);
        row.1 += 1;
    }
    let ids: Vec<_> = found.keys().map(|(_, id)| id.clone()).collect();
    let nodes: HashMap<_, _> = catalog.get(&ids, &cancel)?;
    let mut rows: Vec<_> = (found.into_iter())
        .filter_map(|((kind, id), (line, count))| Some((kind, nodes.get(&id)?, line, count)))
        .collect();
    rows.sort_by(|a, b| {
        let key =
            |r: &(String, &Symbol, _, _)| (r.0 != "calls", r.0.clone(), r.1.file.clone(), r.1.line);
        key(a).cmp(&key(b))
    });
    let total = rows.len();
    let rows: Vec<_> = (rows.into_iter().take(LINKS))
        .map(|(kind, n, line, count)| {
            json!({"link": kind, "at": line, "count": count, "symbol": brief(n)})
        })
        .collect();
    Ok(json!({"total": total, "rows": rows}))
}

/// Links that start in part of a file: line, name to look for there, target.
fn references(
    catalog: &Catalog,
    path: &str,
    (first, last): (usize, usize),
) -> Result<Vec<Value>, Error> {
    let cancel = AtomicBool::new(false);
    let inside: Vec<_> = (catalog.in_file(path)?.into_iter())
        .filter(|n| {
            n.kind == "file" || (n.detail.end_line as usize >= first && n.line as usize <= last)
        })
        .map(|n| n.id)
        .collect();
    let mut found = BTreeSet::new();
    for batch in inside.chunks(512) {
        let edges = catalog
            .reader()
            .edges(batch, Direction::Outgoing, &cancel)?;
        for e in edges.into_iter().flatten().filter(|e| e.kind != "contains") {
            if let Some(line) = e.line.filter(|l| (first..=last).contains(&(*l as usize))) {
                found.insert((line, e.target));
            }
        }
    }
    let ids: BTreeSet<_> = found.iter().map(|(_, id)| id.clone()).collect();
    let nodes = catalog.get(&ids.into_iter().collect::<Vec<_>>(), &cancel)?;
    Ok((found.iter())
        .filter_map(|(line, id)| {
            let n = nodes.get(id)?;
            let to = format!("{} {}:{}", n.kind, n.file, n.line);
            Some(json!({"line": line, "name": n.name, "id": id, "to": to}))
        })
        .collect())
}

fn symbol(view: &View, id: &str) -> Result<Option<Value>, Error> {
    let catalog = view.catalog();
    let mut found = catalog.get(&[id.to_owned()], &AtomicBool::new(false))?;
    let Some(n) = found.remove(id) else {
        return Ok(None);
    };
    let (first, last) = (
        n.line.max(1) as usize,
        n.detail.end_line.max(n.line) as usize,
    );
    let source = view.source(&n.file).map(|text| {
        let lines = text
            .lines()
            .skip(first - 1)
            .take((last + 1 - first).min(LINES));
        lines.map(str::to_owned).collect::<Vec<_>>()
    });
    let mut out = brief(&n);
    out["doc"] = json!(n.detail.docstring);
    out["end"] = json!(last);
    out["source"] = json!(source);
    out["references"] = json!(references(catalog, &n.file, (first, last))?);
    out["incoming"] = links(catalog, id, Direction::Incoming)?;
    out["outgoing"] = links(catalog, id, Direction::Outgoing)?;
    if let View::Disk(work) = view {
        out["note"] = json!(work.run_time_note(&[n], &AtomicBool::new(false)));
    }
    Ok(Some(out))
}

fn file(view: &View, path: &str) -> Result<Option<Value>, Error> {
    let catalog = view.catalog();
    let Some(info) = catalog.files().iter().find(|f| f.path == path) else {
        return Ok(None);
    };
    let symbols: Vec<_> = (catalog.in_file(path)?.iter())
        .filter(|n| !matches!(n.kind.as_str(), "file" | "import"))
        .map(brief)
        .collect();
    Ok(Some(
        json!({"path": path, "language": info.language, "symbols": symbols, "source": view.source(path),
            "references": references(catalog, path, (1, usize::MAX))?}),
    ))
}

/// Everything the page shows comes from one of these.
fn open_disk(cache: &Path, path: &Path) -> Result<Workspace, String> {
    Workspace::open(
        cache,
        path,
        crate::workspace::Traversal::Direct,
        &AtomicBool::new(false),
    )
}
