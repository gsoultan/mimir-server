// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! PDFs that open without a password but are encrypted all the same, as
//! those that forbid printing are. A PDF that needs one stays closed.

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use md5::{Digest as _, Md5};
use sha2::{Digest as _, Sha256, Sha384, Sha512};

use super::object::Obj;

/// What the specification fills a short password up with.
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cipher {
    None,
    Rc4,
    /// AES-128, a key for each object.
    Aes128,
    /// AES-256, one key for all.
    Aes256,
}

/// Opens a file's streams.
#[derive(Debug)]
pub struct Key {
    key: Vec<u8>,
    cipher: Cipher,
}

fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut h = Md5::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn rc4(key: &[u8], b: &[u8]) -> Vec<u8> {
    let mut s: Vec<u8> = (0..=255).collect();
    let mut j = 0u8;
    let keys = key.iter().cycle();
    for (i, k) in (0..256usize).zip(keys) {
        let x = s.get(i).copied().unwrap_or(0);
        j = j.wrapping_add(x).wrapping_add(*k);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    let at = |s: &[u8], i: u8| s.get(usize::from(i)).copied().unwrap_or(0);
    b.iter()
        .map(|c| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(at(&s, i));
            s.swap(usize::from(i), usize::from(j));
            c ^ at(&s, at(&s, i).wrapping_add(at(&s, j)))
        })
        .collect()
}

/// Undoes AES in CBC mode on whole blocks of b.
fn cbc_open<C: BlockDecrypt + KeyInit>(key: &[u8], iv: [u8; 16], b: &[u8]) -> Option<Vec<u8>> {
    let c = C::new_from_slice(key).ok()?;
    let mut before = iv;
    let mut out = Vec::with_capacity(b.len());
    for block in b.as_chunks::<16>().0 {
        let mut x = GenericArray::clone_from_slice(block);
        c.decrypt_block(&mut x);
        out.extend(x.iter().zip(before).map(|(a, b)| a ^ b));
        before = *block;
    }
    Some(out)
}

/// Opens b, which starts with its own first block to mix in and ends with
/// as many bytes as the last says.
fn unpadded<C: BlockDecrypt + KeyInit>(key: &[u8], b: &[u8]) -> Option<Vec<u8>> {
    let Some((iv, rest)) = b.split_first_chunk::<16>() else {
        return Some(Vec::new());
    };
    let mut out = cbc_open::<C>(key, *iv, rest)?;
    let pad = usize::from(out.last().copied().unwrap_or(0));
    if (1..=16).contains(&pad) {
        out.truncate(out.len().saturating_sub(pad));
    }
    Some(out)
}

fn cbc_seal(key: &[u8], mut before: [u8; 16], b: &[u8]) -> Option<Vec<u8>> {
    let c = Aes128::new_from_slice(key).ok()?;
    let mut out = Vec::with_capacity(b.len());
    for block in b.as_chunks::<16>().0 {
        let mut x: [u8; 16] = std::array::from_fn(|i| {
            let at = |a: &[u8; 16]| a.get(i).copied().unwrap_or(0);
            at(block) ^ at(&before)
        });
        c.encrypt_block(GenericArray::from_mut_slice(&mut x));
        out.extend(x);
        before = x;
    }
    Some(out)
}

/// The hash of revision 6, of a password that is empty.
fn hash6(salt: &[u8]) -> Option<Vec<u8>> {
    let mut k = Sha256::digest(salt).to_vec();
    let mut round = 0;
    loop {
        let one = k.repeat(64);
        let iv: [u8; 16] = k.get(16..32)?.try_into().ok()?;
        let e = cbc_seal(k.get(..16)?, iv, &one)?;
        let kind: u32 = e.iter().take(16).map(|&c| u32::from(c)).sum();
        k = match kind % 3 {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        round += 1;
        if round >= 64 && u32::from(*e.last()?) <= round - 32 {
            k.truncate(32);
            return Some(k);
        }
    }
}

/// What a file of version 4 or 5 encrypts its streams with, by what `get`
/// gives of its Encrypt dictionary. Of each value only what is needed is
/// there while the next is followed.
fn cipher_of(get: impl Fn(&str) -> Obj, follow: impl Fn(&Obj) -> Obj) -> Option<Cipher> {
    let how = get("StmF");
    let filter = get("CF").dict()?.named(how.name()).cloned();
    let method = filter.and_then(|v| Some(follow(&v).dict()?.get("CFM").clone()));
    let method = method.map(|v| follow(&v));
    match method.as_ref().map_or(&b"Identity"[..], Obj::name) {
        b"V2" => Some(Cipher::Rc4),
        b"AESV2" => Some(Cipher::Aes128),
        b"AESV3" => Some(Cipher::Aes256),
        b"None" | b"Identity" => Some(Cipher::None),
        _ => None,
    }
}

impl Key {
    /// The key of a file that opens without a password, from its id and what
    /// `get` gives of its Encrypt dictionary. None when it needs one, or is
    /// encrypted in a way that isn't known.
    ///
    /// Only what the key is made of is asked for, and only when it is needed:
    /// the dictionary may have thousands of other values, and each of them
    /// may be as large as a file can make one.
    pub fn without_password(
        get: impl Fn(&str) -> Obj,
        id: &[u8],
        follow: impl Fn(&Obj) -> Obj,
    ) -> Option<Key> {
        if get("Filter").name() != b"Standard" {
            return None;
        }
        let version = get("V").size().unwrap_or(0);
        let revision = get("R").size()?;
        let cipher = match version {
            1 | 2 => Cipher::Rc4,
            4 | 5 => cipher_of(&get, follow)?,
            _ => return None,
        };
        let (o, u) = (get("O"), get("U"));
        let (o, u) = (o.bytes(), u.bytes());
        if revision >= 5 {
            let hash = |salt: &[u8]| match revision {
                5 => Some(Sha256::digest(salt).to_vec()),
                _ => hash6(salt),
            };
            if hash(u.get(32..40)?)? != u.get(..32)? {
                return None;
            }
            let sealed = get("UE");
            let sealed = sealed.bytes().get(..32)?;
            let key = cbc_open::<Aes256>(&hash(u.get(40..48)?)?, [0; 16], sealed)?;
            return Some(Key { key, cipher });
        }
        let bits = match version {
            1 => 40,
            4 => 128,
            _ => get("Length").size().unwrap_or(40),
        };
        let n = (bits / 8).clamp(5, 16);
        // Permissions are a signed number of 32 bits, that some write
        // unsigned.
        let p = get("P").num()?;
        let p = (p as i64 as u32).to_le_bytes();
        let open = revision >= 4 && get("EncryptMetadata") == Obj::Bool(false);
        let more: &[u8] = if open { &[0xff; 4] } else { &[] };
        let mut key = md5(&[&PAD, o.get(..32)?, &p, id, more]);
        if revision >= 3 {
            for _ in 0..50 {
                key = md5(&[key.get(..n)?]);
            }
        }
        let key = key.get(..n)?.to_vec();
        let right = if revision == 2 {
            rc4(&key, &PAD) == u.get(..32)?
        } else {
            let mut x = rc4(&key, &md5(&[&PAD, id]));
            for i in 1..20u8 {
                let k: Vec<u8> = key.iter().map(|c| c ^ i).collect();
                x = rc4(&k, &x);
            }
            x == u.get(..16)?
        };
        right.then_some(Key { key, cipher })
    }

    /// Opens the bytes of a stream that is object id.
    pub fn open(&self, id: u32, b: &[u8]) -> Option<Vec<u8>> {
        let own = |salt: &[u8]| {
            // Generations other than 0 are only ever of old files changed
            // in place, which no longer are encrypted.
            let [a, b, c, _] = id.to_le_bytes();
            let k = md5(&[&self.key, &[a, b, c, 0, 0], salt]);
            let n = (self.key.len() + 5).min(16);
            k.get(..n).map(<[u8]>::to_vec)
        };
        match self.cipher {
            Cipher::None => Some(b.to_vec()),
            Cipher::Rc4 => Some(rc4(&own(&[])?, b)),
            Cipher::Aes128 => unpadded::<Aes128>(&own(b"sAlT")?, b),
            Cipher::Aes256 => unpadded::<Aes256>(&self.key, b),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The Encrypt dictionary of a file with this id that opens without a
    /// password, and its key: RC4 with 128 bits.
    pub fn sealed(id: &[u8]) -> (String, Key) {
        let owner = [7; 32];
        let mut key = md5(&[&PAD, &owner, &(-4i32).to_le_bytes(), id]);
        for _ in 0..50 {
            key = md5(&[&key]);
        }
        let mut user = rc4(&key, &md5(&[&PAD, id]));
        for i in 1..20u8 {
            let k: Vec<u8> = key.iter().map(|c| c ^ i).collect();
            user = rc4(&k, &user);
        }
        user.resize(32, 0);
        let hex = |b: &[u8]| b.iter().map(|c| format!("{c:02x}")).collect::<String>();
        let how = format!(
            "<</Filter/Standard/V 2/R 3/Length 128/P -4/O<{}>/U<{}>>>",
            hex(&owner),
            hex(&user)
        );
        let key = key.to_vec();
        (
            how,
            Key {
                key,
                cipher: Cipher::Rc4,
            },
        )
    }
}
