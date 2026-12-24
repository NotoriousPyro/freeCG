// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Generic signatures of the JVM, such as `<T:Ljava/lang/Object;>(TT;I)Ljava/util/List<TT;>;`.

const MAX_LENGTH: usize = 8192;
const MAX_NESTING: usize = 24;

/// A type in a signature.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Type<'a> {
    /// `?` without a bound.
    Any,
    Primitive(&'static str),
    Array(Box<Type<'a>>),
    Variable(&'a str),
    /// Name as in class files, and the arguments of the last part.
    Class(String, Vec<Type<'a>>),
}

/// Type parameters with their bounds.
pub(super) type Generics<'a> = Vec<(&'a str, Vec<Type<'a>>)>;

struct Reader<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Option<Self> {
        let plain = |c: char| !c.is_control() && !c.is_whitespace();
        (text.len() <= MAX_LENGTH && text.chars().all(plain)).then_some(Self {
            text,
            at: 0,
            depth: 0,
        })
    }
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }
    /// A name up to one of these signs, which stays.
    fn name(&mut self, ends: &[u8]) -> Option<&'a str> {
        let rest = &self.text.as_bytes()[self.at..];
        let len = rest
            .iter()
            .position(|b| ends.contains(b))
            .filter(|n| *n > 0)?;
        let name = self.text.get(self.at..self.at + len)?;
        self.at += len;
        Some(name)
    }
    fn ty(&mut self) -> Option<Type<'a>> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return None;
        }
        let first = self.peek()?;
        self.at += 1;
        let found = match first {
            b'B' => Type::Primitive("byte"),
            b'C' => Type::Primitive("char"),
            b'D' => Type::Primitive("double"),
            b'F' => Type::Primitive("float"),
            b'I' => Type::Primitive("int"),
            b'J' => Type::Primitive("long"),
            b'S' => Type::Primitive("short"),
            b'Z' => Type::Primitive("boolean"),
            b'V' => Type::Primitive("void"),
            b'*' => Type::Any,
            // A bound stands for the wildcard, as in sources.
            b'+' | b'-' => self.ty()?,
            b'[' => Type::Array(Box::new(self.ty()?)),
            b'T' => {
                let name = self.name(b";")?;
                self.at += 1;
                Type::Variable(name)
            }
            b'L' => {
                let mut name = self.name(b";<.")?.to_owned();
                let mut arguments = Vec::new();
                loop {
                    if self.eat(b'<') {
                        arguments = Vec::new();
                        while !self.eat(b'>') {
                            arguments.push(self.ty()?);
                        }
                    } else if self.eat(b'.') {
                        arguments = Vec::new();
                        name = format!("{name}${}", self.name(b";<.")?);
                    } else if self.eat(b';') {
                        break;
                    } else {
                        return None;
                    }
                }
                if !super::class::path(&name) {
                    return None;
                }
                Type::Class(name, arguments)
            }
            _ => return None,
        };
        self.depth -= 1;
        Some(found)
    }
    fn generics(&mut self) -> Option<Generics<'a>> {
        let mut all = Vec::new();
        if self.eat(b'<') {
            while !self.eat(b'>') {
                let name = self.name(b":")?;
                let mut bounds = Vec::new();
                while self.eat(b':') {
                    if !matches!(self.peek()?, b':' | b'>') {
                        bounds.push(self.ty()?);
                    }
                }
                all.push((name, bounds));
            }
        }
        Some(all)
    }
}

pub(super) struct Method<'a> {
    pub generics: Generics<'a>,
    pub parameters: Vec<Type<'a>>,
    pub result: Type<'a>,
}

pub(super) fn method(text: &str) -> Option<Method<'_>> {
    let mut reader = Reader::new(text)?;
    let generics = reader.generics()?;
    let mut parameters = Vec::new();
    if !reader.eat(b'(') {
        return None;
    }
    while !reader.eat(b')') {
        parameters.push(reader.ty()?);
    }
    // What it throws is of no use.
    let result = reader.ty()?;
    Some(Method {
        generics,
        parameters,
        result,
    })
}

pub(super) fn field(text: &str) -> Option<Type<'_>> {
    Reader::new(text)?.ty()
}

/// Type parameters and supertypes, the superclass first.
pub(super) fn class(text: &str) -> Option<(Generics<'_>, Vec<Type<'_>>)> {
    let mut reader = Reader::new(text)?;
    let generics = reader.generics()?;
    let mut supers = Vec::new();
    while reader.at < text.len() {
        supers.push(reader.ty()?);
    }
    Some((generics, supers))
}

pub(super) fn valid(text: &str, is_method: bool) -> bool {
    match is_method {
        true => method(text).is_some(),
        false => field(text).is_some(),
    }
}

pub(super) fn valid_class(text: &str) -> bool {
    class(text).is_some()
}
