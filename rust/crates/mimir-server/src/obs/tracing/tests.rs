// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sending, to a collector of the tests' own. That spans are recorded and
//! sent as the server works is tests/tracing.rs's.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc::{channel, Receiver};

use flate2::read::GzDecoder;

use super::*;

/// A collector that answers one request after the other with these heads,
/// then no more: where it listens, and the requests it gets.
fn collector(answers: &'static [&'static str]) -> (SocketAddr, Receiver<(String, Vec<u8>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, got) = channel();
    std::thread::spawn(move || {
        for answer in answers {
            let mut tcp = BufReader::new(listener.accept().unwrap().0);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                tcp.read_line(&mut head).unwrap();
            }
            let head = head.to_lowercase();
            let (_, size) = head.split_once("content-length: ").unwrap();
            let size = size.lines().next().unwrap().parse().unwrap();
            let mut body = vec![0; size];
            tcp.read_exact(&mut body).unwrap();
            let sent = tx.send((head, body));
            let answer = format!("HTTP/1.1 {answer}\r\ncontent-length: 5\r\n\r\nsorry");
            // A test that has seen enough no longer listens.
            let _ = (sent, tcp.get_mut().write_all(answer.as_bytes()));
        }
    });
    (addr, got)
}

fn sender(addr: SocketAddr) -> Sender {
    let settings = Settings {
        url: format!("http://{addr}/v1/traces"),
        headers: Vec::new(),
        gzip: false,
        certificate: None,
        request_limit: Duration::from_millis(500),
        batch_limit: Duration::from_secs(10),
        delay: Duration::from_secs(5),
        queue: 10,
        batch: 10,
        share: 1.0,
        resource: Vec::new(),
    };
    Sender {
        pause: Duration::from_millis(20),
        ..Sender::new(settings)
    }
}

fn send(sender: &Sender, told: &Stop) -> Result<(), String> {
    kinetio::block_on(sender.send(b"the spans", told))
}

#[test]
fn spans_are_posted_with_the_headers_asked_for() {
    let (addr, got) = collector(&["200 OK", "202 Accepted"]);
    let mut sender = sender(addr);
    let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    sender.settings.headers = vec![
        header("Authorization", "Bearer x"),
        header("Content-Type", "text/html"),
    ];
    assert_eq!(send(&sender, &Stop::new()), Ok(()));
    let (head, body) = got.recv().unwrap();
    assert!(head.starts_with("post /v1/traces http/1.1\r\n"), "{head}");
    assert!(head.contains("\r\nauthorization: bearer x\r\n"), "{head}");
    assert_eq!(head.matches("content-type").count(), 1, "{head}");
    assert!(head.contains("\r\ncontent-type: application/x-protobuf\r\n"));
    assert_eq!(body, b"the spans");

    sender.settings.gzip = true;
    assert_eq!(send(&sender, &Stop::new()), Ok(()));
    let (head, body) = got.recv().unwrap();
    assert!(head.contains("\r\ncontent-encoding: gzip\r\n"), "{head}");
    let mut whole = Vec::new();
    GzDecoder::new(&*body).read_to_end(&mut whole).unwrap();
    assert_eq!(whole, b"the spans");
}

#[test]
fn a_busy_collector_is_asked_again() {
    let (addr, got) = collector(&["503 Service Unavailable", "429 Too Many Requests", "200 OK"]);
    assert_eq!(send(&sender(addr), &Stop::new()), Ok(()));
    assert_eq!(got.iter().count(), 3);
    // One that asks for longer than a batch may take isn't waited for.
    let (addr, _got) = collector(&["503 Busy\r\nretry-after: 60"]);
    let began = Instant::now();
    let why = send(&sender(addr), &Stop::new()).unwrap_err();
    assert_eq!(why, format!("http://{addr}/v1/traces: 503 Busy: sorry"));
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn what_wont_be_taken_is_lost_at_once() {
    let (addr, got) = collector(&["400 Bad Request", "200 OK"]);
    let why = send(&sender(addr), &Stop::new()).unwrap_err();
    assert!(why.ends_with("400 Bad Request: sorry"), "{why}");
    assert_eq!(got.try_iter().count(), 1);
    // Nobody there, and somebody who never answers.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = gone.local_addr().unwrap();
    let why = send(&sender(addr), &Stop::new()).unwrap_err();
    assert!(why.contains("deadline exceeded"), "{why}");
    drop(gone);
    let why = send(&sender(addr), &Stop::new()).unwrap_err();
    assert!(why.contains("connection refused"), "{why}");
}

#[test]
fn told_to_end_it_doesnt_wait_for_a_busy_collector() {
    let (addr, got) = collector(&["503 Busy", "503 Busy", "200 OK"]);
    let told = Stop::new();
    let mut patient = sender(addr);
    patient.pause = Duration::from_secs(8);
    let (began, end) = (Instant::now(), told.clone());
    let telling = std::thread::spawn(move || {
        let first = got.recv();
        end.stop(Why::Asked);
        (first, got)
    });
    assert!(send(&patient, &told).is_err());
    assert!(began.elapsed() < Duration::from_secs(5));
    let (_, got) = telling.join().unwrap();
    // It is asked once more at most: not at all when the word came first.
    assert!(got.try_iter().count() <= 1);
}
