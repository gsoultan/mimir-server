// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The part of Modal's gRPC API (modal.client.ModalClient) that renting a
//! GPU takes, called as its Go SDK does.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kinetio::time::sleep;
use kinetio_http::grpc::{Channel, Code, Status};
use kinetio_http::protobuf::Message;

/// How the client introduces itself: as the Go SDK whose calls these are.
const CLIENT: [(&str, &str); 3] = [
    ("x-modal-client-type", "9"),
    ("x-modal-client-version", "1.0.0"),
    ("x-modal-libmodal-version", "modal-go/0.11.1"),
];

/// How long one try of a call may take.
const TRY: Duration = Duration::from_secs(120);
const TOKEN_TRY: Duration = Duration::from_secs(5);

/// How long the server holds a stream of build results open, in seconds,
/// and how long to wait for it to end.
const STREAM: f32 = 55.0;
const STREAM_LIMIT: Duration = Duration::from_secs(70);

/// How often a call is tried again, and the waits in between.
const RETRIES: u32 = 3;
const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// The longest a call is put off because the server asks to wait.
const PUT_OFF: Duration = Duration::from_secs(10 * 60);

/// The largest answer read.
const LARGEST: usize = 16 << 20;

/// How long a token lasts that doesn't say.
const TOKEN_LASTS: u64 = 20 * 60;

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct Empty {}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct AuthToken {
    #[proto(1)]
    token: String,
}

/// What the server attaches to an error to say when to call again.
#[derive(Debug, Clone, Default, PartialEq, Message)]
#[proto(name = "modal.client.RPCRetryPolicy")]
struct RetryPolicy {
    #[proto(1)]
    retry_after_secs: f32,
}

/// `ObjectCreationType`: make it when it isn't there, or for one use.
pub(super) const CREATE_IF_MISSING: i32 = 1;
pub(super) const EPHEMERAL: i32 = 5;

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct AppGetOrCreateRequest {
    #[proto(1)]
    pub app_name: String,
    #[proto(2)]
    pub environment_name: String,
    #[proto(3)]
    pub object_creation_type: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct AppGetOrCreateResponse {
    #[proto(1)]
    pub app_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct EnvironmentGetOrCreateRequest {
    #[proto(1)]
    pub deployment_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct EnvironmentGetOrCreateResponse {
    #[proto(2)]
    pub metadata: Option<EnvironmentMetadata>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct EnvironmentMetadata {
    #[proto(2)]
    pub settings: Option<EnvironmentSettings>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct EnvironmentSettings {
    #[proto(1)]
    pub image_builder_version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct BaseImage {
    #[proto(1)]
    pub image_id: String,
    #[proto(2)]
    pub docker_tag: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct Image {
    #[proto(5)]
    pub base_images: Vec<BaseImage>,
    #[proto(6)]
    pub dockerfile_commands: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct ImageGetOrCreateRequest {
    #[proto(2)]
    pub image: Option<Image>,
    #[proto(4)]
    pub app_id: String,
    #[proto(9)]
    pub builder_version: String,
}

/// `GenericStatus`: how something ended; 0 while it hasn't.
pub(super) const SUCCESS: i32 = 1;
pub(super) const FAILURE: i32 = 2;
pub(super) const TERMINATED: i32 = 3;
pub(super) const TIMEOUT: i32 = 4;
pub(super) const EVICTED: i32 = 8;

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct GenericResult {
    #[proto(1)]
    pub status: i32,
    #[proto(2)]
    pub exception: String,
    #[proto(3)]
    pub exitcode: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct ImageGetOrCreateResponse {
    #[proto(1)]
    pub image_id: String,
    #[proto(2)]
    pub result: Option<GenericResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct ImageJoinStreamingRequest {
    #[proto(1)]
    image_id: String,
    #[proto(2)]
    timeout: f32,
    #[proto(3)]
    last_entry_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
struct ImageJoinStreamingResponse {
    #[proto(1)]
    result: Option<GenericResult>,
    #[proto(3)]
    entry_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SecretGetOrCreateRequest {
    #[proto(3)]
    pub environment_name: String,
    #[proto(4)]
    pub object_creation_type: i32,
    #[proto(5)]
    pub env_dict: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SecretGetOrCreateResponse {
    #[proto(1)]
    pub secret_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct GpuConfig {
    #[proto(2)]
    pub count: u32,
    #[proto(4)]
    pub gpu_type: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct Resources {
    #[proto(2)]
    pub memory_mb: u32,
    #[proto(3)]
    pub milli_cpu: u32,
    #[proto(4)]
    pub gpu_config: Option<GpuConfig>,
}

/// Ports that are open to the internet: none.
#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct PortSpecs {}

/// `NetworkAccessType`: the machine may reach any address.
pub(super) const OPEN: i32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct NetworkAccess {
    #[proto(1)]
    pub network_access_type: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct Sandbox {
    #[proto(1)]
    pub entrypoint_args: Vec<String>,
    #[proto(3)]
    pub image_id: String,
    #[proto(4)]
    pub secret_ids: Vec<String>,
    #[proto(5)]
    pub resources: Option<Resources>,
    #[proto(7)]
    pub timeout_secs: u32,
    #[proto(20)]
    pub open_ports: Option<PortSpecs>,
    #[proto(22)]
    pub network_access: Option<NetworkAccess>,
    /// Sent although it is empty, as the SDK does.
    #[proto(30)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxTag {
    #[proto(1)]
    pub tag_name: String,
    #[proto(2)]
    pub tag_value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxCreateRequest {
    #[proto(1)]
    pub app_id: String,
    #[proto(2)]
    pub definition: Option<Sandbox>,
    #[proto(4)]
    pub tags: Vec<SandboxTag>,
}

/// Names one sandbox: what `SandboxCreate` answers, and what the calls
/// about one take.
#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxId {
    #[proto(1)]
    pub sandbox_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxGetTaskIdResponse {
    #[proto(1)]
    pub task_id: Option<String>,
    #[proto(2)]
    pub task_result: Option<GenericResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxWaitResponse {
    #[proto(1)]
    pub result: Option<GenericResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxTerminateResponse {
    #[proto(1)]
    pub existing_result: Option<GenericResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxListRequest {
    #[proto(1)]
    pub app_id: String,
    #[proto(5)]
    pub tags: Vec<SandboxTag>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxListResponse {
    #[proto(1)]
    pub sandboxes: Vec<SandboxInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Message)]
pub(super) struct SandboxInfo {
    #[proto(1)]
    pub id: String,
}

/// Why a call failed.
#[derive(Debug, Clone)]
pub(super) enum Refused {
    Call(Status),
    /// No token for the calls could be had.
    Token(Status),
}

impl Refused {
    pub fn code(&self) -> Option<Code> {
        match self {
            Refused::Call(status) => Some(status.code()),
            Refused::Token(_) => None,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Refused::Call(status) | Refused::Token(status) => status.message(),
        }
    }
}

impl From<Status> for Refused {
    fn from(status: Status) -> Refused {
        Refused::Call(status)
    }
}

/// An error in the words gRPC has for it in Go.
fn spelled(status: &Status) -> String {
    let code = match status.code() {
        Code::Ok => "OK",
        Code::Cancelled => "Canceled",
        Code::Unknown => "Unknown",
        Code::InvalidArgument => "InvalidArgument",
        Code::DeadlineExceeded => "DeadlineExceeded",
        Code::NotFound => "NotFound",
        Code::AlreadyExists => "AlreadyExists",
        Code::PermissionDenied => "PermissionDenied",
        Code::ResourceExhausted => "ResourceExhausted",
        Code::FailedPrecondition => "FailedPrecondition",
        Code::Aborted => "Aborted",
        Code::OutOfRange => "OutOfRange",
        Code::Unimplemented => "Unimplemented",
        Code::Internal => "Internal",
        Code::Unavailable => "Unavailable",
        Code::DataLoss => "DataLoss",
        Code::Unauthenticated => "Unauthenticated",
    };
    format!("rpc error: code = {code} desc = {}", status.message())
}

impl From<Refused> for String {
    fn from(refused: Refused) -> String {
        match refused {
            Refused::Call(status) => spelled(&status),
            Refused::Token(status) => format!("failed to get auth token: {}", spelled(&status)),
        }
    }
}

/// A token calls are made with, and when to ask for the next.
struct Token {
    value: String,
    until: SystemTime,
}

/// When a token (a JWT) says it runs out, in seconds since 1970.
fn runs_out(token: &str) -> Option<u64> {
    let claims = token.split('.').nth(1)?;
    let claims = URL_SAFE_NO_PAD.decode(claims.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
    claims.get("exp")?.as_u64()
}

/// A connection to Modal with one account's credentials.
pub(super) struct Api {
    channel: Channel,
    token: RefCell<Option<Token>>,
}

fn path(method: &str) -> String {
    format!("/modal.client.ModalClient/{method}")
}

/// A key that lets the server know a call it already got.
fn call_id() -> Result<String, Status> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| Status::internal(e.to_string()))?;
    let hex = format!("{:032x}", u128::from_be_bytes(random));
    let part = |from, to| hex.get(from..to).unwrap_or_default();
    Ok(format!(
        "{}-{}-4{}-a{}-{}",
        part(0, 8),
        part(8, 12),
        part(13, 16),
        part(17, 20),
        part(20, 32)
    ))
}

/// Calls `method`, again when it fails in a way that may pass. A call the
/// server puts off is made again when it says, which counts as no try.
async fn unary<Req: Message, Res: Message>(
    channel: &Channel,
    method: &str,
    request: &Req,
) -> Result<Res, Status> {
    let (id, started) = (call_id()?, Instant::now());
    let (mut tries, mut put_off, mut wait) = (0, 0_u32, FIRST_WAIT);
    loop {
        let mut channel = channel
            .clone()
            .with_metadata("x-idempotency-key", &id)?
            .with_metadata("x-retry-attempt", &tries.to_string())?
            .with_metadata("x-throttle-retry-attempt", &put_off.to_string())?;
        let since = format!("{:.3}", started.elapsed().as_secs_f64());
        if tries > 0 {
            channel = channel.with_metadata("x-retry-delay", &since)?;
        }
        if put_off > 0 {
            channel = channel.with_metadata("x-throttle-retry-delay", &since)?;
        }
        let status = match channel.unary(&path(method), request).await {
            Ok(answer) => return Ok(answer),
            Err(status) => status,
        };
        if let Some(policy) = status.detail::<RetryPolicy>() {
            let asked = Duration::try_from_secs_f32(policy.retry_after_secs);
            let asked = asked.unwrap_or(FIRST_WAIT).max(FIRST_WAIT);
            if started.elapsed().saturating_add(asked) >= PUT_OFF {
                return Err(status);
            }
            put_off = put_off.saturating_add(1);
            sleep(asked).await;
            continue;
        }
        let may_pass = matches!(
            status.code(),
            Code::DeadlineExceeded
                | Code::Unavailable
                | Code::Cancelled
                | Code::Internal
                | Code::Unknown
        );
        if !may_pass || tries >= RETRIES {
            return Err(status);
        }
        sleep(wait).await;
        wait = (wait * 2).min(LONGEST_WAIT);
        tries += 1;
    }
}

impl Api {
    /// A connection to `server`, made on the first call.
    pub fn new(server: &str, id: &str, secret: &str) -> Result<Api, String> {
        let place = server
            .strip_prefix("https://")
            .or_else(|| server.strip_prefix("http://"));
        let place = place.ok_or_else(|| format!("invalid server URL: {server}"))?;
        let place = place.split('/').next().unwrap_or(place);
        let host = place.rsplit_once(':').map_or(place, |(host, _)| host);
        let mut channel = Channel::lazy(server.trim_end_matches('/'), None)
            .with_timeout(TRY)
            .max_message_size(LARGEST);
        for (name, value) in CLIENT.into_iter().chain([
            ("x-modal-host", host),
            ("x-modal-token-id", id),
            ("x-modal-token-secret", secret),
        ]) {
            channel = channel
                .with_metadata(name, value)
                .map_err(|e| spelled(&e))?;
        }
        Ok(Api {
            channel,
            token: RefCell::default(),
        })
    }

    /// The token for the calls, asked for anew halfway through its life.
    async fn token(&self) -> Result<String, Status> {
        let now = SystemTime::now();
        let kept = self
            .token
            .borrow()
            .as_ref()
            .filter(|t| t.until > now)
            .map(|t| t.value.clone());
        if let Some(token) = kept {
            return Ok(token);
        }
        let channel = self.channel.clone().with_timeout(TOKEN_TRY);
        let given: AuthToken = unary(&channel, "AuthTokenGet", &Empty {}).await?;
        if given.token.is_empty() {
            return Err(Status::unauthenticated("the server gave no token"));
        }
        let at = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let lasts = runs_out(&given.token).map_or(TOKEN_LASTS, |end| end.saturating_sub(at));
        self.token.replace(Some(Token {
            value: given.token.clone(),
            until: now + Duration::from_secs(lasts.min(24 * 3600) / 2),
        }));
        Ok(given.token)
    }

    pub async fn call<Req: Message, Res: Message>(
        &self,
        method: &str,
        request: &Req,
    ) -> Result<Res, Refused> {
        let token = self.token().await.map_err(Refused::Token)?;
        let channel = self
            .channel
            .clone()
            .with_metadata("x-modal-auth-token", &token)?;
        Ok(unary(&channel, method, request).await?)
    }

    /// Waits a while for an image to be built: how it ended, once it has.
    /// `seen` is the last entry read, so that the next wait goes on there.
    pub async fn built(
        &self,
        image_id: &str,
        seen: &mut String,
    ) -> Result<Option<GenericResult>, Refused> {
        let request = ImageJoinStreamingRequest {
            image_id: image_id.to_owned(),
            timeout: STREAM,
            last_entry_id: seen.clone(),
        };
        let channel = self.channel.clone().with_timeout(STREAM_LIMIT);
        let mut stream = channel
            .server_streaming(&path("ImageJoinStreaming"), &request)
            .await?;
        while let Some(item) = stream.message().await? {
            let item: ImageJoinStreamingResponse = item;
            if !item.entry_id.is_empty() {
                *seen = item.entry_id;
            }
            // Lines of the build's log are passed over.
            if let Some(result) = item.result.filter(|r| r.status != 0) {
                return Ok(Some(result));
            }
        }
        Ok(None)
    }
}
