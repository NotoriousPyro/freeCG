// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! TCP transport, on loopback or with TLS.
//! Requests carry a random bearer token. The server stores only its digest.
use super::{open_store, serve, TeamStore, MAX_INPUT};
use freecg_tls::{
    rustls::{self, ServerConnection},
    Identity, Stream, Timed,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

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

const REJECTED: &str = "{\"error\":\"request rejected\"}\n";
/// The question of `freecg-server health`. It takes no turn and no token.
const HEALTH: &[u8] = b"health\n";
/// For one request to arrive, the first together with the TLS handshake.
const ARRIVAL: Duration = Duration::from_secs(10);
/// For one answer to be taken.
const REPLY: Duration = Duration::from_secs(30);
const REQUESTS: usize = 256;

type Client = BufReader<Stream<ServerConnection>>;

fn reply(client: &mut Client, line: &str) -> io::Result<()> {
    let stream = client.get_mut();
    stream.limit(REPLY);
    stream.write_all(line.as_bytes())?;
    stream.flush()
}

/// The next line, or none if the client is gone, too slow or sends too much.
fn frame(client: &mut Client) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    client
        .take(MAX_INPUT + 1)
        .read_until(b'\n', &mut line)
        .ok()?;
    if line.len() as u64 > MAX_INPUT {
        let _ = reply(client, REJECTED);
        return None;
    }
    line.ends_with(b"\n").then_some(line)
}

/// Complete the handshake and read the first request. This happens before a
/// connection gets a turn, so one that stays silent does not take one.
fn greet(socket: TcpStream, identity: Option<&Identity>) -> Option<(Client, Vec<u8>)> {
    socket.set_nodelay(true).ok()?;
    let near = socket.peer_addr().ok()?.ip().is_loopback();
    let socket = Timed::new(socket, ARRIVAL);
    let stream = match identity {
        None => Stream::Plain(socket),
        Some(identity) => {
            let connection = ServerConnection::new(identity.config()).ok()?;
            match Stream::tls(connection, socket) {
                Ok(stream) => stream,
                Err(e) => {
                    // Not the clients that only left, and no health check.
                    if !near && e.get_ref().is_some_and(|e| e.is::<rustls::Error>()) {
                        eprintln!("closed a connection: TLS: {e}");
                    }
                    return None;
                }
            }
        }
    };
    let mut client = BufReader::new(stream);
    let first = frame(&mut client)?;
    if first == HEALTH {
        let _ = reply(&mut client, "{\"ok\":true}\n");
        return None;
    }
    Some((client, first))
}

fn connection(mut client: Client, first: Vec<u8>, store: TeamStore) {
    let mut store = Some(store);
    let mut line = first;
    for left in (0..REQUESTS).rev() {
        let answer = match process(&line, &mut store) {
            Ok(answer) => answer + "\n",
            Err(e) => {
                eprintln!("rejected {}", reason(&*e));
                let _ = reply(&mut client, REJECTED);
                return;
            }
        };
        if reply(&mut client, &answer).is_err() || left == 0 {
            return;
        }
        client.get_mut().limit(ARRIVAL);
        match frame(&mut client) {
            Some(next) => line = next,
            None => return,
        }
    }
}

/// Connections that are served at the same time, unless FREECG_CONNECTIONS
/// says otherwise. Each has a thread. Those to PostgreSQL are shared.
const OPEN: usize = 32;
const MOST: usize = 256;
/// Connections that may arrive or wait beyond those, and how long one waits.
const WAITING: usize = 32;
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Turns {
    /// All connections, served or not.
    present: usize,
    open: usize,
    /// In order of arrival.
    waiting: BTreeSet<u64>,
    next: u64,
}

struct Gate {
    turns: Mutex<Turns>,
    changed: Condvar,
    limit: usize,
    patience: Duration,
}

/// A connection that was accepted. It is counted until this is dropped.
struct Arrival {
    gate: Arc<Gate>,
    ticket: u64,
}
impl Drop for Arrival {
    fn drop(&mut self) {
        self.gate.turns().present -= 1;
    }
}

struct Slot<'a>(&'a Gate);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.turns().open -= 1;
        self.0.changed.notify_all();
    }
}

impl Gate {
    fn turns(&self) -> MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for this connection, or none if there are too many.
    fn arrive(self: &Arc<Self>) -> Option<Arrival> {
        let mut turns = self.turns();
        if turns.present >= self.limit + WAITING {
            return None;
        }
        turns.present += 1;
        turns.next += 1;
        Some(Arrival {
            gate: self.clone(),
            ticket: turns.next,
        })
    }
}

impl Arrival {
    /// Wait for a turn. Those that arrived earlier and are ready go first.
    fn enter(&self) -> Option<Slot<'_>> {
        let gate = &*self.gate;
        let mut turns = gate.turns();
        turns.waiting.insert(self.ticket);
        let blocked =
            |t: &mut Turns| t.open >= gate.limit || t.waiting.first() != Some(&self.ticket);
        let (mut turns, wait) = gate
            .changed
            .wait_timeout_while(turns, gate.patience, blocked)
            .unwrap_or_else(PoisonError::into_inner);
        turns.waiting.remove(&self.ticket);
        let entered = !wait.timed_out();
        turns.open += usize::from(entered);
        drop(turns);
        // The next one may find another free slot.
        gate.changed.notify_all();
        entered.then(|| Slot(gate))
    }
}

/// `PORT` on 127.0.0.1, or `ADDRESS:PORT`.
fn address(text: &str) -> Result<SocketAddr> {
    match text.parse::<u16>() {
        Ok(port) => Ok((Ipv4Addr::LOCALHOST, port).into()),
        Err(_) => Ok(text
            .parse()
            .map_err(|_| "the address is PORT or IP:PORT, such as 7000 or 0.0.0.0:7000")?),
    }
}

/// Whether this address may be opened with this certificate and key.
fn identity(
    address: &SocketAddr,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
) -> Result<Option<Identity>> {
    match (certificate, key) {
        (Some(certificate), Some(key)) => Ok(Some(Identity::load(certificate, key)?)),
        (None, None) if address.ip().is_loopback() => Ok(None),
        (None, None) => Err("an address that other machines can reach needs TLS. \
             Set FREECG_TLS_CERT and FREECG_TLS_KEY to PEM files"
            .into()),
        _ => Err("set both FREECG_TLS_CERT and FREECG_TLS_KEY".into()),
    }
}

fn limit(text: Option<String>) -> Result<usize> {
    let Some(text) = text else { return Ok(OPEN) };
    let limit = text.parse().ok().filter(|n| (1..=MOST).contains(n));
    Ok(limit.ok_or_else(|| format!("FREECG_CONNECTIONS is a number from 1 to {MOST}"))?)
}

pub(super) fn listen(text: &str) -> Result<()> {
    let address = address(text)?;
    let file = |name| std::env::var_os(name).map(PathBuf::from);
    let identity = identity(&address, file("FREECG_TLS_CERT"), file("FREECG_TLS_KEY"))?;
    let identity = Arc::new(identity);
    let limit = limit(std::env::var("FREECG_CONNECTIONS").ok())?;
    let store = open_store()?;
    let listener = TcpListener::bind(address)?;
    println!("{}", listener.local_addr()?.port());
    io::stdout().flush()?;
    accept(
        listener.incoming(),
        limit,
        PATIENCE,
        move |socket| greet(socket, (*identity).as_ref()),
        move |(client, first)| connection(client, first, store.clone()),
    );
    Ok(())
}

/// Ask a server on this machine if it answers, for a health check. With TLS it
/// answers with an alert, which is enough and needs no certificate.
pub(super) fn health(text: &str) -> Result<()> {
    let mut address = address(text)?;
    if address.ip().is_unspecified() {
        address.set_ip(Ipv4Addr::LOCALHOST.into());
    }
    let time = Duration::from_secs(3);
    let mut socket = Timed::new(TcpStream::connect_timeout(&address, time)?, time);
    socket.write_all(HEALTH)?;
    socket.read_exact(&mut [0])?;
    Ok(())
}

/// Serve a number of connections at a time. Some more wait for a moment, and
/// the others are closed. One that cannot be accepted, for example without a
/// free file descriptor, must not end the service for everybody.
fn accept<T>(
    incoming: impl Iterator<Item = io::Result<TcpStream>>,
    limit: usize,
    patience: Duration,
    greet: impl Fn(TcpStream) -> Option<T> + Clone + Send + 'static,
    handle: impl Fn(T) + Clone + Send + 'static,
) {
    let gate = Arc::new(Gate {
        turns: Mutex::default(),
        changed: Condvar::new(),
        limit,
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
        let Some(arrival) = gate.arrive() else {
            eprintln!("closed a connection: there are {}", limit + WAITING);
            continue;
        };
        let (greet, handle) = (greet.clone(), handle.clone());
        // Without a thread the connection is closed and its place is free again.
        let _ = std::thread::Builder::new().spawn(move || {
            let Some(client) = greet(socket) else { return };
            match arrival.enter() {
                Some(_slot) => handle(client),
                None => eprintln!("closed a connection: {limit} stayed open"),
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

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
        accept(incoming, OPEN, PATIENCE, Some, move |socket: TcpStream| {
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
            let handle = move |mut socket: TcpStream| {
                sent.send(socket.peer_addr().unwrap().port()).unwrap();
                let _ = io::copy(&mut socket, &mut io::sink());
            };
            accept(listener.incoming(), OPEN, patience, Some, handle);
        });
        // One after the other, so that each has taken its place.
        let connect = |_| {
            let client = TcpStream::connect(address).unwrap();
            std::thread::sleep(Duration::from_millis(10));
            client
        };
        ((0..clients).map(connect).collect(), served)
    }

    fn port(client: &TcpStream) -> u16 {
        client.local_addr().unwrap().port()
    }

    fn closed(mut client: &TcpStream) -> bool {
        client
            .set_read_timeout(Some(Duration::from_secs(20)))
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
        // On a slow machine the crowd alone takes more than two seconds.
        let (clients, served) = crowd(Duration::from_secs(6), OPEN + WAITING + 1);
        // One too many is closed at once, and the rest when their time is over.
        let started = Instant::now();
        assert!(closed(&clients[OPEN + WAITING]));
        assert!(started.elapsed() < Duration::from_secs(3));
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

    #[test]
    fn other_addresses_need_a_certificate() {
        let check = |text: &str| identity(&address(text).unwrap(), None, None).map(|i| i.is_some());
        assert!(!check("7000").unwrap());
        assert!(!check("127.0.0.1:7000").unwrap());
        assert!(!check("[::1]:7000").unwrap());
        for open in [
            "0.0.0.0:7000",
            "[::]:7000",
            "192.0.2.1:7000",
            "[::ffff:127.0.0.1]:7000",
        ] {
            assert!(check(open)
                .unwrap_err()
                .to_string()
                .contains("FREECG_TLS_CERT"));
        }
        let half = identity(&address("7000").unwrap(), Some("cert.pem".into()), None);
        assert!(half.is_err());
        assert!(address("example.org:7000").is_err());
    }

    #[test]
    fn the_number_of_connections_is_bounded() {
        assert_eq!(limit(None).unwrap(), OPEN);
        assert_eq!(limit(Some("64".into())).unwrap(), 64);
        for wrong in ["0", "257", "many", ""] {
            assert!(limit(Some(wrong.into())).is_err());
        }
    }
}
