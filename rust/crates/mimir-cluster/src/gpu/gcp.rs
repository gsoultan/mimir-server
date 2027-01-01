// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Google Compute Engine: a VM from Google's Deep Learning image, booted
//! with [`Machine::vm_script`], which Google deletes itself once its time
//! is up. A machine's id is the VM's name.

use std::cell::RefCell;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeyPair;
use aws_lc_rs::signature::RSA_PKCS1_SHA256;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use kinetio_http::Method;
use mimir_os::cpus;
use serde_json::{json, Value};

use super::config::Config;
use super::machine::{Machine, TAG};
use super::providers::gpu_name;
use super::rest::{base64url, escape, form, gone_is_fine, list, message, text, Refused, Rest, Web};
use super::Found;

/// Google's Deep Learning VM base image, which carries NVIDIA's driver and
/// CUDA.
const IMAGE: &str = "projects/deeplearning-platform-release/global/images/family/common-cu129-ubuntu-2204-nvidia-580";

/// The machine type for each GPU, and whether the GPU has to be added to
/// it: a T4 is added to an N1 machine, the others come with theirs.
const MACHINES: [(&str, &str, bool); 7] = [
    ("nvidia-tesla-t4", "n1-standard-4", true),
    ("nvidia-l4", "g2-standard-4", false),
    ("nvidia-tesla-a100", "a2-highgpu-1g", false),
    ("nvidia-a100-80gb", "a2-ultragpu-1g", false),
    ("nvidia-l4:4", "g2-standard-48", false),
    ("nvidia-a100-80gb:4", "a2-ultragpu-4g", false),
    ("nvidia-tesla-a100:8", "a2-highgpu-8g", false),
];

/// Where an account signs in when its key doesn't say.
const SIGN_IN: &str = "https://oauth2.googleapis.com/token";

/// A token with less than this left isn't used again.
const MARGIN: Duration = Duration::from_secs(5 * 60);

/// The part of a Google service account key that is used.
pub(super) struct Account {
    project: String,
    email: String,
    key: String,
    sign_in: String,
}

impl Account {
    pub fn parse(text_of_key: &str) -> Result<Account, &'static str> {
        const NOT_ONE: &str = "That isn't a Google Cloud service account key. Make one under IAM → Service accounts → Keys → Add key → JSON, and paste the whole file.";
        let key: Value = serde_json::from_str(text_of_key).map_err(|_| NOT_ONE)?;
        let part = |name| Some(text(&key, name).to_owned()).filter(|v| !v.is_empty());
        let account = || {
            Some(Account {
                project: part("project_id")?,
                email: part("client_email")?,
                key: part("private_key")?,
                sign_in: part("token_uri").unwrap_or_else(|| SIGN_IN.to_owned()),
            })
        };
        account().ok_or(NOT_ONE)
    }

    /// The assertion the account signs in with.
    fn assertion(&self, now: SystemTime) -> Result<String, String> {
        let at = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let quoted = |s: &str| Value::from(s).to_string();
        let head = base64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = format!(
            r#"{{"aud":{},"exp":{},"iat":{at},"iss":{},"scope":"https://www.googleapis.com/auth/compute"}}"#,
            quoted(&self.sign_in),
            at.saturating_add(3600),
            quoted(&self.email),
        );
        let signed = format!("{head}.{}", base64url(claims.as_bytes()));
        let key = rsa_key(&self.key)?;
        let mut signature = vec![0; key.public_modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )
        .map_err(|_| "the service account's key couldn't sign".to_owned())?;
        Ok(format!("{signed}.{}", base64url(&signature)))
    }

    fn zone(&self, zone: &str) -> String {
        format!("/projects/{}/zones/{}", escape(&self.project), escape(zone))
    }
}

/// Reads an RSA key in PEM, in either form.
fn rsa_key(pem: &str) -> Result<KeyPair, String> {
    const NONE: &str = "the service account key has no private key";
    let begun = pem.split_once("-----BEGIN ").map(|(_, rest)| rest);
    let body = begun
        .and_then(|rest| rest.split_once("-----")?.1.split_once("-----END "))
        .map(|(body, _)| body.split_whitespace().collect::<String>())
        .ok_or(NONE)?;
    let der = STANDARD.decode(body).map_err(|_| NONE)?;
    KeyPair::from_pkcs8(&der)
        .or_else(|_| KeyPair::from_der(&der))
        .map_err(|_| "the service account's private key isn't an RSA key".to_owned())
}

/// The VM to create for `m`.
fn instance(m: &Machine) -> Result<Value, String> {
    let (_, kind, added) = MACHINES
        .iter()
        .find(|(gpu, ..)| *gpu == m.gpu)
        .ok_or_else(|| format!("no machine type for {}", m.gpu))?;
    let zone = format!("zones/{}", m.region);
    let mut vm = json!({
        "name": m.name,
        "machineType": format!("{zone}/machineTypes/{kind}"),
        "disks": [{
            "boot": true, "autoDelete": true,
            "initializeParams": {"sourceImage": IMAGE, "diskSizeGb": "100"},
        }],
        "networkInterfaces": [{
            "network": "global/networks/default",
            "accessConfigs": [{"type": "ONE_TO_ONE_NAT", "name": "External NAT"}],
        }],
        "scheduling": {
            "onHostMaintenance": "TERMINATE",
            "automaticRestart": false,
            "instanceTerminationAction": "DELETE",
            "maxRunDuration": {"seconds": m.timeout.as_secs().to_string()},
        },
        "metadata": {"items": [{"key": "startup-script", "value": m.vm_script()}]},
        "labels": {TAG: m.worker_id},
    });
    if let (true, Some(vm)) = (*added, vm.as_object_mut()) {
        let kind = format!("{zone}/acceleratorTypes/{}", gpu_name(&m.gpu));
        let gpus = json!([{"acceleratorType": kind, "acceleratorCount": m.gpus.max(1)}]);
        vm.insert("guestAccelerators".to_owned(), gpus);
    }
    Ok(vm)
}

/// What went wrong with an operation, if anything did.
fn failure(operation: &Value) -> Option<String> {
    let error = list(operation.get("error")?, "errors").first()?;
    Some(format!(
        "{}: {}",
        text(error, "code"),
        text(error, "message")
    ))
}

/// A token and the account it is for.
struct Token {
    /// The email and key, since a key may be replaced.
    of: (String, String),
    value: String,
    expires: SystemTime,
}

#[derive(Debug)]
pub(super) struct Gcp {
    api: Rest,
    /// The last account's: a console rents with one.
    token: RefCell<Option<Token>>,
    /// Where to sign in instead of where the key says, for tests.
    sign_in: Option<String>,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token")
    }
}

impl Gcp {
    pub fn new(web: Web) -> Gcp {
        Gcp {
            api: Rest::new(web, "https://compute.googleapis.com/compute/v1"),
            token: RefCell::default(),
            sign_in: None,
        }
    }

    /// An access token for the config's account, signing in again when the
    /// last is about to run out.
    async fn token(&self, config: &Config) -> Result<(String, Account), String> {
        let account = Account::parse(&config.token_secret)?;
        let now = SystemTime::now();
        let of = (account.email.clone(), account.key.clone());
        let kept = self
            .token
            .borrow()
            .as_ref()
            .filter(|t| t.of == of && t.expires > now + MARGIN)
            .map(|t| t.value.clone());
        if let Some(value) = kept {
            return Ok((value, account));
        }
        let (assertion, account) =
            cpus::aside(move || account.assertion(SystemTime::now()).map(|a| (a, account))).await?;
        let url = self.sign_in.as_ref().unwrap_or(&account.sign_in);
        let body = form([
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", &assertion),
        ]);
        let answer = self
            .api
            .http()
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let said: Value = serde_json::from_slice(answer.body()).unwrap_or_default();
        let value = text(&said, "access_token").to_owned();
        if value.is_empty() {
            let why = match text(&said, "error_description") {
                "" => message(answer.body()),
                why => why.to_owned(),
            };
            return Err(format!("Google refused the service account: {why}"));
        }
        let lasts = said.get("expires_in").and_then(Value::as_u64).unwrap_or(0);
        self.token.replace(Some(Token {
            of,
            value: value.clone(),
            // No answer makes it last longer than Google's do.
            expires: now + Duration::from_secs(lasts.min(3600)),
        }));
        Ok((value, account))
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let (token, account) = self.token(config).await?;
        let vm = instance(m)?;
        let zone = account.zone(&m.region);
        let path = format!("{zone}/instances");
        let mut made = self
            .api
            .make(Method::Post, &path, &token, Some(&vm))
            .await?;
        // Creating can still fail, such as when the zone has no GPU free;
        // wait to hear.
        for _ in 0..3 {
            let name = text(&made, "name");
            if name.is_empty() || text(&made, "status") == "DONE" {
                break;
            }
            let path = format!("{zone}/operations/{}/wait", escape(name));
            made = self.api.make(Method::Post, &path, &token, None).await?;
        }
        match failure(&made) {
            Some(why) => Err(why),
            None => Ok(m.name.clone()),
        }
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let (token, account) = self.token(config).await?;
        let path = format!("{}/instances/{}", account.zone(&config.region), escape(id));
        match self.api.call(Method::Get, &path, &token, None).await {
            Ok(vm) => {
                let over = matches!(
                    text(&vm, "status"),
                    "STOPPING" | "STOPPED" | "SUSPENDING" | "SUSPENDED" | "TERMINATED"
                );
                Ok(over.then_some(None))
            }
            Err(Refused::NotFound(_)) => Ok(Some(None)),
            Err(refused) => Err(refused.into()),
        }
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let (token, account) = self.token(config).await?;
        let path = format!("{}/instances/{}", account.zone(&config.region), escape(id));
        gone_is_fine(self.api.call(Method::Delete, &path, &token, None).await)
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        let (token, account) = self.token(config).await?;
        let filter = escape(&format!("labels.{TAG} = {worker_id:?}"));
        let zone = account.zone(&config.region);
        let path = format!("{zone}/instances?filter={filter}");
        let found = self.api.call(Method::Get, &path, &token, None).await?;
        let found = list(&found, "items").iter();
        Ok(found.map(|vm| Found::sure(text(vm, "name"))).collect())
    }
}

#[cfg(test)]
impl Gcp {
    pub fn at(base: &str) -> Gcp {
        Gcp::over(Web::default(), base)
    }

    pub fn over(web: Web, base: &str) -> Gcp {
        Gcp {
            api: Rest::new(web, base),
            token: RefCell::default(),
            sign_in: Some(format!("{base}/token")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::tests::machine;
    use super::*;

    #[test]
    fn an_account_signs_in() {
        let go: Value = serde_json::from_str(include_str!("../../testdata/gcp.json")).unwrap();
        let at = UNIX_EPOCH + Duration::from_secs(go["at"].as_u64().unwrap());
        for (form, title) in [("pkcs8", "PRIVATE KEY"), ("pkcs1", "RSA PRIVATE KEY")] {
            let body = go[form].as_str().unwrap();
            let account = Account {
                project: "p".to_owned(),
                email: "mimir@proj.iam.gserviceaccount.com".to_owned(),
                key: format!("-----BEGIN {title}-----\n{body}\n-----END {title}-----\n"),
                sign_in: SIGN_IN.to_owned(),
            };
            assert_eq!(account.assertion(at).unwrap(), go["jwt"].as_str().unwrap());
        }
        for bad in [
            "",
            "-----BEGIN X-----",
            "-----BEGIN X-----\nAA==\n-----END X-----",
        ] {
            assert!(rsa_key(bad).is_err());
        }
    }

    #[test]
    fn machines_are_made() {
        let go: Value = serde_json::from_str(include_str!("../../testdata/gcp.json")).unwrap();
        for (i, gpu) in ["nvidia-tesla-t4", "nvidia-l4:4"].iter().enumerate() {
            let m = Machine {
                gpu: (*gpu).to_owned(),
                region: "us-central1-a".to_owned(),
                ..machine()
            };
            assert_eq!(instance(&m).unwrap(), go["instances"][i]);
        }
        let offered = super::super::provider("gcp").unwrap().gpus;
        for gpu in offered {
            assert!(MACHINES.iter().any(|(id, ..)| *id == gpu.id), "{}", gpu.id);
        }
    }
}
