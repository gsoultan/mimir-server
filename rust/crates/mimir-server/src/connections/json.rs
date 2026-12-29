// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! JSON read the way Go's encoding/json reads it into an `any` with
//! `UseNumber`: a number keeps the digits it was sent with, so an id of 20
//! digits or a price of 1.50 stays as it was, and what is wrong is said in
//! Go's words. A web API's answer is read with it.

use crate::settings::gojson::quote;

/// The deepest nesting read, as in Go.
const DEEPEST: usize = 10_000;

/// A value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// As it was written.
    Number(String),
    Text(String),
    List(Vec<Json>),
    /// Each name once, sorted, as Go writes a map. A list takes a fraction
    /// of a map's room, and an answer can hold millions.
    Object(Vec<(String, Json)>),
}

/// The fields of an object as they came: of two by one name the last
/// counts.
fn object(mut fields: Vec<(String, Json)>) -> Json {
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    fields.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            std::mem::swap(later, kept);
        }
        same
    });
    fields.shrink_to_fit();
    Json::Object(fields)
}

impl Json {
    /// The value as Go's `json.Marshal` writes it.
    pub fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) => out.push_str(n),
            Json::Text(s) => out.push_str(&quote(s)),
            Json::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Json::Object(fields) => {
                out.push('{');
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&quote(name));
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// The first value of `b`; what follows it is left, as Go's decoder does.
pub fn decode(b: &[u8]) -> Result<Json, String> {
    let mut from = Reader { b, at: 0 };
    from.space();
    from.value()
}

/// What is being read when there is more to come: values nested in others
/// are kept here rather than on the stack, which outside input could
/// exhaust.
enum Open {
    List(Vec<Json>),
    Object(Vec<(String, Json)>, String),
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

/// A character as Go's `quoteChar` shows it.
fn shown(c: u8) -> String {
    match c {
        b'\'' => r"'\''".to_owned(),
        b'"' => "'\"'".to_owned(),
        b'\n' => r"'\n'".to_owned(),
        b'\r' => r"'\r'".to_owned(),
        b'\t' => r"'\t'".to_owned(),
        b'\\' => r"'\\'".to_owned(),
        7 => r"'\a'".to_owned(),
        8 => r"'\b'".to_owned(),
        11 => r"'\v'".to_owned(),
        12 => r"'\f'".to_owned(),
        c if c < 0x20 || c == 0x7f => format!("'\\x{c:02x}'"),
        c if (0x80..0xa0).contains(&c) || c == 0xad => format!("'\\u{c:04x}'"),
        c => format!("'{}'", char::from(c)),
    }
}

fn cut_short() -> String {
    "unexpected EOF".to_owned()
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    /// Why the byte here can't be.
    fn wrong(&self, context: &str) -> String {
        match self.peek() {
            Some(c) => format!("invalid character {} {context}", shown(c)),
            None => cut_short(),
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        let mut open: Vec<Open> = Vec::new();
        loop {
            // Here a value begins.
            let mut done = match self.peek() {
                Some(b'[') => {
                    self.at += 1;
                    self.space();
                    if self.peek() == Some(b']') {
                        self.at += 1;
                        Json::List(Vec::new())
                    } else {
                        open.push(Open::List(Vec::new()));
                        deep_enough(&open)?;
                        continue;
                    }
                }
                Some(b'{') => {
                    self.at += 1;
                    self.space();
                    if self.peek() == Some(b'}') {
                        self.at += 1;
                        Json::Object(Vec::new())
                    } else {
                        let name = self.name()?;
                        open.push(Open::Object(Vec::new(), name));
                        deep_enough(&open)?;
                        continue;
                    }
                }
                _ => self.plain()?,
            };
            // Here one ended: it goes into what it is in, which may end
            // with it.
            loop {
                let Some(outer) = open.pop() else {
                    return Ok(done);
                };
                self.space();
                match outer {
                    Open::List(mut items) => {
                        items.push(done);
                        match self.peek() {
                            Some(b',') => {
                                self.at += 1;
                                self.space();
                                open.push(Open::List(items));
                                break;
                            }
                            Some(b']') => {
                                self.at += 1;
                                done = Json::List(items);
                            }
                            _ => return Err(self.wrong("after array element")),
                        }
                    }
                    Open::Object(mut fields, name) => {
                        fields.push((name, done));
                        match self.peek() {
                            Some(b',') => {
                                self.at += 1;
                                self.space();
                                let name = self.name()?;
                                open.push(Open::Object(fields, name));
                                break;
                            }
                            Some(b'}') => {
                                self.at += 1;
                                done = object(fields);
                            }
                            _ => return Err(self.wrong("after object key:value pair")),
                        }
                    }
                }
            }
        }
    }

    /// A field's name and the colon after it.
    fn name(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(self.wrong("looking for beginning of object key string"));
        }
        let name = self.string()?;
        self.space();
        if self.peek() != Some(b':') {
            return Err(self.wrong("after object key"));
        }
        self.at += 1;
        self.space();
        Ok(name)
    }

    /// A value with nothing inside.
    fn plain(&mut self) -> Result<Json, String> {
        match self.peek() {
            Some(b'"') => self.string().map(Json::Text),
            Some(b'-' | b'0'..=b'9') => self.number().map(Json::Number),
            Some(b't') => self.word("true").map(|()| Json::Bool(true)),
            Some(b'f') => self.word("false").map(|()| Json::Bool(false)),
            Some(b'n') => self.word("null").map(|()| Json::Null),
            _ => Err(self.wrong("looking for beginning of value")),
        }
    }

    fn word(&mut self, word: &str) -> Result<(), String> {
        for want in word.bytes() {
            if self.peek() != Some(want) {
                let want = char::from(want);
                return Err(self.wrong(&format!("in literal {word} (expecting '{want}')")));
            }
            self.at += 1;
        }
        Ok(())
    }

    fn digits(&mut self, context: &str) -> Result<(), String> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.wrong(context));
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<String, String> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits("in numeric literal")?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits("after decimal point in numeric literal")?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits("in exponent of numeric literal")?;
        }
        let digits = self.b.get(start..self.at).unwrap_or_default();
        Ok(String::from_utf8_lossy(digits).into_owned())
    }

    /// Four hexadecimal digits.
    fn hex(&mut self) -> Result<u32, String> {
        let mut n = 0;
        for _ in 0..4 {
            let digit = self.peek().and_then(|c| char::from(c).to_digit(16));
            let Some(digit) = digit else {
                return Err(self.wrong("in \\u hexadecimal character escape"));
            };
            n = n * 16 + digit;
            self.at += 1;
        }
        Ok(n)
    }

    /// The character after `\u`, which may take a second escape; one cut
    /// in half reads as Go reads it, as the replacement character.
    fn escaped(&mut self) -> Result<char, String> {
        const LOST: char = char::REPLACEMENT_CHARACTER;
        let first = self.hex()?;
        if !(0xd800..0xdc00).contains(&first) {
            return Ok(char::from_u32(first).unwrap_or(LOST));
        }
        if self.b.get(self.at..self.at + 2) != Some(b"\\u") {
            return Ok(LOST);
        }
        let back = self.at;
        self.at += 2;
        let second = self.hex()?;
        if (0xdc00..0xe000).contains(&second) {
            let both = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
            return Ok(char::from_u32(both).unwrap_or(LOST));
        }
        // The second is a character of its own.
        self.at = back;
        Ok(LOST)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            // What needs no care is taken as one piece.
            let rest = self.b.get(self.at..).unwrap_or_default();
            let n = rest
                .iter()
                .position(|&c| c == b'"' || c == b'\\' || c < 0x20)
                .unwrap_or(rest.len());
            let (piece, _) = rest.split_at_checked(n).unwrap_or((rest, &[]));
            push_text(&mut out, piece);
            self.at += piece.len();
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => self.at += 1,
                _ => return Err(self.wrong("in string literal")),
            }
            let c = match self.peek() {
                Some(c @ (b'"' | b'\\' | b'/')) => char::from(c),
                Some(b'b') => '\u{8}',
                Some(b'f') => '\u{c}',
                Some(b'n') => '\n',
                Some(b'r') => '\r',
                Some(b't') => '\t',
                Some(b'u') => {
                    self.at += 1;
                    let c = self.escaped()?;
                    out.push(c);
                    continue;
                }
                _ => return Err(self.wrong("in string escape code")),
            };
            out.push(c);
            self.at += 1;
        }
    }
}

fn deep_enough(open: &[Open]) -> Result<(), String> {
    if open.len() > DEEPEST {
        return Err("exceeded max depth".to_owned());
    }
    Ok(())
}

/// Adds bytes that should be text, each one that isn't as Go puts it.
fn push_text(out: &mut String, piece: &[u8]) {
    for chunk in piece.utf8_chunks() {
        out.push_str(chunk.valid());
        for _ in chunk.invalid() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn again(s: &str) -> String {
        let mut out = String::new();
        decode(s.as_bytes()).unwrap().write(&mut out);
        out
    }

    #[test]
    fn keeps_numbers_as_written() {
        assert_eq!(
            again(
                r#" {"b":[1.50,1e5,-0,12345678901234567890],"a":{"x":null,"y":[true,false,{}]}} tail"#
            ),
            r#"{"a":{"x":null,"y":[true,false,{}]},"b":[1.50,1e5,-0,12345678901234567890]}"#
        );
        assert_eq!(
            again(r#""a\u00e9\ud83d\ude00\ud800x\n<""#),
            "\"aé😀\u{fffd}x\\n\\u003c\""
        );
        assert_eq!(
            decode(b"\"\xff\xfe\"").unwrap(),
            Json::Text("\u{fffd}\u{fffd}".into())
        );
    }

    /// The words are Go's own for the same input.
    #[test]
    fn says_what_is_wrong_as_go_does() {
        for (input, want) in [
            ("[1,", "unexpected EOF"),
            ("{\"a\" 1}", "invalid character '1' after object key"),
            (
                "{a:1}",
                "invalid character 'a' looking for beginning of object key string",
            ),
            (
                "{\"a\":1 2}",
                "invalid character '2' after object key:value pair",
            ),
            ("[1 2]", "invalid character '2' after array element"),
            (
                "[1,]",
                "invalid character ']' looking for beginning of value",
            ),
            (
                "[tru]",
                "invalid character ']' in literal true (expecting 'e')",
            ),
            ("[-x]", "invalid character 'x' in numeric literal"),
            (
                "[1.x]",
                "invalid character 'x' after decimal point in numeric literal",
            ),
            (
                "[1ex]",
                "invalid character 'x' in exponent of numeric literal",
            ),
            ("[\"\\q\"]", "invalid character 'q' in string escape code"),
            (
                "[\"\\u00g0\"]",
                "invalid character 'g' in \\u hexadecimal character escape",
            ),
            ("[\"a\nb\"]", "invalid character '\\n' in string literal"),
        ] {
            assert_eq!(decode(input.as_bytes()).unwrap_err(), want, "{input}");
        }
        let deep = "[".repeat(20_000);
        assert_eq!(decode(deep.as_bytes()).unwrap_err(), "exceeded max depth");
    }
}
