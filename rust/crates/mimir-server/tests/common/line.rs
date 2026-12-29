// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A way to the test database that can be cut, as when the database
//! restarts, and mended.

use std::io::copy;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

/// What goes through it, both ends of each connection; none while it is cut.
type Going = Arc<Mutex<Option<Vec<TcpStream>>>>;

pub struct Line {
    addr: SocketAddr,
    /// The database's URL, but for its host: what comes before it and after.
    url: (String, String),
    going: Going,
}

impl Line {
    /// A line to the database at `url`.
    pub fn to(url: &str) -> Line {
        let (before, rest) = url.rsplit_once('@').expect("a URL with a user");
        let (host, after) = rest.split_once('/').expect("a URL with a database");
        let host = match host.contains(':') {
            true => host.to_owned(),
            false => format!("{host}:5432"),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let line = Line {
            addr: listener.local_addr().unwrap(),
            url: (before.to_owned(), after.to_owned()),
            going: Arc::new(Mutex::new(Some(Vec::new()))),
        };
        let going = line.going.clone();
        // It lasts as long as the test's process.
        thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let mut going = going.lock().unwrap();
                // One that comes while the line is cut is hung up on.
                if let Some(going) = &mut *going {
                    let far = TcpStream::connect(&host).unwrap();
                    pass(&near, &far);
                    pass(&far, &near);
                    going.extend([near, far]);
                }
            }
        });
        line
    }

    /// The URL of the database through this line.
    pub fn url(&self) -> String {
        format!("{}@{}/{}", self.url.0, self.addr, self.url.1)
    }

    /// Ends all that goes through it, and lets nothing through from now on.
    pub fn cut(&self) {
        for end in self.going.lock().unwrap().take().into_iter().flatten() {
            let _ = end.shutdown(Shutdown::Both);
        }
    }

    pub fn mend(&self) {
        *self.going.lock().unwrap() = Some(Vec::new());
    }
}

/// Passes on what comes from one end to the other, until one hangs up.
fn pass(from: &TcpStream, to: &TcpStream) {
    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
    thread::spawn(move || {
        let _ = copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    });
}
