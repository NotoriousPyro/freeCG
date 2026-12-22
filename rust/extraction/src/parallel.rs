// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Work on several threads with results in the order of the input.
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};

/// Resolution and extraction recurse deeply for nested sources.
const STACK: usize = 64 * 1024 * 1024;

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(24))
}

/// Run `work` for each item. A thread keeps its state from item to item and takes
/// its items in the order of the input, but not every item.
pub fn map_with<'t, T: Sync, S, R: Send>(
    items: &'t [T],
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &'t T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let run = || {
        let mut own = None;
        let mut done = Vec::new();
        while let Some((i, item)) = {
            let i = next.fetch_add(1, Ordering::Relaxed);
            items.get(i).map(|item| (i, item))
        } {
            done.push((i, work(own.get_or_insert_with(&state), item)));
        }
        done
    };
    let threads = threads().min(items.len());
    if threads < 2 {
        return run().into_iter().map(|(_, result)| result).collect();
    }
    let results = Mutex::new(Vec::with_capacity(items.len()));
    let failed = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, || {
                        let done = run();
                        results.lock().expect("no panic with the lock").extend(done);
                    })
            })
            .collect();
        // Whatever threads exist finish the work of any that could not start.
        let started = workers.iter().any(Result::is_ok);
        let joined = workers.into_iter().flatten().map(|w| w.join());
        let failed = joined.filter_map(Result::err).last();
        if !started {
            let done = run();
            results.lock().expect("no panic with the lock").extend(done);
        }
        failed
    });
    if let Some(panic) = failed {
        std::panic::resume_unwind(panic);
    }
    let mut results = results.into_inner().expect("no panic with the lock");
    results.sort_unstable_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, result)| result).collect()
}

pub fn map<'t, T: Sync, R: Send>(items: &'t [T], work: impl Fn(&'t T) -> R + Sync) -> Vec<R> {
    map_with(items, || (), |(), item| work(item))
}

/// As `map`, for work that takes each item. The items end on the threads.
pub fn map_owned<T: Send, R: Send>(items: Vec<T>, work: impl Fn(usize, T) -> R + Sync) -> Vec<R> {
    let items: Vec<_> = items
        .into_iter()
        .enumerate()
        .map(|(i, item)| (i, Mutex::new(Some(item))))
        .collect();
    map(&items, |(i, item)| {
        let item = item.lock().ok().and_then(|mut item| item.take());
        work(*i, item.expect("one user of each item"))
    })
}

/// The result of a thread, or its panic.
pub fn join<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Ranges that together cover `len` items, for `map`.
pub fn ranges(len: usize, size: usize) -> Vec<std::ops::Range<usize>> {
    (0..len)
        .step_by(size)
        .map(|start| start..(start + size).min(len))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_keep_the_order_and_panics_surface() {
        let items: Vec<_> = ranges(1000, 7);
        let sums = map(&items, |range| range.clone().sum::<usize>());
        assert_eq!(sums.iter().sum::<usize>(), 499_500);
        assert_eq!(sums[1], (7..14).sum::<usize>());
        let caught = std::panic::catch_unwind(|| map(&items, |r| assert!(r.start != 70)));
        assert!(caught.is_err());
    }
}
