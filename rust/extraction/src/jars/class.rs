// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What a class file declares, as lines of text. Nothing is taken from the code of a
//! method but the name of its first parameter.
//!
//! A class is `C`, its flags, its name, the class around it or `-`, its simple name and
//! its signature. A member is its flags, its name and its signature. The signatures are
//! those of the JVM, with the type parameters if the class file has them.

use super::signature;

/// Bytes of text for one class. Many members can share one long signature.
const MAX_TEXT: usize = 8 << 20;

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (first, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(first)
    }
    fn u1(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u2(&mut self) -> Option<usize> {
        let b = self.take(2)?;
        Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }
    fn u4(&mut self) -> Option<usize> {
        let b = self.take(4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
}

/// Texts, the names of classes and small numbers of the constant pool.
enum Constant<'a> {
    Text(&'a str),
    Class(usize),
    Number(i32),
    Other,
}

struct Pool<'a>(Vec<Constant<'a>>);

impl<'a> Pool<'a> {
    fn read(bytes: &mut Bytes<'a>) -> Option<Self> {
        let count = bytes.u2()?;
        let mut all = vec![Constant::Other];
        while all.len() < count {
            let tag = bytes.u1()?;
            let constant = match tag {
                1 => {
                    let len = bytes.u2()?;
                    std::str::from_utf8(bytes.take(len)?).map_or(Constant::Other, Constant::Text)
                }
                3 => Constant::Number(bytes.u4()? as u32 as i32),
                7 => Constant::Class(bytes.u2()?),
                8 | 16 | 19 | 20 => bytes.take(2).map(|_| Constant::Other)?,
                15 => bytes.take(3).map(|_| Constant::Other)?,
                4 | 9..=12 | 17 | 18 => bytes.take(4).map(|_| Constant::Other)?,
                5 | 6 => {
                    bytes.take(8)?;
                    // These take two places.
                    all.push(Constant::Other);
                    Constant::Other
                }
                _ => return None,
            };
            all.push(constant);
        }
        Some(Self(all))
    }
    fn text(&self, at: usize) -> Option<&'a str> {
        match self.0.get(at)? {
            Constant::Text(text) => Some(text),
            _ => None,
        }
    }
    fn class(&self, at: usize) -> Option<&'a str> {
        match self.0.get(at)? {
            Constant::Class(at) => self.text(*at),
            _ => None,
        }
    }
}

fn attributes<'a>(bytes: &mut Bytes<'a>, pool: &Pool<'a>) -> Option<Vec<(&'a str, &'a [u8])>> {
    let mut all = Vec::new();
    for _ in 0..bytes.u2()? {
        let name = pool.text(bytes.u2()?).unwrap_or_default();
        let len = bytes.u4()?;
        all.push((name, bytes.take(len)?));
    }
    Some(all)
}

fn find<'a>(all: &[(&str, &'a [u8])], name: &str) -> Option<Bytes<'a>> {
    all.iter().find(|a| a.0 == name).map(|a| Bytes(a.1))
}

/// The value of an annotation, without what it holds. Gives the number of a constant.
fn value(bytes: &mut Bytes<'_>, depth: usize) -> Option<usize> {
    if depth > 8 {
        return None;
    }
    match bytes.u1()? {
        b'e' => bytes.take(4).map(|_| 0),
        b'@' => {
            bytes.u2()?;
            for _ in 0..bytes.u2()? {
                bytes.u2()?;
                value(bytes, depth + 1)?;
            }
            Some(0)
        }
        b'[' => {
            for _ in 0..bytes.u2()? {
                value(bytes, depth + 1)?;
            }
            Some(0)
        }
        _ => bytes.u2(),
    }
}

/// The kind that the Kotlin compiler notes: 1 for a class, 2, 4 and 5 for functions of a file.
fn kotlin(all: &[(&str, &[u8])], pool: &Pool<'_>) -> Option<i32> {
    let mut bytes = find(all, "RuntimeVisibleAnnotations")?;
    for _ in 0..bytes.u2()? {
        let own = pool.text(bytes.u2()?) == Some("Lkotlin/Metadata;");
        for _ in 0..bytes.u2()? {
            let name = pool.text(bytes.u2()?);
            let at = value(&mut bytes, 0)?;
            if let (true, Some("k"), Some(Constant::Number(kind))) = (own, name, pool.0.get(at)) {
                return Some(*kind);
            }
        }
    }
    None
}

/// Whether the first parameter is the receiver of a Kotlin extension.
fn extends(all: &[(&str, &[u8])], pool: &Pool<'_>) -> Option<bool> {
    let mut code = find(all, "Code")?;
    code.take(4)?;
    let len = code.u4()?;
    code.take(len)?;
    let handlers = code.u2()?;
    code.take(handlers * 8)?;
    let inner = attributes(&mut code, pool)?;
    let mut table = find(&inner, "LocalVariableTable")?;
    for _ in 0..table.u2()? {
        table.take(4)?;
        let name = pool.text(table.u2()?);
        table.u2()?;
        if table.u2()? == 0 {
            return Some(name?.starts_with("$this$"));
        }
    }
    None
}

const PUBLIC: usize = 1;
const PRIVATE: usize = 2;
const PROTECTED: usize = 4;
const STATIC: usize = 8;
const VARIADIC: usize = 0x80;
const INTERFACE: usize = 0x200;
const ABSTRACT: usize = 0x400;
const SYNTHETIC: usize = 0x1000;
const ANNOTATION: usize = 0x2000;
const ENUM: usize = 0x4000;

fn plain(name: &str) -> bool {
    name.len() < 256
        && name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

pub(super) fn path(name: &str) -> bool {
    name.len() < 1024 && name.split('/').all(plain)
}

struct Member<'a> {
    flags: usize,
    name: &'a str,
    signature: &'a str,
    extends: bool,
}

/// Add the lines of a class. `None` if it is damaged, or if no other class can use it.
pub(super) fn read(bytes: &[u8], out: &mut String) -> Option<()> {
    let most = out.len() + MAX_TEXT;
    let mut bytes = Bytes(bytes);
    if bytes.u4()? != 0xCAFE_BABE {
        return None;
    }
    bytes.take(4)?;
    let pool = Pool::read(&mut bytes)?;
    let mut flags = bytes.u2()?;
    let name = pool.class(bytes.u2()?).filter(|n| path(n))?;
    let base = pool.class(bytes.u2()?).filter(|n| path(n));
    let mut bases = Vec::from_iter(base);
    for _ in 0..bytes.u2()? {
        bases.extend(pool.class(bytes.u2()?).filter(|n| path(n)));
    }
    let mut members = Vec::new();
    for method in [false, true] {
        for _ in 0..bytes.u2()? {
            let flags = bytes.u2()?;
            let name = pool.text(bytes.u2()?);
            let plain_type = pool.text(bytes.u2()?);
            let all = attributes(&mut bytes, &pool)?;
            let written = find(&all, "Signature").and_then(|mut b| pool.text(b.u2()?));
            let fits = |s: &&str| signature::valid(s, method);
            let kind = written.filter(fits).or(plain_type.filter(fits));
            let (Some(name), Some(kind)) = (name, kind) else {
                continue;
            };
            if flags & PRIVATE != 0 || !plain(name) && name != "<init>" {
                continue;
            }
            members.push(Member {
                flags,
                name,
                signature: kind,
                extends: method && extends(&all, &pool) == Some(true),
            });
        }
    }
    let all = attributes(&mut bytes, &pool)?;
    let kind = kotlin(&all, &pool);
    let mut around = None;
    if let Some(mut inner) = find(&all, "InnerClasses") {
        for _ in 0..inner.u2()? {
            let own = pool.class(inner.u2()?) == Some(name);
            let outer = pool.class(inner.u2()?).filter(|n| path(n));
            let simple = pool.text(inner.u2()?).filter(|n| plain(n));
            let access = inner.u2()?;
            if own {
                // A class in a method has no class around it.
                around = Some((outer?, simple?));
                flags = access;
            }
        }
    }
    if flags & (PUBLIC | PROTECTED) == 0 || flags & SYNTHETIC != 0 {
        return None;
    }
    let sort = match flags {
        f if f & ANNOTATION != 0 => 'a',
        f if f & INTERFACE != 0 => 'i',
        f if f & ENUM != 0 => 'e',
        _ => 'c',
    };
    let written = find(&all, "Signature").and_then(|mut b| pool.text(b.u2()?));
    let own;
    let supers = match written.filter(|s| signature::valid_class(s)) {
        Some(written) => written,
        None => {
            own = bases.iter().map(|b| format!("L{b};")).collect::<String>();
            &own
        }
    };
    let (outer, simple) = around.unwrap_or(("-", name.rsplit('/').next()?));
    let sorts = match kind {
        Some(1) => "k",
        Some(2 | 4 | 5) => "f",
        _ => "",
    };
    let fixed = if flags & STATIC != 0 { "s" } else { "" };
    out.push_str(&format!(
        "C{sort}{sorts}{fixed}\t{name}\t{outer}\t{simple}\t{supers}\n"
    ));
    // Kotlin makes `f$default` for a function with optional parameters.
    let optional: std::collections::HashSet<_> = members
        .iter()
        .filter_map(|m| m.name.strip_suffix("$default"))
        .collect();
    let file = sorts == "f";
    for member in &members {
        if out.len() > most {
            return None;
        }
        let inline = file && !member.name.contains('$');
        let shown = member.flags & (PUBLIC | PROTECTED) != 0;
        if !shown || member.flags & SYNTHETIC != 0 && !inline {
            continue;
        }
        out.push(if member.signature.contains('(') {
            'm'
        } else {
            'v'
        });
        for (word, holds) in [
            ('s', member.flags & STATIC != 0),
            ('a', member.flags & ABSTRACT != 0),
            (
                'v',
                member.flags & VARIADIC != 0 && member.signature.contains('('),
            ),
            ('x', file && member.extends),
            ('o', kind.is_some() && optional.contains(member.name)),
        ] {
            if holds {
                out.push(word);
            }
        }
        out.push_str(&format!("\t{}\t{}\n", member.name, member.signature));
    }
    Some(())
}
