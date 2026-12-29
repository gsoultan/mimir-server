// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! ID tokens: signed JSON (JWS) checked against the keys a provider
//! publishes, as go-oidc checks them for the Go server.

use aws_lc_rs::signature::{
    self, RsaParameters, RsaPublicKeyComponents, UnparsedPublicKey, VerificationAlgorithm,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::Value;

use crate::text::go_quote;

/// How far a provider's clock may run ahead before its tokens count: what
/// go-oidc allows.
const LEEWAY_SECS: f64 = 300.0;

/// Google sometimes leaves the scheme out of its issuer.
const GOOGLE_NO_SCHEME: &str = "accounts.google.com";

/// URL-safe base64 without padding.
pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// A way to sign that a token may name.
#[derive(Clone, Copy)]
enum Algorithm {
    Rsa(&'static RsaParameters),
    /// An elliptic curve, by its name in a key set.
    Curve(&'static str, &'static dyn VerificationAlgorithm),
    Ed25519,
}

/// The algorithms go-oidc takes. Not `none`, nor the ones with a shared
/// secret.
fn algorithm(name: &str) -> Option<Algorithm> {
    Some(match name {
        "RS256" => Algorithm::Rsa(&signature::RSA_PKCS1_2048_8192_SHA256),
        "RS384" => Algorithm::Rsa(&signature::RSA_PKCS1_2048_8192_SHA384),
        "RS512" => Algorithm::Rsa(&signature::RSA_PKCS1_2048_8192_SHA512),
        "PS256" => Algorithm::Rsa(&signature::RSA_PSS_2048_8192_SHA256),
        "PS384" => Algorithm::Rsa(&signature::RSA_PSS_2048_8192_SHA384),
        "PS512" => Algorithm::Rsa(&signature::RSA_PSS_2048_8192_SHA512),
        "ES256" => Algorithm::Curve("P-256", &signature::ECDSA_P256_SHA256_FIXED),
        "ES384" => Algorithm::Curve("P-384", &signature::ECDSA_P384_SHA384_FIXED),
        "ES512" => Algorithm::Curve("P-521", &signature::ECDSA_P521_SHA512_FIXED),
        "EdDSA" => Algorithm::Ed25519,
        _ => return None,
    })
}

/// Whether tokens signed this way can be checked.
pub fn supported(name: &str) -> bool {
    algorithm(name).is_some()
}

/// One public key of a provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    id: String,
    public: Public,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Public {
    Rsa {
        n: Vec<u8>,
        e: Vec<u8>,
    },
    /// The curve's name and the uncompressed point.
    Curve {
        name: String,
        point: Vec<u8>,
    },
    Ed25519(Vec<u8>),
}

/// The keys in a published set that can check a signature; the others are
/// passed over.
pub fn keys(set: &Value) -> Vec<Key> {
    let all = set.get("keys").and_then(Value::as_array);
    all.into_iter().flatten().filter_map(key).collect()
}

fn key(v: &Value) -> Option<Key> {
    let text = |name: &str| v.get(name).and_then(Value::as_str);
    let bytes = |name: &str| text(name).and_then(decode);
    let public = match text("kty")? {
        "RSA" => Public::Rsa {
            n: bytes("n")?,
            e: bytes("e")?,
        },
        "EC" => {
            let name = text("crv")?.to_owned();
            let size: usize = match name.as_str() {
                "P-256" => 32,
                "P-384" => 48,
                "P-521" => 66,
                _ => return None,
            };
            let mut point = vec![4];
            for part in [bytes("x")?, bytes("y")?] {
                point.resize(point.len() + size.checked_sub(part.len())?, 0);
                point.extend(part);
            }
            Public::Curve { name, point }
        }
        "OKP" if text("crv") == Some("Ed25519") => Public::Ed25519(bytes("x")?),
        _ => return None,
    };
    Some(Key {
        id: text("kid").unwrap_or_default().to_owned(),
        public,
    })
}

/// A token taken apart, its signature not checked yet.
#[derive(Clone, Debug)]
pub struct Token<'a> {
    /// What is signed: the first two parts as they came.
    signed: &'a [u8],
    signature: Vec<u8>,
    algorithm: String,
    key_id: String,
    pub claims: Value,
}

impl<'a> Token<'a> {
    pub fn parse(raw: &'a str) -> Result<Token<'a>, String> {
        let malformed = |why: &str| format!("oidc: malformed jwt: {why}");
        let (signed, signature) = raw.rsplit_once('.').ok_or_else(|| malformed("no parts"))?;
        let (header, payload) = signed
            .split_once('.')
            .ok_or_else(|| malformed("no parts"))?;
        let json = |part: &str| -> Result<Value, String> {
            let bytes = decode(part).ok_or_else(|| malformed("illegal base64 data"))?;
            serde_json::from_slice(&bytes).map_err(|e| malformed(&e.to_string()))
        };
        let head = json(header)?;
        if head.get("crit").is_some() {
            return Err(malformed("unsupported crit header"));
        }
        let text = |name: &str| {
            let v = head.get(name).and_then(Value::as_str);
            v.unwrap_or_default().to_owned()
        };
        Ok(Token {
            signed: signed.as_bytes(),
            signature: decode(signature).ok_or_else(|| malformed("illegal base64 data"))?,
            algorithm: text("alg"),
            key_id: text("kid"),
            claims: json(payload)?,
        })
    }

    pub fn algorithm(&self) -> &str {
        &self.algorithm
    }

    /// A claim holding text.
    pub fn text(&self, name: &str) -> &str {
        let v = self.claims.get(name).and_then(Value::as_str);
        v.unwrap_or_default()
    }

    /// Whether one of `keys` signed it.
    pub fn signed_by(&self, keys: &[Key]) -> bool {
        let Some(algorithm) = algorithm(&self.algorithm) else {
            return false;
        };
        keys.iter()
            .filter(|k| self.key_id.is_empty() || k.id == self.key_id)
            .any(|k| self.verify(algorithm, &k.public))
    }

    fn verify(&self, algorithm: Algorithm, key: &Public) -> bool {
        let (signed, signature) = (self.signed, self.signature.as_slice());
        match (algorithm, key) {
            (Algorithm::Rsa(how), Public::Rsa { n, e }) => RsaPublicKeyComponents { n, e }
                .verify(how, signed, signature)
                .is_ok(),
            (Algorithm::Curve(curve, how), Public::Curve { name, point }) if curve == name => {
                UnparsedPublicKey::new(how, point)
                    .verify(signed, signature)
                    .is_ok()
            }
            (Algorithm::Ed25519, Public::Ed25519(key)) => {
                UnparsedPublicKey::new(&signature::ED25519, key)
                    .verify(signed, signature)
                    .is_ok()
            }
            _ => false,
        }
    }

    /// Checks that `issuer` made it for `client`, and that it counts at
    /// `now` (seconds since 1970).
    pub fn check(&self, issuer: &str, client: &str, now: f64) -> Result<(), String> {
        let from = self.text("iss");
        let google = issuer == super::GOOGLE_ISSUER && from == GOOGLE_NO_SCHEME;
        if from != issuer && !google {
            return Err(format!(
                "oidc: id token issued by a different provider, expected {} got {}",
                go_quote(issuer),
                go_quote(from)
            ));
        }
        let audience = strings(self.claims.get("aud"));
        if !audience.iter().any(|a| a == client) {
            return Err(format!(
                "oidc: expected audience {} got {audience:?}",
                go_quote(client)
            ));
        }
        let time = |name: &str| self.claims.get(name).and_then(Value::as_f64);
        if time("exp").is_none_or(|at| now > at) {
            return Err("oidc: token is expired".to_owned());
        }
        if time("nbf").is_some_and(|at| now + LEEWAY_SECS < at) {
            return Err("oidc: current time before the nbf (not before) time".to_owned());
        }
        Ok(())
    }
}

/// A claim that holds one text or a list of them.
pub fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(all)) => all
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// `email_verified`, which some providers send as text.
pub fn verified(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{EcdsaKeyPair, Ed25519KeyPair, KeyPair as _};
    use serde_json::json;

    const ISSUER: &str = "https://idp.test";

    fn claims() -> Value {
        json!({"iss": ISSUER, "aud": "me", "exp": 2000, "sub": "u"})
    }

    /// A token of `claims` signed on P-256, and the key set to check it.
    fn signed(claims: &Value, header: Value) -> (String, Value) {
        let how = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
        let random = SystemRandom::new();
        let pair = EcdsaKeyPair::generate_pkcs8(how, &random).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(how, pair.as_ref()).unwrap();
        let part = |v: &Value| encode(v.to_string().as_bytes());
        let text = format!("{}.{}", part(&header), part(claims));
        let sig = pair.sign(&random, text.as_bytes()).unwrap();
        let point = pair.public_key().as_ref();
        let set = json!({"keys": [
            {"kty": "oct", "k": "x"},
            {"kty": "EC", "crv": "P-256", "kid": "k1", "x": encode(&point[1..33]), "y": encode(&point[33..])},
        ]});
        (format!("{text}.{}", encode(sig.as_ref())), set)
    }

    #[test]
    fn signatures_are_checked() {
        let (raw, set) = signed(&claims(), json!({"alg": "ES256", "kid": "k1"}));
        let set = keys(&set);
        assert_eq!(set.len(), 1);
        assert!(Token::parse(&raw).unwrap().signed_by(&set));
        // Without a key id every key is tried, and another id is another key.
        let (free, own) = signed(&claims(), json!({"alg": "ES256"}));
        assert!(Token::parse(&free).unwrap().signed_by(&keys(&own)));
        assert!(!Token::parse(&free).unwrap().signed_by(&set));
        let (other, own) = signed(&claims(), json!({"alg": "ES256", "kid": "k2"}));
        assert!(!Token::parse(&other).unwrap().signed_by(&keys(&own)));
        // A changed payload, no signature, and algorithms that don't fit.
        let (head, rest) = raw.split_once('.').unwrap();
        let sig = rest.split_once('.').unwrap().1;
        let forged = encode(br#"{"iss":"https://idp.test","sub":"admin"}"#);
        assert!(!Token::parse(&format!("{head}.{forged}.{sig}"))
            .unwrap()
            .signed_by(&set));
        for alg in ["none", "HS256", "RS256", "ES384", "EdDSA", ""] {
            let (raw, own) = signed(&claims(), json!({"alg": alg, "kid": "k1"}));
            assert!(!Token::parse(&raw).unwrap().signed_by(&keys(&own)), "{alg}");
        }
    }

    #[test]
    fn ed25519_keys_work() {
        let pair = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pair.as_ref()).unwrap();
        let text = format!("{}.{}", encode(br#"{"alg":"EdDSA"}"#), encode(b"{}"));
        let raw = format!("{text}.{}", encode(pair.sign(text.as_bytes()).as_ref()));
        let x = encode(pair.public_key().as_ref());
        let set = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "x": x}]});
        assert!(Token::parse(&raw).unwrap().signed_by(&keys(&set)));
    }

    #[test]
    fn claims_are_checked() {
        let check = |more: Value, issuer: &str, now: f64| {
            let mut all = claims();
            for (k, v) in more.as_object().unwrap() {
                all[k] = v.clone();
            }
            let raw = signed(&all, json!({"alg": "ES256"})).0;
            Token::parse(&raw).unwrap().check(issuer, "me", now)
        };
        assert_eq!(check(json!({}), ISSUER, 1000.0), Ok(()));
        assert_eq!(
            check(json!({"aud": ["x", "me"], "nbf": 1200}), ISSUER, 1000.0),
            Ok(())
        );
        let google = json!({"iss": "accounts.google.com"});
        assert_eq!(
            check(google.clone(), super::super::GOOGLE_ISSUER, 1.0),
            Ok(())
        );
        for (more, issuer, now, why) in [
            (google, ISSUER, 1.0, "oidc: id token issued by a different provider, expected \"https://idp.test\" got \"accounts.google.com\""),
            (json!({"aud": ["x"]}), ISSUER, 1.0, "oidc: expected audience \"me\" got [\"x\"]"),
            (json!({}), ISSUER, 2001.0, "oidc: token is expired"),
            (json!({"exp": null}), ISSUER, 1.0, "oidc: token is expired"),
            (json!({"nbf": 1400}), ISSUER, 1000.0, "oidc: current time before the nbf (not before) time"),
        ] {
            assert_eq!(check(more, issuer, now), Err(why.to_owned()));
        }
        for bad in ["", "a", "a.b", "!.e30.", "e30.!.x", "W10.e30.e30.x"] {
            assert!(Token::parse(bad).is_err(), "{bad}");
        }
        let crit = signed(&claims(), json!({"alg": "ES256", "crit": ["x"]})).0;
        assert!(Token::parse(&crit).is_err());
    }

    #[test]
    fn claims_come_in_more_than_one_shape() {
        assert!(verified(Some(&json!(true))) && verified(Some(&json!("true"))));
        assert!(!verified(Some(&json!("yes"))) && !verified(Some(&json!(1))) && !verified(None));
        assert_eq!(strings(Some(&json!(["a", 1, "b"]))), ["a", "b"]);
        assert_eq!(strings(Some(&json!("a"))), ["a"]);
        assert!(strings(None).is_empty());
    }
}
