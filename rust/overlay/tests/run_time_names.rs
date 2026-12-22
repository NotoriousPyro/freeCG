// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_overlay::checkout::{bootstrap_with, Checkout, Extractor};
use std::{fs, process::Command, sync::atomic::AtomicBool};

/// The list follows uncommitted edits, new files and deletions.
#[test]
fn run_time_names_follow_a_view() {
    // On macOS the temporary directory is behind a link, which a cache refuses.
    let temp = std::env::temp_dir();
    let temp = match cfg!(windows) {
        true => temp,
        false => temp.canonicalize().unwrap(),
    };
    let root = temp.join(format!("freecg-places-{}", std::process::id()));
    let repo = root.join("main");
    let cache = root.join("cache");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir(&cache).unwrap();
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command.current_dir(&repo).args(args);
        command.env("GIT_CONFIG_NOSYSTEM", "1").env("HOME", &root);
        assert!(command.output().unwrap().status.success(), "{args:?}");
    };
    let write = |name: &str, text: &str| fs::write(repo.join(name), text).unwrap();
    write("a.rb", "def one(o, x)\n  o.send(x)\nend\n");
    write("b.py", "def two(x):\n    __import__(x)\n");
    write("c.rb", "def three(o, x)\n  o.send(x)\nend\n");
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-qm",
        "t",
    ]);
    let cancel = AtomicBool::new(false);
    let config = Extractor::Recovering.config();
    let project = Default::default();
    let backup = root.join("backup.db");
    let recovering = Extractor::Recovering;
    let (_pin, _) = bootstrap_with(
        &cache,
        &repo,
        &backup,
        &config,
        &cancel,
        &recovering,
        &project,
    )
    .unwrap();
    let checkout = Checkout::open(&cache, &repo, &repo, &config)
        .and_then(|c| c.with_extractor(Extractor::Recovering))
        .unwrap();
    let list = || {
        let view = checkout.sync(&cancel).unwrap();
        let places = checkout.run_time_names(&view, &cancel).unwrap();
        for place in &places {
            assert!(
                view.ids(&cancel).unwrap().contains(&place.symbol),
                "{place:?}"
            );
        }
        let line = |p: &freecg_overlay::checkout::RunTimeName| {
            format!("{}:{} {} {}", p.path, p.line, p.language, p.call)
        };
        places.iter().map(line).collect::<Vec<_>>()
    };
    let (one, three) = ("a.rb:2 ruby send", "c.rb:2 ruby send");
    assert_eq!(list(), [one, "b.py:2 python __import__", three]);
    write("b.py", "import os\ndef two(x):\n    __import__(x)\n");
    write("d.php", "<?php\nfunction four($c) { new $c(); }\n");
    fs::remove_file(repo.join("c.rb")).unwrap();
    let edited = [one, "b.py:3 python __import__", "d.php:2 php new $class"];
    assert_eq!(list(), edited);
    // The second answer reads the stored delta.
    assert_eq!(list(), edited);
    drop(checkout);
    fs::remove_dir_all(&root).ok();
}
