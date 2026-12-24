// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `file:` URIs of Windows and Unix.
use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

/// Local path of a `file:` URI.
pub fn file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (host, raw) = rest.split_at(rest.find('/')?);
    let mut bytes = Vec::with_capacity(raw.len());
    let mut chars = raw.bytes();
    while let Some(b) = chars.next() {
        if b == b'%' {
            let hex = [chars.next()?, chars.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if cfg!(windows) && !host.is_empty() && host != "localhost" {
        return Some(format!("//{host}{path}").into());
    }
    if cfg!(windows) && path.as_bytes().get(2) == Some(&b':') {
        return Some(path[1..].into());
    }
    Some(path.into())
}

/// The `file:` URI of an absolute path.
pub fn of(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = match cfg!(windows) {
        true => text
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!("//{rest}"))
            .unwrap_or_else(|| text.trim_start_matches(r"\\?\").to_owned())
            .replace('\\', "/"),
        false => text.into_owned(),
    };
    let mut uri = String::from("file://");
    // A share of another machine has its host in front.
    let rest = match text.strip_prefix("//").filter(|_| cfg!(windows)) {
        Some(rest) => rest,
        None if text.starts_with('/') => &text,
        None => {
            uri.push('/');
            &text
        }
    };
    for b in rest.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(b as char)
            }
            _ => drop(write!(uri, "%{b:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris() {
        assert_eq!(file_uri("https://example.com/a"), None);
        assert_eq!(file_uri("file:///a%2"), None);
        assert_eq!(file_uri("file:///a%\u{e9}"), None);
        let expected = if cfg!(windows) {
            "C:/my dir"
        } else {
            "/C:/my dir"
        };
        assert_eq!(file_uri("file:///C%3A/my%20dir"), Some(expected.into()));
    }

    #[test]
    fn paths_and_uris_agree() {
        let (path, uri) = match cfg!(windows) {
            true => (
                "\\\\?\\F:\\my dir\\\u{e9}\u{65e5}#1.ts",
                "file:///F%3A/my%20dir/%C3%A9%E6%97%A5%231.ts",
            ),
            false => (
                "/my dir/\u{e9}\u{65e5}#1.ts",
                "file:///my%20dir/%C3%A9%E6%97%A5%231.ts",
            ),
        };
        assert_eq!(of(Path::new(path)), uri);
        let back = file_uri(uri).unwrap();
        assert_eq!(back, Path::new(path.trim_start_matches(r"\\?\")));
        if cfg!(windows) {
            let share = Path::new(r"\\?\UNC\host\a b\c.ts");
            assert_eq!(of(share), "file://host/a%20b/c.ts");
            assert_eq!(
                file_uri("file://host/a%20b/c.ts"),
                Some("//host/a b/c.ts".into())
            );
        }
    }
}
