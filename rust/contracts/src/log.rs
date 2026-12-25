// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What freeCG does, with its time and memory, for finding out why it is slow or large.
//! A line consists of words of this program and of numbers, as `note` takes nothing else.
//! So it cannot hold code, names, paths or questions of a project.
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    process,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Then the file becomes `OLD`, which it replaces.
const LARGEST: u64 = 4 << 20;
pub const FILE: &str = "activity.log";
pub const OLD: &str = "activity-old.log";
/// How often the memory is looked at.
const LOOK: Duration = Duration::from_millis(500);
/// Growth by so many MB since the last line is worth a line of its own.
const GROWTH: u64 = 1024;

struct Log {
    dir: PathBuf,
    command: &'static str,
    start: Instant,
    memory: Mutex<Memory>,
}

/// In MB.
#[derive(Default)]
struct Memory {
    /// At the last line.
    last: u64,
    /// The most since the last line.
    top: u64,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Write what this process does to a file in this directory from now on.
pub fn begin(dir: PathBuf, command: &'static str) {
    let log = Log {
        dir,
        command,
        start: Instant::now(),
        memory: Mutex::default(),
    };
    if LOG.set(log).is_err() {
        return;
    }
    note("start", &[]);
    let _ = thread::Builder::new().spawn(|| loop {
        thread::sleep(LOOK);
        let now = used().0;
        let grown = LOG.get().and_then(|log| {
            let mut memory = log.memory.lock().ok()?;
            memory.top = memory.top.max(now);
            Some(now >= memory.last + GROWTH)
        });
        if grown == Some(true) {
            note("memory grows", &[]);
        }
    });
}

/// Write a line, if this process has a log. A failure is ignored.
pub fn note(what: &'static str, numbers: &[(&'static str, u64)]) {
    let Some(log) = LOG.get() else { return };
    let (now, read) = used();
    let Ok(mut memory) = log.memory.lock() else {
        return;
    };
    let line = line(
        &time(SystemTime::now().duration_since(UNIX_EPOCH)),
        (process::id(), log.command, log.start.elapsed()),
        [now, memory.top.max(now), read],
        what,
        numbers,
    );
    *memory = Memory {
        last: now,
        top: now,
    };
    let path = log.dir.join(FILE);
    if fs::metadata(&path).is_ok_and(|file| file.len() > LARGEST) {
        let _ = fs::rename(&path, log.dir.join(OLD));
    }
    // One write, so that lines of several processes do not mix.
    let file = OpenOptions::new().create(true).append(true).open(path);
    let _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
}

fn line(
    time: &str,
    (process, command, age): (u32, &str, Duration),
    [now, top, read]: [u64; 3],
    what: &str,
    numbers: &[(&str, u64)],
) -> String {
    let mut line = format!(
        "{time} {process:>6} {command:<9} {:>8.1} s  {now:>6} MB  top {top:>6} MB  read {read:>7} MB  {what}",
        age.as_secs_f64()
    );
    for (name, number) in numbers {
        line += &format!(", {name} {number}");
    }
    line + "\n"
}

/// In UTC.
fn time(since: Result<Duration, std::time::SystemTimeError>) -> String {
    let seconds = since.map_or(0, |d| d.as_secs());
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Years that begin in March, so that a leap day is their last.
    let day = days + 719_468;
    let era = day / 146_097;
    let of_era = day % 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let date = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    format!(
        "{year}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// The memory of this process and what it has read from the disk so far, in MB. 0 is unknown.
#[cfg(target_os = "linux")]
fn used() -> (u64, u64) {
    let number = |file: &str, name: &str| -> Option<u64> {
        let text = fs::read_to_string(file).ok()?;
        let rest = text.lines().find_map(|line| line.strip_prefix(name))?;
        rest.split_whitespace().next()?.parse().ok()
    };
    let memory = number("/proc/self/status", "VmRSS:").unwrap_or(0) / 1024;
    (
        memory,
        number("/proc/self/io", "read_bytes:").unwrap_or(0) >> 20,
    )
}

#[cfg(windows)]
fn used() -> (u64, u64) {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        peak: usize,
        used: usize,
        others: [usize; 6],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, out: *mut Counters, size: u32) -> i32;
        fn GetProcessIoCounters(process: isize, out: *mut [u64; 6]) -> i32;
    }
    let size = std::mem::size_of::<Counters>() as u32;
    let mut memory = Counters {
        size,
        ..Counters::default()
    };
    // Reads, writes, others, then the bytes of each.
    let mut moved = [0; 6];
    // SAFETY: Both write to a local structure of the layout and size that they expect.
    let known = unsafe {
        let own = GetCurrentProcess();
        [
            K32GetProcessMemoryInfo(own, &mut memory, size) != 0,
            GetProcessIoCounters(own, &mut moved) != 0,
        ]
    };
    (
        if known[0] {
            memory.used as u64 >> 20
        } else {
            0
        },
        if known[1] { moved[3] >> 20 } else { 0 },
    )
}

#[cfg(not(any(windows, target_os = "linux")))]
fn used() -> (u64, u64) {
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_the_time_the_memory_and_the_numbers() {
        let at = |seconds| time(Ok(Duration::from_secs(seconds)));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(
            line(
                "T",
                (42, "mcp", Duration::from_millis(1250)),
                [5, 9, 7],
                "view",
                &[("files", 3), ("changed", 1)]
            ),
            "T     42 mcp            1.2 s       5 MB  top      9 MB  read       7 MB  view, files 3, changed 1\n"
        );
    }

    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn the_memory_of_this_process_is_known() {
        let full = vec![1_u8; 64 << 20];
        let (memory, _) = used();
        assert!(full.contains(&1));
        assert!((64..100_000).contains(&memory), "{memory}");
    }
}
