// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Work on several threads with results in the order of the input.
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Condvar, Mutex, Once, PoisonError,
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
    map_until(items, state, work, || {})
}

/// As `map_with`. Each thread calls `taken` once no item is left to take, though
/// others can still work.
pub fn map_until<'t, T: Sync, S, R: Send>(
    items: &'t [T],
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, &'t T) -> R + Sync,
    taken: impl Fn() + Sync,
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
        taken();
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

/// Parts of a large work that can be in memory at once.
const LANES: usize = 3;

/// Run parts of a large work, each with threads of its own. A part starts when the one
/// before it calls the function that it got, or ends. No more than `LANES` run at
/// once, so that few large items at the end of a part do not hold up the rest.
pub fn overlap<'t, T: Sync, R: Send>(
    parts: &'t [T],
    run: impl Fn(&'t T, &(dyn Fn() + Sync)) -> R + Sync,
) -> Vec<R> {
    // The next part, and whether it can start.
    let turn = Mutex::new((0, true));
    let changed = Condvar::new();
    let lane = || {
        let mut done = Vec::new();
        loop {
            let mut now = turn.lock().unwrap_or_else(PoisonError::into_inner);
            while !now.1 {
                now = changed.wait(now).unwrap_or_else(PoisonError::into_inner);
            }
            let i = now.0;
            let Some(part) = parts.get(i) else {
                return done;
            };
            *now = (i + 1, false);
            drop(now);
            let once = Once::new();
            let open = || {
                once.call_once(|| {
                    turn.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
                    changed.notify_all();
                });
            };
            // The other lanes must not wait for a part that failed.
            let end = Finally(&open);
            done.push((i, run(part, &open)));
            drop(end);
        }
    };
    let mut done = std::thread::scope(|scope| {
        // Without a thread, the lanes that exist run its parts.
        let lanes = (1..parts.len().min(LANES)).flat_map(|_| {
            let thread = std::thread::Builder::new().stack_size(STACK);
            thread.spawn_scoped(scope, lane)
        });
        let others: Vec<_> = lanes.collect();
        let mut done = lane();
        done.extend(others.into_iter().flat_map(join));
        done
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

struct Finally<F: Fn()>(F);

impl<F: Fn()> Drop for Finally<F> {
    fn drop(&mut self) {
        (self.0)();
    }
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

    #[test]
    fn parts_overlap_and_keep_the_order() {
        let parts: Vec<Vec<usize>> = (0..40).map(|i| (0..i % 5).collect()).collect();
        let (live, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let found = overlap(&parts, |part, open| {
            most.fetch_max(live.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let work = |(): &mut (), n: &usize| {
                std::thread::sleep(std::time::Duration::from_millis(*n as u64));
                *n
            };
            let found = map_until(part, || (), work, open);
            live.fetch_sub(1, Ordering::SeqCst);
            found
        });
        assert_eq!(found, parts);
        assert!(most.into_inner() <= LANES);
        let caught = std::panic::catch_unwind(|| {
            overlap(&parts, |part, _| assert!(part.len() < 4));
        });
        assert!(caught.is_err());
    }
}
