// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Single trusted CI job. No request-supplied filesystem paths or database settings.
use freecg_contracts::View;
use freecg_overlay::checkout::{self, bootstrap_scip, bootstrap_with, Extractor, ScipIndex};
use freecg_postgres::import::publish_native;
use freecg_server::{
    bodies::Bodies,
    files::FileStore,
    store::{place, Place},
};
use freecg_worktrees::{discover, inventory::Project, Status};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, Read},
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    scip: Option<CompilerInputs>,
    checkout: PathBuf,
    cache: PathBuf,
    scratch: PathBuf,
    bodies: Option<PathBuf>,
    publisher_sha256: String,
    commit: String,
    expected: u64,
    generation: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    token: String,
    repository: String,
    commit: String,
    expected: u64,
    generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompilerArtifact {
    path: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CompilerInputs {
    Single(CompilerArtifact),
    Ordered(Vec<CompilerArtifact>),
}

/// Generations that a store of files keeps for each repository, unless
/// `FREECG_KEEP` has another number. 0 keeps all.
const KEEP: usize = 10;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let place = place("FREECG_WRITER_DATABASE")?;
    let keep = match std::env::var("FREECG_KEEP") {
        Ok(number) => number.parse().map_err(|_| "FREECG_KEEP is not a number")?,
        Err(_) => KEEP,
    };
    let mut line = Vec::new();
    io::stdin().lock().take(4097).read_until(b'\n', &mut line)?;
    if line.len() > 4096 {
        return Err("job".into());
    }
    let job: Job = serde_json::from_slice(&line)?;
    let config = std::env::var_os("FREECG_SOURCES").ok_or("source")?;
    let bytes = fs::read(&config)?;
    let mut sources: BTreeMap<String, Source> = serde_json::from_slice(&bytes)?;
    let source = sources.remove(&job.repository).ok_or("source")?;
    if job.token.len() != 64
        || !job.token.bytes().all(|c| c.is_ascii_hexdigit())
        || format!("{:x}", Sha256::digest(job.token.as_bytes())) != source.publisher_sha256
        || job.commit != source.commit
        || job.expected != source.expected
        || job.generation != source.generation
        || job.generation <= job.expected
        || !source.checkout.is_absolute()
        || !source.cache.is_absolute()
        || !source.scratch.is_absolute()
    {
        return Err("denied".into());
    }
    let index = match source.scip.as_ref() {
        None => None,
        Some(spec) => {
            let files = match spec {
                CompilerInputs::Single(a) => std::slice::from_ref(a),
                CompilerInputs::Ordered(list) => list.as_slice(),
            };
            Some(
                ScipIndex::approved(files.iter().map(|a| (a.path.as_path(), a.sha256.as_str())))
                    .map_err(|_| "invalid compiler artifacts")?,
            )
        }
    };
    // The same graph as `freecg index` makes of a clean checkout. Compiler
    // artifacts need the strict extractor and no project settings.
    let git = discover(&source.checkout, &serde_json::Value::Null).map_err(|_| "source")?;
    let (extractor, project) = match index {
        Some(_) => (Extractor::Native, Project::default()),
        None => (
            Extractor::Recovering,
            Project::committed(&git).map_err(|_| "source")?,
        ),
    };
    // A shared graph has to be whole.
    if git.partial() {
        let tree = freecg_worktrees::inventory::Tree::read(&git, &project, &AtomicBool::new(false));
        if tree.map_err(|_| "source")?.absent() > 0 {
            return Err("the checkout is a partial clone that lacks files of the commit".into());
        }
    }
    let scope = match &index {
        Some(index) => index.config(),
        None => checkout::config(&extractor, &project),
    };
    let authorized = || {
        fs::read(&config).is_ok_and(|now| now == bytes)
            && discover(&source.checkout, &scope).is_ok_and(|git| {
                git.status == Status::Stable
                    && git.head == job.commit
                    && git.checkout_root == source.checkout
            })
    };
    if !authorized() {
        return Err("wrong source".into());
    }
    let cancel = AtomicBool::new(false);
    let backup = source
        .scratch
        .join(format!("{}-{}.db", job.commit, std::process::id()));
    let (pin, parsed) = match &index {
        Some(index) => bootstrap_scip(&source.cache, &source.checkout, &backup, index, &cancel),
        None => bootstrap_with(
            &source.cache,
            &source.checkout,
            &backup,
            &scope,
            &cancel,
            &extractor,
            &project,
        ),
    }
    .map_err(|e| format!("index: {e:?}"))?;
    if pin.key.commit != job.commit || !authorized() {
        return Err("changed".into());
    }
    if let Some(root) = &source.bodies {
        // Only materialize approved, indexed blobs. Never use request paths
        // or dirty worktree bytes as the source of a response.
        if !root.is_absolute() || !root.is_dir() {
            return Err("body root".into());
        }
        let git = discover(&source.checkout, &scope).map_err(|_| "source")?;
        if git.head != job.commit {
            return Err("wrong revision".into());
        }
        let mut bodies = Bodies::new(root, &job.repository, job.generation, job.expected);
        freecg_worktrees::inventory::committed(&git, &project, &cancel, |path, raw| {
            use freecg_contracts::Error;
            if raw.len() > 131072 {
                return Ok(());
            }
            let hash = format!("{:x}", Sha256::digest(raw));
            if pin.files.get(path) != Some(&hash) {
                return Err(Error::Conflict);
            }
            bodies.add(&hash, raw).map_err(|_| Error::Corrupt)
        })
        .map_err(|_| "source")?;
        bodies.flush()?;
    }
    let view = View {
        repository: job.repository,
        generation: job.generation,
    };
    let config = match place {
        Place::Postgres(config) => config,
        Place::Files(folder) => {
            let store = FileStore::open(folder).map_err(|e| format!("store: {e:?}"))?;
            let replay = store
                .publish(pin.path(), &view, job.expected, &job.commit, authorized)
                .map_err(|e| format!("publish: {e:?}"))?;
            // The publication stands, whatever happens to the old ones.
            let deleted = match keep {
                0 => Ok(Vec::new()),
                keep => store.prune(&view.repository, keep),
            }
            .unwrap_or_default();
            println!(
                "{}",
                json!({"repository":view.repository,"generation":view.generation,
                "commit":job.commit,"replay":replay,"parsed":parsed,"deleted":deleted})
            );
            return Ok(());
        }
    };
    let mut db = config.parse::<postgres::Config>()?;
    db.connect_timeout(Duration::from_secs(3))
        .options("-c statement_timeout=60000 -c lock_timeout=5000");
    let mut client = db.connect(postgres::NoTls)?;
    let result = publish_native(
        &mut client,
        pin.path(),
        &view,
        job.expected,
        &job.commit,
        &cancel,
        authorized,
    )
    .map_err(|e| format!("publish: {e:?}"))?;
    println!(
        "{}",
        json!({"repository":view.repository,"generation":view.generation,"commit":job.commit,
        "replay":result.replay,"parsed":parsed,"reused_nodes":result.reused_nodes,"reused_edges":result.reused_edges})
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        // Only the operator of this host sees it.
        eprintln!("publication rejected: {e}");
        std::process::exit(1);
    }
}
