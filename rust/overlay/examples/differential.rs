// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `differential REPO SCRATCH SEED STEPS [FILES]`, started by baseline/differential.py.
//! Projects of at least FILES files are linked in part after an edit.
//! REPO is a clone that the edits may destroy.
#[path = "../tests/differential/mod.rs"]
mod differential;

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let [_, repo, scratch, seed, steps, large @ ..] = &args[..] else {
        panic!("REPO SCRATCH SEED STEPS [FILES]");
    };
    let large = large.first().map(|files| files.parse().unwrap());
    let (seed, steps) = (seed.parse().unwrap(), steps.parse().unwrap());
    match differential::run(repo.as_ref(), scratch.as_ref(), seed, steps, large) {
        Ok(summary) => println!("ok {summary}"),
        Err(error) => {
            println!("DIFFERENT {error}");
            std::process::exit(1);
        }
    }
}
