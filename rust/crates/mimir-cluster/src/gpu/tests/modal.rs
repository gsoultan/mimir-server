// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Renting from Modal, against a stand-in for its API that checks each
//! call against the one Go's SDK made.

use std::cell::{Cell, RefCell};
use std::net::TcpListener;
use std::rc::Rc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use kinetio_http::grpc::{Call, Code, GrpcService, Routes, Status};
use kinetio_http::protobuf::Message;
use kinetio_http::{serve_on, Config as ServerConfig};
use serde_json::Value;

use super::super::modal::Modal;
use super::super::modal_api::{
    AppGetOrCreateRequest, AppGetOrCreateResponse, EnvironmentGetOrCreateRequest,
    EnvironmentGetOrCreateResponse, EnvironmentMetadata, EnvironmentSettings, GenericResult,
    ImageGetOrCreateRequest, ImageGetOrCreateResponse, SandboxCreateRequest,
    SandboxGetTaskIdResponse, SandboxId, SandboxInfo, SandboxListRequest, SandboxListResponse,
    SandboxTerminateResponse, SandboxWaitResponse, SecretGetOrCreateRequest,
    SecretGetOrCreateResponse, SUCCESS, TERMINATED,
};
use super::super::Config;
use super::{machine, WORKER};

/// An id of Modal's first backend, and one of its second.
const FIRST: &str = "sb-0123456789ABCDEFGHIJKL";
const SECOND: &str = "sb-newer";

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct Nothing {}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct Given {
    #[proto(1)]
    token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct Join {
    #[proto(1)]
    image_id: String,
    #[proto(2)]
    timeout: f32,
    #[proto(3)]
    last_entry_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct Joined {
    #[proto(1)]
    result: Option<GenericResult>,
    #[proto(3)]
    entry_id: String,
}

/// What the stand-in saw and how it behaves.
#[derive(Default)]
struct Seen {
    /// The methods called, with what they were sent.
    calls: RefCell<Vec<(String, Vec<u8>)>>,
    /// Calls to refuse first, each time once.
    busy: Cell<u32>,
    /// How often a sandbox was asked for before it ran.
    asked: Cell<u32>,
    /// It never runs, and says why.
    broken: Cell<bool>,
}

struct Stand(Rc<Seen>);

impl Stand {
    /// Notes what a call was sent.
    fn note<M: Message>(&self, method: &str, sent: &M) {
        let mut calls = self.0.calls.borrow_mut();
        calls.push((method.to_owned(), sent.encode_to_vec()));
    }

    async fn answer<Req: Message, Res: Message>(
        &self,
        method: &str,
        call: Call<'_>,
        answer: impl FnOnce(&Req) -> Res,
    ) -> Result<(), Status> {
        call.unary(async |request: Req| {
            self.note(method, &request);
            if self.0.busy.get() > 0 {
                self.0.busy.set(self.0.busy.get() - 1);
                return Err(Status::unavailable("busy"));
            }
            Ok(answer(&request))
        })
        .await
    }

    fn task(&self) -> SandboxGetTaskIdResponse {
        let asked = self.0.asked.get();
        self.0.asked.set(asked + 1);
        let broken = self.0.broken.get().then(|| GenericResult {
            status: 2,
            exception: "no such image".to_owned(),
            exitcode: 0,
        });
        SandboxGetTaskIdResponse {
            task_id: (asked > 0 && broken.is_none()).then(|| "ta-1".to_owned()),
            task_result: broken,
        }
    }
}

fn ended(status: i32, exitcode: i32) -> SandboxWaitResponse {
    SandboxWaitResponse {
        result: Some(GenericResult {
            status,
            exitcode,
            ..GenericResult::default()
        }),
    }
}

impl GrpcService for Stand {
    const NAME: &'static str = "modal.client.ModalClient";

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        let header = |name| call.request().header(name).unwrap_or_default().to_owned();
        assert_eq!(header("x-modal-token-id"), "ak-1");
        assert_eq!(header("x-modal-token-secret"), "as-1");
        assert_eq!(header("x-modal-host"), "127.0.0.1");
        assert_eq!(header("x-modal-client-type"), "9");
        let streams = method == "ImageJoinStreaming";
        let token = if streams || method == "AuthTokenGet" {
            ""
        } else {
            "tok"
        };
        assert_eq!(header("x-modal-auth-token"), token, "{method}");
        assert_eq!(
            header("x-idempotency-key").len(),
            if streams { 0 } else { 36 }
        );
        match method {
            "AuthTokenGet" => {
                let token = "tok".to_owned();
                self.answer(method, call, |_: &Nothing| Given { token })
                    .await
            }
            "AppGetOrCreate" => {
                self.answer(method, call, |_: &AppGetOrCreateRequest| {
                    AppGetOrCreateResponse {
                        app_id: "ap-1".to_owned(),
                    }
                })
                .await
            }
            "EnvironmentGetOrCreate" => {
                let settings = EnvironmentSettings {
                    image_builder_version: "2025.06".to_owned(),
                };
                let metadata = Some(EnvironmentMetadata {
                    settings: Some(settings),
                });
                self.answer(method, call, |_: &EnvironmentGetOrCreateRequest| {
                    EnvironmentGetOrCreateResponse { metadata }
                })
                .await
            }
            "ImageGetOrCreate" => {
                self.answer(method, call, |_: &ImageGetOrCreateRequest| {
                    ImageGetOrCreateResponse {
                        image_id: "im-1".to_owned(),
                        result: None,
                    }
                })
                .await
            }
            // The first wait ends with the build still going.
            "ImageJoinStreaming" => {
                call.server_streaming(async |request: Join, sink| {
                    self.note(method, &request);
                    let done = !request.last_entry_id.is_empty();
                    let result = done.then(|| GenericResult {
                        status: SUCCESS,
                        ..GenericResult::default()
                    });
                    let entry_id = "e1".to_owned();
                    sink.send(&Joined { result, entry_id }).await
                })
                .await
            }
            "SecretGetOrCreate" => {
                self.answer(method, call, |r: &SecretGetOrCreateRequest| {
                    let env = r.env_dict.contains_key("MIMIR_DEVICE");
                    SecretGetOrCreateResponse {
                        secret_id: if env { "st-env" } else { "st-secret" }.to_owned(),
                    }
                })
                .await
            }
            "SandboxCreate" => {
                self.answer(method, call, |_: &SandboxCreateRequest| SandboxId {
                    sandbox_id: FIRST.to_owned(),
                })
                .await
            }
            "SandboxGetTaskId" => self.answer(method, call, |_: &SandboxId| self.task()).await,
            "SandboxWait" => {
                self.answer(method, call, |_: &SandboxId| SandboxWaitResponse::default())
                    .await
            }
            "SandboxWaitV2" => {
                self.answer(method, call, |_: &SandboxId| ended(TERMINATED, 0))
                    .await
            }
            "SandboxTerminate" => {
                self.answer(method, call, |_: &SandboxId| {
                    SandboxTerminateResponse::default()
                })
                .await
            }
            "SandboxListV2" => {
                let id = FIRST.to_owned();
                self.answer(method, call, |_: &SandboxListRequest| SandboxListResponse {
                    sandboxes: vec![SandboxInfo { id }],
                })
                .await
            }
            other => panic!("unexpected {other}"),
        }
    }
}

fn stand() -> (Modal, Rc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Rc::new(Seen::default());
    let routes = Routes::new().add_service(Stand(seen.clone()));
    kinetio::spawn(async move {
        serve_on(listener.into(), routes, ServerConfig::default(), None)
            .await
            .unwrap();
    });
    (Modal::at(&base), seen)
}

fn config() -> Config {
    Config {
        token_id: "ak-1".to_owned(),
        token_secret: "as-1".to_owned(),
        ..Config::default()
    }
}

/// `sent` read as what `method` takes and written again, so that two
/// messages with their fields in another order compare as the same.
fn same_way(method: &str, sent: &[u8]) -> Vec<u8> {
    fn again<M: Message>(sent: &[u8]) -> Vec<u8> {
        M::decode(sent).unwrap().encode_to_vec()
    }
    match method {
        "AuthTokenGet" => again::<Nothing>(sent),
        "AppGetOrCreate" => again::<AppGetOrCreateRequest>(sent),
        "EnvironmentGetOrCreate" => again::<EnvironmentGetOrCreateRequest>(sent),
        "ImageGetOrCreate" => again::<ImageGetOrCreateRequest>(sent),
        "ImageJoinStreaming" => again::<Join>(sent),
        "SecretGetOrCreate" => again::<SecretGetOrCreateRequest>(sent),
        "SandboxCreate" => again::<SandboxCreateRequest>(sent),
        "SandboxListV2" => again::<SandboxListRequest>(sent),
        _ => again::<SandboxId>(sent),
    }
}

/// A sandbox's whole life takes the calls Go's SDK makes, each sent the
/// same. Nothing Go sends is unknown to the messages here: their lengths
/// are the same too.
#[kinetio::test]
async fn a_sandbox_is_rented_as_go_rents_it() {
    let (modal, seen) = stand();
    let mut m = machine();
    (m.gpu, m.cpu, m.memory_mib) = ("h100:8".to_owned(), 8, 8 * 4096);
    let c = config();
    assert_eq!(modal.start(&c, &m).await.unwrap(), FIRST);
    assert_eq!(modal.exited(&c, FIRST).await, Ok(None));
    assert_eq!(modal.exited(&c, SECOND).await, Ok(Some(Some(137))));
    assert_eq!(modal.stop(&c, FIRST).await, Ok(()));
    assert_eq!(modal.find(&c, WORKER).await.unwrap().unwrap(), FIRST);
    let go = include_str!("../../../testdata/modal.json");
    let go: Vec<Value> = serde_json::from_str(go).unwrap();
    let ours = seen.calls.borrow();
    let methods: Vec<&str> = ours.iter().map(|(m, _)| m.as_str()).collect();
    let gos: Vec<&str> = go.iter().map(|c| c["method"].as_str().unwrap()).collect();
    assert_eq!(methods, gos);
    for ((method, sent), go) in ours.iter().zip(&go) {
        let go = STANDARD.decode(go["request"].as_str().unwrap()).unwrap();
        assert_eq!(*sent, same_way(method, &go), "{method}");
        assert_eq!(sent.len(), go.len(), "{method}");
    }
}

#[kinetio::test]
async fn a_busy_server_is_asked_again() {
    let (modal, seen) = stand();
    seen.busy.set(2);
    assert_eq!(modal.stop(&config(), FIRST).await, Ok(()));
    assert_eq!(seen.calls.borrow().len(), 4);
    seen.busy.set(100);
    let said = modal.stop(&config(), FIRST).await.unwrap_err();
    assert_eq!(said, "rpc error: code = Unavailable desc = busy");
    assert_eq!(seen.calls.borrow().len(), 8, "three more tries");
}

#[kinetio::test]
async fn a_sandbox_that_ends_before_it_runs_is_an_error() {
    let (modal, seen) = stand();
    seen.broken.set(true);
    let mut m = machine();
    m.gpu = "L4".to_owned();
    let said = modal.start(&config(), &m).await.unwrap_err();
    assert_eq!(said, "ConflictError: no such image");
}

#[test]
fn codes_are_gos() {
    use super::super::modal_api::Refused;
    let said = |code| String::from(Refused::from(Status::new(code, "no")));
    assert_eq!(
        said(Code::Cancelled),
        "rpc error: code = Canceled desc = no"
    );
    assert_eq!(said(Code::Internal), "rpc error: code = Internal desc = no");
}
