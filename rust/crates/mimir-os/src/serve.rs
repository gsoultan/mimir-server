// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answering HTTP on every core, and on Windows on one.
//!
//! Every core listens at the same port with a socket of its own, and new
//! connections are spread over them. Windows gives a port to one socket
//! only, and kinetio-http has no way yet to hand a connection to another
//! core, so there one core answers them all. What takes long, such as
//! teaching a model or asking it, has threads of its own everywhere.

#[cfg(not(windows))]
pub use kinetio_http::Server;
#[cfg(windows)]
pub use one_core::Server;

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};

use crate::cpus;

/// Where to listen for `addr`, once nothing else does. The cores share a
/// port, and the system would let another program of the same user share it
/// with them: a server started twice would then be two, working on one
/// database. Of a name with several addresses, such as `localhost`, it is
/// the first of IPv4, where a proxy beside the server looks for it.
///
/// # Errors
/// If the name isn't known, or nothing can listen there.
pub fn free(addr: &str) -> io::Result<SocketAddr> {
    let all: Vec<SocketAddr> = addr.to_socket_addrs()?.collect();
    let at = all.iter().find(|at| at.is_ipv4()).or(all.first());
    let at = *at.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "address resolved to nothing")
    })?;
    take(at)?;
    Ok(at)
}

/// Takes an address and gives it back. Nothing listens there in between: a
/// program that waits for this one would reach a socket that goes away, and be
/// cut off.
#[cfg(unix)]
fn take(at: SocketAddr) -> io::Result<()> {
    use rustix::net::{bind, socket, sockopt::set_socket_reuseaddr, AddressFamily, SocketType};
    let family = match at {
        SocketAddr::V4(_) => AddressFamily::INET,
        SocketAddr::V6(_) => AddressFamily::INET6,
    };
    let taken = socket(family, SocketType::STREAM, None)?;
    // One that was used a moment ago is free as well.
    set_socket_reuseaddr(&taken, true)?;
    Ok(bind(&taken, &at)?)
}

/// Here a program can't be cut off for longer than it takes to ask again.
#[cfg(not(unix))]
fn take(at: SocketAddr) -> io::Result<()> {
    std::net::TcpListener::bind(at).map(drop)
}

/// How many cores a [`Server`] answers on.
pub fn cores() -> usize {
    if cfg!(windows) {
        1
    } else {
        cpus::count()
    }
}

#[cfg(windows)]
mod one_core {
    use std::io;
    use std::net::{SocketAddr, ToSocketAddrs};
    #[cfg(feature = "tls")]
    use std::sync::Arc;

    use kinetio::net::TcpListener;
    use kinetio_http::{serve_on, Config, Service, Shutdown};
    #[cfg(feature = "tls")]
    use kinetio_http::{serve_tls_on, tls::ServerConfig};

    /// kinetio-http's `Server`, as far as it is used here, on one core.
    #[derive(Debug)]
    #[must_use = "a server does nothing until `serve` is called"]
    pub struct Server {
        addr: SocketAddr,
        config: Config,
        stop: Option<Shutdown>,
        #[cfg(feature = "tls")]
        tls: Option<Arc<ServerConfig>>,
    }

    impl Server {
        /// A server for `addr`, which [`Server::serve`] listens at.
        pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Server> {
            let addr = addr.to_socket_addrs()?.next().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "address resolved to nothing")
            })?;
            Ok(Server {
                addr,
                config: Config::default(),
                stop: None,
                #[cfg(feature = "tls")]
                tls: None,
            })
        }

        /// Its limits and timeouts.
        pub fn config(mut self, config: Config) -> Server {
            self.config = config;
            self
        }

        /// Answers over TLS only.
        #[cfg(feature = "tls")]
        pub fn with_tls(mut self, tls: Arc<ServerConfig>) -> Server {
            self.tls = Some(tls);
            self
        }

        /// What stops it.
        pub fn with_shutdown(mut self, stop: Shutdown) -> Server {
            self.stop = Some(stop);
            self
        }

        /// Answers until stopped, with the service made for core 0.
        pub fn serve<F, S>(self, make: F) -> io::Result<()>
        where
            F: Fn(usize) -> S + Sync,
            S: Service + 'static,
        {
            let (make, server) = (&make, &self);
            let ended = kinetio::Builder::new()
                .workers(1)
                .spin(self.config.idle_spin)
                .run(move |core| async move {
                    let listener = TcpListener::bind(server.addr)?;
                    server.answer(listener, make(core)).await
                })?;
            ended.into_iter().collect()
        }

        async fn answer<S>(&self, listener: TcpListener, service: S) -> io::Result<()>
        where
            S: Service + 'static,
        {
            let stop = self.stop.clone();
            #[cfg(feature = "tls")]
            if let Some(tls) = self.tls.clone() {
                return serve_tls_on(listener, service, self.config, tls, stop).await;
            }
            serve_on(listener, service, self.config, stop).await
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_its_ipv4_address() {
        let at = free("localhost:0").unwrap();
        assert_eq!(at.ip(), std::net::Ipv4Addr::LOCALHOST);
        assert!(free("127.0.0.1:http").is_err());
    }

    /// Also when the one that listens there would share.
    #[test]
    #[cfg(unix)]
    fn an_address_in_use_is_refused() {
        let taken = kinetio::net::TcpListener::bind_reuseport("127.0.0.1:0").unwrap();
        let at = taken.local_addr().unwrap();
        kinetio::net::TcpListener::bind_reuseport(at).unwrap();
        let why = free(&at.to_string()).unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::AddrInUse);
        drop(taken);
        assert_eq!(free(&at.to_string()).unwrap(), at);
    }

    /// A program that waits for the server would reach what goes away again,
    /// and take it for the server.
    #[test]
    #[cfg(unix)]
    fn nothing_listens_while_an_address_is_tried() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let taken = kinetio::net::TcpListener::bind_reuseport("127.0.0.1:0").unwrap();
        let at = taken.local_addr().unwrap();
        drop(taken);
        let done = AtomicBool::new(false);
        std::thread::scope(|all| {
            let trying = all.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    free(&at.to_string()).unwrap();
                }
            });
            let soon = std::time::Duration::from_millis(1);
            let reached = (0..5000)
                .filter(|_| std::net::TcpStream::connect_timeout(&at, soon).is_ok())
                .count();
            done.store(true, Ordering::Relaxed);
            trying.join().unwrap();
            assert_eq!(reached, 0);
        });
    }
}
