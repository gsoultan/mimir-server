// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! modal.com: a GPU sandbox running NVIDIA's CUDA image, which Modal stops
//! itself once its time is up.

use mimir_log as log;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kinetio::time::sleep;
use kinetio_http::grpc::Code;
use mimir_os::cpus;

use super::aws_auth::env;
use super::config::Config;
use super::machine::{Env, Machine, TAG};
use super::modal_api::{
    Api, AppGetOrCreateRequest, AppGetOrCreateResponse, BaseImage, EnvironmentGetOrCreateRequest,
    EnvironmentGetOrCreateResponse, GenericResult, GpuConfig, Image, ImageGetOrCreateRequest,
    ImageGetOrCreateResponse, NetworkAccess, PortSpecs, Refused, Resources, Sandbox,
    SandboxCreateRequest, SandboxGetTaskIdResponse, SandboxId, SandboxListRequest,
    SandboxListResponse, SandboxTag, SandboxTerminateResponse, SandboxWaitResponse,
    SecretGetOrCreateRequest, SecretGetOrCreateResponse, CREATE_IF_MISSING, EPHEMERAL, EVICTED,
    FAILURE, OPEN, SUCCESS, TERMINATED, TIMEOUT,
};
use super::Found;

/// The Modal app the machines run under, as listed under Apps on
/// modal.com.
const APP: &str = "mimir-worker";

/// The container they run, one Dockerfile for each layer: NVIDIA's CUDA
/// runtime, which carries the libraries the GPU backend loads, and curl to
/// fetch the program. Modal builds it once and keeps it.
const BASE: &str = "FROM nvidia/cuda:12.6.3-runtime-ubuntu24.04";
const CURL: &str = "RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates && rm -rf /var/lib/apt/lists/*";

/// How often a sandbox is asked whether it runs yet, and for how long: a
/// GPU may have to come free first.
const POLL: Duration = Duration::from_millis(500);
const SCHEDULING: Duration = Duration::from_secs(21 * 60);

/// What the console's environment and ~/.modal.toml say.
#[derive(Debug, Default, PartialEq, Eq)]
struct Profile {
    server: String,
    token_id: String,
    token_secret: String,
    environment: String,
    builder: String,
}

/// The profiles of a .modal.toml: tables of text and true or false.
fn profiles(file: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut all: Vec<(String, HashMap<String, String>)> = Vec::new();
    for line in file.lines().map(str::trim) {
        if let Some((name, _)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            let name = name.trim().trim_matches(['"', '\'']);
            all.push((name.to_owned(), HashMap::new()));
        } else if let (Some((name, value)), Some((_, profile))) =
            (line.split_once('='), all.last_mut())
        {
            let value = value.trim();
            let quote = value.chars().next().filter(|c| "\"'".contains(*c));
            let value = match quote {
                Some(quote) => value.get(1..).and_then(|v| v.split(quote).next()),
                None => value.split('#').next().map(str::trim),
            };
            let name = name.trim().to_owned();
            profile.insert(name, value.unwrap_or("").to_owned());
        }
    }
    all
}

impl Profile {
    /// The profile `named`, or the active one, of `file`.
    fn pick(file: &str, named: Option<&str>) -> Profile {
        let mut all = profiles(file).into_iter();
        let picked = all.find(|(name, p)| match named {
            Some(named) => name == named,
            None => p.get("active").is_some_and(|a| a == "true"),
        });
        let mut picked = picked.map(|(_, p)| p).unwrap_or_default();
        let mut part = |name| picked.remove(name).unwrap_or_default();
        Profile {
            server: part("server_url"),
            token_id: part("token_id"),
            token_secret: part("token_secret"),
            environment: part("environment"),
            builder: part("image_builder_version"),
        }
    }

    /// Reads the file, and what the environment says instead of it.
    fn load() -> Result<Profile, String> {
        let path = match env("MODAL_CONFIG_PATH") {
            Some(path) => path.into(),
            None => std::env::home_dir().unwrap_or_default().join(".modal.toml"),
        };
        let file = match std::fs::read_to_string(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                let path = path.display();
                return Err(format!("failed to read config file: reading {path}: {e}"));
            }
        };
        let mut profile = Profile::pick(&file, env("MODAL_PROFILE").as_deref());
        for (field, name) in [
            (&mut profile.server, "MODAL_SERVER_URL"),
            (&mut profile.token_id, "MODAL_TOKEN_ID"),
            (&mut profile.token_secret, "MODAL_TOKEN_SECRET"),
            (&mut profile.environment, "MODAL_ENVIRONMENT"),
            (&mut profile.builder, "MODAL_IMAGE_BUILDER_VERSION"),
        ] {
            if let Some(value) = env(name) {
                *field = value;
            }
        }
        if profile.server.is_empty() {
            "https://api.modal.com:443".clone_into(&mut profile.server);
        }
        Ok(profile)
    }
}

/// An account's connection, and the profile it was made with.
struct Account {
    api: Api,
    environment: String,
    builder: String,
}

/// An account, and the token id and secret the config had for it.
type Kept = ((String, String), Rc<Account>);

#[derive(Default)]
pub(super) struct Modal {
    /// The last account's, with the token it was made for.
    account: RefCell<Option<Kept>>,
    /// A server to call instead of Modal's, for tests.
    at: Option<String>,
}

impl std::fmt::Debug for Modal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Modal")
    }
}

/// The GPU as Modal takes it: `h100:8` is eight H100s.
fn gpu(name: &str) -> Result<GpuConfig, String> {
    let (gpu_type, count) = match name.split_once(':') {
        Some((kind, count)) => {
            let n = count.parse().ok().filter(|n| *n > 0);
            let wrong = || format!("invalid GPU count: {count}, value must be a positive integer");
            (kind, n.ok_or_else(wrong)?)
        }
        None => (name, 1),
    };
    Ok(GpuConfig {
        count,
        gpu_type: gpu_type.to_uppercase(),
    })
}

/// The sandbox to create for `m`.
fn sandbox(m: &Machine, image_id: String, secret_ids: Vec<String>) -> Result<Sandbox, String> {
    Ok(Sandbox {
        entrypoint_args: vec!["sh".to_owned(), "-c".to_owned(), m.script()],
        image_id,
        secret_ids,
        resources: Some(Resources {
            memory_mb: m.memory_mib,
            milli_cpu: m.cpu.saturating_mul(1000),
            gpu_config: Some(gpu(&m.gpu)?),
        }),
        timeout_secs: u32::try_from(m.timeout.as_secs()).unwrap_or(u32::MAX),
        open_ports: Some(PortSpecs {}),
        network_access: Some(NetworkAccess {
            network_access_type: OPEN,
        }),
        name: Some(String::new()),
    })
}

/// The tag that says which worker a sandbox is for.
fn tags(worker_id: &str) -> Vec<SandboxTag> {
    vec![SandboxTag {
        tag_name: TAG.to_owned(),
        tag_value: worker_id.to_owned(),
    }]
}

/// What went wrong with building an image, if anything did.
fn failure(image_id: &str, result: &GenericResult) -> Option<String> {
    let how = match result.status {
        SUCCESS => return None,
        FAILURE | EVICTED => format!("failed with the exception:\n{}", result.exception),
        TERMINATED => "terminated due to external shut-down. Please try again.".to_owned(),
        TIMEOUT => "timed out. Please try again with a larger timeout parameter.".to_owned(),
        other => format!("failed with unknown status: {other}"),
    };
    Some(format!("RemoteError: Image build for {image_id} {how}"))
}

/// The call about sandbox `id`: those not made by the first of Modal's
/// backends have their own.
fn about(id: &str, method: &str) -> String {
    let first = id
        .strip_prefix("sb-")
        .is_some_and(|rest| rest.len() == 22 && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
    format!("{method}{}", if first { "" } else { "V2" })
}

impl Account {
    async fn app(&self) -> Result<String, String> {
        let request = AppGetOrCreateRequest {
            app_name: APP.to_owned(),
            environment_name: self.environment.clone(),
            object_creation_type: CREATE_IF_MISSING,
        };
        let app: Result<AppGetOrCreateResponse, _> =
            self.api.call("AppGetOrCreate", &request).await;
        match app {
            Ok(app) => Ok(app.app_id),
            Err(e) if e.code() == Some(Code::NotFound) => {
                Err(format!("NotFoundError: App '{APP}' not found"))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The version of Modal's image builder the environment is set to.
    async fn builder(&self) -> Result<String, String> {
        if !self.builder.is_empty() {
            return Ok(self.builder.clone());
        }
        let request = EnvironmentGetOrCreateRequest {
            deployment_name: self.environment.clone(),
        };
        let method = "EnvironmentGetOrCreate";
        let answer: EnvironmentGetOrCreateResponse = self.api.call(method, &request).await?;
        let settings = answer.metadata.and_then(|m| m.settings);
        Ok(settings.unwrap_or_default().image_builder_version)
    }

    /// Builds one layer unless Modal has it; its id.
    async fn layer(&self, app: &str, builder: &str, image: Image) -> Result<String, String> {
        let request = ImageGetOrCreateRequest {
            image: Some(image),
            app_id: app.to_owned(),
            builder_version: builder.to_owned(),
        };
        let made: ImageGetOrCreateResponse = self.api.call("ImageGetOrCreate", &request).await?;
        let mut result = made.result.filter(|r| r.status != 0);
        let mut seen = String::new();
        // The launcher bounds the whole start.
        let result = loop {
            if let Some(result) = result {
                break result;
            }
            result = self.api.built(&made.image_id, &mut seen).await?;
        };
        match failure(&made.image_id, &result) {
            Some(why) => Err(why),
            None => Ok(made.image_id),
        }
    }

    async fn image(&self, app: &str) -> Result<String, String> {
        let builder = self.builder().await?;
        let base = Image {
            base_images: Vec::new(),
            dockerfile_commands: vec![BASE.to_owned()],
        };
        let base = self.layer(app, &builder, base).await?;
        let with_curl = Image {
            base_images: vec![BaseImage {
                image_id: base,
                docker_tag: "base".to_owned(),
            }],
            dockerfile_commands: vec!["FROM base".to_owned(), CURL.to_owned()],
        };
        self.layer(app, &builder, with_curl).await
    }

    /// Hands Modal part of the machine's environment to keep for it.
    async fn secret(&self, env: &Env) -> Result<String, String> {
        let request = SecretGetOrCreateRequest {
            environment_name: self.environment.clone(),
            object_creation_type: EPHEMERAL,
            env_dict: env.clone(),
        };
        let method = "SecretGetOrCreate";
        let made: SecretGetOrCreateResponse = self.api.call(method, &request).await?;
        Ok(made.secret_id)
    }

    async fn terminate(&self, id: &str) -> Result<(), Refused> {
        let request = SandboxId {
            sandbox_id: id.to_owned(),
        };
        let method = about(id, "SandboxTerminate");
        let _: SandboxTerminateResponse = self.api.call(&method, &request).await?;
        Ok(())
    }

    /// Waits until the sandbox runs. One that can't is stopped, so that it
    /// doesn't start later with nobody waiting for it.
    async fn scheduled(&self, id: &str) -> Result<(), String> {
        let request = SandboxId {
            sandbox_id: id.to_owned(),
        };
        let method = about(id, "SandboxGetTaskId");
        let begun = Instant::now();
        let why = loop {
            let last = begun.elapsed().saturating_add(POLL) >= SCHEDULING;
            let asked: Result<SandboxGetTaskIdResponse, _> = self.api.call(&method, &request).await;
            match asked {
                Ok(SandboxGetTaskIdResponse {
                    task_id: Some(task),
                    ..
                }) if !task.is_empty() => return Ok(()),
                Ok(SandboxGetTaskIdResponse {
                    task_result: Some(result),
                    ..
                }) => {
                    let why = match result.exception.as_str() {
                        "" => format!("Sandbox {id} has already finished"),
                        why => why.to_owned(),
                    };
                    return Err(format!("ConflictError: {why}"));
                }
                Err(e) => match e.code() {
                    Some(Code::Unavailable | Code::DeadlineExceeded | Code::Internal) if !last => {}
                    Some(Code::Unavailable | Code::DeadlineExceeded) => break None,
                    _ => break Some(e.into()),
                },
                Ok(_) if last => break None,
                Ok(_) => {}
            }
            sleep(POLL).await;
        };
        if let Err(error) = self.terminate(id).await {
            let error = error.message();
            log::warn(
                "gpucloud: stop a sandbox that never ran",
                &[("machine", id.into()), ("error", error.to_string().into())],
            );
        }
        Err(why.unwrap_or_else(|| {
            "ResourceExhaustedError: Insufficient capacity to create sandbox.".to_owned()
        }))
    }
}

impl Modal {
    /// The connection for the config's token, the last one while the token
    /// is the same.
    async fn account(&self, config: &Config) -> Result<Rc<Account>, String> {
        let of = (config.token_id.clone(), config.token_secret.clone());
        let kept = self
            .account
            .borrow()
            .as_ref()
            .map(|(o, a)| (*o == of, a.clone()));
        if let Some((true, account)) = kept {
            return Ok(account);
        }
        let mut profile = cpus::aside(Profile::load).await?;
        for (field, given) in [
            (&mut profile.token_id, &of.0),
            (&mut profile.token_secret, &of.1),
        ] {
            if !given.is_empty() {
                field.clone_from(given);
            }
        }
        if profile.token_id.is_empty() || profile.token_secret.is_empty() {
            return Err("missing credentials, please set them in .modal.toml, environment variables, or via NewClientWithOptions()".to_owned());
        }
        let server = self.at.as_ref().unwrap_or(&profile.server);
        let account = Rc::new(Account {
            api: Api::new(server, &profile.token_id, &profile.token_secret)?,
            environment: profile.environment,
            builder: profile.builder,
        });
        self.account.replace(Some((of, account.clone())));
        Ok(account)
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let account = self.account(config).await?;
        let app = account.app().await?;
        let image = account.image(&app).await?;
        let mut secrets = Vec::new();
        for env in [&m.secrets, &m.env] {
            if !env.is_empty() {
                secrets.push(account.secret(env).await?);
            }
        }
        let request = SandboxCreateRequest {
            app_id: app,
            definition: Some(sandbox(m, image, secrets)?),
            tags: tags(&m.worker_id),
        };
        let made: Result<SandboxId, _> = account.api.call("SandboxCreate", &request).await;
        let id = match made {
            Ok(made) => made.sandbox_id,
            Err(e) if e.code() == Some(Code::AlreadyExists) => {
                return Err(format!("AlreadyExistsError: {}", e.message()));
            }
            Err(e) => return Err(e.into()),
        };
        account.scheduled(&id).await?;
        Ok(id)
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let account = self.account(config).await?;
        let request = SandboxId {
            sandbox_id: id.to_owned(),
        };
        let method = about(id, "SandboxWait");
        let answer: SandboxWaitResponse = account.api.call(&method, &request).await?;
        let ended = answer.result.filter(|r| r.status != 0);
        Ok(ended.map(|r| {
            Some(match r.status {
                TIMEOUT => 124,
                TERMINATED => 137,
                _ => r.exitcode,
            })
        }))
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let account = self.account(config).await?;
        Ok(account.terminate(id).await?)
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        let account = self.account(config).await?;
        let request = SandboxListRequest {
            app_id: account.app().await?,
            tags: tags(worker_id),
        };
        let all: SandboxListResponse = account.api.call("SandboxListV2", &request).await?;
        Ok(all
            .sandboxes
            .into_iter()
            .map(|s| Found::sure(s.id))
            .collect())
    }
}

#[cfg(test)]
impl Modal {
    pub fn at(server: &str) -> Modal {
        Modal {
            at: Some(server.to_owned()),
            ..Modal::default()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_is_read() {
        let file = "# mine\n[old]\ntoken_id = \"ak-old\" # x\ntoken_secret = 'as-old'\n\n[new]\nactive = true # on\ntoken_id = \"ak-new\"\ntoken_secret=\"as-#new\"\nenvironment = \"dev\"\n";
        let new = Profile::pick(file, None);
        assert_eq!(
            (new.token_id.as_str(), new.token_secret.as_str()),
            ("ak-new", "as-#new")
        );
        assert_eq!(new.environment, "dev");
        assert_eq!(Profile::pick(file, Some("old")).token_secret, "as-old");
        assert_eq!(Profile::pick(file, Some("none")), Profile::default());
        assert_eq!(Profile::pick("[a\n=\nx = \"\n", None), Profile::default());
    }

    #[test]
    fn gpus_are_counted() {
        assert_eq!(
            gpu("l4").unwrap(),
            GpuConfig {
                count: 1,
                gpu_type: "L4".to_owned()
            }
        );
        assert_eq!(
            gpu("h100:8").unwrap(),
            GpuConfig {
                count: 8,
                gpu_type: "H100".to_owned()
            }
        );
        assert_eq!(
            gpu("a:0").unwrap_err(),
            "invalid GPU count: 0, value must be a positive integer"
        );
    }
}
