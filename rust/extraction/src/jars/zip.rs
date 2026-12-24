// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The class files in a jar. A jar is untrusted: every length is checked, and what is
//! damaged, too large or in another form than usual is left out.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_ENTRIES: usize = 60_000;
/// Bytes of the directory of a jar.
const MAX_LIST: u64 = 32 << 20;
const MAX_CLASS: usize = 2 << 20;
/// Bytes of all classes of a jar, unpacked.
const MAX_ALL: usize = 400 << 20;

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let part = bytes.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_le_bytes(part.try_into().ok()?)))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u64> {
    let part = bytes.get(at..at.checked_add(4)?)?;
    Some(u64::from(u32::from_le_bytes(part.try_into().ok()?)))
}

fn part(file: &mut File, at: u64, len: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

struct Entry {
    packed: usize,
    size: usize,
    stored: bool,
    at: u64,
}

/// The classes that code can name. Classes without a name end with `$` and a number.
fn wanted(name: &[u8]) -> bool {
    let Some(name) = name.strip_suffix(b".class") else {
        return false;
    };
    let unnamed = name
        .split(|b| *b == b'$')
        .skip(1)
        .any(|p| p.first().is_none_or(u8::is_ascii_digit));
    !unnamed && !name.starts_with(b"META-INF/") && !name.ends_with(b"-info")
}

fn entries(file: &mut File) -> Option<Vec<Entry>> {
    let len = file.metadata().ok()?.len();
    let tail = len.min(22 + 65_535);
    let end = part(file, len - tail, tail as usize)?;
    let at = (0..end.len().checked_sub(21)?)
        .rev()
        .find(|at| end[*at..].starts_with(b"PK\x05\x06"))?;
    let count = u16_at(&end, at + 10)?;
    let (size, start) = (u32_at(&end, at + 12)?, u32_at(&end, at + 16)?);
    // Larger numbers stand for a form that jars hardly have.
    if count > MAX_ENTRIES || size > MAX_LIST || start.checked_add(size)? > len {
        return None;
    }
    let list = part(file, start, size as usize)?;
    let (mut found, mut at, mut all) = (Vec::new(), 0, 0usize);
    for _ in 0..count {
        if !list.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (flags, method) = (u16_at(&list, at + 8)?, u16_at(&list, at + 10)?);
        let (packed, size) = (u32_at(&list, at + 20)?, u32_at(&list, at + 24)?);
        let long = u16_at(&list, at + 28)?;
        let rest = u16_at(&list, at + 30)? + u16_at(&list, at + 32)?;
        let place = u32_at(&list, at + 42)?;
        let name = list.get(at + 46..at + 46 + long)?;
        at += 46 + long + rest;
        let fits = size as usize <= MAX_CLASS && packed as usize <= MAX_CLASS;
        if !wanted(name) || flags & 1 != 0 || !matches!(method, 0 | 8) || !fits {
            continue;
        }
        all += size as usize;
        if all > MAX_ALL {
            return None;
        }
        found.push(Entry {
            packed: packed as usize,
            size: size as usize,
            stored: method == 0,
            at: place,
        });
    }
    // In the order of the file, which is faster to read.
    found.sort_by_key(|e| e.at);
    Some(found)
}

/// Give the content of each class to `each`. `None` if this is no jar.
pub(super) fn classes(path: &Path, mut each: impl FnMut(&[u8])) -> Option<()> {
    let mut file = File::open(path).ok()?;
    for entry in entries(&mut file)? {
        let Some(head) = part(&mut file, entry.at, 30) else {
            continue;
        };
        let (Some(name), Some(extra)) = (u16_at(&head, 26), u16_at(&head, 28)) else {
            continue;
        };
        if !head.starts_with(b"PK\x03\x04") {
            continue;
        }
        let start = entry.at + 30 + (name + extra) as u64;
        let Some(packed) = part(&mut file, start, entry.packed) else {
            continue;
        };
        if entry.stored {
            each(&packed);
        } else if let Ok(bytes) =
            miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, entry.size)
        {
            each(&bytes);
        }
    }
    Some(())
}
