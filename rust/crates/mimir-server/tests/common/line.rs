// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A way to the test database that can be cut, as when the database
//! restarts, and mended, and that counts what comes back through it.

use std::io::{self, copy, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// What goes through it, both ends of each connection; none while it is cut.
type Going = Arc<Mutex<Option<Vec<TcpStream>>>>;

/// What was asked through a line, and what the database gave back.
#[derive(Clone, Copy, Debug, Default)]
pub struct Came {
    /// How many times something was asked.
    pub asked: usize,
    /// All that came back, in bytes.
    pub bytes: usize,
    /// The most that came back before the next was asked: what the largest
    /// answer took.
    pub most: usize,
}

pub struct Line {
    addr: SocketAddr,
    /// The database's URL, but for its host: what comes before it and after.
    url: (String, String),
    going: Going,
    came: Arc<Mutex<Came>>,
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
            came: Arc::default(),
        };
        let (going, came) = (line.going.clone(), line.came.clone());
        // It lasts as long as the test's process.
        thread::spawn(move || {
            for near in listener.incoming().map_while(Result::ok) {
                let mut going = going.lock().unwrap();
                // One that comes while the line is cut is hung up on.
                if let Some(going) = &mut *going {
                    let far = TcpStream::connect(&host).unwrap();
                    let (asks, answers) = counting(&came);
                    pass(&near, &far, asks);
                    pass(&far, &near, answers);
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

    /// What came through it since the last time this was asked.
    pub fn came(&self) -> Came {
        std::mem::take(&mut *self.came.lock().unwrap())
    }
}

/// Counts what goes through one connection, each way, into `came`.
fn counting(came: &Arc<Mutex<Came>>) -> (impl FnMut(usize) + Send, impl FnMut(usize) + Send) {
    // What came back since something was asked last.
    let since = Arc::new(AtomicUsize::new(0));
    let (all, so_far) = (came.clone(), since.clone());
    let asks = move |n| {
        if n > 0 && so_far.swap(0, Ordering::SeqCst) > 0 {
            all.lock().unwrap().asked += 1;
        }
    };
    let all = came.clone();
    let answers = move |n| {
        let so_far = since.fetch_add(n, Ordering::SeqCst) + n;
        let mut all = all.lock().unwrap();
        all.bytes += n;
        all.most = all.most.max(so_far);
    };
    (asks, answers)
}

/// Reads from one end, and says how much before it is passed on.
struct Told<F>(TcpStream, F);

impl<F: FnMut(usize)> Read for Told<F> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(into)?;
        self.1(n);
        Ok(n)
    }
}

/// Passes on what comes from one end to the other, until one hangs up, and
/// tells `count` of each part.
fn pass(from: &TcpStream, to: &TcpStream, count: impl FnMut(usize) + Send + 'static) {
    let mut from = Told(from.try_clone().unwrap(), count);
    let mut to = to.try_clone().unwrap();
    thread::spawn(move || {
        let _ = copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.0.shutdown(Shutdown::Both);
    });
}
