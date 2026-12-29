// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `SignInService`, answered as internal/api's signin.go answers it: the
//! ways to sign in with an outside account, kept sealed in one setting.
//! The redirects that use them are in [`crate::sso::redirects`].

use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{caller, endpoint, invalid, on_off, Settings};
use super::{
    providers_from_json, providers_json, store, Provider, Rule, GITHUB, GOOGLE, KEY_SIGN_IN, OIDC,
};
use crate::accounts::service::clean_name;
use crate::accounts::store as accounts;
use crate::auth::{internal, Guard, ADMIN, VIEWER};
use crate::gourl;
use crate::log;
use crate::text::go_quote;

kakarot::grpc_service!(pub SignInService = "mimir.v1.SignInService");

/// How many providers one server keeps: Go's `maxProviders`.
const MAX_PROVIDERS: usize = 20;

pub(super) fn service(s: &Rc<Settings>, guard: &Guard) -> grpcx::Service<SignInService> {
    let svc = grpcx::Service::<SignInService>::new(&[]);
    svc.intercept(guard.interceptor());
    svc.unary(
        "ListSignInOptions",
        endpoint(s, Settings::list_sign_in_options),
    );
    svc.unary(
        "ListSignInProviders",
        endpoint(s, Settings::list_sign_in_providers),
    );
    svc.unary(
        "SaveSignInProvider",
        endpoint(s, Settings::save_sign_in_provider),
    );
    svc.unary(
        "DeleteSignInProvider",
        endpoint(s, Settings::delete_sign_in_provider),
    );
    svc
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<SignInService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", SignInService::NAME))
        .collect()
}

fn parse(raw: &str) -> Result<Vec<Provider>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let v = serde_json::from_str(raw).map_err(|e| internal("sign-in setting", e))?;
    providers_from_json(&v).map_err(|e| internal("sign-in setting", e))
}

/// Go's `providerID`: `^[a-z0-9][a-z0-9-]{0,39}$`.
fn provider_id(id: &str) -> bool {
    let b = id.as_bytes();
    let ok = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    !b.is_empty() && b.len() <= 40 && ok(&b[0]) && b[1..].iter().all(|c| ok(c) || *c == b'-')
}

/// Go's `sso.CheckIssuer`.
fn check_issuer(issuer: &str) -> std::result::Result<(), &'static str> {
    let give = "Give the provider's issuer address, such as https://login.example.com.";
    let (_, frag) = issuer.split_once('#').unwrap_or((issuer, ""));
    let u = gourl::parse(issuer).map_err(|_| give)?;
    if u.host.is_empty() || !u.raw_query.is_empty() || !frag.is_empty() {
        return Err(give);
    }
    let host = u.hostname();
    if u.scheme == "https"
        || u.scheme == "http" && matches!(host, "localhost" | "127.0.0.1" | "::1")
    {
        return Ok(());
    }
    Err("The issuer address needs https.")
}

/// Go's `strings.ToLower`, which maps each rune to one rune.
fn go_lower(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{130}' => 'i',
            c => {
                let mut l = c.to_lowercase();
                match (l.next(), l.next()) {
                    (Some(one), None) => one,
                    _ => c,
                }
            }
        })
        .collect()
}

fn kind(n: i64) -> pb::SignInKind {
    i32::try_from(n)
        .ok()
        .and_then(pb::SignInKind::from_number)
        .unwrap_or_default()
}

fn role(n: i64) -> pb::Role {
    i32::try_from(n)
        .ok()
        .and_then(pb::Role::from_number)
        .unwrap_or_default()
}

fn provider_proto(
    p: &Provider,
    teams: &std::collections::HashMap<String, String>,
) -> pb::SignInProvider {
    pb::SignInProvider {
        id: p.id.clone(),
        kind: kind(p.kind),
        name: p.name.clone(),
        enabled: p.enabled,
        issuer: p.issuer.clone(),
        client_id: p.client_id.clone(),
        client_secret: String::new(),
        client_secret_set: !p.client_secret.is_empty(),
        groups_claim: p.groups_claim.clone(),
        trust_emails: p.trust_emails,
        rules: p
            .rules
            .iter()
            .map(|r| pb::SignInRule {
                domain: r.domain.clone(),
                group: r.group.clone(),
                team_id: r.team_id.clone(),
                role: role(r.role),
                team_name: teams.get(&r.team_id).cloned().unwrap_or_default(),
            })
            .collect(),
    }
}

impl Settings {
    pub(crate) async fn providers(&self) -> Result<Vec<Provider>> {
        let db = self.db().await?;
        parse(&store::get(&db, self.secrets.as_ref(), KEY_SIGN_IN).await?)
    }

    /// Go's `ListSignInOptions`: the buttons the sign-in page shows.
    pub(super) async fn list_sign_in_options(
        &self,
        _ctx: Ctx,
        _req: pb::ListSignInOptionsRequest,
    ) -> Result<pb::ListSignInOptionsResponse> {
        let options = self
            .providers()
            .await?
            .into_iter()
            .filter(|p| p.enabled)
            .map(|p| pb::SignInOption {
                kind: kind(p.kind),
                id: p.id,
                name: p.name,
            })
            .collect();
        Ok(pb::ListSignInOptionsResponse { options })
    }

    pub(super) async fn list_sign_in_providers(
        &self,
        _ctx: Ctx,
        _req: pb::ListSignInProvidersRequest,
    ) -> Result<pb::ListSignInProvidersResponse> {
        let ps = self.providers().await?;
        let db = self.db().await?;
        let names = accounts::team_names(&db).await?;
        Ok(pb::ListSignInProvidersResponse {
            providers: ps.iter().map(|p| provider_proto(p, &names)).collect(),
        })
    }

    /// Checks a change and, when it turns a provider on, that its settings
    /// can be read. Before the setting is locked: a provider may take its
    /// time to answer.
    async fn reach(&self, db: &AsyncPgDb, input: &pb::SignInProvider) -> Result<()> {
        let ps = self.providers().await?;
        let (_, out) = with_change(db, &ps, input).await?;
        if !out.enabled {
            return Ok(());
        }
        self.sso.check(&out).await.map_err(|e| {
            log::warn(
                "sign-in provider unreachable",
                &[("provider", out.id.as_str().into()), ("error", e.into())],
            );
            invalid(&format!(
                "Couldn't reach {} at {} to read its settings. Check the issuer address.",
                out.name,
                out.issuer_url()
            ))
        })
    }

    /// Go's `SaveSignInProvider`: adds a provider or changes the one with
    /// the same id.
    pub(super) async fn save_sign_in_provider(
        &self,
        ctx: Ctx,
        req: pb::SaveSignInProviderRequest,
    ) -> Result<pb::SaveSignInProviderResponse> {
        let p = caller(&ctx)?;
        let secrets = self.secrets.as_ref();
        let db = self.db().await?;
        let input = req.provider.unwrap_or_default();
        self.reach(&db, &input).await?;
        let locked = store::lock(&db, secrets, KEY_SIGN_IN).await?;
        let checked = match parse(&locked.value) {
            Ok(ps) => with_change(&db, &ps, &input).await.map(|out| (ps, out)),
            Err(e) => Err(e),
        };
        let (mut ps, (at, out)) = match checked {
            Ok(checked) => checked,
            Err(e) => {
                locked.release().await;
                return Err(e);
            }
        };
        let action = match at {
            Some(i) => {
                ps[i] = out.clone();
                "settings.signin_change"
            }
            None => {
                ps.push(out.clone());
                "settings.signin_add"
            }
        };
        locked.set(secrets, &providers_json(&ps)).await?;
        self.record
            .audit(p, action, &out.name, on_off(out.enabled))
            .await;
        let names = accounts::team_names(&db).await?;
        Ok(pb::SaveSignInProviderResponse {
            provider: Some(provider_proto(&out, &names)),
        })
    }

    /// Go's `DeleteSignInProvider`. Identities stay tied to their accounts,
    /// so adding the provider back signs the same people in again.
    pub(super) async fn delete_sign_in_provider(
        &self,
        ctx: Ctx,
        req: pb::DeleteSignInProviderRequest,
    ) -> Result<pb::DeleteSignInProviderResponse> {
        let p = caller(&ctx)?;
        let secrets = self.secrets.as_ref();
        let db = self.db().await?;
        let locked = store::lock(&db, secrets, KEY_SIGN_IN).await?;
        let mut ps = match parse(&locked.value) {
            Ok(ps) => ps,
            Err(e) => {
                locked.release().await;
                return Err(e);
            }
        };
        let Some(i) = ps.iter().position(|q| q.id == req.id) else {
            locked.release().await;
            return Err(Error::new(Code::NOT_FOUND, "No such way to sign in."));
        };
        let gone = ps.remove(i);
        locked.set(secrets, &providers_json(&ps)).await?;
        self.record
            .audit(p, "settings.signin_remove", &gone.name, "")
            .await;
        Ok(pb::DeleteSignInProviderResponse {})
    }
}

/// The provider an owner asked for, checked against the ones there are, and
/// which of them it changes.
async fn with_change(
    db: &AsyncPgDb,
    ps: &[Provider],
    input: &pb::SignInProvider,
) -> Result<(Option<usize>, Provider)> {
    let at = ps.iter().rposition(|q| q.id == input.id);
    if at.is_none() && ps.len() >= MAX_PROVIDERS {
        return Err(invalid(&format!(
            "A server can have up to {MAX_PROVIDERS} ways to sign in."
        )));
    }
    let prev = at.and_then(|i| ps.get(i));
    Ok((at, clean_provider(db, input, prev).await?))
}

/// Go's `cleanProvider`: a provider from an owner, checked. `prev` is the
/// saved one it changes, whose client secret stays unless a new one is
/// given.
async fn clean_provider(
    db: &AsyncPgDb,
    input: &pb::SignInProvider,
    prev: Option<&Provider>,
) -> Result<Provider> {
    let mut out = Provider {
        id: input.id.clone(),
        kind: i64::from(input.kind.number()),
        enabled: input.enabled,
        client_id: input.client_id.trim().to_owned(),
        ..Default::default()
    };
    if !provider_id(&out.id) {
        return Err(invalid(
            "Give it a short id of lowercase letters, digits and dashes, such as google.",
        ));
    }
    if prev.is_some_and(|p| p.kind != out.kind) {
        return Err(invalid(
            "A provider can't change kind. Add a new one instead.",
        ));
    }
    out.name = clean_name("way to sign in", &input.name)?;
    match out.kind {
        GOOGLE | GITHUB => {}
        OIDC => {
            out.issuer = input.issuer.trim().trim_end_matches('/').to_owned();
            check_issuer(&out.issuer).map_err(invalid)?;
            out.groups_claim = input.groups_claim.trim().to_owned();
            out.trust_emails = input.trust_emails;
            if out.groups_claim.len() > 100 {
                return Err(invalid("That groups claim is too long."));
            }
        }
        _ => return Err(invalid("Pick Google, GitHub or OpenID Connect.")),
    }
    if out.client_id.is_empty() || out.client_id.len() > 500 {
        return Err(invalid(&format!("Give the client id from {}.", out.name)));
    }
    out.client_secret = input.client_secret.trim().to_owned();
    if out.client_secret.is_empty() {
        if let Some(prev) = prev {
            out.client_secret = prev.client_secret.clone();
        }
    }
    if out.client_secret.is_empty() || out.client_secret.len() > 1000 {
        return Err(invalid(&format!(
            "Give the client secret from {}.",
            out.name
        )));
    }
    if input.rules.len() > 100 {
        return Err(invalid("A provider can have up to 100 rules."));
    }
    let names = accounts::team_names(db).await?;
    for r in &input.rules {
        let domain = r.domain.trim();
        let domain = go_lower(domain.strip_prefix('@').unwrap_or(domain));
        let rule = Rule {
            domain,
            group: r.group.trim().to_owned(),
            team_id: r.team_id.clone(),
            role: i64::from(r.role.number()),
        };
        if rule.domain.is_empty() == rule.group.is_empty() {
            return Err(invalid(
                "Each rule needs an email domain or a group, not both.",
            ));
        }
        if !rule.domain.is_empty()
            && (rule.domain.len() > 253
                || !rule.domain.contains('.')
                || rule.domain.contains(['@', ' ', '/']))
        {
            return Err(invalid(&format!(
                "{} doesn't look like an email domain, such as example.com.",
                go_quote(&rule.domain)
            )));
        }
        if rule.group.len() > 200 {
            return Err(invalid("That group name is too long."));
        }
        if names.get(&rule.team_id).is_none_or(String::is_empty) {
            return Err(invalid("Pick a team for each rule."));
        }
        if rule.role < i64::from(VIEWER) || rule.role > i64::from(ADMIN) {
            // New people never arrive as owners; an owner makes owners.
            return Err(invalid("New people can be viewers, editors or admins."));
        }
        out.rules.push(rule);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_issuers_are_checked_as_go_checks_them() {
        assert!(provider_id("google") && provider_id("a") && provider_id("0-x"));
        assert!(!provider_id("") && !provider_id("-a") && !provider_id("Google"));
        assert!(provider_id(&"a".repeat(40)) && !provider_id(&"a".repeat(41)));
        assert!(check_issuer("https://login.example.com").is_ok());
        assert!(check_issuer("http://localhost:8080").is_ok());
        assert_eq!(
            check_issuer("http://login.example.com"),
            Err("The issuer address needs https.")
        );
        for bad in [
            "",
            "login.example.com",
            "https://x?y=1",
            "https://x#f",
            "https://",
        ] {
            assert_eq!(
                check_issuer(bad),
                Err("Give the provider's issuer address, such as https://login.example.com."),
                "{bad}"
            );
        }
    }
}
