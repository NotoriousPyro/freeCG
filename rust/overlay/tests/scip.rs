// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Compiler facts replace the links of the files that they cover, but not those of routes.
//! SpannerCG lost these: <https://github.com/cloudspannerecosystem/spannercg/issues/53>.
use freecg_contracts::Direction;
use freecg_overlay::checkout::{bootstrap_scip, Checkout, ScipIndex};
use std::{fs, path::Path, process::Command, sync::atomic::AtomicBool};

const CONTROLLER: &str = "import { Controller, Post } from '@nestjs/common';
import { Users } from './users';
@Controller('users')
export class UserController {
  constructor(private users: Users) {}
  @Post('create')
  create() { return this.users.save(); }
}
";

/// A field of a protobuf message that holds bytes.
fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![number << 3 | 2, bytes.len() as u8];
    out.extend(bytes);
    out
}

/// One SCIP document. An occurrence has a line from zero and says whether it is the definition.
fn document(path: &str, occurrences: &[(u8, &str, bool)]) -> Vec<u8> {
    let mut out = field(1, path.as_bytes());
    for (line, symbol, definition) in occurrences {
        let mut one = field(1, &[*line, 0, 1]);
        one.extend(field(2, symbol.as_bytes()));
        if *definition {
            one.extend([3 << 3, 1]);
        }
        out.extend(field(2, &one));
    }
    field(2, &out)
}

fn git(repo: &Path, args: &[&str]) {
    let done = Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(done.success());
}

#[test]
fn routes_keep_their_handlers_beside_compiler_facts() {
    let temp = std::env::temp_dir();
    // On macOS this folder is behind a link, which the cache refuses.
    let temp = if cfg!(windows) {
        temp
    } else {
        temp.canonicalize().unwrap()
    };
    let root = temp.join(format!("freecg-scip-{}", std::process::id()));
    let (repo, cache) = (root.join("main"), root.join("cache"));
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(repo.join("src/user.controller.ts"), CONTROLLER).unwrap();
    let users = "export class Users {\n  save() { return 1; }\n}\n";
    fs::write(repo.join("src/users.ts"), users).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "a"]);

    let (create, save) = ("x npm t 1 c/C#create().", "x npm t 1 u/Users#save().");
    let mut scip = document(
        "src/user.controller.ts",
        &[(6, create, true), (6, save, false)],
    );
    scip.extend(document("src/users.ts", &[(1, save, true)]));
    fs::write(root.join("index.scip"), scip).unwrap();

    let index = ScipIndex::read(&root.join("index.scip")).unwrap();
    let cancel = AtomicBool::new(false);
    bootstrap_scip(&cache, &repo, &root.join("backup.db"), &index, &cancel).unwrap();
    let local = Checkout::open(&cache, &repo, &repo, &index.config()).unwrap();
    let links = |text: Option<&str>| {
        if let Some(text) = text {
            fs::write(repo.join("src/user.controller.ts"), text).unwrap();
        }
        let view = local.sync(&cancel).unwrap();
        let ids = view.ids(&cancel).unwrap();
        let found = view.reader().edges(&ids, Direction::Outgoing, &cancel);
        let found = found.unwrap().into_iter().flatten();
        let mut found: Vec<_> = found
            .filter(|e| e.target.starts_with("method:") && e.kind != "contains")
            .map(|e| {
                let kind = |id: &str| id.split(':').next().unwrap_or("").to_owned();
                (
                    kind(&e.source),
                    e.kind,
                    e.provenance.as_deref() == Some("scip"),
                )
            })
            .collect();
        found.sort();
        found
    };
    let row = |source: &str, kind: &str, scip| (source.to_owned(), kind.to_owned(), scip);
    let route = row("route", "references", false);
    let expected = [row("method", "calls", true), route.clone()];
    assert_eq!(links(None), expected);
    // The compiler has not seen the edit, so the call is ours now. It stays, see issue 51 there.
    let edited = format!("{CONTROLLER}// a comment\n");
    let expected = [row("method", "calls", false), route];
    assert_eq!(links(Some(&edited)), expected);
    fs::remove_dir_all(&root).ok();
}
