// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Talking to sign-in providers: finding their addresses and keys, sending
//! someone there, and trading the code they come back with for who they
//! are. What golang.org/x/oauth2 and go-oidc do for internal/sso.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kinetio_http::client::Proxies;
use serde_json::Value;

use super::token::{self, Key, Token};
use super::{wants_groups, Claims, Start, GITHUB_ISSUER};
use crate::gourl;
use crate::outbound::http::{self, Request, Response};
use crate::outbound::Reach;
use crate::settings::{Provider, GITHUB};
use crate::text::go_quote;

/// How long a provider's discovery document is reused. Its signing keys are
/// read again on their own when a token needs a new one.
const DISCOVERY_TTL: Duration = Duration::from_secs(60 * 60);

/// How long one request to a provider may take, and connecting for it.
const TOTAL: Duration = Duration::from_secs(20);
const CONNECT: Duration = Duration::from_secs(10);

/// The most of a provider's answer that is read.
const MAX_ANSWER: usize = 1 << 20;

const FORM: &str = "application/x-www-form-urlencoded";

/// GitHub turns away a request that doesn't say who asks.
const AGENT: &str = "mimir-server";

type Result<T> = std::result::Result<T, String>;

/// What a provider says about itself.
struct Discovery {
    authorize: String,
    token: String,
    userinfo: String,
    jwks: String,
    algorithms: Vec<String>,
    keys: RefCell<Rc<[Key]>>,
    read: Instant,
}

/// Talks to providers. Belongs to one core; clones share what it knows.
#[derive(Clone)]
pub struct Client {
    http: http::Client,
    /// GitHub's addresses, which tests point elsewhere.
    pub github_web: String,
    pub github_api: String,
    /// The providers read lately, by issuer. Forgotten after an hour, so
    /// there are never many more than are set up.
    known: Rc<RefCell<HashMap<String, Rc<Discovery>>>>,
    /// The token addresses that want the client's secret in the form
    /// rather than in a header.
    in_form: Rc<RefCell<HashMap<String, bool>>>,
}

impl Default for Client {
    fn default() -> Client {
        Client::new()
    }
}

/// What a provider answers a code with.
struct Tokens {
    access: String,
    id: String,
}

impl Client {
    /// A client whose connections can't reach the cloud's instance
    /// metadata. Company providers often run on the local network, so
    /// private addresses stay open.
    pub fn new() -> Client {
        let settings = http::Settings {
            connect: CONNECT,
            redirects: 10,
            keep: 2,
            // Go's DefaultTransport, which this follows, reads them too. An
            // address it can't make out means no proxy.
            proxies: Proxies::from_env().unwrap_or_else(|_| Proxies::none()),
            ..http::Settings::new(Reach::NotMetadata, TOTAL)
        };
        Client {
            http: http::Client::new(settings),
            github_web: "https://github.com".to_owned(),
            github_api: "https://api.github.com".to_owned(),
            known: Rc::default(),
            in_form: Rc::default(),
        }
    }

    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response> {
        let mut all = vec![("User-Agent", AGENT)];
        all.extend_from_slice(headers);
        let req = Request {
            method: "GET",
            url,
            headers: &all,
            body: &[],
        };
        self.http
            .send(req, MAX_ANSWER)
            .await
            .map_err(|e| format!("Get {}: {e}", go_quote(url)))
    }

    /// An answer that must be 200 with JSON.
    async fn json(&self, url: &str, headers: &[(&str, &str)]) -> Result<Value> {
        let answer = self.get(url, headers).await?;
        if answer.status != 200 {
            return Err(refused(&answer));
        }
        serde_json::from_slice(&answer.body).map_err(|e| e.to_string())
    }

    /// The provider behind `issuer`, read at most once an hour.
    async fn discover(&self, issuer: &str) -> Result<Rc<Discovery>> {
        let known = self.known.borrow().get(issuer).cloned();
        if let Some(known) = known.filter(|d| d.read.elapsed() < DISCOVERY_TTL) {
            return Ok(known);
        }
        let base = issuer.trim_end_matches('/');
        let url = format!("{base}/.well-known/openid-configuration");
        let found = Rc::new(discovery(issuer, &self.json(&url, &[]).await?)?);
        let mut all = self.known.borrow_mut();
        all.retain(|_, d| d.read.elapsed() < DISCOVERY_TTL);
        all.insert(issuer.to_owned(), found.clone());
        Ok(found)
    }

    /// Reaches a provider's discovery document, so that a wrong issuer
    /// shows up when it is saved rather than at someone's sign-in.
    pub async fn check(&self, p: &Provider) -> Result<()> {
        if p.kind == GITHUB {
            return Ok(());
        }
        self.discover(&p.issuer_url()).await.map(drop)
    }

    /// Where to send the browser to sign in.
    pub async fn auth_url(&self, p: &Provider, back: &str, start: &Start) -> Result<String> {
        let challenge =
            aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, start.verifier.as_bytes());
        let challenge = token::encode(challenge.as_ref());
        let mut query = vec![
            ("client_id", p.client_id.as_str()),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        let address;
        if p.kind == GITHUB {
            address = format!("{}/login/oauth/authorize", self.github_web);
            query.extend([("redirect_uri", back), ("response_type", "code")]);
            let scope = if wants_groups(p) {
                "read:user user:email read:org"
            } else {
                "read:user user:email"
            };
            query.push(("scope", scope));
        } else {
            address = self.discover(&p.issuer_url()).await?.authorize.clone();
            query.push(("nonce", &start.nonce));
            query.extend([("redirect_uri", back), ("response_type", "code")]);
            query.push(("scope", "openid email profile"));
        }
        query.push(("state", &start.state));
        let join = if address.contains('?') { '&' } else { '?' };
        Ok(format!("{address}{join}{}", form(&query)))
    }

    /// Trades the code the provider sent back for who signed in.
    pub async fn finish(
        &self,
        p: &Provider,
        back: &str,
        code: &str,
        start: &Start,
    ) -> Result<Claims> {
        let exchange = |url: String| async move {
            self.exchange(p, &url, back, code, &start.verifier)
                .await
                .map_err(|e| format!("sso: exchange code: {e}"))
        };
        if p.kind == GITHUB {
            let url = format!("{}/login/oauth/access_token", self.github_web);
            return self.github(p, &exchange(url).await?).await;
        }
        let found = self.discover(&p.issuer_url()).await?;
        let tokens = exchange(found.token.clone()).await?;
        self.oidc(p, &found, &tokens, &start.nonce).await
    }

    /// Asks for the tokens. A provider wants its client's secret either in
    /// a header, which is tried first, or in the form; what worked is
    /// remembered.
    async fn exchange(
        &self,
        p: &Provider,
        url: &str,
        back: &str,
        code: &str,
        verifier: &str,
    ) -> Result<Tokens> {
        let known = self.in_form.borrow().get(url).copied();
        let ask = |in_form: bool| self.ask(p, url, back, code, verifier, in_form);
        if let Some(in_form) = known {
            return ask(in_form).await;
        }
        let (in_form, tokens) = match ask(false).await {
            Ok(tokens) => (false, tokens),
            Err(_) => (true, ask(true).await?),
        };
        let mut all = self.in_form.borrow_mut();
        if all.len() >= 100 {
            all.clear(); // only providers taken away since the start
        }
        all.insert(url.to_owned(), in_form);
        Ok(tokens)
    }

    async fn ask(
        &self,
        p: &Provider,
        url: &str,
        back: &str,
        code: &str,
        verifier: &str,
        in_form: bool,
    ) -> Result<Tokens> {
        let mut fields = Vec::new();
        let mut headers = vec![("Content-Type", FORM), ("User-Agent", AGENT)];
        let basic;
        if in_form {
            fields.push(("client_id", p.client_id.as_str()));
            fields.push(("client_secret", p.client_secret.as_str()));
        } else {
            let (id, secret) = (&p.client_id, &p.client_secret);
            let pair = format!(
                "{}:{}",
                gourl::query_escape(id),
                gourl::query_escape(secret)
            );
            basic = format!("Basic {}", standard_base64(pair.as_bytes()));
            headers.push(("Authorization", &basic));
        }
        fields.extend([
            ("code", code),
            ("code_verifier", verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", back),
        ]);
        let body = form(&fields);
        let req = Request {
            method: "POST",
            url,
            headers: &headers,
            body: body.as_bytes(),
        };
        let answer = self.http.send(req, MAX_ANSWER).await;
        tokens(&answer.map_err(|e| format!("Post {}: {e}", go_quote(url)))?)
    }

    /// Who an OpenID Connect provider vouches for: the ID token, checked.
    async fn oidc(
        &self,
        p: &Provider,
        found: &Discovery,
        tokens: &Tokens,
        nonce: &str,
    ) -> Result<Claims> {
        if tokens.id.is_empty() {
            return Err("sso: no id_token in the answer".to_owned());
        }
        let verify = |e: String| format!("sso: verify id_token: {e}");
        let token = Token::parse(&tokens.id).map_err(verify)?;
        self.verify(found, &token).await.map_err(verify)?;
        let issuer = p.issuer_url();
        token
            .check(&issuer, &p.client_id, seconds_now())
            .map_err(verify)?;
        if token.text("nonce") != nonce {
            return Err("sso: id_token nonce doesn't match".to_owned());
        }
        let claim = match p.groups_claim.as_str() {
            "" => "groups",
            claim => claim,
        };
        let mut claims = Claims {
            issuer,
            subject: token.text("sub").to_owned(),
            email: token.text("email").to_owned(),
            email_verified: token::verified(token.claims.get("email_verified")),
            name: token.text("name").to_owned(),
            groups: token::strings(token.claims.get(claim)),
        };
        // Some providers keep the address out of the ID token; their
        // userinfo endpoint has it.
        if claims.email.is_empty() && !found.userinfo.is_empty() {
            if let Ok(info) = self.userinfo(found, &tokens.access).await {
                let text = |name: &str| info.get(name).and_then(Value::as_str).unwrap_or_default();
                if text("sub") == claims.subject {
                    claims.email = text("email").to_owned();
                    claims.email_verified = token::verified(info.get("email_verified"));
                }
            }
        }
        Ok(claims)
    }

    async fn userinfo(&self, found: &Discovery, access: &str) -> Result<Value> {
        let bearer = format!("Bearer {access}");
        let answer = self
            .get(&found.userinfo, &[("Authorization", &bearer)])
            .await?;
        if answer.status != 200 {
            return Err(refused(&answer));
        }
        let kind = answer.header("content-type").unwrap_or_default();
        if kind.split(';').next().unwrap_or_default().trim() == "application/jwt" {
            let raw = String::from_utf8_lossy(&answer.body);
            let token = Token::parse(raw.trim())?;
            self.verify(found, &token).await?;
            return Ok(token.claims);
        }
        serde_json::from_slice(&answer.body).map_err(|e| e.to_string())
    }

    /// Checks a token's signature against the provider's keys, read again
    /// when none of the ones known fits.
    async fn verify(&self, found: &Discovery, token: &Token<'_>) -> Result<()> {
        let algorithm = token.algorithm();
        if !found.algorithms.iter().any(|a| a == algorithm) {
            return Err(format!(
                "oidc: malformed jwt: unexpected signature algorithm {}",
                go_quote(algorithm)
            ));
        }
        let known = found.keys.borrow().clone();
        if token.signed_by(&known) {
            return Ok(());
        }
        let set = self
            .json(&found.jwks, &[])
            .await
            .map_err(|e| format!("failed to verify signature: fetching keys {e}"))?;
        let keys: Rc<[Key]> = token::keys(&set).into();
        *found.keys.borrow_mut() = keys.clone();
        if token.signed_by(&keys) {
            return Ok(());
        }
        Err("failed to verify signature: failed to verify id token signature".to_owned())
    }

    /// Who GitHub vouches for: the numeric id, which never changes, and the
    /// primary address.
    async fn github(&self, p: &Provider, tokens: &Tokens) -> Result<Claims> {
        let user = self.github_get(tokens, "/user").await?;
        let text = |v: &Value, name: &str| {
            v.get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let id = user.get("id").and_then(Value::as_i64).unwrap_or(0);
        if id == 0 {
            return Err("sso: GitHub sent no user id".to_owned());
        }
        let mut claims = Claims {
            issuer: GITHUB_ISSUER.to_owned(),
            subject: id.to_string(),
            name: text(&user, "name"),
            ..Claims::default()
        };
        if claims.name.is_empty() {
            claims.name = text(&user, "login");
        }
        let emails = self.github_get(tokens, "/user/emails").await?;
        for email in emails.as_array().into_iter().flatten() {
            let on = |name: &str| email.get(name).and_then(Value::as_bool).unwrap_or(false);
            if on("primary") {
                claims.email = text(email, "email");
                claims.email_verified = on("verified");
            }
        }
        if wants_groups(p) {
            let orgs = self.github_get(tokens, "/user/orgs?per_page=100").await?;
            let orgs = orgs.as_array().into_iter().flatten();
            claims.groups = orgs.map(|o| text(o, "login")).collect();
        }
        Ok(claims)
    }

    async fn github_get(&self, tokens: &Tokens, path: &str) -> Result<Value> {
        let bearer = format!("Bearer {}", tokens.access);
        let headers = [
            ("Accept", "application/vnd.github+json"),
            ("Authorization", bearer.as_str()),
        ];
        let answer = self
            .get(&format!("{}{path}", self.github_api), &headers)
            .await
            .map_err(|e| format!("sso: GitHub {path}: {e}"))?;
        if answer.status != 200 {
            return Err(format!("sso: GitHub {path}: {}", answer.status_line));
        }
        serde_json::from_slice(&answer.body).map_err(|e| format!("sso: GitHub {path}: {e}"))
    }
}

/// The discovery document read, with the issuer it must name.
fn discovery(issuer: &str, v: &Value) -> Result<Discovery> {
    let text = |name: &str| {
        let v = v.get(name).and_then(Value::as_str);
        v.unwrap_or_default().to_owned()
    };
    let named = text("issuer");
    if named != issuer {
        return Err(format!(
            "oidc: issuer URL provided to client ({}) did not match the issuer URL returned by provider ({})",
            go_quote(issuer),
            go_quote(&named)
        ));
    }
    let mut algorithms = token::strings(v.get("id_token_signing_alg_values_supported"));
    algorithms.retain(|a| token::supported(a));
    if algorithms.is_empty() {
        algorithms.push("RS256".to_owned());
    }
    Ok(Discovery {
        authorize: text("authorization_endpoint"),
        token: text("token_endpoint"),
        userinfo: text("userinfo_endpoint"),
        jwks: text("jwks_uri"),
        algorithms,
        keys: RefCell::new(Rc::from([])),
        read: Instant::now(),
    })
}

/// The tokens in an answer, which is JSON or, from GitHub, a form.
fn tokens(answer: &Response) -> Result<Tokens> {
    let kind = answer.header("content-type").unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let fields: HashMap<String, String> = if matches!(kind, FORM | "text/plain") {
        gourl::parse_query(&String::from_utf8_lossy(&answer.body))
            .into_iter()
            .collect()
    } else {
        let v: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
        let text = |(k, v): (&String, &Value)| Some((k.clone(), v.as_str()?.to_owned()));
        v.as_object()
            .into_iter()
            .flatten()
            .filter_map(text)
            .collect()
    };
    let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
    // The answer's own words never go further than its code: they could
    // hold a secret.
    let code = field("error");
    if !code.is_empty() {
        return Err(format!("oauth2: {}", go_quote(&code)));
    }
    if !(200..300).contains(&answer.status) {
        let status = &answer.status_line;
        return Err(format!("oauth2: cannot fetch token: {status}"));
    }
    let access = field("access_token");
    if access.is_empty() {
        return Err("oauth2: server response missing access_token".to_owned());
    }
    Ok(Tokens {
        access,
        id: field("id_token"),
    })
}

fn refused(answer: &Response) -> String {
    let said: String = String::from_utf8_lossy(&answer.body)
        .chars()
        .take(200)
        .collect();
    format!("{}: {said}", answer.status_line)
}

/// Go's `url.Values.Encode` for fields already in order.
fn form(fields: &[(&str, &str)]) -> String {
    let pairs: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", gourl::query_escape(v)))
        .collect();
    pairs.join("&")
}

fn standard_base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn seconds_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(status: u16, kind: &str, body: &str) -> Response {
        Response {
            status,
            status_line: format!("{status} X"),
            headers: vec![("Content-Type".into(), kind.into())],
            body: body.into(),
            more: false,
        }
    }

    #[test]
    fn tokens_come_as_json_or_a_form() {
        let got = tokens(&answer(
            200,
            "application/json; charset=utf-8",
            r#"{"access_token":"a","expires_in":3,"id_token":"i"}"#,
        ))
        .unwrap();
        assert_eq!((got.access.as_str(), got.id.as_str()), ("a", "i"));
        let got = tokens(&answer(200, FORM, "access_token=gho_x&scope=a%2Cb")).unwrap();
        assert_eq!(got.access, "gho_x");
        let fails = |status, kind, body| tokens(&answer(status, kind, body)).err().unwrap();
        assert_eq!(
            fails(400, "application/json", r#"{"error":"invalid_grant"}"#),
            "oauth2: \"invalid_grant\""
        );
        assert_eq!(
            fails(200, FORM, "error=bad_verification_code"),
            "oauth2: \"bad_verification_code\""
        );
        assert_eq!(
            fails(502, "text/html", ""),
            "oauth2: cannot fetch token: 502 X"
        );
        assert_eq!(
            fails(200, "text/html", "<p>"),
            "oauth2: server response missing access_token"
        );
    }

    #[test]
    fn a_provider_must_name_its_issuer() {
        let doc = json!({"issuer": "https://a.test", "id_token_signing_alg_values_supported": ["none", "ES256", "HS256"]});
        let found = discovery("https://a.test", &doc).unwrap();
        assert_eq!(found.algorithms, ["ES256"]);
        assert_eq!(
            discovery("https://a.test", &json!({"issuer": "https://a.test"}))
                .unwrap()
                .algorithms,
            ["RS256"]
        );
        assert_eq!(
            discovery("https://b.test", &doc).err().unwrap(),
            "oidc: issuer URL provided to client (\"https://b.test\") did not match the issuer URL returned by provider (\"https://a.test\")"
        );
    }
}
