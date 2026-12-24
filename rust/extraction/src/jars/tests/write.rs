// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
//! Writes invented class files and jars, for tests here and of checkouts.

pub struct Method {
    pub name: &'static str,
    /// Types without type parameters.
    pub plain: &'static str,
    pub generic: Option<&'static str>,
    pub flags: u16,
    /// Name of the first local variable.
    pub first: Option<&'static str>,
}

/// A public method.
pub fn method(name: &'static str, plain: &'static str) -> Method {
    Method {
        name,
        plain,
        generic: None,
        flags: 1,
        first: None,
    }
}

pub struct Class {
    pub name: &'static str,
    pub base: &'static str,
    pub generic: Option<&'static str>,
    pub flags: u16,
    pub methods: Vec<Method>,
    /// The kind that Kotlin notes.
    pub kotlin: Option<u32>,
}

/// A public class.
pub fn class(name: &'static str, methods: Vec<Method>) -> Class {
    Class {
        name,
        base: "java/lang/Object",
        generic: None,
        flags: 0x21,
        methods,
        kotlin: None,
    }
}

#[derive(Default)]
struct Pool(Vec<u8>, u16);

impl Pool {
    fn add(&mut self, bytes: &[u8]) -> [u8; 2] {
        self.0.extend(bytes);
        self.1 += 1;
        self.1.to_be_bytes()
    }

    fn text(&mut self, text: &str) -> [u8; 2] {
        let len = (text.len() as u16).to_be_bytes();
        self.add(&[&[1], &len[..], text.as_bytes()].concat())
    }

    fn class(&mut self, name: &str) -> [u8; 2] {
        let at = self.text(name);
        self.add(&[7, at[0], at[1]])
    }

    fn attribute(&mut self, name: &str, data: &[u8]) -> Vec<u8> {
        let name = self.text(name);
        [&name[..], &(data.len() as u32).to_be_bytes(), data].concat()
    }

    fn generic(&mut self, text: Option<&str>) -> Vec<u8> {
        let Some(text) = text else {
            return Vec::new();
        };
        let at = self.text(text);
        self.attribute("Signature", &at)
    }
}

impl Class {
    pub fn bytes(&self) -> Vec<u8> {
        let mut pool = Pool::default();
        let mut body = self.flags.to_be_bytes().to_vec();
        body.extend(pool.class(self.name));
        body.extend(pool.class(self.base));
        // No interfaces and no fields.
        body.extend([0; 4]);
        body.extend((self.methods.len() as u16).to_be_bytes());
        for method in &self.methods {
            body.extend(method.flags.to_be_bytes());
            body.extend(pool.text(method.name));
            body.extend(pool.text(method.plain));
            let mut count = u16::from(method.generic.is_some());
            let mut all = pool.generic(method.generic);
            if let Some(first) = method.first {
                let (name, ty) = (pool.text(first), pool.text("I"));
                let table = [&[0, 1, 0, 0, 0, 0][..], &name, &ty, &[0, 0]].concat();
                let table = pool.attribute("LocalVariableTable", &table);
                let code = [&[0; 10][..], &[0, 1], &table].concat();
                all.extend(pool.attribute("Code", &code));
                count += 1;
            }
            body.extend(count.to_be_bytes());
            body.extend(all);
        }
        let mut count = u16::from(self.generic.is_some());
        let mut all = pool.generic(self.generic);
        if let Some(kind) = self.kotlin {
            let (ty, name) = (pool.text("Lkotlin/Metadata;"), pool.text("k"));
            let kind = pool.add(&[&[3][..], &kind.to_be_bytes()].concat());
            let note = [&[0, 1][..], &ty, &[0, 1], &name, b"I", &kind].concat();
            all.extend(pool.attribute("RuntimeVisibleAnnotations", &note));
            count += 1;
        }
        body.extend(count.to_be_bytes());
        body.extend(all);
        let head = [0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61];
        [&head[..], &(pool.1 + 1).to_be_bytes(), &pool.0, &body].concat()
    }
}

/// A jar that holds these files as they are.
pub fn jar(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let at = (out.len() as u32).to_le_bytes();
        let size = (data.len() as u32).to_le_bytes();
        let long = (name.len() as u16).to_le_bytes();
        let shared = [&[0; 12][..], &size, &size, &long, &[0, 0]].concat();
        out.extend([b"PK\x03\x04\x0a\0", &shared[..], name.as_bytes(), data].concat());
        let rest = [&[0; 10][..], &at].concat();
        list.extend(
            [
                b"PK\x01\x02\x0a\0\x0a\0",
                &shared[..],
                &rest,
                name.as_bytes(),
            ]
            .concat(),
        );
    }
    let count = (files.len() as u16).to_le_bytes();
    let (size, start) = (list.len() as u32, out.len() as u32);
    out.extend(list);
    out.extend([b"PK\x05\x06\0\0\0\0", &count[..], &count].concat());
    out.extend([&size.to_le_bytes()[..], &start.to_le_bytes(), &[0, 0]].concat());
    out
}

pub fn jar_of(classes: &[Class]) -> Vec<u8> {
    let file = |class: &Class| (format!("{}.class", class.name), class.bytes());
    jar(&classes.iter().map(file).collect::<Vec<_>>())
}
