// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's settings kept in the database: alerts, how long history
//! is kept, the ways to sign in and the company's days off, read and
//! written as internal/api's settings.go, signin.go and companydaysoff.go
//! and internal/alert keep them, first-run setup's questions, and what the
//! server says about itself: its version, its updates and its database.
//! What one process keeps in its memory (the updater, the size of its
//! queues) is served only by a server that stands alone.

pub mod about;
pub mod company;
pub mod database;
pub mod gojson;
pub mod service;
pub mod signin;
pub mod store;
pub mod updates;

/// A list of days off as internal/forecast's `ReadDaysOff` reads it.
pub use mimir_visits::daysoff;

use serde_json::Value;

use gojson::{Obj, Read};

/// Settings keys, as Go names them.
pub const KEY_EMAIL: &str = "alerts.email";
pub const KEY_TELEGRAM: &str = "alerts.telegram";
pub const KEY_RETENTION: &str = "retention";
pub const KEY_SIGN_IN: &str = "signin.providers";
pub const KEY_COMPANY_DAYS_OFF: &str = "company.days_off";

/// How to send mail: internal/alert's `Email`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Email {
    pub enabled: bool,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub password: String,
    pub from: String,
    /// `None` is Go's nil slice, written `null`.
    pub to: Option<Vec<String>>,
}

impl Email {
    pub fn from_json(v: &Value) -> Result<Email, String> {
        let r = Read::new(v)?;
        let mut e = Email::default();
        r.bool("enabled", &mut e.enabled)?;
        r.str("host", &mut e.host)?;
        r.int("port", &mut e.port)?;
        r.str("username", &mut e.username)?;
        r.str("password", &mut e.password)?;
        r.str("from", &mut e.from)?;
        r.strs("to", &mut e.to)?;
        Ok(e)
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .bool("enabled", self.enabled)
            .str("host", &self.host)
            .int("port", self.port)
            .str("username", &self.username)
            .str("password", &self.password)
            .str("from", &self.from)
            .strs("to", self.to.as_deref())
            .end()
    }
}

/// How to message a chat through a bot: internal/alert's `Telegram`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Telegram {
    pub enabled: bool,
    pub bot_token: String,
    pub chat_id: String,
}

impl Telegram {
    pub fn from_json(v: &Value) -> Result<Telegram, String> {
        let r = Read::new(v)?;
        let mut t = Telegram::default();
        r.bool("enabled", &mut t.enabled)?;
        r.str("bot_token", &mut t.bot_token)?;
        r.str("chat_id", &mut t.chat_id)?;
        Ok(t)
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .bool("enabled", self.enabled)
            .str("bot_token", &self.bot_token)
            .str("chat_id", &self.chat_id)
            .end()
    }
}

/// How long history is kept, in days; 0 audit days is forever. Go's
/// `Retention`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Retention {
    pub audit_days: i64,
    pub delivery_days: i64,
}

/// What applies until an admin changes it: Go's `DefaultRetention`.
pub const DEFAULT_RETENTION: Retention = Retention {
    audit_days: 365,
    delivery_days: 30,
};

impl Retention {
    /// The stored setting over the default, as Go's `LoadRetention`
    /// unmarshals onto `DefaultRetention`.
    pub fn from_json(v: &Value) -> Result<Retention, String> {
        let r = Read::new(v)?;
        let mut out = DEFAULT_RETENTION;
        r.int("audit_days", &mut out.audit_days)?;
        r.int("delivery_days", &mut out.delivery_days)?;
        Ok(out)
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .int("audit_days", self.audit_days)
            .int("delivery_days", self.delivery_days)
            .end()
    }

    /// Go's `CheckRetention`: the days, or why they are out of range.
    pub fn check(audit_days: i64, delivery_days: i64) -> Result<Retention, &'static str> {
        if !(0..=3650).contains(&audit_days) || !(1..=3650).contains(&delivery_days) {
            return Err("Keep audit events for 0 (forever) to 3650 days, and deliveries for 1 to 3650 days.");
        }
        Ok(Retention {
            audit_days,
            delivery_days,
        })
    }
}

/// The kinds of sign-in provider: internal/sso's `Kind`, the values of
/// `SignInKind`.
pub const GOOGLE: i64 = 1;
pub const GITHUB: i64 = 2;
pub const OIDC: i64 = 3;

/// One way to sign in, as an owner set it up: internal/sso's `Provider`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Provider {
    pub id: String,
    pub kind: i64,
    pub name: String,
    pub enabled: bool,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub groups_claim: String,
    pub trust_emails: bool,
    pub rules: Vec<Rule>,
}

/// Gives someone new an account in a team: internal/sso's `Rule`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub domain: String,
    pub group: String,
    pub team_id: String,
    pub role: i64,
}

impl Provider {
    pub fn from_json(v: &Value) -> Result<Provider, String> {
        let r = Read::new(v)?;
        let mut p = Provider::default();
        r.str("id", &mut p.id)?;
        r.int("kind", &mut p.kind)?;
        r.str("name", &mut p.name)?;
        r.bool("enabled", &mut p.enabled)?;
        r.str("issuer", &mut p.issuer)?;
        r.str("client_id", &mut p.client_id)?;
        r.str("client_secret", &mut p.client_secret)?;
        r.str("groups_claim", &mut p.groups_claim)?;
        r.bool("trust_emails", &mut p.trust_emails)?;
        if let Some(rules) = r.list("rules")? {
            p.rules = rules
                .iter()
                .map(Rule::from_json)
                .collect::<Result<_, _>>()?;
        }
        Ok(p)
    }

    pub fn to_json(&self) -> String {
        let rules: Vec<String> = self.rules.iter().map(Rule::to_json).collect();
        Obj::new()
            .str("id", &self.id)
            .int("kind", self.kind)
            .str("name", &self.name)
            .bool("enabled", self.enabled)
            .str_omit("issuer", &self.issuer)
            .str("client_id", &self.client_id)
            .str("client_secret", &self.client_secret)
            .str_omit("groups_claim", &self.groups_claim)
            .bool_omit("trust_emails", self.trust_emails)
            .raws_omit("rules", &rules)
            .end()
    }

    /// Who vouches for the provider's people: Go's `IssuerURL`.
    pub fn issuer_url(&self) -> String {
        match self.kind {
            GOOGLE => "https://accounts.google.com".into(),
            GITHUB => "https://github.com".into(),
            _ => self.issuer.trim_end_matches('/').to_owned(),
        }
    }
}

impl Rule {
    fn from_json(v: &Value) -> Result<Rule, String> {
        let r = Read::new(v)?;
        let mut out = Rule::default();
        r.str("domain", &mut out.domain)?;
        r.str("group", &mut out.group)?;
        r.str("team_id", &mut out.team_id)?;
        r.int("role", &mut out.role)?;
        Ok(out)
    }

    fn to_json(&self) -> String {
        Obj::new()
            .str_omit("domain", &self.domain)
            .str_omit("group", &self.group)
            .str("team_id", &self.team_id)
            .int("role", self.role)
            .end()
    }
}

/// The providers as Go's `json.Marshal([]sso.Provider)` writes them.
pub fn providers_json(ps: &[Provider]) -> String {
    let items: Vec<String> = ps.iter().map(Provider::to_json).collect();
    format!("[{}]", items.join(","))
}

/// The providers a stored setting holds; `null` is none, as in Go.
pub fn providers_from_json(v: &Value) -> Result<Vec<Provider>, String> {
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items.iter().map(Provider::from_json).collect(),
        _ => Err("the providers are not a list".into()),
    }
}

/// Where the company's days off come from: Go's `companyDaysOff`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompanyDaysOff {
    pub source: String,
    pub csv: String,
    pub connection_id: String,
    pub query: String,
}

/// The sources of the company's days off.
pub const DAYS_OFF_NONE: &str = "";
pub const DAYS_OFF_UPLOAD: &str = "upload";
pub const DAYS_OFF_QUERY: &str = "query";

impl CompanyDaysOff {
    pub fn from_json(v: &Value) -> Result<CompanyDaysOff, String> {
        let r = Read::new(v)?;
        let mut c = CompanyDaysOff::default();
        r.str("source", &mut c.source)?;
        r.str("csv", &mut c.csv)?;
        r.str("connection_id", &mut c.connection_id)?;
        r.str("query", &mut c.query)?;
        Ok(c)
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .str_omit("source", &self.source)
            .str_omit("csv", &self.csv)
            .str_omit("connection_id", &self.connection_id)
            .str_omit("query", &self.query)
            .end()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn alerts_are_written_as_go_writes_them() {
        let e = Email {
            enabled: true,
            host: "smtp.example.com".into(),
            port: 587,
            username: "u".into(),
            password: "p<&>".into(),
            from: "a@b.c".into(),
            to: Some(vec!["x@y.z".into()]),
        };
        assert_eq!(
            e.to_json(),
            r#"{"enabled":true,"host":"smtp.example.com","port":587,"username":"u","password":"p\u003c\u0026\u003e","from":"a@b.c","to":["x@y.z"]}"#
        );
        assert_eq!(Email::from_json(&v(&e.to_json())).unwrap(), e);
        assert_eq!(
            Email::default().to_json(),
            r#"{"enabled":false,"host":"","port":0,"username":"","password":"","from":"","to":null}"#
        );
        let t = Telegram {
            enabled: false,
            bot_token: "1:abc".into(),
            chat_id: "-100".into(),
        };
        assert_eq!(
            t.to_json(),
            r#"{"enabled":false,"bot_token":"1:abc","chat_id":"-100"}"#
        );
        // Go matches keys ignoring case, and null leaves a field alone.
        let e = Email::from_json(&v(r#"{"HOST":"h","port":null,"to":[]}"#)).unwrap();
        assert_eq!((e.host.as_str(), e.port, e.to), ("h", 0, Some(vec![])));
        assert!(Email::from_json(&v(r#"{"port":"25"}"#)).is_err());
    }

    #[test]
    fn retention_reads_over_the_default() {
        let r = Retention::from_json(&v(r#"{"audit_days":0}"#)).unwrap();
        assert_eq!((r.audit_days, r.delivery_days), (0, 30));
        assert_eq!(r.to_json(), r#"{"audit_days":0,"delivery_days":30}"#);
        assert!(Retention::check(0, 1).is_ok());
        assert!(Retention::check(-1, 1).is_err());
        assert!(Retention::check(3650, 0).is_err());
        assert!(Retention::check(3651, 30).is_err());
    }

    #[test]
    fn providers_are_written_as_go_writes_them() {
        let p = Provider {
            id: "okta".into(),
            kind: OIDC,
            name: "Okta".into(),
            enabled: true,
            issuer: "https://x.okta.com".into(),
            client_id: "cid".into(),
            client_secret: "sec".into(),
            groups_claim: String::new(),
            trust_emails: true,
            rules: vec![Rule {
                domain: "example.com".into(),
                group: String::new(),
                team_id: "t".into(),
                role: 2,
            }],
        };
        let want = r#"[{"id":"okta","kind":3,"name":"Okta","enabled":true,"issuer":"https://x.okta.com","client_id":"cid","client_secret":"sec","trust_emails":true,"rules":[{"domain":"example.com","team_id":"t","role":2}]}]"#;
        assert_eq!(providers_json(std::slice::from_ref(&p)), want);
        assert_eq!(providers_from_json(&v(want)).unwrap(), vec![p]);
        assert_eq!(providers_json(&[]), "[]");
        assert!(providers_from_json(&Value::Null).unwrap().is_empty());
    }

    #[test]
    fn days_off_setting_is_written_as_go_writes_it() {
        assert_eq!(CompanyDaysOff::default().to_json(), "{}");
        let c = CompanyDaysOff {
            source: "query".into(),
            csv: String::new(),
            connection_id: "c1".into(),
            query: "SELECT d, n FROM t WHERE a < 3".into(),
        };
        assert_eq!(
            c.to_json(),
            r#"{"source":"query","connection_id":"c1","query":"SELECT d, n FROM t WHERE a \u003c 3"}"#
        );
        assert_eq!(CompanyDaysOff::from_json(&v(&c.to_json())).unwrap(), c);
    }
}
