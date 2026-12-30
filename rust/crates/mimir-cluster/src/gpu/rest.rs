// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Calling a provider's JSON API.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kinetio_http::client::{Client, ClientBuilder, ClientResponse, Proxies, RequestBuilder};
use kinetio_http::Method;
use serde_json::Value;

/// How long one call may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// How long a call that makes a machine may take. Its answer says which
/// machine there is now, so it is awaited for longer than any provider
/// takes: Google answers a wait after two minutes at most.
const MAKING: Duration = Duration::from_secs(5 * 60);

/// The most of an answer that is read. EC2's describe of many instances
/// is the largest and stays well under it.
const ANSWER: usize = 16 << 20;

/// The clients the providers share on one core. They go through the
/// proxies the environment names.
#[derive(Debug, Clone)]
pub(super) struct Web {
    pub quick: Client,
    /// For the calls that make a machine.
    pub patient: Client,
}

impl Web {
    pub fn new() -> Result<Web, String> {
        let proxies = Proxies::from_env().map_err(|e| format!("the proxy settings: {e}"))?;
        let client = |limit| -> ClientBuilder {
            Client::builder()
                .timeout(limit)
                .max_response_size(ANSWER)
                .proxies(proxies.clone())
        };
        Ok(Web {
            quick: client(TIMEOUT).build(),
            // A kept connection may be closed by now, and what makes a
            // machine isn't sent a second time.
            patient: client(MAKING).max_idle_per_host(0).build(),
        })
    }
}

#[cfg(test)]
impl Default for Web {
    fn default() -> Web {
        Web {
            quick: Client::new(),
            patient: Client::new(),
        }
    }
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refused {
    /// The provider no longer knows what was asked about.
    NotFound(String),
    Other(String),
}

impl From<Refused> for String {
    fn from(refused: Refused) -> String {
        match refused {
            Refused::NotFound(said) => format!("not found: {said}"),
            Refused::Other(said) => said,
        }
    }
}

impl From<String> for Refused {
    fn from(said: String) -> Refused {
        Refused::Other(said)
    }
}

/// A call's outcome when something already gone is as good as removed.
pub(super) fn gone_is_fine(removed: Result<Value, Refused>) -> Result<(), String> {
    match removed {
        Ok(_) | Err(Refused::NotFound(_)) => Ok(()),
        Err(refused) => Err(refused.into()),
    }
}

/// One provider's JSON API.
#[derive(Debug, Clone)]
pub(super) struct Rest {
    web: Web,
    /// The API's address, which tests point at a fake.
    base: String,
}

impl Rest {
    pub fn new(web: Web, base: &str) -> Rest {
        Rest {
            web,
            base: base.to_owned(),
        }
    }

    pub fn http(&self) -> &Client {
        &self.web.quick
    }

    /// Calls `path` with the bearer token, sending `body` as JSON when
    /// there is one; the answer, `Null` when it is empty.
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, Refused> {
        let url = format!("{}{path}", self.base);
        send(self.web.quick.request(method, &url), token, body).await
    }

    /// As [`Rest::call`], for a call that makes a machine: it waits for as
    /// long as that takes.
    pub async fn make(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, Refused> {
        let url = format!("{}{path}", self.base);
        send(self.web.patient.request(method, &url), token, body).await
    }
}

/// Sends a request with its token and body, and reads the answer.
async fn send(
    request: RequestBuilder,
    token: &str,
    body: Option<&Value>,
) -> Result<Value, Refused> {
    let mut request = request
        .header("accept", "application/json")
        .header("authorization", &format!("Bearer {token}"));
    if let Some(body) = body {
        request = request
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let answer = request.send().await;
    read(&answer.map_err(|e| Refused::Other(e.to_string()))?)
}

/// The JSON of an answer, or what it says went wrong.
fn read(answer: &ClientResponse) -> Result<Value, Refused> {
    let (status, body) = (answer.status().as_u16(), answer.body());
    if status == 404 {
        return Err(Refused::NotFound(message(body)));
    }
    if status >= 300 {
        return Err(Refused::Other(format!("{} (HTTP {status})", message(body))));
    }
    if body.trim_ascii().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|e| Refused::Other(e.to_string()))
}

/// The field called `name`, whatever its case, as Go reads JSON.
fn field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let object = value.as_object()?;
    let any_case = || object.iter().find(|(k, _)| k.eq_ignore_ascii_case(name));
    object
        .get(name)
        .or_else(|| any_case().map(|(_, v)| v))
        .filter(|v| !v.is_null())
}

/// The text called `name`; empty when there is none.
pub(super) fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    field(value, name).and_then(Value::as_str).unwrap_or("")
}

/// The list called `name`; empty when there is none.
pub(super) fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    let list = field(value, name).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

/// The message in an error answer, in the shapes the providers use.
fn picked(body: &[u8]) -> Option<String> {
    let answer: Value = serde_json::from_slice(body).ok()?;
    let is_text = |name| field(&answer, name).is_none_or(Value::is_string);
    if !answer.is_object() || !is_text("message") || !is_text("msg") {
        return None;
    }
    let (said, msg) = (text(&answer, "message"), text(&answer, "msg"));
    let error = field(&answer, "error").unwrap_or(&Value::Null);
    let short = error.as_str().unwrap_or("");
    let long = text(error, "message");
    let picked = if !short.is_empty() {
        if msg.is_empty() {
            short.to_owned()
        } else {
            format!("{short}: {msg}")
        }
    } else if !long.is_empty() {
        let suggestion = text(error, "suggestion");
        format!("{long} {suggestion}").trim().to_owned()
    } else if !said.is_empty() {
        said.to_owned()
    } else {
        msg.to_owned()
    };
    Some(picked).filter(|p| !p.is_empty())
}

/// What an error answer says, or its start when it says it another way.
pub(super) fn message(body: &[u8]) -> String {
    /// The most of an unknown answer to show, in bytes.
    const SHOWN: usize = 300;
    if let Some(said) = picked(body) {
        return said;
    }
    let whole = String::from_utf8_lossy(body);
    let said = whole.trim();
    if said.is_empty() {
        return "no answer".to_owned();
    }
    let end = said.floor_char_boundary(SHOWN);
    match said.get(..end) {
        Some(start) if end < said.len() => format!("{start}…"),
        _ => said.to_owned(),
    }
}

/// `s` as part of a path or query, everything but letters, digits and
/// `-._~` escaped.
pub(super) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            let digit = |n: u8| char::from_digit(u32::from(n), 16).unwrap_or('0');
            out.push(digit(b >> 4).to_ascii_uppercase());
            out.push(digit(b & 15).to_ascii_uppercase());
        }
    }
    out
}

/// `pairs` as a form body.
pub(super) fn form<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut out = String::new();
    for (name, value) in pairs {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&escape(name));
        out.push('=');
        out.push_str(&escape(value).replace("%20", "+"));
    }
    out
}

/// Base64 as tokens use it.
pub(super) fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_read() {
        let cases = include_str!("../../testdata/gpu-messages.json");
        let cases: Vec<Value> = serde_json::from_str(cases).unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            let body = case["body"].as_str().unwrap();
            assert_eq!(message(body.as_bytes()), case["says"], "{body}");
        }
    }

    #[test]
    fn escaping() {
        assert_eq!(escape("a b+c~d*é"), "a%20b%2Bc~d%2A%C3%A9");
        assert_eq!(form([("a b", "c d"), ("e", "")]), "a%20b=c+d&e=");
    }
}
