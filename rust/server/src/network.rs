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
    let id = principal(&frame.token)?;
    let encoded = serde_json::to_vec(&frame.request)?;
    let result = serve(&encoded, store, id.clone())?;
    if principal(&frame.token)? != id {
        return Err("denied".into());
    }
    Ok(result)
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
            Err(_) => {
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
    let active = Arc::new(AtomicUsize::new(0));
    for socket in listener.incoming() {
        let socket = socket?;
        if active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 8).then_some(n + 1)
            })
            .is_err()
        {
            continue;
        }
        let slot = Slot(active.clone());
        let db = store.clone();
        std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            let _ = connection(socket, db);
        })?;
    }
    Ok(())
}
