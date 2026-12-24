// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! How to reach the database. One on another machine needs TLS with a
//! certificate that was checked, whatever libpq would accept.
use freecg_tls::rustls::{pki_types::ServerName, ClientConfig};
use postgres::{
    config::{Host, SslMode},
    tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream},
    Client, Config, Error, Socket,
};
use std::{
    future::Future,
    io,
    path::Path,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Settings of a connection. Without TLS they only lead to this machine.
#[derive(Clone)]
pub struct Database {
    config: Config,
    pub(crate) tls: Tls,
}

impl Database {
    /// A connection string. `verify-ca` and `verify-full` mean the same as
    /// `require`, which always checks the certificate and the name here.
    pub fn parse(text: &str, authorities: Option<&Path>) -> Result<Self, String> {
        let config = text.parse::<Config>().or_else(|e| {
            ["verify-full", "verify-ca"]
                .iter()
                .map(|mode| text.replace(&format!("sslmode={mode}"), "sslmode=require"))
                .find_map(|text| text.parse().ok())
                .ok_or(e)
        });
        Self::new(config.map_err(|e| crate::cause(&e))?, authorities)
    }

    /// Checks the authorities in this PEM file, or without it those of the
    /// system.
    pub fn new(mut config: Config, authorities: Option<&Path>) -> Result<Self, String> {
        let mode = match (local(&config), config.get_ssl_mode()) {
            (true, SslMode::Require) => SslMode::Require,
            (true, _) => SslMode::Disable,
            (false, SslMode::Disable) => {
                return Err(
                    "a database on another machine needs TLS, so sslmode=disable is refused".into(),
                )
            }
            (false, _) => SslMode::Require,
        };
        config.ssl_mode(mode);
        let trust = (mode == SslMode::Require)
            .then(|| freecg_tls::client(authorities))
            .transpose()?;
        let tls = Tls { trust, name: None };
        Ok(Self { config, tls })
    }

    /// Options and timeouts. Hosts and the TLS mode are fixed.
    pub fn limits(&mut self, options: &str, timeout: Duration) {
        self.config.options(options).connect_timeout(timeout);
    }

    pub fn connect(&self) -> Result<Client, Error> {
        self.config.connect(self.tls.clone())
    }

    pub(crate) fn into_parts(self) -> (Config, Tls) {
        (self.config, self.tls)
    }
}

/// True if every address is this machine. A numeric address goes before a name.
fn local(config: &Config) -> bool {
    let addresses = config.get_hostaddrs();
    if !addresses.is_empty() {
        return addresses.iter().all(|a| a.is_loopback());
    }
    config.get_hosts().iter().all(|host| match host {
        Host::Tcp(name) => {
            name == "localhost"
                || name
                    .parse()
                    .is_ok_and(|a: std::net::IpAddr| a.is_loopback())
        }
        #[cfg(unix)]
        Host::Unix(_) => true,
    })
}

#[derive(Clone)]
pub struct Tls {
    /// None if the connection has no TLS.
    trust: Option<Arc<ClientConfig>>,
    name: Option<ServerName<'static>>,
}

impl MakeTlsConnect<Socket> for Tls {
    type Stream = Encrypted;
    type TlsConnect = Tls;
    type Error = io::Error;

    fn make_tls_connect(&mut self, host: &str) -> io::Result<Tls> {
        let name = ServerName::try_from(host.to_owned()).ok();
        let trust = self.trust.clone();
        Ok(Tls { trust, name })
    }
}

impl TlsConnect<Socket> for Tls {
    type Stream = Encrypted;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Encrypted>> + Send>>;

    fn connect(self, socket: Socket) -> Self::Future {
        Box::pin(async move {
            let (Some(trust), Some(name)) = (self.trust, self.name) else {
                return Err(io::Error::other("the host has no name for TLS"));
            };
            let handshake = tokio_rustls::TlsConnector::from(trust).connect(name, socket);
            let stream = tokio::time::timeout(Duration::from_secs(5), handshake).await??;
            Ok(Encrypted(Box::new(stream)))
        })
    }
}

pub struct Encrypted(Box<tokio_rustls::client::TlsStream<Socket>>);

impl TlsStream for Encrypted {
    fn channel_binding(&self) -> ChannelBinding {
        ChannelBinding::none()
    }
}

impl AsyncRead for Encrypted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Encrypted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests;
