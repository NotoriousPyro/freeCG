// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Local TCP transport. Remote deployments must use a protected tunnel.
//! Requests carry a random bearer token. The server stores only its digest.
use super::{open_store, serve, TeamStore, MAX_INPUT};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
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

fn process(input: &[u8], store: &mut Option<TeamStore>) -> Result<String> {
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
pub(super) fn reason(error: &(dyn std::error::Error + 'static)) -> String {
    if error.is::<serde_json::Error>() {
        return "malformed JSON".into();
    }
    match error.downcast_ref::<io::Error>() {
        Some(e) => format!("file: {}", e.kind()),
        None => error.to_string(),
    }
}

fn connection(socket: TcpStream, store: TeamStore) -> Result<()> {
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

/// Connections that are served at the same time. Each uses at most one
/// connection to PostgreSQL.
const OPEN: usize = 8;
/// Connections that may wait for one of those to end, and for how long.
/// Waiting costs a thread and a socket. Nothing is read from it.
const WAITING: usize = 32;
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Turns {
    open: usize,
    /// In order of arrival.
    waiting: VecDeque<u64>,
    next: u64,
}

struct Gate {
    turns: Mutex<Turns>,
    changed: Condvar,
    patience: Duration,
}

struct Slot(Arc<Gate>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.turns().open -= 1;
        self.0.changed.notify_all();
    }
}

impl Gate {
    fn turns(&self) -> MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place in the queue, or none if that is full.
    fn arrive(&self) -> Option<u64> {
        let mut turns = self.turns();
        // Those that will be let in at once do not count as waiting.
        if turns.open + turns.waiting.len() >= OPEN + WAITING {
            return None;
        }
        let ticket = turns.next;
        turns.next += 1;
        turns.waiting.push_back(ticket);
        Some(ticket)
    }

    fn leave(&self, ticket: u64) {
        self.turns().waiting.retain(|t| *t != ticket);
        self.changed.notify_all();
    }

    fn enter(self: &Arc<Self>, ticket: u64) -> Option<Slot> {
        let blocked = |t: &mut Turns| t.open >= OPEN || t.waiting.front() != Some(&ticket);
        let (mut turns, wait) = self
            .changed
            .wait_timeout_while(self.turns(), self.patience, blocked)
            .unwrap_or_else(PoisonError::into_inner);
        if wait.timed_out() {
            drop(turns);
            self.leave(ticket);
            return None;
        }
        turns.waiting.pop_front();
        turns.open += 1;
        drop(turns);
        // The next one may find another free slot.
        self.changed.notify_all();
        Some(Slot(self.clone()))
    }
}

pub(super) fn listen(port: &str) -> Result<()> {
    let store = open_store()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.parse::<u16>()?))?;
    println!("{}", listener.local_addr()?.port());
    io::stdout().flush()?;
    accept(listener.incoming(), PATIENCE, move |socket| {
        let _ = connection(socket, store.clone());
    });
    Ok(())
}

/// Serve up to eight connections at a time. Some more wait for a moment, and
/// the others are closed. One that cannot be accepted, for example without a
/// free file descriptor, must not end the service for everybody.
fn accept(
    incoming: impl Iterator<Item = io::Result<TcpStream>>,
    patience: Duration,
    handle: impl Fn(TcpStream) + Clone + Send + 'static,
) {
    let gate = Arc::new(Gate {
        turns: Mutex::default(),
        changed: Condvar::new(),
        patience,
    });
    for socket in incoming {
        let socket = match socket {
            Ok(socket) => socket,
            Err(e) => {
                eprintln!("could not accept a connection: {}", e.kind());
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let Some(ticket) = gate.arrive() else {
            eprintln!("closed a connection: {OPEN} are open and {WAITING} wait");
            continue;
        };
        let (own, handle) = (gate.clone(), handle.clone());
        let started = std::thread::Builder::new().spawn(move || match own.enter(ticket) {
            Some(_slot) => handle(socket),
            None => eprintln!("closed a connection: {OPEN} stayed open"),
        });
        // Without a thread the connection is closed and its place is free again.
        if started.is_err() {
            gate.leave(ticket);
        }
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
        let incoming = [failed, Ok(listener.accept().unwrap().0)].into_iter();
        accept(incoming, PATIENCE, move |socket| {
            sent.send(socket.peer_addr().unwrap()).unwrap()
        });
        let peer = served.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
    }

    /// Start `accept` with this patience. Each connection is served until its
    /// client closes it. Returns clients that connected one after the other.
    fn crowd(patience: Duration, clients: usize) -> (Vec<TcpStream>, mpsc::Receiver<u16>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (sent, served) = mpsc::channel();
        std::thread::spawn(move || {
            accept(listener.incoming(), patience, move |mut socket| {
                sent.send(socket.peer_addr().unwrap().port()).unwrap();
                let _ = io::copy(&mut socket, &mut io::sink());
            });
        });
        let connect = |_| TcpStream::connect(address).unwrap();
        ((0..clients).map(connect).collect(), served)
    }

    fn port(client: &TcpStream) -> u16 {
        client.local_addr().unwrap().port()
    }

    fn closed(mut client: &TcpStream) -> bool {
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        match io::Read::read(&mut client, &mut [0]) {
            Ok(n) => n == 0,
            Err(e) => e.kind() == io::ErrorKind::ConnectionReset,
        }
    }

    #[test]
    fn a_connection_waits_for_its_turn() {
        let (clients, served) = crowd(Duration::from_secs(60), OPEN + 3);
        let next = || served.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut first: Vec<_> = (0..OPEN).map(|_| next()).collect();
        let mut expected: Vec<_> = clients[..OPEN].iter().map(port).collect();
        first.sort();
        expected.sort();
        assert_eq!(first, expected);
        assert!(served.recv_timeout(Duration::from_millis(50)).is_err());
        // Every client that leaves lets in the one that waited longest.
        for n in 0..3 {
            clients[n].shutdown(std::net::Shutdown::Both).unwrap();
            assert_eq!(next(), port(&clients[OPEN + n]));
        }
    }

    #[test]
    fn waiting_is_bounded_in_time_and_number() {
        let (clients, served) = crowd(Duration::from_secs(2), OPEN + WAITING + 1);
        // One too many is closed at once, and the rest when their time is over.
        let started = Instant::now();
        assert!(closed(&clients[OPEN + WAITING]));
        assert!(started.elapsed() < Duration::from_millis(1500));
        assert!(clients[OPEN..].iter().all(closed));
        assert_eq!(served.iter().take(OPEN).count(), OPEN);
        // Those that gave up leave no trace: a free slot is used again.
        let address = clients[0].peer_addr().unwrap();
        drop(clients);
        let late = TcpStream::connect(address).unwrap();
        assert_eq!(
            served.recv_timeout(Duration::from_secs(5)).unwrap(),
            port(&late)
        );
    }
}
