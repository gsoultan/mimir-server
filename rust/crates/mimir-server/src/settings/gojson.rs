// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Settings as Go's encoding/json writes and reads its structs: fields in
//! their order, `omitempty` left out, strings HTML-safe; and on reading,
//! keys matched ignoring case, `null` leaving a field as it was, and a
//! value of the wrong type an error.

use serde_json::{Map, Value};

/// A JSON string as Go's encoding/json writes it.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// An object written field by field, in the order of Go's struct.
pub struct Obj {
    out: String,
}

impl Default for Obj {
    fn default() -> Self {
        Obj::new()
    }
}

impl Obj {
    pub fn new() -> Obj {
        Obj {
            out: String::from("{"),
        }
    }

    pub fn raw(mut self, key: &str, json: &str) -> Obj {
        if self.out.len() > 1 {
            self.out.push(',');
        }
        self.out.push_str(&quote(key));
        self.out.push(':');
        self.out.push_str(json);
        self
    }

    pub fn str(self, key: &str, v: &str) -> Obj {
        let q = quote(v);
        self.raw(key, &q)
    }

    /// A string field with `omitempty`.
    pub fn str_omit(self, key: &str, v: &str) -> Obj {
        if v.is_empty() {
            return self;
        }
        self.str(key, v)
    }

    pub fn bool(self, key: &str, v: bool) -> Obj {
        self.raw(key, if v { "true" } else { "false" })
    }

    pub fn bool_omit(self, key: &str, v: bool) -> Obj {
        if !v {
            return self;
        }
        self.bool(key, v)
    }

    pub fn int(self, key: &str, v: i64) -> Obj {
        self.raw(key, &v.to_string())
    }

    /// A `[]string`: `None` is Go's nil slice, `null`.
    pub fn strs(self, key: &str, v: Option<&[String]>) -> Obj {
        match v {
            None => self.raw(key, "null"),
            Some(v) => {
                let items: Vec<String> = v.iter().map(|s| quote(s)).collect();
                self.raw(key, &format!("[{}]", items.join(",")))
            }
        }
    }

    /// A slice of values already written, with `omitempty`.
    pub fn raws_omit(self, key: &str, items: &[String]) -> Obj {
        if items.is_empty() {
            return self;
        }
        self.raw(key, &format!("[{}]", items.join(",")))
    }

    pub fn end(mut self) -> String {
        self.out.push('}');
        self.out
    }
}

/// The fields of an object Go would unmarshal into a struct.
pub struct Read<'a> {
    fields: Option<&'a Map<String, Value>>,
}

impl<'a> Read<'a> {
    /// `null` unmarshals into nothing; anything but an object is an error.
    pub fn new(v: &'a Value) -> Result<Read<'a>, String> {
        match v {
            Value::Null => Ok(Read { fields: None }),
            Value::Object(m) => Ok(Read { fields: Some(m) }),
            _ => Err("not an object".into()),
        }
    }

    /// The value for `key`: its own spelling first, then any case, as Go
    /// matches struct fields.
    fn get(&self, key: &str) -> Option<&'a Value> {
        let m = self.fields?;
        m.get(key).or_else(|| {
            m.iter()
                .find(|(k, _)| k.to_lowercase() == key.to_lowercase())
                .map(|(_, v)| v)
        })
    }

    pub fn str(&self, key: &str, dst: &mut String) -> Result<(), String> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::String(s)) => {
                s.clone_into(dst);
                Ok(())
            }
            Some(_) => Err(format!("{key} is not a string")),
        }
    }

    pub fn bool(&self, key: &str, dst: &mut bool) -> Result<(), String> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::Bool(b)) => {
                *dst = *b;
                Ok(())
            }
            Some(_) => Err(format!("{key} is not a bool")),
        }
    }

    pub fn int(&self, key: &str, dst: &mut i64) -> Result<(), String> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::Number(n)) => {
                *dst = n.as_i64().ok_or_else(|| format!("{key} is not an int"))?;
                Ok(())
            }
            Some(_) => Err(format!("{key} is not a number")),
        }
    }

    pub fn strs(&self, key: &str, dst: &mut Option<Vec<String>>) -> Result<(), String> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(s) => out.push(s.clone()),
                        Value::Null => out.push(String::new()),
                        _ => return Err(format!("{key} holds a value that is not a string")),
                    }
                }
                *dst = Some(out);
                Ok(())
            }
            Some(_) => Err(format!("{key} is not a list")),
        }
    }

    /// A list field's items; `None` when absent or `null`.
    pub fn list(&self, key: &str) -> Result<Option<&'a Vec<Value>>, String> {
        match self.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(items)) => Ok(Some(items)),
            Some(_) => Err(format!("{key} is not a list")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_quoted_as_go_quotes_them() {
        assert_eq!(quote("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(quote("<a&b>"), r#""\u003ca\u0026b\u003e""#);
        assert_eq!(quote("\u{1}\u{8}\u{c}\n\t\r"), r#""\u0001\b\f\n\t\r""#);
        assert_eq!(quote("\u{2028}é"), "\"\\u2028é\"");
    }

    #[test]
    fn objects_keep_their_order() {
        let s = Obj::new()
            .str("b", "x")
            .str_omit("e", "")
            .int("a", -3)
            .bool_omit("f", false)
            .bool("c", true)
            .strs("d", None)
            .end();
        assert_eq!(s, r#"{"b":"x","a":-3,"c":true,"d":null}"#);
        assert_eq!(Obj::new().end(), "{}");
    }
}
