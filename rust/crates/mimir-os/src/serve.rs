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
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};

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
    TcpListener::bind(at)?;
    Ok(at)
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
}
