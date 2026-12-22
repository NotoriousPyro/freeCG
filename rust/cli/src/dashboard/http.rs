// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The small part of HTTP/1.1 that the page needs: one GET per connection.
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const HEAD: u64 = 16 * 1024;
const WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub struct Request {
    pub path: String,
    pub host: String,
    pub token: String,
    query: HashMap<String, String>,
}

impl Request {
    pub fn get(&self, name: &str) -> &str {
        self.query.get(name).map_or("", String::as_str)
    }
}

pub struct Reply {
    status: u16,
    kind: &'static str,
    body: String,
}

impl Reply {
    pub fn text(kind: &'static str, body: String) -> Self {
        Self {
            status: 200,
            kind,
            body,
        }
    }

    pub fn json(value: Value) -> Self {
        Self::text("application/json", value.to_string())
    }

    pub fn error(status: u16, message: &str) -> Self {
        Self {
            status,
            ..Self::json(json!({ "error": message }))
        }
    }

    fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        let reason = if self.status == 200 { "OK" } else { "Error" };
        write!(
            out,
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}; charset=utf-8\r\nContent-Length: {}\r\n\
            Connection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
            Referrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
            Content-Security-Policy: default-src 'none'; script-src 'self'; connect-src 'self'; \
            img-src 'self'; style-src 'self' 'unsafe-inline'; base-uri 'none'; form-action 'none'; \
            frame-ancestors 'none'\r\n\r\n{}",
            self.status,
            self.kind,
            self.body.len(),
            self.body
        )?;
        out.flush()
    }
}

/// `None` for a malformed escape or text that is not UTF-8.
fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => {
                let digit = |b: Option<u8>| (b? as char).to_digit(16);
                (digit(bytes.next())? * 16 + digit(bytes.next())?) as u8
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

fn parse(head: &str) -> Result<Request, Reply> {
    let bad = || Reply::error(400, "bad request");
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return Err(bad());
    };
    if method != "GET" {
        return Err(Reply::error(405, "only GET is supported"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut request = Request {
        path: path.into(),
        ..Request::default()
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (
            decode(name).ok_or_else(bad)?,
            decode(value).ok_or_else(bad)?,
        );
        request.query.insert(name, value);
    }
    let mut hosts = 0;
    for line in lines.filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        if name.eq_ignore_ascii_case("host") {
            hosts += 1;
            request.host = value.trim().to_ascii_lowercase();
        } else if name.eq_ignore_ascii_case("x-freecg-token") {
            request.token = value.trim().into();
        }
    }
    if hosts != 1 {
        return Err(bad());
    }
    Ok(request)
}

fn read(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buffer = [0; 2048];
    let started = std::time::Instant::now();
    loop {
        let n = stream.read(&mut buffer).ok()?;
        head.extend_from_slice(&buffer[..n]);
        if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(end);
            return String::from_utf8(head).ok();
        }
        if n == 0 || head.len() as u64 > HEAD || started.elapsed() > WAIT {
            return None;
        }
    }
}

pub fn handle(mut stream: TcpStream, answer: impl FnOnce(&Request) -> Reply) {
    let limits = stream
        .set_read_timeout(Some(WAIT))
        .and_then(|()| stream.set_write_timeout(Some(WAIT)));
    // Browsers open spare connections and send nothing.
    let Some(head) = limits.ok().and_then(|()| read(&mut stream)) else {
        return;
    };
    let reply = match parse(&head) {
        Ok(request) => answer(&request),
        Err(reply) => reply,
    };
    let _ = reply.write(&mut stream);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_requests() {
        let ok = parse("GET /api/search?q=a%2Bb+c%C3%A9&kind= HTTP/1.1\r\nHost: LocalHost:1\r\nX-FreeCG-Token: t")
            .unwrap_or_default();
        assert_eq!(
            (
                ok.path.as_str(),
                ok.get("q"),
                ok.host.as_str(),
                ok.token.as_str()
            ),
            ("/api/search", "a+b cé", "localhost:1", "t")
        );
        for (head, status) in [
            ("POST / HTTP/1.1\r\nHost: a", 405),
            ("GET / HTTP/1.1", 400),
            ("GET / HTTP/1.1\r\nHost: a\r\nHost: b", 400),
            ("GET /?q=%zz HTTP/1.1\r\nHost: a", 400),
            ("GET /?q=%ff HTTP/1.1\r\nHost: a", 400),
            ("GET /", 400),
        ] {
            assert_eq!(parse(head).err().map(|r| r.status), Some(status), "{head}");
        }
    }
}
