// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Load for a running server. Prints one line of JSON.
//!
//! load SERVER CA|- REPOSITORY GENERATION WORK.json CLIENTS SECONDS keep|fresh
//!
//! WORK.json has `ids` and `words` of the graph, and FREECG_TOKEN the token.
//! 40% of the requests are searches, 30% read 20 symbols and 30% read links.
//! `fresh` opens a connection for each request, as the freecg command does. It
//! ends after 300, since the system keeps their ports for a while.
use freecg_sync::client::{Server, Session};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

/// Numbers that are the same in every run.
struct Chance(u64);
impl Chance {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [server, authority, repository, generation, work, clients, seconds, mode] = &args[..]
    else {
        panic!("see the first lines of this file")
    };
    let authority = (authority != "-").then(|| Path::new(authority));
    let server = Server::parse(server, authority).unwrap();
    let generation: u64 = generation.parse().unwrap();
    let work: Value = serde_json::from_slice(&std::fs::read(work).unwrap()).unwrap();
    let list = |name: &str| -> Vec<String> { serde_json::from_value(work[name].clone()).unwrap() };
    let (ids, words) = (list("ids"), list("words"));
    let time = Duration::from_secs(seconds.parse().unwrap());
    let clients: u64 = clients.parse().unwrap();
    let opened = AtomicUsize::new(0);
    let started = Instant::now();
    let run = |seed: u64| {
        let mut chance = Chance((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut session = Session::new(&server).unwrap();
        let (mut times, mut failed) = (Vec::new(), 0);
        while started.elapsed() < time
            && (mode != "fresh" || opened.fetch_add(1, Ordering::Relaxed) < 300)
        {
            let pick = |chance: &mut Chance, n| -> Vec<&String> {
                (0..n).map(|_| &ids[chance.below(ids.len())]).collect()
            };
            let kind = chance.below(100);
            let mut request = if kind < 40 {
                let end = chance.below(9).to_string();
                let word = &words[chance.below(words.len())];
                json!({"op": "search", "query": format!("{word}{end}"), "limit": 20})
            } else if kind < 70 {
                json!({"op": "nodes", "ids": pick(&mut chance, 20)})
            } else {
                json!({"op": "edges", "ids": pick(&mut chance, 2), "incoming": kind < 85})
            };
            request["repository"] = json!(repository);
            request["generation"] = json!(generation);
            if mode == "fresh" {
                session = Session::new(&server).unwrap();
            }
            let from = Instant::now();
            match session.request(request, &mut 0) {
                Ok(_) => times.push(from.elapsed()),
                // The server refuses more than 256 links, and nothing else here.
                Err(e) if e.to_string() == "request rejected" => failed += 1,
                Err(e) => panic!("{e}"),
            }
        }
        (times, failed)
    };
    let done: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..clients)
            .map(|n| {
                scope.spawn({
                    let run = &run;
                    move || run(n)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let took = started.elapsed().as_secs_f64();
    let failed: usize = done.iter().map(|d| d.1).sum();
    let mut times: Vec<_> = done.into_iter().flat_map(|d| d.0).collect();
    times.sort();
    let at = |share: f64| {
        let index = (times.len() as f64 * share) as usize;
        times[index].as_micros() as f64 / 1000.0
    };
    println!(
        "{}",
        json!({"clients": clients, "mode": mode, "per_second": (times.len() as f64 / took).round(),
            "median_ms": at(0.5), "p95_ms": at(0.95), "failed": failed})
    );
}
