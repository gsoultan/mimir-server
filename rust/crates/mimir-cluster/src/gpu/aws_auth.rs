// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whose AWS account a call is made for: finding the console's own
//! credentials where AWS's tools keep them, and signing with them
//! (Signature Version 4).
//!
//! Found in this order, as the AWS SDK does: the profile `AWS_PROFILE`
//! names, the environment's keys, a web identity (as Kubernetes gives), the
//! default profile's keys, the container's address, and the instance's
//! role. A profile that signs in with SSO, runs a program or takes on
//! another role isn't read.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use kinetio_http::client::{Client, ClientResponse};
use kinetio_http::Method;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::rest::{form, text};
use super::xml;

/// Temporary credentials with less than this left are fetched again.
const MARGIN: Duration = Duration::from_secs(5 * 60);

/// Where an instance asks about itself.
const INSTANCE: &str = "http://169.254.169.254";

/// Where a container's relative address is.
const CONTAINER: &str = "http://169.254.170.2";

/// The value of an environment variable that is set to something.
pub(super) fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Credentials {
    id: String,
    secret: String,
    /// Goes along with temporary ones.
    session: String,
    /// When temporary ones run out.
    expires: Option<SystemTime>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    pub fn fixed(id: &str, secret: &str) -> Credentials {
        Credentials {
            id: id.to_owned(),
            secret: secret.to_owned(),
            session: String::new(),
            expires: None,
        }
    }

    pub fn lasts(&self, now: SystemTime) -> bool {
        self.expires.is_none_or(|at| at > now + MARGIN)
    }

    /// From the JSON an instance or a container is given.
    fn from_json(body: &[u8]) -> Option<Credentials> {
        let given: Value = serde_json::from_slice(body).ok()?;
        let part = |name| text(&given, name).to_owned();
        let found = Credentials {
            id: part("AccessKeyId"),
            secret: part("SecretAccessKey"),
            session: part("Token"),
            expires: Some(moment(text(&given, "Expiration"))),
        };
        Some(found).filter(|c| !c.id.is_empty() && !c.secret.is_empty())
    }
}

/// A moment AWS wrote; one that can't be read is over.
fn moment(written: &str) -> SystemTime {
    DateTime::parse_from_rfc3339(written).map_or(SystemTime::UNIX_EPOCH, SystemTime::from)
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    // A key may be of any length, so this is never `None`.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else {
        return Vec::new();
    };
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// The headers of a signed POST of the form `body` to `url`, which has no
/// query; `None` when `url` is no address. `host` and `content-length` are
/// signed and left to the client to send.
pub(super) fn sign(
    credentials: &Credentials,
    url: &str,
    body: &str,
    service: &str,
    region: &str,
    at: SystemTime,
) -> Option<Vec<(&'static str, String)>> {
    const FORM: &str = "application/x-www-form-urlencoded; charset=utf-8";
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let usual = if scheme == "https" { ":443" } else { ":80" };
    let host = host.strip_suffix(usual).unwrap_or(host);
    let at = DateTime::<Utc>::from(at);
    let (day, time) = (
        at.format("%Y%m%d").to_string(),
        at.format("%Y%m%dT%H%M%SZ").to_string(),
    );
    let mut headers = vec![
        ("content-type", FORM.to_owned()),
        ("x-amz-date", time.clone()),
    ];
    let mut names = "content-length;content-type;host;x-amz-date".to_owned();
    let mut lines = format!(
        "content-length:{}\ncontent-type:{FORM}\nhost:{host}\nx-amz-date:{time}\n",
        body.len()
    );
    if !credentials.session.is_empty() {
        names.push_str(";x-amz-security-token");
        let _ = writeln!(lines, "x-amz-security-token:{}", credentials.session);
        headers.push(("x-amz-security-token", credentials.session.clone()));
    }
    let request = format!(
        "POST\n/{path}\n\n{lines}\n{names}\n{}",
        hex(&Sha256::digest(body))
    );
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let signed = format!(
        "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
        hex(&Sha256::digest(request))
    );
    let start = format!("AWS4{}", credentials.secret).into_bytes();
    let key = [&day, region, service, "aws4_request"]
        .into_iter()
        .fold(start, |key, part| mac(&key, part));
    headers.push((
        "authorization",
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={}",
            credentials.id,
            hex(&mac(&key, &signed))
        ),
    ));
    Some(headers)
}

/// The sections of a file like ~/.aws/credentials, with "profile " taken
/// off their names.
fn sections(file: &str) -> HashMap<String, HashMap<String, String>> {
    let mut all: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut here = String::new();
    for line in file.lines() {
        let whole = line.trim();
        if whole.is_empty() || whole.starts_with(['#', ';']) {
            continue;
        }
        if let Some(name) = whole.strip_prefix('[').and_then(|l| l.split_once(']')) {
            let name = name.0.trim();
            here = name
                .strip_prefix("profile ")
                .unwrap_or(name)
                .trim()
                .to_owned();
        } else if let (Some((name, value)), false) =
            (whole.split_once('='), line.starts_with([' ', '\t']))
        {
            let section = all.entry(here.clone()).or_default();
            section.insert(name.trim().to_lowercase(), value.trim().to_owned());
        }
    }
    all
}

/// The keys a profile holds in the files at `paths`, the last winning.
fn profile_keys(paths: &[PathBuf], name: &str) -> Option<Credentials> {
    let mut found = None;
    for path in paths {
        let Ok(file) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut all = sections(&file);
        let Some(profile) = all.remove(name) else {
            continue;
        };
        let part = |name: &str| profile.get(name).cloned().unwrap_or_default();
        let keys = Credentials {
            id: part("aws_access_key_id"),
            secret: part("aws_secret_access_key"),
            session: part("aws_session_token"),
            expires: None,
        };
        if !keys.id.is_empty() && !keys.secret.is_empty() {
            found = Some(keys);
        }
    }
    found
}

/// The files AWS's tools keep profiles in.
fn profile_files() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default().join(".aws");
    let at = |name: &str, usual: &str| env(name).map_or_else(|| home.join(usual), PathBuf::from);
    vec![
        at("AWS_CONFIG_FILE", "config"),
        at("AWS_SHARED_CREDENTIALS_FILE", "credentials"),
    ]
}

/// Reads a small file off the core.
async fn read(path: String) -> Result<String, String> {
    kinetio::spawn_blocking(move || {
        std::fs::read_to_string(&path)
            .map(|s| s.trim().to_owned())
            .map_err(|e| format!("{path}: {e}"))
    })
    .await
}

/// Finds the console's own credentials.
#[derive(Debug)]
pub(super) struct Finder {
    http: Client,
    /// Asks the machine it runs on, which no proxy reaches.
    near: Client,
}

/// The body of a good answer.
fn good(answer: ClientResponse, whose: &str) -> Result<Vec<u8>, String> {
    match answer.status().as_u16() {
        200 => Ok(answer.into_body()),
        status => Err(format!("{whose} answered HTTP {status}")),
    }
}

impl Finder {
    pub fn new(http: Client) -> Finder {
        let near = Client::builder()
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(1))
            .build();
        Finder { http, near }
    }

    pub async fn find(&self, region: &str) -> Result<Credentials, String> {
        let named = env("AWS_PROFILE").or_else(|| env("AWS_DEFAULT_PROFILE"));
        if named.is_none() {
            let id = env("AWS_ACCESS_KEY_ID").or_else(|| env("AWS_ACCESS_KEY"));
            let secret = env("AWS_SECRET_ACCESS_KEY").or_else(|| env("AWS_SECRET_KEY"));
            if let (Some(id), Some(secret)) = (id, secret) {
                let mut keys = Credentials::fixed(&id, &secret);
                keys.session = env("AWS_SESSION_TOKEN").unwrap_or_default();
                return Ok(keys);
            }
            let identity = env("AWS_WEB_IDENTITY_TOKEN_FILE").zip(env("AWS_ROLE_ARN"));
            if let Some((file, role)) = identity {
                return self.web_identity(region, file, &role).await;
            }
        }
        let profile = named.clone().unwrap_or_else(|| "default".to_owned());
        let keys = kinetio::spawn_blocking(move || profile_keys(&profile_files(), &profile)).await;
        if let Some(keys) = keys {
            return Ok(keys);
        }
        if let Some(name) = named {
            return Err(format!("the profile {name:?} holds no access key"));
        }
        let relative = env("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI");
        let whole = env("AWS_CONTAINER_CREDENTIALS_FULL_URI");
        let container = relative.map(|path| format!("{CONTAINER}{path}")).or(whole);
        match container {
            Some(url) => self.container(&url).await,
            None => self.instance(INSTANCE).await,
        }
    }

    /// Trades the token Kubernetes keeps in a file for credentials.
    async fn web_identity(
        &self,
        region: &str,
        file: String,
        role: &str,
    ) -> Result<Credentials, String> {
        let token = read(file).await?;
        let session = env("AWS_ROLE_SESSION_NAME").unwrap_or_else(|| "mimir-server".to_owned());
        let body = form([
            ("Action", "AssumeRoleWithWebIdentity"),
            ("RoleArn", role),
            ("RoleSessionName", &session),
            ("Version", "2011-06-15"),
            ("WebIdentityToken", &token),
        ]);
        let named = env("AWS_ENDPOINT_URL_STS").or_else(|| env("AWS_ENDPOINT_URL"));
        let china = if region.starts_with("cn-") { ".cn" } else { "" };
        let url = named.unwrap_or_else(|| format!("https://sts.{region}.amazonaws.com{china}/"));
        let answer = self
            .http
            .post(&url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let read = answer.text().and_then(xml::parse).unwrap_or_default();
        let part = |name| {
            let path = ["AssumeRoleWithWebIdentityResult", "Credentials", name];
            read.text_at(&path).to_owned()
        };
        let id = part("AccessKeyId");
        if id.is_empty() {
            let status = answer.status().as_u16();
            let why = read.text_at(&["Error", "Message"]);
            return Err(format!("taking on the role {role}: {why} (HTTP {status})"));
        }
        Ok(Credentials {
            id,
            secret: part("SecretAccessKey"),
            session: part("SessionToken"),
            expires: Some(moment(&part("Expiration"))),
        })
    }

    /// Asks the address a container was given.
    async fn container(&self, url: &str) -> Result<Credentials, String> {
        let mut request = self.near.get(url);
        let token = match env("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE") {
            Some(file) => Some(read(file).await?),
            None => env("AWS_CONTAINER_AUTHORIZATION_TOKEN"),
        };
        if let Some(token) = token {
            request = request.header("authorization", &token);
        }
        let answer = request.send().await.map_err(|e| e.to_string())?;
        let body = good(answer, "the container's address")?;
        Credentials::from_json(&body)
            .ok_or_else(|| "the container's address gave no credentials".to_owned())
    }

    /// Asks the instance this runs on for its role's credentials.
    pub(super) async fn instance(&self, base: &str) -> Result<Credentials, String> {
        const NONE: &str = "no EC2 IMDS role found";
        let off = env("AWS_EC2_METADATA_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if off {
            return Err(format!("{NONE}, access disabled to EC2 IMDS via client option, or \"AWS_EC2_METADATA_DISABLED\" environment variable"));
        }
        let ask = async |method, path: &str, header: (&str, &str)| {
            let url = format!("{base}/latest/{path}");
            let request = self.near.request(method, &url).header(header.0, header.1);
            let answer = request.send().await.map_err(|e| format!("{NONE}, {e}"))?;
            good(answer, "EC2 IMDS").map_err(|e| format!("{NONE}, {e}"))
        };
        let lasts = ("x-aws-ec2-metadata-token-ttl-seconds", "300");
        let token = ask(Method::Put, "api/token", lasts).await?;
        let token = String::from_utf8_lossy(&token).trim().to_owned();
        let with = ("x-aws-ec2-metadata-token", token.as_str());
        let roles = "meta-data/iam/security-credentials/";
        let role = ask(Method::Get, roles, with).await?;
        let role = String::from_utf8_lossy(&role);
        let role = role.lines().next().unwrap_or("").trim();
        if role.is_empty() {
            return Err(NONE.to_owned());
        }
        let body = ask(Method::Get, &format!("{roles}{role}"), with).await?;
        Credentials::from_json(&body).ok_or_else(|| NONE.to_owned())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_signed_as_go_signs_them() {
        let go = include_str!("../../testdata/aws.json");
        let go: Value = serde_json::from_str(go).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(go["at"].as_u64().unwrap());
        let signed = go["signed"].as_array().unwrap();
        assert_eq!(signed.len(), 4);
        for case in signed {
            let mut keys = Credentials::fixed("AKIAEXAMPLE", "secret");
            case["session"]
                .as_str()
                .unwrap()
                .clone_into(&mut keys.session);
            let (url, body) = (case["url"].as_str().unwrap(), go["body"].as_str().unwrap());
            let ours = sign(&keys, url, body, "ec2", "eu-west-1", at).unwrap();
            let ours: Value = ours.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
            assert_eq!(ours, case["headers"], "{url}");
        }
    }

    #[test]
    fn profiles_are_read() {
        let dir = std::env::temp_dir().join(format!("mimir-aws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (config, keys) = (dir.join("config"), dir.join("credentials"));
        std::fs::write(&config, "# mine\n[profile work]\nregion = eu-west-1\naws_access_key_id=AKIAC\naws_secret_access_key = c\ns3 =\n  max = 1\n").unwrap();
        std::fs::write(&keys, "[default]\naws_access_key_id = AKIAD\naws_secret_access_key = d=\n\n[work]\nAWS_ACCESS_KEY_ID = AKIAW\naws_secret_access_key = w\naws_session_token = t\n[half]\naws_access_key_id = x\n").unwrap();
        let files = [config.clone(), keys];
        assert_eq!(
            profile_keys(&files, "default"),
            Some(Credentials::fixed("AKIAD", "d="))
        );
        let work = profile_keys(&files, "work").unwrap();
        assert_eq!((work.id.as_str(), work.session.as_str()), ("AKIAW", "t"));
        let work = profile_keys(&[config], "work").unwrap();
        assert_eq!(work.id, "AKIAC");
        assert_eq!(profile_keys(&files, "half"), None);
        assert_eq!(profile_keys(&files, "none"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn temporary_credentials_run_out() {
        let now = SystemTime::now();
        let given = |at: SystemTime| {
            let at = DateTime::<Utc>::from(at).to_rfc3339();
            let body = format!(
                r#"{{"AccessKeyId":"A","SecretAccessKey":"s","Token":"t","Expiration":"{at}"}}"#
            );
            Credentials::from_json(body.as_bytes()).unwrap()
        };
        assert!(given(now + Duration::from_secs(3600)).lasts(now));
        assert!(!given(now + Duration::from_secs(60)).lasts(now));
        assert!(Credentials::fixed("a", "b").lasts(now));
        assert_eq!(Credentials::from_json(b"{}"), None);
        assert_eq!(Credentials::from_json(b"no"), None);
    }
}
