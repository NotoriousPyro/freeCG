// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Says in a terminal what a command does while it gives no answer.
use std::{
    io::{stderr, IsTerminal, Write},
    sync::mpsc::{channel, RecvTimeoutError, Sender},
    thread::{spawn, JoinHandle},
    time::{Duration, Instant},
};

/// A command that takes less says nothing.
const QUIET: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_secs(1);

/// Shows its line until it is dropped.
pub struct Progress(Option<(Sender<()>, JoinHandle<()>)>);

fn name(step: &str) -> &'static str {
    match step {
        "parse" => "reading the files (1 of 4)",
        "open files" | "number nodes" | "resolver tables" | "resolve" | "synthesize" => {
            "linking (2 of 4)"
        }
        "check" | "publish" => "checking the index (4 of 4)",
        step if step.starts_with("view") || step.starts_with("catalog") => "reading your changes",
        _ => "writing the index (3 of 4)",
    }
}

fn line(step: Option<&str>, after: Duration) -> String {
    let what = step.map_or("starting", name);
    format!(
        "freecg: {what}, {} s. The first index of a large project takes minutes.",
        after.as_secs()
    )
}

impl Progress {
    /// Only for a person: nothing is written if the output goes to a program.
    /// `first` is shown once, above the line.
    pub fn start(first: Option<String>) -> Self {
        if !stderr().is_terminal() {
            return Self(None);
        }
        let (stop, stopped) = channel();
        let began = Instant::now();
        let show = move || {
            let mut wait = QUIET;
            let mut shown = false;
            let mut first = first;
            while stopped.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                if let Some(first) = first.take() {
                    let _ = writeln!(stderr(), "{first}");
                }
                let line = line(freecg_contracts::step(), began.elapsed());
                shown = write!(stderr(), "\r\x1b[K{line}").is_ok();
                wait = TICK;
            }
            if shown {
                let _ = write!(stderr(), "\r\x1b[K");
            }
        };
        Self(Some((stop, spawn(show))))
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.0.take() {
            drop(stop);
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_tells_the_step_and_the_time() {
        let after = Duration::from_millis(61_900);
        assert!(line(None, after).starts_with("freecg: starting, 61 s."));
        assert!(line(Some("parse"), after).contains("reading the files (1 of 4), 61 s"));
        assert!(line(Some("resolve"), after).contains("linking (2 of 4)"));
        assert!(line(Some("write links"), after).contains("writing the index (3 of 4)"));
        assert!(line(Some("check"), after).contains("checking the index (4 of 4)"));
    }
}
