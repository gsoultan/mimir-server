// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which model files the server takes, by their signatures: internal/api's
//! signing.go. Checking a signature against its file follows mimir-model's
//! spec/signing.md: an Ed25519 signature over the tensor table and the
//! SHA-256 of every section but its own.

use aws_lc_rs::signature::{UnparsedPublicKey, ED25519};
use mim::{Code, File, HashAlg, Section, SectionKind, Sha256, Signature};
use mimir_runtime::convert::Format;

use crate::signing::PublicKey;
use crate::text::go_quote;

/// Starts every signed message.
const DOMAIN: &[u8] = b"mim-signature-v1\0";

/// Whose models the server takes. Go's `ModelSigning`.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// The keys whose signatures are trusted. When there are any, a file
    /// signed by another is refused.
    pub keys: Vec<PublicKey>,
    /// Refuses every file that isn't a .mim file signed by one of `keys`.
    pub required: bool,
}

impl Rules {
    /// Whether they say anything of a file that isn't kept as a whole
    /// model.
    pub fn any(&self) -> bool {
        self.required || !self.keys.is_empty()
    }

    /// Applies the rules to `b`, an uploaded file that came as `from`;
    /// `None` is a file of no known kind. Gives a note on who signed it for
    /// the audit log, "" for an unsigned file, or why it is refused. A
    /// signed file whose signature doesn't match is always refused: it was
    /// changed after it was signed.
    pub fn check(&self, b: &[u8], from: Option<Format>) -> Result<String, String> {
        if from != Some(Format::Mim) {
            if self.required {
                return Err(format!("This server takes only signed .mim files, and a {} can't carry a signature. Convert it to a .mim file, sign it with mim-sign, and upload that.", file_name(from)));
            }
            return Ok(String::new());
        }
        let Ok(f) = File::parse(b) else {
            // Loading it says what's wrong with it.
            return Ok(String::new());
        };
        if f.section(SectionKind::SIGNATURE).is_none() {
            if self.required {
                return Err("This server takes only signed models, and this .mim file isn't signed. Sign it with mim-sign using a key this server trusts, then upload it again.".to_owned());
            }
            return Ok(String::new());
        }
        let s = verified(&f).map_err(|code| match code {
            Code::HashMismatch => "This .mim file is damaged: part of it doesn't match the checksum written with it. Upload it again.",
            _ => "This .mim file was changed after it was signed, so it can't be trusted. Get the file again from whoever signed it.",
        })?;
        let key: String = s.key_id().iter().map(|b| format!("{b:02x}")).collect();
        if !self.keys.is_empty() && !self.keys.contains(s.public_key) {
            return Err(format!("This .mim file is signed by key {key}, which this server doesn't trust. An admin can add that key to the server's trusted model keys."));
        }
        let by = match s.signer {
            "" => String::new(),
            who => format!(" by {}", go_quote(who)),
        };
        Ok(format!("signed with key {key}{by}"))
    }
}

/// Go's `fileName`: what an uploaded file is called in a message.
pub fn file_name(f: Option<Format>) -> &'static str {
    match f {
        Some(Format::Onnx) => "ONNX model",
        Some(Format::Gguf) => "GGUF model",
        Some(Format::Zip) => "ZIP",
        Some(Format::Safetensors) => "safetensors file",
        Some(Format::Mim) => ".mim file",
        None => "file",
    }
}

/// The signature of a signed file, once it covers exactly what the file
/// holds now. It reads every byte of the file.
fn verified<'a>(f: &File<'a>) -> Result<Signature<'a>, Code> {
    let s = f.signature().map_err(|e| e.code())?;
    let message = message(&manifest(f)?, &s);
    UnparsedPublicKey::new(&ED25519, s.public_key)
        .verify(&message, s.value)
        .map_err(|_| Code::BadSignature)?;
    Ok(s)
}

/// What Ed25519 signs: the digest, who signed and when, so that none of
/// them can be changed.
fn message(digest: &[u8; 32], s: &Signature<'_>) -> Vec<u8> {
    let mut m = DOMAIN.to_vec();
    m.extend(digest);
    m.extend(length(s.signer.len()));
    m.extend(s.signer.as_bytes());
    m.extend(s.time.unwrap_or(0).to_le_bytes());
    m
}

fn length(n: usize) -> [u8; 4] {
    u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes()
}

/// The digest the signature covers: the tensors in name order, then every
/// section but the signature by kind, each with the sum of its bytes.
fn manifest(f: &File<'_>) -> Result<[u8; 32], Code> {
    let mut sections: Vec<(Section, [u8; 32])> = Vec::new();
    for s in f.sections().iter() {
        if s.kind == SectionKind::SIGNATURE {
            continue;
        }
        let sum = Sha256::digest(f.section_bytes(&s));
        if s.hash_alg == HashAlg::SHA256 && s.hash != sum {
            return Err(Code::HashMismatch);
        }
        sections.push((s, sum));
    }
    sections.sort_by(|a, b| (a.0.kind.0, a.1).cmp(&(b.0.kind.0, b.1)));

    let mut h = Sha256::new();
    h.update(DOMAIN);
    h.update(&length(f.num_tensors()));
    for t in f.tensors() {
        h.update(&length(t.name.len()));
        h.update(t.name.as_bytes());
        h.update(&t.dtype.0.to_le_bytes());
        h.update(&[u8::try_from(t.shape.rank()).unwrap_or(u8::MAX)]);
        for d in t.shape.dims() {
            h.update(&d.to_le_bytes());
        }
        h.update(&t.offset.to_le_bytes());
        h.update(&t.length.to_le_bytes());
    }
    h.update(&length(sections.len()));
    for (s, sum) in &sections {
        h.update(&s.kind.0.to_le_bytes());
        h.update(&s.flags.to_le_bytes());
        h.update(&s.length.to_le_bytes());
        h.update(sum);
    }
    Ok(h.finish())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A file mimir-model's own mim-sign signed, and what Go's
    /// `VerifySignature` read from it.
    const SIGNED: &[u8] = include_bytes!("../../testdata/signed.mim");

    fn rules(keys: Vec<PublicKey>, required: bool) -> Rules {
        Rules { keys, required }
    }

    #[test]
    fn a_signature_is_checked_against_the_file() {
        let f = File::parse(SIGNED).unwrap();
        let key = *f.signature().unwrap().public_key;
        let mim = Some(Format::Mim);
        let note = rules(vec![], false).check(SIGNED, mim).unwrap();
        assert!(note.starts_with("signed with key "), "{note}");
        assert_eq!(rules(vec![key], true).check(SIGNED, mim).unwrap(), note);
        let refused = rules(vec![[7; 32]], false).check(SIGNED, mim).unwrap_err();
        assert!(
            refused.contains("which this server doesn't trust"),
            "{refused}"
        );
    }

    #[test]
    fn a_changed_file_is_refused() {
        let f = File::parse(SIGNED).unwrap();
        let weights = f.section(SectionKind::WEIGHTS).unwrap();
        let mut b = SIGNED.to_vec();
        *b.get_mut(usize::try_from(weights.offset).unwrap()).unwrap() ^= 1;
        let refused = rules(vec![], false)
            .check(&b, Some(Format::Mim))
            .unwrap_err();
        assert!(
            refused.contains("is damaged") || refused.contains("was changed after it was signed"),
            "{refused}"
        );
        let value = f.signature().unwrap().value;
        let at = SIGNED.windows(64).position(|w| w == value).unwrap();
        let mut b = SIGNED.to_vec();
        *b.get_mut(at).unwrap() ^= 1;
        let refused = rules(vec![], false)
            .check(&b, Some(Format::Mim))
            .unwrap_err();
        assert!(refused.contains("changed after it was signed") || refused.contains("damaged"));
    }

    #[test]
    fn what_can_not_be_signed_is_refused_only_when_it_must_be() {
        for from in [None, Some(Format::Onnx), Some(Format::Zip)] {
            assert_eq!(rules(vec![[7; 32]], false).check(b"x", from).unwrap(), "");
            let refused = rules(vec![[7; 32]], true).check(b"x", from).unwrap_err();
            assert!(refused.contains(&format!("and a {} can't", file_name(from))));
        }
    }
}
