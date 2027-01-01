// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A server that workers join over a real connection, and a worker a test
//! speaks for over one.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use kinetio::time::{sleep, timeout};
use kinetio_http::client::{Http2Client, Http2Stream};
use kinetio_http::grpc::{Call, GrpcService, Routes, Status};
use kinetio_http::protobuf::Message;
use kinetio_http::{serve_on, Config, HeaderList, Shutdown};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::worker::MAX_REPLY_BYTES;
use mimir_cluster::{Hooks, Join, Pool, Sample, Worker, PROOF_CONTEXT};
use pb::link_request::Body as Say;
use pb::link_response::Body as Order;

/// Waits for `f`, but not for ever: a wait that never ends fails here.
pub async fn within<F: Future>(f: F) -> F::Output {
    timeout(Duration::from_secs(20), f)
        .await
        .expect("still waiting after twenty seconds")
}

/// The server's side, taking the tokens "one", "two" and "three".
pub struct Links(pub Pool);

pub struct AnyKey;

impl Hooks for AnyKey {
    async fn verify(&self, _: &pb::Hello) -> Result<(), Status> {
        Ok(())
    }
    fn linked(&self) {}
    fn sample(&self, _: Sample) {}
}

impl GrpcService for Links {
    const NAME: &'static str = "mimir.v1.WorkerService";

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        assert_eq!(method, "Link");
        let token = call.request().header("authorization").unwrap_or_default();
        let id = token.strip_prefix("Bearer ").unwrap_or_default().to_owned();
        if !["one", "two", "three"].contains(&id.as_str()) {
            return Err(Status::unauthenticated("no such worker"));
        }
        let join = Join {
            worker: Worker {
                name: id.clone(),
                id,
                read_data: true,
                ..Worker::default()
            },
            ..Join::default()
        };
        call.bidi(async |requests, sink| self.0.serve(requests, sink, join, &AnyKey).await)
            .await
    }
}

/// Serves `service` on this core, and reads as much of its workers as
/// mimir-server does.
pub fn serve(service: impl GrpcService + 'static, listener: TcpListener, shutdown: Shutdown) {
    let routes = Routes::new()
        .max_message_size(MAX_REPLY_BYTES)
        .add_service(service);
    let config = Config::default();
    kinetio::spawn(async move {
        let served = serve_on(listener.into(), routes, config, Some(shutdown));
        served.await.unwrap();
    });
}

/// A message as it goes over the line.
pub fn framed(body: Say) -> Vec<u8> {
    let mut frame = vec![0; 5];
    pb::LinkRequest { body: Some(body) }.encode(&mut frame);
    let length = u32::try_from(frame.len() - 5).unwrap();
    frame[1..5].copy_from_slice(&length.to_be_bytes());
    frame
}

/// A worker that says only what the test tells it to.
pub struct ByHand {
    pub link: Http2Stream,
    /// What came and wasn't looked at yet.
    pub came: Vec<u8>,
    /// Kept with the link: the connection ends with it.
    _client: Http2Client,
}

impl ByHand {
    /// Joins `pool`, which is served at `addr`, with one of its tokens.
    pub async fn join(pool: &Pool, addr: SocketAddr, token: &str, hello: pb::Hello) -> ByHand {
        let url = format!("http://{addr}");
        let connecting = Http2Client::connect_with(&url, None, Duration::from_secs(5));
        let client = connecting.await.unwrap();
        let mut headers = HeaderList::new();
        for (name, value) in [
            ("content-type", "application/grpc+proto"),
            ("te", "trailers"),
            ("authorization", &format!("Bearer {token}")),
        ] {
            headers.insert(name, value.to_owned()).unwrap();
        }
        let path = "/mimir.v1.WorkerService/Link";
        let link = client.request("POST", path, &headers, false).await.unwrap();
        let mut worker = ByHand {
            link,
            came: Vec::new(),
            _client: client,
        };
        let key = Ed25519KeyPair::generate().unwrap();
        worker
            .say(Say::Hello(pb::Hello {
                public_key: key.public_key().as_ref().to_vec(),
                ..hello
            }))
            .await;
        within(worker.link.response()).await.unwrap();
        let Order::Challenge(ask) = worker.hear().await else {
            panic!("no challenge");
        };
        let signature = key.sign(&[PROOF_CONTEXT, &ask.nonce].concat());
        let signature = signature.as_ref().to_vec();
        worker.say(Say::Proof(pb::Proof { signature })).await;
        assert!(matches!(worker.hear().await, Order::Welcome(_)));
        // The welcome comes just before the link joins the pool.
        within(async {
            while !pool.online(token) {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        worker
    }

    pub async fn say(&self, body: Say) {
        self.link.write(&framed(body)).await.unwrap();
    }

    /// The next thing the server says.
    pub async fn hear(&mut self) -> Order {
        loop {
            if let Some((head, rest)) = self.came.split_at_checked(5) {
                let length = u32::from_be_bytes(head[1..].try_into().unwrap()) as usize;
                if let Some(message) = rest.get(..length) {
                    let said = pb::LinkResponse::decode(message).unwrap();
                    self.came.drain(..5 + length);
                    return said.body.unwrap();
                }
            }
            let more = within(self.link.read(&mut self.came)).await;
            assert_ne!(more.unwrap(), 0, "it ended");
        }
    }
}
