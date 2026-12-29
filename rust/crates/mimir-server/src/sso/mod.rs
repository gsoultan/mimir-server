// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sign-in with an outside account: Google and company identity providers
//! through OpenID Connect, and GitHub through its OAuth apps, which have no
//! ID tokens. [`client`] turns a provider's answer into a checked identity,
//! [`token`] checks its signatures, and [`redirects`] decides which account
//! that is. internal/sso and the redirects of internal/api/signin.go.

pub mod client;
pub mod redirects;
pub mod store;
pub mod token;

use crate::settings::{Provider, Rule};

/// Google's OpenID Connect issuer.
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";

/// GitHub's accounts, which have no issuer of their own.
pub const GITHUB_ISSUER: &str = "https://github.com";

/// Who the provider says signed in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claims {
    pub issuer: String,
    pub subject: String,
    pub email: String,
    pub email_verified: bool,
    pub name: String,
    pub groups: Vec<String>,
}

/// What one sign-in carries from leaving for the provider to coming back:
/// checked against the answer, never shown to the provider except as the
/// state and the nonce.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

impl Start {
    /// Fresh random values for one sign-in; `None` when the machine has no
    /// randomness to give.
    pub fn new() -> Option<Start> {
        Some(Start {
            state: random()?,
            nonce: random()?,
            verifier: random()?,
        })
    }
}

/// 32 random bytes in URL-safe base64: Go's `oauth2.GenerateVerifier`.
fn random() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(token::encode(&bytes))
}

/// The first of the provider's rules that fits someone.
pub fn matching<'a>(p: &'a Provider, email: &str, groups: &[String]) -> Option<&'a Rule> {
    let email = email.to_lowercase();
    let domain = email.split_once('@').map_or("", |(_, d)| d);
    p.rules.iter().find(|r| {
        (!r.domain.is_empty() && r.domain.to_lowercase() == domain)
            || (!r.group.is_empty() && groups.contains(&r.group))
    })
}

/// Whether any rule looks at groups, so that GitHub is only asked to show
/// organizations when they matter.
fn wants_groups(p: &Provider) -> bool {
    p.rules.iter().any(|r| !r.group.is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The matching half of internal/sso's `TestGitHub`.
    #[test]
    fn rules_match_domains_and_groups() {
        let rule = |domain: &str, group: &str, team: &str| Rule {
            domain: domain.into(),
            group: group.into(),
            team_id: team.into(),
            role: 1,
        };
        let p = Provider {
            rules: vec![rule("acme.test", "", "t2"), rule("", "acme", "t1")],
            ..Provider::default()
        };
        let team = |email: &str, groups: &[&str]| {
            let groups: Vec<String> = groups.iter().map(|g| (*g).to_owned()).collect();
            matching(&p, email, &groups).map(|r| r.team_id.clone())
        };
        assert_eq!(team("someone@ACME.test", &[]).as_deref(), Some("t2"));
        assert_eq!(team("x@other.test", &["acme"]).as_deref(), Some("t1"));
        assert_eq!(team("someone@notacme.test", &["Acme"]), None);
        assert_eq!(team("nobody", &[]), None);
        assert!(wants_groups(&p) && !wants_groups(&Provider::default()));
    }

    #[test]
    fn starts_are_random() {
        let (a, b) = (Start::new().unwrap(), Start::new().unwrap());
        assert_eq!(a.state.len(), 43);
        assert!(a.state != b.state && a.state != a.nonce && a.nonce != a.verifier);
    }
}
