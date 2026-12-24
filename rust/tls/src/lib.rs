// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! TLS for the team server, its clients and connections to PostgreSQL.
//! A client always checks the certificate and the name. No setting turns that off.
pub use rustls;
use rustls::{
    client::ClientConfig,
    crypto::{ring, CryptoProvider},
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    server::ServerConfig,
    ConnectionCommon, RootCertStore, SideData, StreamOwned,
};
use std::{
    fs,
    io::{self, Read, Write},
    net::TcpStream,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// rustls deprecates `ring` because it has no key exchange that resists quantum
/// computers. Its replacement, aws-lc-rs, brings a large C library with code
/// from OpenSSL. This is the only place that chooses.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// Trust the authorities in this PEM file and no others, or without a file
/// those of the operating system.
pub fn client(authorities: Option<&Path>) -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    match authorities {
        Some(file) => {
            let wrong = "the file with the certificate authority is not readable PEM";
            for certificate in CertificateDer::pem_file_iter(file).map_err(|_| wrong)? {
                roots
                    .add(certificate.map_err(|_| wrong)?)
                    .map_err(|_| wrong)?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    if roots.is_empty() {
        return Err("no trusted certificate authority was found".into());
    }
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Certificate and key of a server. The files are read again for every
/// connection, so a renewed certificate needs no restart.
pub struct Identity {
    certificate: PathBuf,
    key: PathBuf,
    /// What was read last, and the last pair that could be used.
    current: Mutex<(Pem, Arc<ServerConfig>)>,
}

type Pem = Option<(Vec<u8>, Vec<u8>)>;

impl Identity {
    pub fn load(certificate: PathBuf, key: PathBuf) -> Result<Self, String> {
        let pem = read(&certificate, &key);
        let config = server(&pem)?;
        Ok(Self {
            certificate,
            key,
            current: Mutex::new((pem, config)),
        })
    }

    /// The current pair. Files that cannot be used change nothing, and are
    /// reported once.
    pub fn config(&self) -> Arc<ServerConfig> {
        let pem = read(&self.certificate, &self.key);
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if pem != current.0 {
            match server(&pem) {
                Ok(config) => current.1 = config,
                Err(e) => eprintln!("the previous certificate stays in use: {e}"),
            }
            current.0 = pem;
        }
        current.1.clone()
    }
}

fn read(certificate: &Path, key: &Path) -> Pem {
    Some((fs::read(certificate).ok()?, fs::read(key).ok()?))
}

/// Errors never quote the files.
fn server(pem: &Pem) -> Result<Arc<ServerConfig>, String> {
    let (certificate, key) = pem
        .as_ref()
        .ok_or("the certificate or its key cannot be read")?;
    let chain: Vec<_> = CertificateDer::pem_slice_iter(certificate)
        .collect::<Result<_, _>>()
        .map_err(|_| "the certificate is not PEM")?;
    let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| "the key is not PEM")?;
    let config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|_| "the certificate and the key cannot be used together")?;
    Ok(Arc::new(config))
}

/// A socket whose reads and writes end at a fixed time, however slowly the
/// other side sends.
pub struct Timed {
    socket: TcpStream,
    until: Instant,
}

impl Timed {
    pub fn new(socket: TcpStream, time: Duration) -> Self {
        let until = Instant::now() + time;
        Self { socket, until }
    }

    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left))
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(self.left()?)?;
        self.socket.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(self.left()?)?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A connection with or without TLS. `C` is the side of it.
pub enum Stream<C> {
    Plain(Timed),
    Tls(Box<StreamOwned<C, Timed>>),
}

impl<C, S> Stream<C>
where
    C: DerefMut + Deref<Target = ConnectionCommon<S>>,
    S: SideData,
{
    /// Complete the handshake. For a client this checks the certificate, so
    /// nothing was sent to a server that is not the right one.
    pub fn tls(mut connection: C, mut socket: Timed) -> io::Result<Self> {
        while connection.is_handshaking() {
            connection.complete_io(&mut socket)?;
        }
        Ok(Self::Tls(Box::new(StreamOwned::new(connection, socket))))
    }

    /// Everything until the next call has to happen in this time.
    pub fn limit(&mut self, time: Duration) {
        let socket = match self {
            Self::Plain(socket) => socket,
            Self::Tls(stream) => &mut stream.sock,
        };
        socket.until = Instant::now() + time;
    }
}

impl<C, S> Read for Stream<C>
where
    C: DerefMut + Deref<Target = ConnectionCommon<S>>,
    S: SideData,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl<C, S> Write for Stream<C>
where
    C: DerefMut + Deref<Target = ConnectionCommon<S>>,
    S: SideData,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(socket) => socket.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}
