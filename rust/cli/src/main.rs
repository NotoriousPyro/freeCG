mod query;
mod remote;

use freecg_overlay::checkout::{bootstrap_with, Checkout, Extractor};
use freecg_sync::client::{self, Offline, Update};
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process,
    str::FromStr,
    sync::atomic::AtomicBool,
};

const USAGE: &str = "Experimental native CLI
freecg index|status --cache DIR [--repo DIR]
freecg list --port PORT
freecg fetch|refresh --cache DIR --repository NAME --port PORT --generation N
freecg rollback --cache DIR --repository NAME
freecg search TERM|node ID|callers ID|callees ID SOURCE [--limit 1..1000]
SOURCE is one of
  --cache DIR [--repo DIR]                      local checkout
  --port PORT --repository NAME --generation N  running server, search limit 50
  --cache DIR --repository NAME [--repo DIR]    fetched graph, offline
Use a private existing cache directory outside the checkout. Local commands index current changes.
With a fetched graph, --repo adds that checkout's private changes.
The server is reached on loopback. Its token is read from FREECG_TOKEN.";

#[derive(Default)]
struct Options {
    repo: Option<PathBuf>,
    cache: Option<PathBuf>,
    repository: Option<String>,
    port: Option<u16>,
    generation: Option<u64>,
    limit: Option<usize>,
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
            Some("--generation") => set(&mut o.generation, parse(&v))?,
            Some("--limit") => set(&mut o.limit, parse(&v).filter(|n| (1..=1000).contains(n)))?,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(o)
}

fn existing(cache: PathBuf) -> Result<PathBuf, String> {
    let cache = cache
        .canonicalize()
        .map_err(|e| format!("cache directory: {e}"))?;
    if !cache.is_dir() {
        return Err("cache must be an existing directory".into());
    }
    Ok(cache)
}

/// A real child directory of the cache, not a link to somewhere else.
fn child(cache: &Path, name: &str, create: bool) -> Result<PathBuf, String> {
    let root = cache.join(name);
    if create {
        match fs::create_dir(&root) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(format!("cache: {e}"))
            }
            _ => {}
        }
    }
    if root.is_dir() && root.canonicalize().ok().as_ref() == Some(&root) {
        return Ok(root);
    }
    Err("cache: no usable freeCG data".into())
}

fn synced(cache: PathBuf, create: bool) -> Result<PathBuf, String> {
    let cache = existing(cache)?;
    if cache.ancestors().any(|dir| dir.join(".git").exists()) {
        return Err("cache must be outside any Git checkout".into());
    }
    child(&cache, "freecg-sync-v1", create)
}

fn send(port: u16) -> impl FnMut(Value) -> Result<Value, String> {
    move |request| client::request(port, request, &mut 0).map_err(|e| format!("server: {e}"))
}

fn local(
    command: &str,
    argument: &str,
    cache: PathBuf,
    repo: Option<PathBuf>,
    limit: usize,
) -> Result<Value, String> {
    let repo = repo.unwrap_or_else(|| PathBuf::from("."));
    let config = Extractor::Recovering.config();
    let git =
        freecg_worktrees::discover(&repo, &config).map_err(|e| format!("Git checkout: {e:?}"))?;
    let cache = existing(cache)?;
    if [&git.checkout_root, &git.common_dir, &git.admin_dir]
        .iter()
        .any(|dir| cache.starts_with(dir))
    {
        return Err("cache must be outside the checkout and Git metadata".into());
    }
    let root = child(&cache, "freecg-local-v1", true)?;
    let cancel = AtomicBool::new(false);
    let scratch = cache.join(format!("freecg-build-{}", process::id()));
    fs::create_dir(&scratch).map_err(|e| format!("scratch: {e}"))?;
    let built = bootstrap_with(
        &root,
        &git.checkout_root,
        &scratch.join("base.db"),
        &config,
        &cancel,
        &Extractor::Recovering,
    );
    fs::remove_dir_all(&scratch).map_err(|e| format!("scratch cleanup: {e}"))?;
    let (_pin, parsed) = built.map_err(|e| format!("native index: {e:?}"))?;
    let checkout = Checkout::open(&root, &git.checkout_root, &git.checkout_root, &config)
        .and_then(|c| c.with_extractor(Extractor::Recovering))
        .map_err(|e| format!("open: {e:?}"))?;
    let snap = checkout.sync(&cancel).map_err(|e| format!("sync: {e:?}"))?;
    if matches!(command, "index" | "status") {
        return Ok(
            json!({"nodes":snap.ids.len(),"baseParsed":parsed,"overlayParsed":snap.parsed,"changed":snap.changed,"degraded":snap.degraded,"volatile":snap.volatile,"reused":snap.reused}),
        );
    }
    query::run(snap.reader(), &snap.ids, command, argument, limit, &cancel)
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
    query::run(snap.reader(), &snap.ids, command, argument, limit, &cancel)
        .map_err(|e| format!("query: {e:?}"))
}

fn run() -> Result<Value, String> {
    let mut args = env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|v| v.into_string().ok())
        .ok_or(USAGE)?;
    let command = command.as_str();
    let argument = match command {
        "search" | "node" | "callers" | "callees" => Some(
            args.next()
                .and_then(|v| v.into_string().ok())
                .filter(|v| !v.trim().is_empty())
                .ok_or(USAGE)?,
        ),
        "index" | "status" | "list" | "fetch" | "refresh" | "rollback" => None,
        _ => return Err(USAGE.into()),
    };
    let Options {
        repo,
        cache,
        repository,
        port,
        generation,
        limit,
    } = options(args)?;
    if limit.is_some() && (argument.is_none() || command == "node") {
        return Err(USAGE.into());
    }
    let limit = limit.unwrap_or(20);
    match (command, argument, cache, repo, repository, port, generation) {
        ("index" | "status", None, Some(cache), repo, None, None, None) => {
            local(command, "", cache, repo, limit)
        }
        ("list", None, None, None, None, Some(port), None) => remote::list(send(port)),
        (
            "fetch" | "refresh",
            None,
            Some(cache),
            None,
            Some(repository),
            Some(port),
            Some(generation),
        ) => {
            let action = Update::Fetch {
                port,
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
        (_, Some(argument), Some(cache), repo, None, None, None) => {
            local(command, &argument, cache, repo, limit)
        }
        (_, Some(argument), None, None, Some(repository), Some(port), Some(generation)) => {
            remote::run(
                &repository,
                generation,
                command,
                &argument,
                limit,
                send(port),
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
    if let Some(arg) = env::args_os().nth(1) {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return;
        }
        if arg == "--version" {
            println!("freecg {}", env!("CARGO_PKG_VERSION"));
            return;
        }
    }
    match run() {
        Ok(result) => println!("{result}"),
        Err(message) => {
            eprintln!("freecg: {message}");
            process::exit(1)
        }
    }
}
