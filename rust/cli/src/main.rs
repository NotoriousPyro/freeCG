// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Return freed memory to the system now. The allocator waits for the next work.
fn give_memory_back() {
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: mimalloc is the allocator of this program and declares it so.
    unsafe { mi_collect(true) }
}

mod cache;
mod dashboard;
mod hooks;
mod lsp;
mod mcp;
mod migrate;
mod progress;
mod projects;
mod query;
mod remote;
mod report;
mod uri;
#[cfg(windows)]
mod watch;
mod workspace;

use cache::{child, existing};
use freecg_overlay::{
    catalog::Filter,
    checkout::{Checkout, Extractor},
};
use freecg_sync::client::{self, Offline, Server, Update};
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    str::FromStr,
    sync::atomic::AtomicBool,
};
use workspace::{Traversal, Workspace};

const USAGE: &str = "freeCG, a map of your code for coding agents
freecg mcp [--cache DIR] [--repo DIR] [--traversal direct|csr|csr-wait]
freecg lsp [--cache DIR] [--repo DIR]
freecg index|status [--cache DIR] [--repo DIR]
freecg report FILE [--cache DIR] [--repo DIR]
freecg dashboard [--port PORT] [--cache DIR] [--repo DIR] [SERVER [--ca FILE]]
freecg hooks install|remove [--cache DIR] [--repo DIR]
freecg log [--cache DIR]
freecg migrate [--write] [--repo DIR]
freecg list SERVER [--ca FILE]
freecg fetch|refresh --cache DIR --repository NAME --generation N SERVER [--ca FILE]
freecg rollback --cache DIR --repository NAME
freecg search TERM|node ID|callers ID|callees ID SOURCE [--limit 1..1000]
SOURCE is one of
  [--cache DIR] [--repo DIR]                    local checkout
  SERVER [--ca FILE] --repository NAME --generation N  team server, search limit 50
  --cache DIR --repository NAME [--repo DIR]    fetched graph, offline
SERVER is one of
  --server HOST:PORT                            another machine, always with TLS
  --port PORT                                   this machine, except for dashboard
  --server PORT                                 this machine
mcp serves an agent over standard input and output. Its --traversal option is
experimental: csr reads edges from a snapshot in memory, csr-wait builds it first.
lsp is a language server for editors: definitions, references, symbols and calls.
report writes one HTML page about a checkout. It works offline.
log prints what freeCG did in projects whose freecg.json sets `log`, with times and
memory. It has no code, names, paths or questions, so you can share it.
dashboard serves a page on this machine with search across repositories, branches
and tags. It lists clones that were indexed with this cache. SERVER adds the
repositories of a team server.
hooks install lets Git start an index after a commit, switch, merge or rebase, in
the background and only for a clone that was indexed before.
migrate shows how to move a checkout from spannercg. --write creates freecg.json.
Local commands index current changes. Without --cache they use the directory
in FREECG_CACHE, or else the per-user cache directory.
A cache directory must be private, exist already and lie outside the checkout.
With a fetched graph, --repo adds that checkout's private changes.
The token of a server is read from FREECG_TOKEN. Its certificate has to be valid for
HOST and come from an authority that the system trusts, or from one in the PEM file
of --ca.";

#[derive(Default)]
struct Options {
    repo: Option<PathBuf>,
    cache: Option<PathBuf>,
    repository: Option<String>,
    port: Option<u16>,
    server: Option<String>,
    ca: Option<PathBuf>,
    generation: Option<u64>,
    limit: Option<usize>,
    traversal: Option<Traversal>,
}

/// Errors never quote an argument, since it may be a misplaced token.
fn set<T>(slot: &mut Option<T>, value: Option<T>) -> Result<(), String> {
    if slot.is_some() || value.is_none() {
        return Err(USAGE.into());
    }
    *slot = value;
    Ok(())
}

fn parse<T: FromStr>(value: &OsString) -> Option<T> {
    value.to_str()?.parse().ok()
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options, String> {
    let mut o = Options::default();
    while let Some(flag) = args.next() {
        let v = args.next().filter(|v| !v.is_empty()).ok_or(USAGE)?;
        match flag.to_str() {
            Some("--repo") => set(&mut o.repo, Some(v.into()))?,
            Some("--cache") => set(&mut o.cache, Some(v.into()))?,
            Some("--repository") => set(&mut o.repository, parse(&v))?,
            Some("--port") => set(&mut o.port, parse(&v).filter(|n| *n > 0))?,
            Some("--server") => set(&mut o.server, parse(&v))?,
            Some("--ca") => set(&mut o.ca, Some(v.into()))?,
            Some("--generation") => set(&mut o.generation, parse(&v))?,
            Some("--limit") => set(&mut o.limit, parse(&v).filter(|n| (1..=1000).contains(n)))?,
            Some("--traversal") => set(&mut o.traversal, parse(&v))?,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(o)
}

/// The cache for local use.
fn own(cache: Option<PathBuf>) -> Result<PathBuf, String> {
    match cache::chosen(cache)? {
        Some(cache) => existing(cache),
        None => cache::default(),
    }
}

/// Print the log of what freeCG did, the oldest lines first.
fn show_log(cache: &Path) -> Result<(), String> {
    use freecg_contracts::log::{FILE, OLD};
    let dir = child(cache, cache::LOG, false)
        .map_err(|_| "no log in this cache. Set `log` to true in the freecg.json of a project")?;
    for name in [OLD, FILE] {
        if let Ok(text) = std::fs::read(dir.join(name)) {
            // A reader such as `head` can have gone.
            let _ = io::stdout().write_all(&text);
        }
    }
    Ok(())
}

fn synced(cache: PathBuf, create: bool) -> Result<PathBuf, String> {
    let cache = existing(cache)?;
    if cache.ancestors().any(|dir| dir.join(".git").exists()) {
        return Err("cache must be outside any Git checkout".into());
    }
    child(&cache, "freecg-sync-v1", create)
}

fn send(server: Server) -> impl FnMut(Value) -> Result<Value, String> {
    move |request| client::request(&server, request, &mut 0).map_err(|e| format!("server: {e}"))
}

fn local(
    command: &str,
    argument: &str,
    cache: PathBuf,
    repo: Option<PathBuf>,
    limit: usize,
) -> Result<Value, String> {
    let cancel = AtomicBool::new(false);
    let repo = repo.unwrap_or_else(|| ".".into());
    let progress = progress::Progress::start(cache::first(&cache, &repo));
    let work = Workspace::open(&cache, &repo, Traversal::Direct, &cancel)?;
    drop(progress);
    let out = answer(&work, command, argument, limit, &cancel);
    work.leave();
    out
}

fn answer(
    work: &Workspace,
    command: &str,
    argument: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    let snap = work.catalog.snapshot();
    if matches!(command, "index" | "status") {
        return Ok(
            json!({"nodes":work.catalog.totals().map_err(|e| format!("{e:?}"))?.nodes,"baseParsed":work.base_parsed,"overlayParsed":snap.parsed,"changed":snap.changed,"degraded":snap.degraded,"project":{"file":work.project.source,"warnings":work.project.warnings},"volatile":snap.volatile,"reused":snap.reused}),
        );
    }
    if command == "search" {
        let rows = work
            .catalog
            .search(argument, limit, &Filter::default())
            .map_err(|e| format!("query: {e:?}"))?;
        let ids: Vec<_> = rows.into_iter().map(|(n, _)| n.id).collect();
        let nodes = snap
            .reader()
            .nodes(&ids, cancel)
            .map_err(|e| format!("query: {e:?}"))?;
        let mut out = json!({ "nodes": nodes });
        query::name_lean(&mut out);
        return Ok(out);
    }
    // The other commands name one node, so they need no list of all.
    query::run(snap.reader(), &[], command, argument, limit, cancel)
        .map_err(|e| format!("query: {e:?}"))
}

/// Query a fetched graph without the server, optionally under private edits.
fn offline(
    command: &str,
    argument: &str,
    root: &Path,
    repository: &str,
    repo: Option<PathBuf>,
    limit: usize,
) -> Result<Value, String> {
    let Offline { graph, reader, .. } =
        client::offline(root, repository).map_err(|e| format!("offline: {e}"))?;
    let cancel = AtomicBool::new(false);
    let Some(repo) = repo else {
        let ids: Vec<_> = graph
            .files
            .values()
            .flat_map(|file| file.nodes.iter().map(|node| node.id.clone()))
            .collect();
        return query::run(&reader, &ids, command, argument, limit, &cancel)
            .map_err(|e| format!("query: {e:?}"));
    };
    let inventory = graph
        .files
        .into_iter()
        .map(|(path, file)| (path, file.content_hash))
        .collect();
    let checkout = Checkout::synced(
        root,
        &repo,
        &Extractor::Recovering.config(),
        reader,
        inventory,
    )
    .and_then(|c| c.with_extractor(Extractor::Recovering))
    .map_err(|e| format!("checkout: {e:?}"))?;
    let snap = checkout.sync(&cancel).map_err(|e| format!("sync: {e:?}"))?;
    query::run(
        snap.reader(),
        &snap.ids(&cancel).map_err(|e| format!("{e:?}"))?,
        command,
        argument,
        limit,
        &cancel,
    )
    .map_err(|e| format!("query: {e:?}"))
}

fn run() -> Result<Value, String> {
    let mut args = env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|v| v.into_string().ok())
        .ok_or(USAGE)?;
    let command = command.as_str();
    if command == "migrate" {
        let mut args = args.peekable();
        let write = args.next_if(|a| a == "--write").is_some();
        return match options(args)? {
            Options {
                repo,
                cache: None,
                repository: None,
                port: None,
                server: None,
                ca: None,
                generation: None,
                limit: None,
                traversal: None,
            } => migrate::run(&repo.unwrap_or_else(|| ".".into()), write),
            _ => Err(USAGE.into()),
        };
    }
    if command == "lsp" {
        // Some clients add `--stdio`, which is the only way it works.
        let args = args.filter(|a| a != "--stdio");
        return match options(args)? {
            Options {
                repo,
                cache,
                repository: None,
                port: None,
                server: None,
                ca: None,
                generation: None,
                limit: None,
                traversal: None,
            } => lsp::serve(own(cache)?, repo).map(|()| Value::Null),
            _ => Err(USAGE.into()),
        };
    }
    let argument = match command {
        "search" | "node" | "callers" | "callees" | "report" | "hooks" => Some(
            args.next()
                .and_then(|v| v.into_string().ok())
                .filter(|v| !v.trim().is_empty())
                .ok_or(USAGE)?,
        ),
        "mcp" | "dashboard" | "index" | "status" | "log" | "list" | "fetch" | "refresh"
        | "rollback" => None,
        _ => return Err(USAGE.into()),
    };
    let Options {
        repo,
        cache,
        repository,
        port,
        server,
        ca,
        generation,
        limit,
        traversal,
    } = options(args)?;
    if traversal.is_some() && command != "mcp" {
        return Err(USAGE.into());
    }
    // The dashboard has a port of its own.
    let (port, address) = match (command, port, server) {
        ("dashboard", port, server) => (port, server),
        (_, None, server) => (None, server),
        (_, Some(port), None) => (None, Some(port.to_string())),
        _ => return Err(USAGE.into()),
    };
    if address.is_none() && ca.is_some() {
        return Err(USAGE.into());
    }
    let server = address
        .map(|address| Server::parse(&address, ca.as_deref()))
        .transpose()?;
    if limit.is_some() && (argument.is_none() || matches!(command, "node" | "report" | "hooks")) {
        return Err(USAGE.into());
    }
    let limit = limit.unwrap_or(20);
    match (
        command, argument, cache, repo, repository, server, generation,
    ) {
        ("mcp", None, cache, repo, None, None, None) => {
            mcp::serve(own(cache)?, repo, traversal.unwrap_or_default())?;
            Ok(Value::Null)
        }
        ("dashboard", None, cache, repo, None, server, None) => {
            dashboard::serve(own(cache)?, repo, port.unwrap_or(0), server)?;
            Ok(Value::Null)
        }
        ("index" | "status", None, cache, repo, None, None, None) => {
            local(command, "", own(cache)?, repo, limit)
        }
        ("log", None, cache, None, None, None, None) => {
            show_log(&own(cache)?).map(|()| Value::Null)
        }
        ("report", Some(file), cache, repo, None, None, None) => {
            let cancel = AtomicBool::new(false);
            let repo = repo.unwrap_or_else(|| ".".into());
            let work = Workspace::open(&own(cache)?, &repo, Traversal::Direct, &cancel)?;
            report::write(&work, Path::new(&file), &cancel)?;
            Ok(json!({ "report": file }))
        }
        ("hooks", Some(action), cache, repo, None, None, None) => {
            hooks::run(&action, cache, &repo.unwrap_or_else(|| ".".into()))
        }
        ("report" | "hooks", ..) => Err(USAGE.into()),
        ("list", None, None, None, None, Some(server), None) => remote::list(send(server)),
        (
            "fetch" | "refresh",
            None,
            Some(cache),
            None,
            Some(repository),
            Some(server),
            Some(generation),
        ) => {
            let action = Update::Fetch {
                server,
                generation,
                refresh: command == "refresh",
            };
            client::update(&synced(cache, true)?, &repository, action)
                .map_err(|e| format!("{command}: {e}"))
        }
        ("rollback", None, Some(cache), None, Some(repository), None, None) => {
            client::update(&synced(cache, false)?, &repository, Update::Rollback)
                .map(|_| json!({ "rolledBack": true }))
                .map_err(|e| format!("rollback: {e}"))
        }
        (_, Some(argument), cache, repo, None, None, None) => {
            local(command, &argument, own(cache)?, repo, limit)
        }
        (_, Some(argument), None, None, Some(repository), Some(server), Some(generation)) => {
            remote::run(
                &repository,
                generation,
                command,
                &argument,
                limit,
                send(server),
            )
        }
        (_, Some(argument), Some(cache), repo, Some(repository), None, None) => offline(
            command,
            &argument,
            &synced(cache, false)?,
            &repository,
            repo,
            limit,
        ),
        _ => Err(USAGE.into()),
    }
}

fn main() {
    // `freecg COMMAND --help` too, so that it is never taken for a file or a name.
    if env::args_os()
        .skip(1)
        .take(2)
        .any(|a| a == "--help" || a == "-h")
    {
        println!("{USAGE}");
        return;
    }
    if let Some(arg) = env::args_os().nth(1) {
        if arg == "--version" {
            println!("freecg {}", env!("CARGO_PKG_VERSION"));
            return;
        }
    }
    match run() {
        Ok(Value::Null) => {}
        // Not println, which panics when the reader has gone, as in `| head`.
        Ok(result) => drop(writeln!(io::stdout(), "{result}")),
        Err(message) => {
            eprintln!("freecg: {message}");
            process::exit(1)
        }
    }
}
