// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Commands for the operator of a store of files. PostgreSQL has functions in
//! its schema for this.
use freecg_contracts::{Error, View};
use freecg_server::{files::FileStore, store::database};
use std::{path::Path, sync::atomic::AtomicBool};

pub const USAGE: &str = "freecg-server --listen PORT          serve on 127.0.0.1
freecg-server --listen IP:PORT       serve other machines, with TLS from
                                     FREECG_TLS_CERT and FREECG_TLS_KEY
freecg-server health PORT|IP:PORT    fails if no server answers there

Commands for the store in FREECG_STORE:
  status                      list all generations
  rollback REPO BAD GOOD      show an older generation again
  delete REPO GENERATION      delete one that is not visible
  prune REPO KEEP             keep the visible one and those before it
  check                       compare all files with what was published
  backup DIRECTORY            copy the store to a new directory
  copy-to-postgres [REPO]     publish everything in FREECG_WRITER_DATABASE";

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// None if this is no command.
pub fn run(args: &[String]) -> Option<Outcome> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let task: Box<dyn Fn(&FileStore) -> Outcome + '_> = match args[..] {
        ["status"] => Box::new(|store| {
            for line in store.status().map_err(text)? {
                println!("{}", serde_json::to_string(&line)?);
            }
            Ok(())
        }),
        ["rollback", repo, bad, good] => Box::new(move |s| {
            Ok(s.rollback(repo, bad.parse()?, good.parse()?)
                .map_err(text)?)
        }),
        ["delete", repo, at] => Box::new(move |s| Ok(s.delete(repo, at.parse()?).map_err(text)?)),
        ["prune", repo, keep] => Box::new(move |store| {
            let deleted = store.prune(repo, keep.parse()?).map_err(text)?;
            println!("{}", serde_json::json!({ "deleted": deleted }));
            Ok(())
        }),
        ["check"] => Box::new(|store| {
            let damaged = store.check().map_err(text)?;
            for (repository, generation) in &damaged {
                eprintln!("damaged: generation {generation} of {repository}");
            }
            if damaged.is_empty() {
                println!("all files are as published");
                Ok(())
            } else {
                Err("restore these files from a backup, or publish again".into())
            }
        }),
        ["backup", to] => Box::new(move |s| Ok(s.backup(Path::new(to)).map_err(text)?)),
        ["copy-to-postgres"] => Box::new(|store| to_postgres(store, None)),
        ["copy-to-postgres", repo] => Box::new(move |store| to_postgres(store, Some(repo))),
        _ => return None,
    };
    let folder = std::env::var_os("FREECG_STORE").ok_or("FREECG_STORE is not set");
    Some(match folder {
        Ok(folder) => FileStore::open(folder)
            .map_err(|e| text(e).into())
            .and_then(|store| task(&store)),
        Err(e) => Err(e.into()),
    })
}

fn text(error: Error) -> String {
    match error {
        Error::Conflict => {
            "refused, because of the state of this generation. See `freecg-server status`".into()
        }
        Error::Storage(cause) => cause,
        other => format!("{other:?}"),
    }
}

/// Publish the generations that are left, oldest first, with their numbers.
/// PostgreSQL must not have the repository yet.
fn to_postgres(store: &FileStore, only: Option<&str>) -> Outcome {
    let config =
        std::env::var("FREECG_WRITER_DATABASE").map_err(|_| "FREECG_WRITER_DATABASE is not set")?;
    let mut client = database(&config)?.connect()?;
    let cancel = AtomicBool::new(false);
    let all = store.status().map_err(text)?;
    let mut last: Option<(&str, u64)> = None;
    let mut count = 0;
    for of in all.iter().filter(|g| g.state != "deleted") {
        if only.is_some_and(|only| only != of.repository) {
            continue;
        }
        let expected = last.filter(|(name, _)| *name == of.repository);
        let view = View {
            repository: of.repository.clone(),
            generation: of.generation,
        };
        freecg_postgres::import::publish_native(
            &mut client,
            store.index(of),
            &view,
            expected.map_or(0, |(_, generation)| generation),
            &of.commit,
            &cancel,
            || true,
        )
        .map_err(|e| format!("generation {} of {}: {e:?}", of.generation, of.repository))?;
        println!("generation {} of {}", of.generation, of.repository);
        last = Some((&of.repository, of.generation));
        count += 1;
    }
    // The newest number is not the visible one after a rollback.
    for of in all.iter().filter(|g| g.visible) {
        let newest = all
            .iter()
            .rfind(|g| g.repository == of.repository && g.state != "deleted");
        let newest = newest.map_or(of.generation, |g| g.generation);
        if newest != of.generation && only.is_none_or(|only| only == of.repository) {
            client.execute(
                "SELECT freecg_rollback_publication($1,$2,$3)",
                &[&of.repository, &(newest as i64), &(of.generation as i64)],
            )?;
        }
    }
    if count == 0 {
        return Err("there is no such repository in the store".into());
    }
    Ok(())
}
