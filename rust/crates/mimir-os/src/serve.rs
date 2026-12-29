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

/// How many cores a [`Server`] answers on.
pub fn cores() -> usize {
    if cfg!(windows) {
        1
    } else {
        std::thread::available_parallelism().map_or(1, usize::from)
    }
}

/// Lets this thread, and those it starts, run on any CPU the program may
/// use. kinetio ties the thread of each core to one CPU, and on Linux every
/// thread started from it is tied to that CPU too: models would then teach
/// and write with one CPU however many there are, and in the way of the
/// core that answers there. Each core calls this as it starts.
pub fn roam() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use rustix::{process, thread};
        // The program's first thread is never tied.
        if let Ok(all) = thread::sched_getaffinity(Some(process::getpid())) {
            let _ = thread::sched_setaffinity(None, &all);
        }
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

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_core_and_its_threads_run_on_any_cpu() {
        let cpus = cores();
        let seen = kinetio::Builder::new()
            .workers(1)
            .run(|_| async {
                let tied = cores();
                roam();
                let helper = kinetio::spawn_blocking(cores).await;
                (tied, cores(), helper)
            })
            .unwrap();
        assert_eq!(seen, [(1, cpus, cpus)]);
    }
}
