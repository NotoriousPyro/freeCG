// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The links of files as bytes, for another process. A node is written as the place of its
//! file and its place there, so that its id is not stored.
use super::{super::How, list, outside, FastMap, Files, Kept, Link, Own, Value};
use crate::parallel;
use std::sync::{Arc, Weak};

/// Files that one thread reads.
const PART: usize = 128;

fn number(mut n: u64, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn bytes(text: &[u8], out: &mut Vec<u8>) {
    number(text.len() as u64, out);
    out.extend(text);
}

struct Reader<'b>(&'b [u8]);

impl<'b> Reader<'b> {
    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = self.0.split_first()?;
            self.0 = rest;
            n |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }

    /// How many items follow. Each takes a byte or more.
    fn count(&mut self) -> Option<usize> {
        let count = usize::try_from(self.number()?).ok()?;
        (count <= self.0.len()).then_some(count)
    }

    fn bytes(&mut self) -> Option<&'b [u8]> {
        let count = self.count()?;
        let (own, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(own)
    }

    fn text(&mut self) -> Option<String> {
        Some(std::str::from_utf8(self.bytes()?).ok()?.to_owned())
    }
}

/// A line or column, or `None` if it is neither a number nor missing.
fn coordinate(value: &Value, out: &mut Vec<u8>) -> Option<()> {
    let n = match value.is_null() {
        true => 0,
        false => value.as_u64()?.checked_add(1)?,
    };
    number(n, out);
    Some(())
}

/// Where the node with an id is: the position of its file and its place in `nodes`.
pub type Place<'p> = &'p (dyn Fn(&str) -> Option<(usize, usize)> + Sync);

fn node(id: &Value, file: usize, place: Place<'_>, out: &mut Vec<u8>) -> Option<()> {
    match place(id.as_str()?) {
        // Most are in the same file.
        Some((own, at)) if own == file => {
            number(1, out);
            number(at as u64, out);
        }
        Some((other, at)) => {
            number(other as u64 + 2, out);
            number(at as u64, out);
        }
        None => {
            number(0, out);
            bytes(id.as_str()?.as_bytes(), out);
        }
    }
    Some(())
}

/// What links of some files have in common. It is written where it comes first.
#[derive(Default)]
struct Hows {
    /// By address.
    shared: FastMap<usize, usize>,
    /// By what is written.
    equal: FastMap<Vec<u8>, usize>,
}

impl Hows {
    fn write(&mut self, how: &Arc<How>, out: &mut Vec<u8>) {
        let address = Arc::as_ptr(how).addr();
        if let Some(at) = self.shared.get(&address) {
            return number(*at as u64, out);
        }
        let mut own = Vec::new();
        for value in [&how.kind, &how.metadata, &how.provenance] {
            bytes(&value.encode(), &mut own);
        }
        let next = self.equal.len();
        let at = *self.equal.entry(own.clone()).or_insert(next);
        self.shared.insert(address, at);
        number(at as u64, out);
        if at == next {
            out.extend(own);
        }
    }
}

impl Own {
    fn write(&self, file: usize, place: Place<'_>, hows: &mut Hows) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        number(self.open.len() as u64, &mut out);
        let mut last = 0;
        for at in &self.open {
            number(u64::from(at - last), &mut out);
            last = *at;
        }
        number(self.links.len() as u64, &mut out);
        for link in self.links.iter() {
            node(&link.source, file, place, &mut out)?;
            node(&link.target, file, place, &mut out)?;
            coordinate(&link.line, &mut out)?;
            coordinate(&link.column, &mut out)?;
            hows.write(&link.how, &mut out);
        }
        Some(out)
    }

    fn read(
        from: &mut Reader<'_>,
        file: usize,
        files: &Files,
        hows: &mut Vec<Arc<How>>,
    ) -> Option<Self> {
        let sites = list(&files.at(file).1["unresolvedReferences"]).count();
        let count = from.count()?;
        let (mut open, mut last) = (Vec::with_capacity(count), 0);
        for _ in 0..count {
            last += from.number()?;
            if last >= sites as u64 {
                return None;
            }
            open.push(u32::try_from(last).ok()?);
        }
        let count = from.count()?;
        let mut links = Vec::with_capacity(count);
        for _ in 0..count {
            let mut node = || {
                let file = match from.number()? {
                    0 => return Some(Value::from(from.text()?)),
                    1 => file,
                    other => usize::try_from(other - 2).ok()?,
                };
                let at = usize::try_from(from.number()?).ok()?;
                let file = (file < files.len()).then(|| files.at(file).1)?;
                let id = &file["nodes"].as_array()?.get(at)?["id"];
                id.is_string().then(|| id.clone())
            };
            let (source, target) = (node()?, node()?);
            let mut coordinate = || {
                let n = from.number()?;
                Some(n.checked_sub(1).map_or(Value::Null, Value::from))
            };
            let (line, column) = (coordinate()?, coordinate()?);
            let how = usize::try_from(from.number()?).ok()?;
            if how == hows.len() {
                let mut value = || Value::decode(from.bytes()?);
                hows.push(Arc::new(How {
                    kind: value()?,
                    metadata: value()?,
                    provenance: value()?,
                }));
            }
            links.push(Link {
                source,
                target,
                line,
                column,
                how: hows.get(how)?.clone(),
            });
        }
        Some(Self {
            links: links.into(),
            open,
        })
    }
}

impl Kept {
    /// The links for another process, which has to read the same files. Empty if there are
    /// none.
    pub fn write(&self, place: Place<'_>) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.any() {
            return out;
        }
        number(self.jvm.outside, &mut out);
        number(self.jvm.count() as u64, &mut out);
        number(self.go.outside, &mut out);
        number(self.crates, &mut out);
        let mut names: Vec<_> = self.go.names.iter().collect();
        names.sort_unstable();
        number(names.len() as u64, &mut out);
        for (path, name) in names {
            bytes(path.as_bytes(), &mut out);
            bytes(name.as_bytes(), &mut out);
        }
        number(self.own.len() as u64, &mut out);
        let parts = parallel::map(&parallel::ranges(self.own.len(), PART), |part| {
            let (mut out, mut hows) = (Vec::new(), Hows::default());
            for file in part.clone() {
                let own = match &self.own[file] {
                    Some(own) => own.write(file, place, &mut hows)?,
                    None => Vec::new(),
                };
                bytes(&own, &mut out);
            }
            Some(out)
        });
        let Some(parts) = parts.into_iter().collect::<Option<Vec<_>>>() else {
            return Vec::new();
        };
        for part in parts {
            bytes(&part, &mut out);
        }
        out
    }

    /// What `write` gave for these files, or `None` if it is damaged.
    pub fn read(stored: &[u8], files: &Files) -> Option<Self> {
        let mut from = Reader(stored);
        let jvm = from.number()?;
        let jars = from.number()?;
        let mut go = outside::Modules {
            outside: from.number()?,
            ..Default::default()
        };
        let crates = from.number()?;
        for _ in 0..from.count()? {
            go.names.insert(from.text()?, from.text()?);
        }
        if from.count()? != files.len() {
            return None;
        }
        let ranges = parallel::ranges(files.len(), PART);
        let mut parts = Vec::with_capacity(ranges.len());
        for range in ranges {
            parts.push((range, from.bytes()?));
        }
        if !from.0.is_empty() {
            return None;
        }
        let own = parallel::map(&parts, |(range, bytes)| {
            let (mut from, mut hows) = (Reader(bytes), Vec::new());
            let read = range.clone().map(|file| {
                let mut own = Reader(from.bytes()?);
                if own.0.is_empty() {
                    return Some(None);
                }
                let read = Own::read(&mut own, file, files, &mut hows)?;
                own.0.is_empty().then(|| Some(Arc::new(read)))
            });
            let read = read.collect::<Option<Vec<_>>>()?;
            from.0.is_empty().then_some(read)
        });
        let own = own.into_iter().collect::<Option<Vec<_>>>()?.concat();
        Some(Self {
            own,
            jvm: outside::Outside::unknown(jvm, usize::try_from(jars).ok()?),
            go,
            crates,
        })
    }
}

impl outside::Outside {
    fn count(&self) -> usize {
        self.jars.len()
    }

    /// Of another process, whose jars this one cannot tell.
    fn unknown(outside: u64, jars: usize) -> Self {
        let jars = std::iter::repeat_n(Weak::new(), jars.min(1)).collect();
        Self { outside, jars }
    }
}
