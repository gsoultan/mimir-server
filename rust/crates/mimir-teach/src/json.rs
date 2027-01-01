// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The little JSON a file of examples needs, read as Go's encoding/json
//! reads it, so a broken line is told the same way.
//!
//! [`check`] walks the text once without recursion, whatever its depth;
//! the rest can then trust that it is well formed.

use mimir_data::text::go_quote;

/// The deepest arrays and objects may be nested.
const MAX_DEPTH: usize = 10_000;

/// What the checker expects next.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Value,
    /// A value, or the end of the array that just began.
    FirstElement,
    Key,
    /// A key, or the end of the object that just began.
    FirstKey,
    Colon,
    /// A comma or a closing bracket, or outside of them the end.
    After,
}

/// Checks that s is one JSON value, and says what is wrong.
pub(crate) fn check(s: &str) -> Result<(), String> {
    let mut c = Cursor { s, at: 0 };
    let mut open: Vec<char> = Vec::new();
    let mut next = Next::Value;
    loop {
        c.space();
        let Some(ch) = c.peek() else {
            return if next == Next::After && open.is_empty() {
                Ok(())
            } else {
                Err(END.into())
            };
        };
        next = match (next, ch) {
            (Next::Value | Next::FirstElement, '{' | '[') => {
                if open.len() >= MAX_DEPTH {
                    return Err("exceeded max depth".into());
                }
                c.at += 1;
                open.push(ch);
                if ch == '{' {
                    Next::FirstKey
                } else {
                    Next::FirstElement
                }
            }
            (Next::FirstElement, ']') | (Next::FirstKey, '}') => {
                c.at += 1;
                open.pop();
                Next::After
            }
            (Next::Value | Next::FirstElement, _) => {
                c.scalar()?;
                Next::After
            }
            (Next::Key | Next::FirstKey, '"') => {
                c.check_string()?;
                Next::Colon
            }
            (Next::Key | Next::FirstKey, _) => {
                return Err(wrong(ch, "looking for beginning of object key string"))
            }
            (Next::Colon, ':') => {
                c.at += 1;
                Next::Value
            }
            (Next::Colon, _) => return Err(wrong(ch, "after object key")),
            (Next::After, _) => {
                let next = match (open.last(), ch) {
                    (Some('{'), ',') => Next::Key,
                    (Some('['), ',') => Next::Value,
                    (Some('{'), '}') | (Some('['), ']') => {
                        open.pop();
                        Next::After
                    }
                    (Some('{'), _) => return Err(wrong(ch, "after object key:value pair")),
                    (Some(_), _) => return Err(wrong(ch, "after array element")),
                    (None, _) => return Err(wrong(ch, "after top-level value")),
                };
                c.at += 1;
                next
            }
        };
    }
}

const END: &str = "unexpected end of JSON input";

/// "invalid character 'x' looking for ...", as Go quotes the character.
fn wrong(c: char, context: &str) -> String {
    let quoted = match c {
        '\'' => r"\'".to_owned(),
        '"' => "\"".to_owned(),
        c => {
            let quoted = go_quote(c.encode_utf8(&mut [0; 4]));
            quoted.trim_matches('"').to_owned()
        }
    };
    format!("invalid character '{quoted}' {context}")
}

/// Writes a string as JSON.
pub(crate) fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A place in a JSON text.
pub(crate) struct Cursor<'a> {
    s: &'a str,
    at: usize,
}

/// What kind of value stands at a place in its errors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

impl<'a> Cursor<'a> {
    /// The start of a text that [`check`] found to be well formed.
    pub(crate) fn new(s: &'a str) -> Cursor<'a> {
        Cursor { s, at: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.at..)?.chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) {
            self.at += 1;
        }
    }

    // ----- checking ------------------------------------------------------

    fn scalar(&mut self) -> Result<(), String> {
        match self.peek() {
            Some('"') => self.check_string(),
            Some('-' | '0'..='9') => self.check_number(),
            Some('t') => self.check_word("true"),
            Some('f') => self.check_word("false"),
            Some('n') => self.check_word("null"),
            Some(c) => Err(wrong(c, "looking for beginning of value")),
            None => Err(END.into()),
        }
    }

    fn check_word(&mut self, word: &str) -> Result<(), String> {
        for want in word.chars() {
            match self.bump() {
                Some(c) if c == want => {}
                Some(c) => {
                    let context = format!("in literal {word} (expecting '{want}')");
                    return Err(wrong(c, &context));
                }
                None => return Err(END.into()),
            }
        }
        Ok(())
    }

    /// Goes over digits, of which there must be one.
    fn some_digits(&mut self) -> Result<(), String> {
        let from = self.at;
        while matches!(self.peek(), Some('0'..='9')) {
            self.at += 1;
        }
        match self.peek() {
            _ if self.at > from => Ok(()),
            Some(c) => Err(wrong(c, "in numeric literal")),
            None => Err(END.into()),
        }
    }

    fn check_number(&mut self) -> Result<(), String> {
        if self.peek() == Some('-') {
            self.at += 1;
        }
        if self.peek() == Some('0') {
            self.at += 1;
        } else {
            self.some_digits()?;
        }
        if self.peek() == Some('.') {
            self.at += 1;
            self.some_digits()?;
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.at += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.at += 1;
            }
            self.some_digits()?;
        }
        Ok(())
    }

    fn check_string(&mut self) -> Result<(), String> {
        self.at += 1;
        loop {
            let from = self.at;
            match self.bump() {
                None => return Err(END.into()),
                Some('"') => return Ok(()),
                Some('\\') => self.check_escape(from)?,
                Some(c) if c < ' ' => return Err(wrong(c, "in string")),
                Some(_) => {}
            }
        }
    }

    /// Checks what follows the backslash at from.
    fn check_escape(&mut self, from: usize) -> Result<(), String> {
        let digits = match self.bump() {
            None => return Err(END.into()),
            Some('b' | 'f' | 'n' | 'r' | 't' | '\\' | '/' | '"') => return Ok(()),
            Some('u') => 4,
            Some(_) => 0,
        };
        for _ in 0..digits {
            match self.peek() {
                None => return Err(END.into()),
                Some(c) if c.is_ascii_hexdigit() => self.at += 1,
                Some(_) => break,
            }
        }
        if digits > 0 && self.at == from + 2 + digits {
            return Ok(());
        }
        let rest = self.s.get(from..).unwrap_or_default();
        let shown: String = rest.chars().take(2 + digits).collect();
        Err(format!("invalid escape sequence `{shown}` in string"))
    }

    // ----- reading what was checked --------------------------------------

    /// What kind of value comes next.
    pub(crate) fn kind(&mut self) -> Kind {
        self.space();
        match self.peek() {
            Some('{') => Kind::Object,
            Some('[') => Kind::Array,
            Some('"') => Kind::String,
            Some('t' | 'f') => Kind::Bool,
            Some('n') | None => Kind::Null,
            Some(_) => Kind::Number,
        }
    }

    /// Goes past the next value.
    pub(crate) fn skip(&mut self) {
        let mut depth = 0usize;
        loop {
            self.space();
            match self.peek() {
                None => return,
                Some('{' | '[') => {
                    self.at += 1;
                    depth += 1;
                }
                Some('}' | ']') => {
                    self.at += 1;
                    depth = depth.saturating_sub(1);
                }
                Some('"') => {
                    // It was checked, so it ends.
                    let _ = self.check_string();
                }
                Some(',' | ':') => self.at += 1,
                Some(_) => while self.bump().is_some() && !self.ends() {},
            }
            if depth == 0 {
                return;
            }
        }
    }

    /// Whether a number or a word ends here.
    fn ends(&self) -> bool {
        matches!(
            self.peek(),
            None | Some(',' | ':' | '}' | ']' | ' ' | '\t' | '\r' | '\n')
        )
    }

    /// Goes into the object or array that comes next, and calls each with
    /// every member of it, by its key; an array's have none. It must go
    /// past the member's value.
    pub(crate) fn members(
        &mut self,
        mut each: impl FnMut(&str, &mut Cursor<'a>) -> Result<(), String>,
    ) -> Result<(), String> {
        let object = self.kind() == Kind::Object;
        self.at += 1;
        loop {
            self.space();
            match self.peek() {
                None => return Ok(()),
                Some('}' | ']') => {
                    self.at += 1;
                    return Ok(());
                }
                Some(',') => self.at += 1,
                Some(_) => {
                    let mut key = String::new();
                    if object {
                        key = self.string();
                        self.space();
                        self.at += 1; // the colon
                    }
                    self.space();
                    let from = self.at;
                    each(&key, self)?;
                    if self.at == from {
                        self.skip();
                    }
                }
            }
        }
    }

    /// The string that comes next, its escapes read. Half of a pair of
    /// surrogates becomes the replacement character.
    pub(crate) fn string(&mut self) -> String {
        self.space();
        self.at += 1;
        let mut out = String::new();
        while let Some(c) = self.bump() {
            match c {
                '"' => break,
                '\\' => match self.bump() {
                    Some('b') => out.push('\u{8}'),
                    Some('f') => out.push('\u{c}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('u') => out.push(self.escaped()),
                    Some(c) => out.push(c),
                    None => break,
                },
                c => out.push(c),
            }
        }
        out
    }

    /// The four digits of a `\u`, and those of the other half of a pair.
    fn escaped(&mut self) -> char {
        let four = |c: &Cursor<'_>, at: usize| {
            let digits = c.s.get(at..at + 4)?;
            u32::from_str_radix(digits, 16).ok()
        };
        let high = four(self, self.at).unwrap_or(0xfffd);
        self.at = (self.at + 4).min(self.s.len());
        let paired = |low: u32| {
            let both = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
            char::from_u32(both).unwrap_or(char::REPLACEMENT_CHARACTER)
        };
        if (0xd800..0xdc00).contains(&high) && self.s.get(self.at..self.at + 2) == Some("\\u") {
            if let Some(low @ 0xdc00..0xe000) = four(self, self.at + 2) {
                self.at += 6;
                return paired(low);
            }
        }
        char::from_u32(high).unwrap_or(char::REPLACEMENT_CHARACTER)
    }
}
