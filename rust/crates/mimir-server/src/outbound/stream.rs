// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One connection out, plain or over TLS. It can start plain and turn to
//! TLS part way, as mail servers want (STARTTLS).

use std::io;
use std::task::{Context, Waker};
use std::time::Duration;

use kinetio::io::PollStream;
use kinetio::net::TcpStream;
use kinetio_http_tls::rustls::{self, CertificateError};
use kinetio_http_tls::{ClientConfig, Connection};

use super::Error;

/// What is read at a time: one full TLS record.
const PIECE: usize = 17 * 1024;

/// What is sealed and sent at a time, so a large body is never held twice.
const SEND: usize = 64 * 1024;

/// How long a goodbye may take.
const GOODBYE: Duration = Duration::from_secs(1);

/// A connection out. Its waits have no bound of their own: callers put
/// theirs around them, and drop the stream when one runs out.
pub struct Stream {
    tcp: TcpStream,
    tls: Option<Box<Connection>>,
    sealed: Vec<u8>,
}

impl Stream {
    pub fn plain(tcp: TcpStream) -> Stream {
        Stream {
            tcp,
            tls: None,
            sealed: Vec::new(),
        }
    }

    /// Turns the connection to TLS, with a certificate that names `host`.
    pub async fn secure(&mut self, config: &ClientConfig, host: &str) -> Result<(), Error> {
        let tls = Connection::client(config, host).map_err(|e| Error::Tls(e.to_string()))?;
        self.tls = Some(Box::new(tls));
        loop {
            self.flush().await.map_err(Error::Io)?;
            let Some(tls) = self.tls.as_ref() else {
                return Err(Error::Protocol);
            };
            if !tls.is_handshaking() {
                return Ok(());
            }
            if self.fetch().await.map_err(|e| in_words(e, host))? == 0 {
                return Err(Error::Tls("EOF".into()));
            }
        }
    }

    /// Reads what has arrived, adding it to `out`. Zero means the other
    /// side has finished.
    pub async fn read(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        if self.tls.is_none() {
            return fill(&self.tcp, out).await;
        }
        loop {
            if let Some(tls) = self.tls.as_mut() {
                let open = tls.plaintext();
                if !open.is_empty() {
                    let n = open.len();
                    out.append(open);
                    return Ok(n);
                }
                if tls.peer_closed() {
                    return Ok(0);
                }
            }
            let n = self.fetch().await?;
            self.flush().await?;
            if n == 0 {
                return Ok(0);
            }
        }
    }

    /// Sends all of `data`.
    pub async fn write_all(&mut self, data: Vec<u8>) -> io::Result<()> {
        if self.tls.is_none() {
            return self.tcp.write_all(data).await.0;
        }
        for piece in data.chunks(SEND) {
            let sent = self.tls.as_mut().is_some_and(|tls| tls.write(piece));
            if !sent {
                return Err(io::ErrorKind::NotConnected.into());
            }
            self.flush().await?;
        }
        Ok(())
    }

    /// Whether an idle connection can carry another request, found without
    /// waiting: it can't once the other side has closed it, or said
    /// something nobody asked for.
    pub fn is_quiet(&self) -> bool {
        let mut byte = [0];
        let mut cx = Context::from_waker(Waker::noop());
        PollStream::new(Lent(&self.tcp))
            .poll_read(&mut cx, &mut byte)
            .is_pending()
    }

    /// Says goodbye, so the other side can tell an end from a break.
    pub async fn close(mut self) {
        if let Some(tls) = self.tls.as_mut() {
            tls.send_close_notify();
            let _ = kinetio::time::timeout(GOODBYE, self.flush()).await;
        }
    }

    /// Reads sealed bytes and opens them.
    async fn fetch(&mut self) -> io::Result<usize> {
        self.sealed.clear();
        let n = fill(&self.tcp, &mut self.sealed).await?;
        let Some(tls) = self.tls.as_mut() else {
            return Ok(n);
        };
        if let Err(why) = tls.read_tls(&self.sealed) {
            // The other side is told why, then the connection is done.
            let _ = kinetio::time::timeout(GOODBYE, self.flush()).await;
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        Ok(n)
    }

    /// Sends what TLS has to say.
    async fn flush(&mut self) -> io::Result<()> {
        let Some(tls) = self.tls.as_mut() else {
            return Ok(());
        };
        let out = std::mem::take(tls.outgoing());
        if out.is_empty() {
            return Ok(());
        }
        let (sent, mut out) = self.tcp.write_all(out).await;
        out.clear();
        if let Some(tls) = self.tls.as_mut() {
            *tls.outgoing() = out;
        }
        sent
    }
}

/// A socket lent for one look at it.
struct Lent<'a>(&'a TcpStream);

#[cfg(unix)]
impl std::os::fd::AsRawFd for Lent<'_> {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsRawFd::as_raw_fd(self.0)
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsRawSocket for Lent<'_> {
    fn as_raw_socket(&self) -> std::os::windows::io::RawSocket {
        std::os::windows::io::AsRawSocket::as_raw_socket(self.0)
    }
}

async fn fill(tcp: &TcpStream, out: &mut Vec<u8>) -> io::Result<usize> {
    let mut buf = std::mem::take(out);
    if buf.capacity() - buf.len() < PIECE {
        buf.reserve(PIECE);
    }
    let (read, buf) = tcp.read(buf).await;
    *out = buf;
    read
}

/// A failed handshake in the words Go's crypto/tls and crypto/x509 use for
/// the usual ones.
fn in_words(e: io::Error, host: &str) -> Error {
    let Some(why) = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    else {
        return Error::Io(e);
    };
    let bad = |what: &str| Error::Tls(format!("tls: failed to verify certificate: x509: {what}"));
    match why {
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            bad("certificate signed by unknown authority")
        }
        rustls::Error::InvalidCertificate(
            CertificateError::Expired
            | CertificateError::ExpiredContext { .. }
            | CertificateError::NotValidYet
            | CertificateError::NotValidYetContext { .. },
        ) => bad("certificate has expired or is not yet valid"),
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        ) => bad(&format!("certificate is not valid for {host}")),
        rustls::Error::InvalidMessage(_) => {
            Error::Tls("tls: first record does not look like a TLS handshake".into())
        }
        why => Error::Tls(format!("tls: {why}")),
    }
}
