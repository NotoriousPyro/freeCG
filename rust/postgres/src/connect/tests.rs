// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use freecg_tls::Identity;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::mpsc,
};

fn mode(text: &str) -> Result<SslMode, String> {
    // A file that does not exist is only read if TLS is used.
    Database::parse(text, None).map(|d| d.config.get_ssl_mode())
}

#[test]
fn only_this_machine_is_reached_without_tls() {
    for local in [
        "host=127.0.0.1",
        "host=localhost sslmode=prefer",
        "host=::1 sslmode=disable",
        "host=db.example hostaddr=127.0.0.1",
        "postgresql://u:p@127.0.0.1/x",
    ] {
        assert_eq!(mode(local), Ok(SslMode::Disable), "{local}");
    }
    for remote in [
        "host=db.example",
        "host=localhost,db.example",
        "host=127.0.0.1 hostaddr=10.0.0.1",
        "host=10.0.0.1 sslmode=prefer",
        "host=db.example sslmode=verify-full",
        "postgresql://u:p@db.example/x?sslmode=verify-ca",
        "host=127.0.0.1 sslmode=require",
    ] {
        assert_eq!(mode(remote), Ok(SslMode::Require), "{remote}");
    }
    assert!(mode("host=db.example sslmode=disable").is_err());
    let error = mode("host=db.example password=hunter2 sslmode=allow").unwrap_err();
    assert!(error.contains("sslmode") && !error.contains("hunter2"));
}

/// A server that speaks TLS as PostgreSQL does. Sends what came after the
/// handshake, or nothing if there was none.
fn database(name: &str, folder: &Path) -> (u16, PathBuf, mpsc::Receiver<Vec<u8>>) {
    let mut params = CertificateParams::new([]).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let authority = folder.join("ca.pem");
    fs::write(&authority, params.self_signed(&key).unwrap().pem()).unwrap();
    let issuer = Issuer::new(params, key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new([name.to_owned()]).unwrap();
    let leaf = leaf.signed_by(&key, &issuer).unwrap();
    fs::write(folder.join("cert.pem"), leaf.pem()).unwrap();
    fs::write(folder.join("key.pem"), key.serialize_pem()).unwrap();
    let identity = Identity::load(folder.join("cert.pem"), folder.join("key.pem")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sent, received) = mpsc::channel();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = freecg_tls::Timed::new(socket.unwrap(), Duration::from_secs(5));
            let mut question = [0; 8];
            socket.read_exact(&mut question).unwrap();
            socket.write_all(b"S").unwrap();
            let tls = freecg_tls::rustls::ServerConnection::new(identity.config()).unwrap();
            let mut start = vec![0; 512];
            let count = freecg_tls::Stream::tls(tls, socket).and_then(|mut s| s.read(&mut start));
            start.truncate(count.unwrap_or(0));
            sent.send(start).unwrap();
        }
    });
    (port, authority, received)
}

#[test]
fn nothing_is_sent_to_a_database_that_is_not_the_right_one() {
    let folder = std::env::temp_dir().join(format!("freecg-pg-tls-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let (port, authority, received) = database("db.example", &folder);
    let start = |host: &str, authority: Option<&Path>| {
        let text =
            format!("host={host} hostaddr=127.0.0.1 port={port} user=reader sslmode=require");
        // The server ends the connection, so it always fails.
        let error = Database::parse(&text, authority).unwrap().connect();
        assert!(error.is_err());
        String::from_utf8_lossy(&received.recv().unwrap()).into_owned()
    };
    assert!(start("db.example", Some(&authority)).contains("reader"));
    assert_eq!(start("other.example", Some(&authority)), "");
    assert_eq!(start("db.example", None), "");
    fs::remove_dir_all(folder).unwrap();
}
