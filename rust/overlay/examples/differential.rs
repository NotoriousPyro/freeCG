// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `differential REPO SCRATCH SEED STEPS`, started by baseline/differential.py.
//! REPO is a clone that the edits may destroy.
#[path = "../tests/differential/mod.rs"]
mod differential;

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let [_, repo, scratch, seed, steps] = &args[..] else {
        panic!("REPO SCRATCH SEED STEPS");
    };
    let (seed, steps) = (seed.parse().unwrap(), steps.parse().unwrap());
    match differential::run(repo.as_ref(), scratch.as_ref(), seed, steps) {
        Ok(summary) => println!("ok {summary}"),
        Err(error) => {
            println!("DIFFERENT {error}");
            std::process::exit(1);
        }
    }
}
