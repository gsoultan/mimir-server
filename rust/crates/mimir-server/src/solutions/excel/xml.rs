// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `encoding/xml` Decoder as excelize uses it (strict, no
//! auto-closing, no extra entities), token for token: the same tokens,
//! the same name space translation and the same errors at the same
//! place, so a broken part stops where it stops in Go.
//!
//! Two things it leaves to the Go server: a declared encoding other
//! than UTF-8 (Go converts it with its CharsetReader), and names with
//! characters outside ASCII (Go checks them against Unicode tables).

use std::collections::HashMap;
use std::fmt;

/// An element or attribute name: `space` is the name space's URL once
/// translated, or the prefix when it is unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Name {
    pub space: String,
    pub local: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    pub name: Name,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Start {
    pub name: Name,
    pub attrs: Vec<Attr>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Start(Start),
    End(Name),
    Text(String),
    Comment,
    ProcInst,
    Directive,
}

/// Why the decoder stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum XmlErr {
    /// Go's `io.EOF`: the input ended with no element open.
    Eof,
    /// Go's `*SyntaxError`.
    Syntax { msg: String, line: usize },
    /// Another error Go writes as given.
    Other(String),
    /// Input only the Go server reads.
    NotHere(&'static str),
}

impl fmt::Display for XmlErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XmlErr::Eof => f.write_str("EOF"),
            XmlErr::Syntax { msg, line } => write!(f, "XML syntax error on line {line}: {msg}"),
            XmlErr::Other(m) => f.write_str(m),
            XmlErr::NotHere(m) => f.write_str(m),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Start,
    Ns,
}

struct Frame {
    kind: Kind,
    name: Name,
    ok: bool,
}

/// Go's `xml.Decoder` over bytes in memory.
pub struct Decoder<'a> {
    b: &'a [u8],
    pos: usize,
    line: usize,
    err: Option<XmlErr>,
    buf: Vec<u8>,
    stk: Vec<Frame>,
    depth: usize,
    ns: HashMap<String, String>,
    need_close: Option<Name>,
}

const XML_URL: &str = "http://www.w3.org/XML/1998/namespace";

impl<'a> Decoder<'a> {
    pub fn new(b: &'a [u8]) -> Decoder<'a> {
        Decoder {
            b,
            pos: 0,
            line: 1,
            err: None,
            buf: Vec::new(),
            stk: Vec::new(),
            depth: 0,
            ns: HashMap::new(),
            need_close: None,
        }
    }

    /// How many elements are open (Go's `stkDepth`).
    pub fn depth(&self) -> usize {
        self.depth
    }

    fn syntax(&self, msg: impl Into<String>) -> XmlErr {
        XmlErr::Syntax {
            msg: msg.into(),
            line: self.line,
        }
    }

    fn fail<T>(&mut self, e: XmlErr) -> Result<T, XmlErr> {
        self.err = Some(e.clone());
        Err(e)
    }

    /// The stored error, or EOF.
    fn stopped(&self) -> XmlErr {
        self.err.clone().unwrap_or(XmlErr::Eof)
    }

    fn getc(&mut self) -> Option<u8> {
        if self.err.is_some() {
            return None;
        }
        let Some(&c) = self.b.get(self.pos) else {
            self.err = Some(XmlErr::Eof);
            return None;
        };
        self.pos += 1;
        if c == b'\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn mustgetc(&mut self) -> Option<u8> {
        let c = self.getc();
        if c.is_none() && self.err == Some(XmlErr::Eof) {
            self.err = Some(self.syntax("unexpected EOF"));
        }
        c
    }

    fn ungetc(&mut self, c: u8) {
        if c == b'\n' {
            self.line -= 1;
        }
        self.pos -= 1;
    }

    /// Go's `Token`.
    pub fn token(&mut self) -> Result<Tok, XmlErr> {
        let t = match self.raw_token() {
            Ok(t) => t,
            Err(XmlErr::Eof) if !self.stk.is_empty() => {
                return Err(self.syntax("unexpected EOF"));
            }
            Err(e) => return Err(e),
        };
        match t {
            Tok::Start(mut s) => {
                for a in &s.attrs {
                    if a.name.space == "xmlns" {
                        let old = self.ns.get(&a.name.local).cloned();
                        self.push_ns(&a.name.local, old);
                        self.ns.insert(a.name.local.clone(), a.value.clone());
                    }
                    if a.name.space.is_empty() && a.name.local == "xmlns" {
                        let old = self.ns.get("").cloned();
                        self.push_ns("", old);
                        self.ns.insert(String::new(), a.value.clone());
                    }
                }
                self.stk.push(Frame {
                    kind: Kind::Start,
                    name: s.name.clone(),
                    ok: false,
                });
                self.depth += 1;
                self.translate(&mut s.name, true);
                for a in &mut s.attrs {
                    let mut n = std::mem::take(&mut a.name);
                    self.translate(&mut n, false);
                    a.name = n;
                }
                Ok(Tok::Start(s))
            }
            Tok::End(mut n) => {
                self.pop_element(&mut n)?;
                Ok(Tok::End(n))
            }
            t => Ok(t),
        }
    }

    fn push_ns(&mut self, local: &str, old: Option<String>) {
        self.stk.push(Frame {
            kind: Kind::Ns,
            name: Name {
                space: old.clone().unwrap_or_default(),
                local: local.to_owned(),
            },
            ok: old.is_some(),
        });
    }

    fn translate(&self, n: &mut Name, element: bool) {
        if n.space == "xmlns" {
            return;
        }
        if n.space.is_empty() && !element {
            return;
        }
        if n.space == "xml" {
            n.space = XML_URL.to_owned();
        } else if n.space.is_empty() && n.local == "xmlns" {
            return;
        }
        if let Some(v) = self.ns.get(&n.space) {
            n.space = v.clone();
        }
    }

    fn pop_element(&mut self, t: &mut Name) -> Result<(), XmlErr> {
        let s = self.stk.pop();
        let s = match s {
            Some(s) if s.kind == Kind::Start => {
                self.depth -= 1;
                s
            }
            _ => {
                let e = self.syntax(format!("unexpected end element </{}>", t.local));
                return self.fail(e);
            }
        };
        if s.name.local != t.local {
            let e = self.syntax(format!(
                "element <{}> closed by </{}>",
                s.name.local, t.local
            ));
            return self.fail(e);
        }
        if s.name.space != t.space {
            let ns = if t.space.is_empty() {
                "\"\"".to_owned()
            } else {
                t.space.clone()
            };
            let e = self.syntax(format!(
                "element <{}> in space {} closed by </{}> in space {ns}",
                s.name.local, s.name.space, t.local
            ));
            return self.fail(e);
        }
        self.translate(t, true);
        while let Some(f) = self.stk.last() {
            if f.kind == Kind::Start {
                break;
            }
            let Some(f) = self.stk.pop() else { break };
            if f.ok {
                self.ns.insert(f.name.local, f.name.space);
            } else {
                self.ns.remove(&f.name.local);
            }
        }
        Ok(())
    }

    fn raw_token(&mut self) -> Result<Tok, XmlErr> {
        if let Some(e) = &self.err {
            return Err(e.clone());
        }
        if let Some(n) = self.need_close.take() {
            return Ok(Tok::End(n));
        }
        let Some(c) = self.getc() else {
            return Err(self.stopped());
        };
        if c != b'<' {
            self.ungetc(c);
            let Some(data) = self.text(None, false) else {
                return Err(self.stopped());
            };
            return Ok(Tok::Text(data));
        }
        let Some(c) = self.mustgetc() else {
            return Err(self.stopped());
        };
        match c {
            b'/' => {
                let Some(name) = self.nsname() else {
                    if self.err.is_none() {
                        let e = self.syntax("expected element name after </");
                        return self.fail(e);
                    }
                    return Err(self.stopped());
                };
                self.space();
                let Some(c) = self.mustgetc() else {
                    return Err(self.stopped());
                };
                if c != b'>' {
                    let e =
                        self.syntax(format!("invalid characters between </{} and >", name.local));
                    return self.fail(e);
                }
                Ok(Tok::End(name))
            }
            b'?' => self.proc_inst(),
            b'!' => self.bang(),
            _ => {
                self.ungetc(c);
                self.start_tag()
            }
        }
    }

    fn proc_inst(&mut self) -> Result<Tok, XmlErr> {
        let Some(target) = self.name() else {
            if self.err.is_none() {
                let e = self.syntax("expected target name after <?");
                return self.fail(e);
            }
            return Err(self.stopped());
        };
        self.space();
        self.buf.clear();
        let mut b0 = 0u8;
        loop {
            let Some(c) = self.mustgetc() else {
                return Err(self.stopped());
            };
            self.buf.push(c);
            if b0 == b'?' && c == b'>' {
                break;
            }
            b0 = c;
        }
        let n = self.buf.len().saturating_sub(2);
        if target == "xml" {
            let content =
                String::from_utf8_lossy(self.buf.get(..n).unwrap_or_default()).into_owned();
            if self
                .buf
                .get(..n)
                .is_some_and(|b| std::str::from_utf8(b).is_err())
            {
                return Err(XmlErr::NotHere("This file's XML is read by the Go server."));
            }
            let ver = proc_inst("version", &content);
            if !ver.is_empty() && ver != "1.0" {
                let e = XmlErr::Other(format!(
                    "xml: unsupported version {}; only version 1.0 is supported",
                    crate::text::go_quote(&ver)
                ));
                return self.fail(e);
            }
            let enc = proc_inst("encoding", &content);
            if !enc.is_empty() && !enc.eq_ignore_ascii_case("utf-8") {
                return Err(XmlErr::NotHere(
                    "Excel parts in another encoding are read by the Go server.",
                ));
            }
        }
        Ok(Tok::ProcInst)
    }

    fn bang(&mut self) -> Result<Tok, XmlErr> {
        let Some(c) = self.mustgetc() else {
            return Err(self.stopped());
        };
        match c {
            b'-' => {
                let Some(c) = self.mustgetc() else {
                    return Err(self.stopped());
                };
                if c != b'-' {
                    let e = self.syntax("invalid sequence <!- not part of <!--");
                    return self.fail(e);
                }
                let (mut b0, mut b1) = (0u8, 0u8);
                loop {
                    let Some(c) = self.mustgetc() else {
                        return Err(self.stopped());
                    };
                    if b0 == b'-' && b1 == b'-' {
                        if c != b'>' {
                            let e = self.syntax("invalid sequence \"--\" not allowed in comments");
                            return self.fail(e);
                        }
                        break;
                    }
                    b0 = b1;
                    b1 = c;
                }
                Ok(Tok::Comment)
            }
            b'[' => {
                for want in b"CDATA[" {
                    let Some(c) = self.mustgetc() else {
                        return Err(self.stopped());
                    };
                    if c != *want {
                        let e = self.syntax("invalid <![ sequence");
                        return self.fail(e);
                    }
                }
                let Some(data) = self.text(None, true) else {
                    return Err(self.stopped());
                };
                Ok(Tok::Text(data))
            }
            _ => self.directive(),
        }
    }

    /// `<!DOCTYPE ...>` and the like: read to its end, quotes and
    /// nesting as Go counts them.
    fn directive(&mut self) -> Result<Tok, XmlErr> {
        let mut inquote = 0u8;
        let mut depth = 0i64;
        loop {
            let Some(mut c) = self.mustgetc() else {
                return Err(self.stopped());
            };
            if inquote == 0 && c == b'>' && depth == 0 {
                break;
            }
            'handle: loop {
                if c == inquote {
                    inquote = 0;
                } else if inquote != 0 {
                } else if c == b'\'' || c == b'"' {
                    inquote = c;
                } else if c == b'>' {
                    depth -= 1;
                } else if c == b'<' {
                    for want in b"!--" {
                        let Some(n) = self.mustgetc() else {
                            return Err(self.stopped());
                        };
                        if n != *want {
                            depth += 1;
                            c = n;
                            continue 'handle;
                        }
                    }
                    let (mut b0, mut b1) = (0u8, 0u8);
                    loop {
                        let Some(n) = self.mustgetc() else {
                            return Err(self.stopped());
                        };
                        if b0 == b'-' && b1 == b'-' && n == b'>' {
                            break;
                        }
                        b0 = b1;
                        b1 = n;
                    }
                }
                break;
            }
        }
        Ok(Tok::Directive)
    }

    fn start_tag(&mut self) -> Result<Tok, XmlErr> {
        let Some(name) = self.nsname() else {
            if self.err.is_none() {
                let e = self.syntax("expected element name after <");
                return self.fail(e);
            }
            return Err(self.stopped());
        };
        let mut attrs = Vec::new();
        let mut empty = false;
        loop {
            self.space();
            let Some(c) = self.mustgetc() else {
                return Err(self.stopped());
            };
            if c == b'/' {
                empty = true;
                let Some(c) = self.mustgetc() else {
                    return Err(self.stopped());
                };
                if c != b'>' {
                    let e = self.syntax("expected /> in element");
                    return self.fail(e);
                }
                break;
            }
            if c == b'>' {
                break;
            }
            self.ungetc(c);
            let Some(an) = self.nsname() else {
                if self.err.is_none() {
                    let e = self.syntax("expected attribute name in element");
                    return self.fail(e);
                }
                return Err(self.stopped());
            };
            self.space();
            let Some(c) = self.mustgetc() else {
                return Err(self.stopped());
            };
            if c != b'=' {
                let e = self.syntax("attribute name without = in element");
                return self.fail(e);
            }
            self.space();
            let Some(value) = self.attrval() else {
                return Err(self.stopped());
            };
            attrs.push(Attr { name: an, value });
        }
        if empty {
            self.need_close = Some(name.clone());
        }
        Ok(Tok::Start(Start { name, attrs }))
    }

    fn attrval(&mut self) -> Option<String> {
        let c = self.mustgetc()?;
        if c == b'"' || c == b'\'' {
            return self.text(Some(c), false);
        }
        self.err = Some(self.syntax("unquoted or missing attribute value in element"));
        None
    }

    fn space(&mut self) {
        while let Some(c) = self.getc() {
            if !matches!(c, b' ' | b'\r' | b'\n' | b'\t') {
                self.ungetc(c);
                return;
            }
        }
    }

    /// Go's `text`: character data up to `<`, the quote, or `]]>` in a
    /// CDATA section; entities expanded, `\r\n` and `\r` read as `\n`.
    fn text(&mut self, quote: Option<u8>, cdata: bool) -> Option<String> {
        let (mut b0, mut b1) = (0u8, 0u8);
        let mut trunc = 0;
        self.buf.clear();
        loop {
            let Some(c) = self.getc() else {
                if cdata {
                    if self.err == Some(XmlErr::Eof) {
                        self.err = Some(self.syntax("unexpected EOF in CDATA section"));
                    }
                    return None;
                }
                break;
            };
            if quote.is_none() && b0 == b']' && b1 == b']' && c == b'>' {
                if cdata {
                    trunc = 2;
                    break;
                }
                self.err = Some(self.syntax("unescaped ]]> not in CDATA section"));
                return None;
            }
            if c == b'<' && !cdata {
                if quote.is_some() {
                    self.err = Some(self.syntax("unescaped < inside quoted string"));
                    return None;
                }
                self.ungetc(b'<');
                break;
            }
            if quote == Some(c) {
                break;
            }
            if c == b'&' && !cdata {
                match self.entity()? {
                    true => {
                        b0 = 0;
                        b1 = 0;
                        continue;
                    }
                    false => return None,
                }
            }
            if c == b'\r' {
                self.buf.push(b'\n');
            } else if b1 == b'\r' && c == b'\n' {
            } else {
                self.buf.push(c);
            }
            b0 = b1;
            b1 = c;
        }
        let n = self.buf.len().saturating_sub(trunc);
        self.buf.truncate(n);
        for chunk in self.buf.utf8_chunks() {
            for ch in chunk.valid().chars() {
                if !in_char_range(ch) {
                    self.err = Some(self.syntax(format!("illegal character code {}", go_u(ch))));
                    return None;
                }
            }
            if !chunk.invalid().is_empty() {
                self.err = Some(self.syntax("invalid UTF-8"));
                return None;
            }
        }
        String::from_utf8(std::mem::take(&mut self.buf)).ok()
    }

    /// An entity after `&`: Some(true) when it was replaced, Some(false)
    /// after an error, None when the input ended (the error is stored).
    fn entity(&mut self) -> Option<bool> {
        let before = self.buf.len();
        self.buf.push(b'&');
        let mut text: Option<String> = None;
        let mut c = self.mustgetc()?;
        if c == b'#' {
            self.buf.push(c);
            c = self.mustgetc()?;
            let mut base = 10;
            if c == b'x' {
                base = 16;
                self.buf.push(c);
                c = self.mustgetc()?;
            }
            let start = self.buf.len();
            while c.is_ascii_digit() || base == 16 && c.is_ascii_hexdigit() {
                self.buf.push(c);
                c = self.mustgetc()?;
            }
            if c != b';' {
                self.ungetc(c);
            } else {
                let s =
                    String::from_utf8_lossy(self.buf.get(start..).unwrap_or_default()).into_owned();
                self.buf.push(b';');
                if let Ok(n) = u64::from_str_radix(&s, base) {
                    if n <= 0x10_FFFF {
                        let ch = u32::try_from(n)
                            .ok()
                            .and_then(char::from_u32)
                            .unwrap_or('\u{FFFD}');
                        text = Some(ch.to_string());
                    }
                }
            }
        } else {
            self.ungetc(c);
            if !self.read_name() && self.err.is_some() {
                return None;
            }
            c = self.mustgetc()?;
            if c != b';' {
                self.ungetc(c);
            } else {
                let name = self.buf.get(before + 1..).unwrap_or_default().to_vec();
                self.buf.push(b';');
                // Only the five names XML defines read as text; any
                // other name, valid or not, is an error.
                text = match name.as_slice() {
                    b"lt" => Some("<".into()),
                    b"gt" => Some(">".into()),
                    b"amp" => Some("&".into()),
                    b"apos" => Some("'".into()),
                    b"quot" => Some("\"".into()),
                    _ => None,
                };
            }
        }
        if let Some(t) = text {
            self.buf.truncate(before);
            self.buf.extend_from_slice(t.as_bytes());
            return Some(true);
        }
        let ent = String::from_utf8_lossy(self.buf.get(before..).unwrap_or_default()).into_owned();
        if std::str::from_utf8(self.buf.get(before..).unwrap_or_default()).is_err() {
            self.err = Some(XmlErr::NotHere("This file's XML is read by the Go server."));
            return Some(false);
        }
        let ent = if ent.ends_with(';') {
            ent
        } else {
            ent + " (no semicolon)"
        };
        self.err = Some(self.syntax(format!("invalid character entity {ent}")));
        Some(false)
    }

    fn nsname(&mut self) -> Option<Name> {
        let s = self.name()?;
        if s.matches(':').count() > 1 {
            return None;
        }
        match s.split_once(':') {
            Some((space, local)) if !space.is_empty() && !local.is_empty() => Some(Name {
                space: space.to_owned(),
                local: local.to_owned(),
            }),
            _ => Some(Name {
                space: String::new(),
                local: s,
            }),
        }
    }

    fn name(&mut self) -> Option<String> {
        self.buf.clear();
        if !self.read_name() {
            return None;
        }
        match is_ascii_name(&self.buf) {
            Some(true) => String::from_utf8(self.buf.clone()).ok(),
            Some(false) => {
                let s = String::from_utf8_lossy(&self.buf).into_owned();
                self.err = Some(self.syntax(format!("invalid XML name: {s}")));
                None
            }
            None => {
                self.err = Some(XmlErr::NotHere(
                    "Excel parts with names outside ASCII are read by the Go server.",
                ));
                None
            }
        }
    }

    fn read_name(&mut self) -> bool {
        let Some(c) = self.mustgetc() else {
            return false;
        };
        if c < 0x80 && !is_name_byte(c) {
            self.ungetc(c);
            return false;
        }
        self.buf.push(c);
        loop {
            let Some(c) = self.mustgetc() else {
                return false;
            };
            if c < 0x80 && !is_name_byte(c) {
                self.ungetc(c);
                return true;
            }
            self.buf.push(c);
        }
    }

    /// Go's `Skip`: tokens up to the end of the element just started.
    pub fn skip(&mut self) -> Result<(), XmlErr> {
        let mut depth = 0u64;
        loop {
            match self.token()? {
                Tok::Start(_) => depth += 1,
                Tok::End(_) => {
                    if depth == 0 {
                        return Ok(());
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
    }
}

fn is_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'.' | b'-')
}

/// Go's `isName` for ASCII names; None when the name has other
/// characters, which Go checks against Unicode tables.
fn is_ascii_name(s: &[u8]) -> Option<bool> {
    if !s.is_ascii() {
        return None;
    }
    let Some((&first, rest)) = s.split_first() else {
        return Some(false);
    };
    let first_ok = |c: u8| c.is_ascii_alphabetic() || c == b'_' || c == b':';
    Some(
        first_ok(first)
            && rest
                .iter()
                .all(|&c| first_ok(c) || c.is_ascii_digit() || c == b'-' || c == b'.'),
    )
}

fn in_char_range(c: char) -> bool {
    let r = u32::from(c);
    r == 0x09
        || r == 0x0A
        || r == 0x0D
        || (0x20..=0xD7FF).contains(&r)
        || (0xE000..=0xFFFD).contains(&r)
        || (0x10000..=0x10FFFF).contains(&r)
}

/// Go's `%U`.
fn go_u(c: char) -> String {
    format!("U+{:04X}", u32::from(c))
}

/// Go's `procInst`: a `param="..."` value in a processing instruction.
fn proc_inst(param: &str, s: &str) -> String {
    let param = format!("{param}=");
    let lenp = param.len();
    let b = s.as_bytes();
    let mut i = 0;
    let mut sep = 0u8;
    while i < b.len() {
        let sub = s.get(i..).unwrap_or_default();
        let Some(k) = sub.find(&param) else {
            return String::new();
        };
        if lenp + k >= sub.len() {
            return String::new();
        }
        i += lenp + k + 1;
        let c = sub.as_bytes().get(lenp + k).copied().unwrap_or(0);
        if c == b'\'' || c == b'"' {
            sep = c;
            break;
        }
    }
    if sep == 0 {
        return String::new();
    }
    let rest = s.get(i..).unwrap_or_default();
    match rest.bytes().position(|c| c == sep) {
        Some(j) => rest.get(..j).unwrap_or_default().to_owned(),
        None => String::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn all(s: &str) -> (Vec<Tok>, Option<XmlErr>) {
        let mut d = Decoder::new(s.as_bytes());
        let mut out = Vec::new();
        loop {
            match d.token() {
                Ok(t) => out.push(t),
                Err(XmlErr::Eof) => return (out, None),
                Err(e) => return (out, Some(e)),
            }
        }
    }

    fn err(s: &str) -> String {
        all(s).1.map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn reads_tokens_as_go_reads_them() {
        let (t, e) = all(
            r#"<?xml version="1.0"?><a xmlns="u" xmlns:x="v" x:b="1" c='2'>t&amp;&#65;&#x42;<![CDATA[<z>]]><x:d/></a>"#,
        );
        assert_eq!(e, None);
        let Tok::Start(a) = &t[1] else { panic!() };
        assert_eq!(
            a.name,
            Name {
                space: "u".into(),
                local: "a".into()
            }
        );
        assert_eq!(
            a.attrs[2].name,
            Name {
                space: "v".into(),
                local: "b".into()
            }
        );
        assert_eq!(
            a.attrs[3].name,
            Name {
                space: "".into(),
                local: "c".into()
            }
        );
        assert_eq!(t[2], Tok::Text("t&AB".into()));
        assert_eq!(t[3], Tok::Text("<z>".into()));
        let Tok::Start(d) = &t[4] else { panic!() };
        assert_eq!(d.name.space, "v");
        assert_eq!(
            t[5],
            Tok::End(Name {
                space: "v".into(),
                local: "d".into()
            })
        );
        assert_eq!(
            t[6],
            Tok::End(Name {
                space: "u".into(),
                local: "a".into()
            })
        );
        assert_eq!(all("<a>x\r\ny\rz</a>").0[1], Tok::Text("x\ny\nz".into()));
    }

    #[test]
    fn fails_where_go_fails() {
        assert_eq!(err("<a>"), "XML syntax error on line 1: unexpected EOF");
        assert_eq!(
            err("<a></b>"),
            "XML syntax error on line 1: element <a> closed by </b>"
        );
        assert_eq!(
            err("<a>\n</a></a>"),
            "XML syntax error on line 2: unexpected end element </a>"
        );
        assert_eq!(
            err("<x:a></y:a>"),
            "XML syntax error on line 1: element <a> in space x closed by </a> in space y"
        );
        assert_eq!(
            err("<a></:a>"),
            "XML syntax error on line 1: element <a> closed by </:a>"
        );
        assert_eq!(
            err("<x:a></a>"),
            "XML syntax error on line 1: element <a> in space x closed by </a> in space \"\""
        );
        assert_eq!(
            err("<a>&bogus;</a>"),
            "XML syntax error on line 1: invalid character entity &bogus;"
        );
        assert_eq!(
            err("<a>&amp</a>"),
            "XML syntax error on line 1: invalid character entity &amp (no semicolon)"
        );
        assert_eq!(
            err("<a>&#0;</a>"),
            "XML syntax error on line 1: illegal character code U+0000"
        );
        assert_eq!(
            err("<a b=c/>"),
            "XML syntax error on line 1: unquoted or missing attribute value in element"
        );
        assert_eq!(
            err("<a b/>"),
            "XML syntax error on line 1: attribute name without = in element"
        );
        assert_eq!(
            err("<a>]]></a>"),
            "XML syntax error on line 1: unescaped ]]> not in CDATA section"
        );
        assert_eq!(
            err("<a b='<'/>"),
            "XML syntax error on line 1: unescaped < inside quoted string"
        );
        assert_eq!(
            err("<!-- a -- b -->"),
            "XML syntax error on line 1: invalid sequence \"--\" not allowed in comments"
        );
        assert_eq!(
            err("<?xml version=\"1.1\"?>"),
            "xml: unsupported version \"1.1\"; only version 1.0 is supported"
        );
        assert_eq!(
            err("<a>\u{1}</a>"),
            "XML syntax error on line 1: illegal character code U+0001"
        );
        assert_eq!(
            err("<1a/>"),
            "XML syntax error on line 1: invalid XML name: 1a"
        );
        assert_eq!(
            err("<a:b:c/>"),
            "XML syntax error on line 1: expected element name after <"
        );
        let mut d = Decoder::new(b"<a>\xff</a>");
        d.token().unwrap();
        assert_eq!(
            d.token().unwrap_err().to_string(),
            "XML syntax error on line 1: invalid UTF-8"
        );
        assert!(matches!(
            Decoder::new("<é/>".as_bytes()).token(),
            Err(XmlErr::NotHere(_))
        ));
        assert!(matches!(
            Decoder::new(b"<?xml version='1.0' encoding='latin1'?>").token(),
            Err(XmlErr::NotHere(_))
        ));
    }
}
