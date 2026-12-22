// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Local TCP transport. Remote deployments must use a protected tunnel.
//! Requests carry a random bearer token. The server stores only its digest.
use super::{open_store, serve, PgStore, MAX_INPUT};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    token: String,
    request: serde_json::Value,
}

fn principal(token: &str) -> Result<String> {
    if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("denied".into());
    }
    let digest = format!("{:x}", Sha256::digest(token.as_bytes()));
    let path = std::env::var_os("FREECG_TOKENS").ok_or("denied")?;
    let mut identities: BTreeMap<String, String> = serde_json::from_slice(&std::fs::read(path)?)?;
    Ok(identities.remove(&digest).ok_or("denied")?)
}

fn process(input: &[u8], store: &mut Option<PgStore>) -> Result<String> {
    let frame: Frame = serde_json::from_slice(input)?;
    let id = principal(&frame.token).map_err(|e| format!("unknown token: {}", reason(&*e)))?;
    let encoded = serde_json::to_vec(&frame.request)?;
    let result = serve(&encoded, store, id.clone())
        .map_err(|e| format!("{:?} for {id:?}: {}", operation(&frame), reason(&*e)))?;
    if principal(&frame.token)? != id {
        return Err("denied".into());
    }
    Ok(result)
}

fn operation(frame: &Frame) -> &str {
    let name = frame.request["op"].as_str().unwrap_or("no operation");
    name.get(..20).unwrap_or(name)
}

/// Why a request failed, for the operator. The client is not told. Parser and
/// file errors can quote their input, so only their kind is given.
fn reason(error: &(dyn std::error::Error + 'static)) -> String {
    if error.is::<serde_json::Error>() {
        return "malformed JSON".into();
    }
    match error.downcast_ref::<io::Error>() {
        Some(e) => format!("file: {}", e.kind()),
        None => error.to_string(),
    }
}

fn connection(socket: TcpStream, store: PgStore) -> Result<()> {
    let mut store = Some(store);
    socket.set_nodelay(true)?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut input = BufReader::new(socket);
    for _ in 0..256 {
        let until = Instant::now() + Duration::from_secs(10);
        let mut line = Vec::new();
        loop {
            let remaining = until
                .checked_duration_since(Instant::now())
                .ok_or("timeout")?;
            input.get_ref().set_read_timeout(Some(remaining))?;
            let buf = input.fill_buf()?;
            if buf.is_empty() {
                return Ok(());
            }
            let n = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1);
            if line.len() + n > MAX_INPUT as usize {
                writeln!(input.get_mut(), r#"{{"error":"request rejected"}}"#)?;
                return Ok(());
            }
            line.extend_from_slice(&buf[..n]);
            input.consume(n);
            if line.ends_with(b"\n") {
                break;
            }
        }
        match process(&line, &mut store) {
            Ok(reply) => writeln!(input.get_mut(), "{reply}")?,
            Err(e) => {
                eprintln!("rejected {}", reason(&*e));
                writeln!(input.get_mut(), r#"{{"error":"request rejected"}}"#)?;
                break;
            }
        }
    }
    Ok(())
}

struct Slot(Arc<AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn listen(port: &str) -> Result<()> {
    let store = open_store()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.parse::<u16>()?))?;
    println!("{}", listener.local_addr()?.port());
    io::stdout().flush()?;
    accept(listener.incoming(), move |socket| {
        let _ = connection(socket, store.clone());
    });
    Ok(())
}

/// Serve up to eight connections at a time and close the others. One that
/// cannot be accepted, for example without a free file descriptor, must not end
/// the service for everybody.
fn accept(
    incoming: impl Iterator<Item = io::Result<TcpStream>>,
    handle: impl Fn(TcpStream) + Clone + Send + 'static,
) {
    let active = Arc::new(AtomicUsize::new(0));
    for socket in incoming {
        let socket = match socket {
            Ok(socket) => socket,
            Err(e) => {
                eprintln!("could not accept a connection: {}", e.kind());
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 8).then_some(n + 1)
            })
            .is_err()
        {
            eprintln!("closed a connection: eight are open");
            continue;
        }
        let slot = Slot(active.clone());
        let handle = handle.clone();
        // Without a thread the connection is closed and its slot is free again.
        let _ = std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            handle(socket);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_logged_reason_never_quotes_the_request() {
        let secret = "5".repeat(64);
        for input in [
            format!(r#"{{"token":"{secret}","{secret}":1}}"#),
            format!(r#"{{"token":"{secret}","request":{{"op":"list"}}}}"#),
        ] {
            let error = process(input.as_bytes(), &mut None).unwrap_err();
            assert!(!reason(&*error).contains(&secret));
        }
    }

    #[test]
    fn a_failed_accept_does_not_end_the_service() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let failed = Err(io::Error::other("too many open files"));
        let (sent, served) = mpsc::channel();
        accept([failed, Ok(listener.accept().unwrap().0)].into_iter(), {
            move |socket| sent.send(socket.peer_addr().unwrap()).unwrap()
        });
        let peer = served.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
    }
}
