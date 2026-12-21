mod query;

use freecg_overlay::checkout::{bootstrap, Checkout, Extractor};
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf, process, sync::atomic::AtomicBool};

const USAGE: &str = "Experimental native local CLI
freecg index|status --cache DIR [--repo DIR]
freecg search TERM|node ID|callers ID|callees ID --cache DIR [--repo DIR] [--limit 1..1000]
Use a private existing cache directory outside the checkout. Each command indexes current changes.";

fn run() -> Result<Value, String> {
    let mut args = env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|v| v.into_string().ok())
        .ok_or(USAGE)?;
    let argument = match command.as_str() {
        "index" | "status" => String::new(),
        "search" | "node" | "callers" | "callees" => args
            .next()
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.trim().is_empty())
            .ok_or(USAGE)?,
        _ => return Err(USAGE.into()),
    };
    let (mut repo, mut cache, mut limit) = (None, None, None);
    while let Some(flag) = args.next() {
        let v = args.next().filter(|v| !v.is_empty()).ok_or(USAGE)?;
        match flag.to_str() {
            Some("--repo") if repo.is_none() => repo = Some(PathBuf::from(v)),
            Some("--cache") if cache.is_none() => cache = Some(PathBuf::from(v)),
            Some("--limit")
                if limit.is_none()
                    && matches!(command.as_str(), "search" | "callers" | "callees") =>
            {
                limit = Some(
                    v.to_str()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| (1..=1000).contains(n))
                        .ok_or(USAGE)?,
                )
            }
            _ => return Err(USAGE.into()),
        }
    }
    let repo = repo.unwrap_or_else(|| PathBuf::from("."));
    let config = Extractor::Native.config();
    let git =
        freecg_worktrees::discover(&repo, &config).map_err(|e| format!("Git checkout: {e:?}"))?;
    let cache = cache
        .ok_or(USAGE)?
        .canonicalize()
        .map_err(|e| format!("cache directory: {e}"))?;
    if !cache.is_dir()
        || [&git.checkout_root, &git.common_dir, &git.admin_dir]
            .iter()
            .any(|dir| cache.starts_with(dir))
    {
        return Err(
            "cache must be an existing directory outside the checkout and Git metadata".into(),
        );
    }
    let root = cache.join("freecg-local-v1");
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && root.canonicalize().ok().as_ref() == Some(&root)
                && root.is_dir() => {}
        Err(e) => return Err(format!("cache: {e}")),
    }
    let cancel = AtomicBool::new(false);
    let scratch = cache.join(format!("freecg-build-{}", process::id()));
    fs::create_dir(&scratch).map_err(|e| format!("scratch: {e}"))?;
    let built = bootstrap(
        &root,
        &git.checkout_root,
        &scratch.join("base.db"),
        &config,
        &cancel,
    );
    fs::remove_dir_all(&scratch).map_err(|e| format!("scratch cleanup: {e}"))?;
    let (_pin, parsed) = built.map_err(|e| format!("native index: {e:?}"))?;
    let checkout = Checkout::open(&root, &git.checkout_root, &git.checkout_root, &config)
        .map_err(|e| format!("open: {e:?}"))?;
    let snap = checkout.sync(&cancel).map_err(|e| format!("sync: {e:?}"))?;
    if matches!(command.as_str(), "index" | "status") {
        return Ok(
            json!({"nodes":snap.ids.len(),"baseParsed":parsed,"overlayParsed":snap.parsed,"changed":snap.changed,"volatile":snap.volatile,"reused":snap.reused}),
        );
    }
    query::run(
        snap.reader(),
        &snap.ids,
        &command,
        &argument,
        limit.unwrap_or(20),
        &cancel,
    )
    .map_err(|e| format!("query: {e:?}"))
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
