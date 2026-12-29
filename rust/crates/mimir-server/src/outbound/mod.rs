// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the server calls outside itself: webhooks, storage, web APIs, mail
//! and chat. One client for all of them, on kinetio, with a bound on every
//! wait and internal/netguard's rule: an address is judged after its name
//! is resolved, right before it is dialled, so a name can't point a
//! connection somewhere it was refused.

pub mod http;
pub mod stream;

use std::cell::OnceCell;
use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use kinetio::net::TcpStream;
use kinetio_http_tls::ClientConfig;

pub use crate::webhooks::internal;

/// The least time one of several addresses gets to answer.
const LEAST_DIAL: Duration = Duration::from_secs(2);

/// Whether `ip` is where a cloud serves instance metadata, or link-local,
/// where no storage or database a person means lives: Go's
/// `netguard.Metadata`.
pub fn metadata(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets() == [100, 100, 100, 200],
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xffc0) == 0xfe80 || s == [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254]
        }
    }
}

/// Which addresses a connection may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Any at all: an address the person running the server chose.
    Anywhere,
    /// Any but cloud metadata: storage or an API on a private network is a
    /// fair thing to read, the machine's own credentials are not.
    NotMetadata,
    /// The public internet only. A name with any address inside the
    /// network is refused whole.
    Public,
}

impl Reach {
    fn refuses(self, ip: IpAddr) -> bool {
        match self {
            Reach::Anywhere => false,
            Reach::NotMetadata => metadata(ip),
            Reach::Public => internal(ip),
        }
    }
}

/// Why something outside could not be reached. Reads as Go's net/http says
/// it, since these words end up in delivery logs and answers people see.
#[derive(Debug)]
pub enum Error {
    /// The address is not one a request can be sent to.
    Url,
    /// The name has no address, or no server knew.
    Lookup { host: String, why: io::Error },
    /// The address is one this connection may not reach.
    Refused {
        host: String,
        dialled: Option<IpAddr>,
    },
    /// No connection was made.
    Dial { to: SocketAddr, why: io::Error },
    /// The other side could not prove who it is, or speaks no TLS we know.
    Tls(String),
    /// The connection broke.
    Io(io::Error),
    /// The answer isn't HTTP, or breaks its rules.
    Protocol,
    /// The proxy in between refused.
    Proxy(u16),
    /// The whole exchange took too long; `reading` once the answer began.
    TimedOut { reading: bool },
    /// More redirects than are followed.
    Redirects,
    /// The answer began well, then stopped short for this reason.
    Cut(Box<Error>),
}

impl Error {
    /// Whether an answer had begun: the other side was reached, and what
    /// failed is reading what it sent.
    pub fn began(&self) -> bool {
        matches!(self, Error::Cut(_) | Error::TimedOut { reading: true })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Url => f.write_str("unusable address"),
            Error::Lookup { host, why } => match why.kind() {
                io::ErrorKind::TimedOut => write!(f, "dial tcp: lookup {host}: i/o timeout"),
                _ => write!(f, "dial tcp: lookup {host}: no such host"),
            },
            Error::Refused { host, dialled: None } => {
                write!(f, "{host} points inside the network")
            }
            Error::Refused {
                dialled: Some(ip), ..
            } => write!(
                f,
                "dial tcp: {ip} points inside the network, which this server doesn't connect to"
            ),
            Error::Dial { to, why } if why.kind() == io::ErrorKind::TimedOut => {
                write!(f, "dial tcp {to}: i/o timeout")
            }
            Error::Dial { to, why } => write!(f, "dial tcp {to}: connect: {}", words(why)),
            Error::Tls(why) => f.write_str(why),
            Error::Io(why) => f.write_str(&words(why)),
            Error::Protocol => f.write_str("net/http: malformed HTTP response"),
            Error::Proxy(status) => write!(f, "the proxy answered {status}"),
            Error::TimedOut { reading: false } => f.write_str(
                "context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
            ),
            Error::TimedOut { reading: true } => f.write_str(
                "context deadline exceeded (Client.Timeout or context cancellation while reading body)",
            ),
            Error::Redirects => f.write_str("too many redirects"),
            Error::Cut(why) => why.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// A system error in Go's words: "connection refused", without the number.
pub fn words(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => return "unexpected EOF".into(),
        io::ErrorKind::TimedOut => return "i/o timeout".into(),
        _ => {}
    }
    let s = e.to_string();
    let s = s.split(" (os error").next().unwrap_or(&s);
    if e.raw_os_error().is_some() {
        s.to_lowercase()
    } else {
        s.to_owned()
    }
}

/// Connects to `host`, trying each address its name has, none longer than
/// `limit` lets the ones after it still have a turn.
pub async fn dial(
    host: &str,
    port: u16,
    reach: Reach,
    limit: Duration,
) -> Result<TcpStream, Error> {
    let end = Instant::now() + limit;
    let addrs = lookup(host, port, limit).await?;
    if reach == Reach::Public && addrs.iter().any(|a| reach.refuses(a.ip())) {
        return Err(Error::Refused {
            host: host.to_owned(),
            dialled: None,
        });
    }
    let mut failed = None;
    let mut left = addrs.len();
    for to in addrs {
        // Asked again for each one: the check is on what is dialled.
        let tried = if reach.refuses(to.ip()) {
            Err(Error::Refused {
                host: host.to_owned(),
                dialled: Some(to.ip()),
            })
        } else {
            let rest = end.saturating_duration_since(Instant::now());
            let share = rest / u32::try_from(left).unwrap_or(1).max(1);
            connect(to, share.max(LEAST_DIAL).min(rest)).await
        };
        match tried {
            Ok(tcp) => return Ok(tcp),
            // Go reports the first failure, which names the likeliest one.
            Err(e) => failed = failed.or(Some(e)),
        }
        left = left.saturating_sub(1);
    }
    Err(failed.unwrap_or_else(|| Error::Lookup {
        host: host.to_owned(),
        why: io::ErrorKind::NotFound.into(),
    }))
}

async fn lookup(host: &str, port: u16, limit: Duration) -> Result<Vec<SocketAddr>, Error> {
    let found = kinetio::time::timeout(limit, kinetio::net::lookup_host(host, port))
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
    found.map_err(|why| Error::Lookup {
        host: host.to_owned(),
        why,
    })
}

async fn connect(to: SocketAddr, limit: Duration) -> Result<TcpStream, Error> {
    let tcp = kinetio::time::timeout(limit, TcpStream::connect(to))
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        .map_err(|why| Error::Dial { to, why })?;
    // Nothing here sends in small pieces worth holding back; a socket that
    // won't take the option still works.
    let _ = tcp.set_nodelay(true);
    Ok(tcp)
}

/// The certificates the machine trusts, read once on each core.
pub fn trusted() -> Result<ClientConfig, Error> {
    thread_local! {
        static SYSTEM: OnceCell<Result<ClientConfig, String>> = const { OnceCell::new() };
    }
    SYSTEM.with(|system| {
        system
            .get_or_init(|| {
                ClientConfig::system()
                    .or_else(|e| crate::tls::trusting_built_in().ok_or_else(|| e.to_string()))
            })
            .clone()
            .map_err(|why| {
                Error::Tls(format!(
                    "tls: failed to verify certificate: no trusted certificates on this machine: {why}"
                ))
            })
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn metadata_addresses_are_told_apart() {
        for ip in [
            "169.254.169.254",
            "169.254.1.1",
            "::ffff:169.254.169.254",
            "100.100.100.200",
            "fd00:ec2::254",
            "fe80::1",
        ] {
            assert!(metadata(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "8.8.8.8",
            "::1",
            "fd00::1",
        ] {
            assert!(!metadata(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn errors_read_as_go_writes_them() {
        let refused = io::Error::from_raw_os_error(111);
        let to = "127.0.0.1:9".parse().unwrap();
        assert_eq!(
            Error::Dial { to, why: refused }.to_string(),
            "dial tcp 127.0.0.1:9: connect: connection refused"
        );
        assert_eq!(
            Error::Refused {
                host: "in.example".into(),
                dialled: None
            }
            .to_string(),
            "in.example points inside the network"
        );
    }

    #[test]
    fn dialling_refuses_what_it_may_not_reach() {
        kinetio::Runtime::new().unwrap().block_on(async {
            let limit = Duration::from_secs(1);
            let e = dial("127.0.0.1", 1, Reach::Public, limit).await.err();
            assert!(matches!(e, Some(Error::Refused { dialled: None, .. })));
            let e = dial("169.254.169.254", 80, Reach::NotMetadata, limit).await;
            assert!(matches!(
                e.err(),
                Some(Error::Refused {
                    dialled: Some(_),
                    ..
                })
            ));
            let e = dial("127.0.0.1", 1, Reach::NotMetadata, limit).await.err();
            assert_eq!(
                e.unwrap().to_string(),
                "dial tcp 127.0.0.1:1: connect: connection refused"
            );
        });
    }
}
