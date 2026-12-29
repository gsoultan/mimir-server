// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files sent in a form (multipart/form-data), read from a body held whole,
//! as Go's `Request.FormFile` finds them.

use std::ops::Range;

/// The most parts read of a form, as in Go.
const MAX_PARTS: usize = 1000;

/// The boundary a content type names; none when it isn't a form's.
fn boundary(content_type: &str) -> Option<String> {
    let (kind, params) = content_type.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    param(params, "boundary").filter(|b| (1..=70).contains(&b.len()))
}

/// The parameter `name` of a header's value, such as `filename` of
/// `form-data; name="file"; filename="a.csv"`.
fn param(params: &str, name: &str) -> Option<String> {
    let mut rest = params;
    loop {
        rest = rest.trim_start_matches([';', ' ', '\t']);
        let (key, after) = rest.split_once('=')?;
        let (value, left) = value(after);
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = left;
    }
}

/// A parameter's value, in quotes or not, and what follows it.
fn value(s: &str) -> (String, &str) {
    let Some(quoted) = s.strip_prefix('"') else {
        let end = s.find(';').unwrap_or(s.len());
        let (v, rest) = s.split_at(end);
        return (v.trim().to_owned(), rest);
    };
    let mut out = String::new();
    let mut chars = quoted.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return (out, quoted.get(i + 1..).unwrap_or("")),
            // A path of Windows keeps its backslashes, as in Go.
            '\\' => match chars.next() {
                Some((_, c @ ('"' | '\\'))) => out.push(c),
                Some((_, c)) => out.extend(['\\', c]),
                None => break,
            },
            c => out.push(c),
        }
    }
    (out, "")
}

fn find(b: &[u8], what: &[u8], from: usize) -> Option<usize> {
    let rest = b.get(from..)?;
    rest.windows(what.len())
        .position(|w| w == what)
        .map(|at| from + at)
}

/// The parts of a form held whole, one at a time.
struct Parts<'a> {
    body: &'a [u8],
    /// What stands before a part and after the last.
    before: String,
    /// The end of the boundary before the next part.
    at: usize,
}

/// One field or file sent in a form.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    name: String,
    /// The name of a file; none for a field.
    file: Option<String>,
    /// Where in the body it is.
    at: Range<usize>,
}

impl<'a> Parts<'a> {
    fn of(content_type: &str, body: &'a [u8]) -> Option<Parts<'a>> {
        let line = format!("--{}", boundary(content_type)?);
        let before = format!("\r\n{line}");
        let at = if body.starts_with(line.as_bytes()) {
            line.len()
        } else {
            find(body, before.as_bytes(), 0)? + before.len()
        };
        Some(Parts { body, before, at })
    }

    /// The next part, `Some(None)` after the last one, or `None` for a form
    /// that is broken off.
    fn next(&mut self) -> Option<Option<Part>> {
        let (body, at) = (self.body, self.at);
        // "--" after the last one.
        if body.get(at..at + 2)? == b"--" {
            return Some(None);
        }
        let head = find(body, b"\r\n", at)? + 2;
        let from = if body.get(head..head + 2)? == b"\r\n" {
            head
        } else {
            find(body, b"\r\n\r\n", head)? + 2
        };
        let to = find(body, self.before.as_bytes(), from)?;
        let about = String::from_utf8_lossy(body.get(head..from)?);
        let (name, file) = named(&about).unwrap_or_default();
        self.at = to + self.before.len();
        // A part with nothing in it ends where it begins.
        let at = (from + 2).min(to)..to;
        Some(Some(Part { name, file, at }))
    }
}

/// Where in `body`, a form of this content type, the file sent as the
/// field `name` is; none when there is no such file.
pub fn file(content_type: &str, body: &[u8], name: &str) -> Option<Range<usize>> {
    let mut parts = Parts::of(content_type, body)?;
    while let Some(part) = parts.next()? {
        if part.name == name && part.file.is_some() {
            return Some(part.at);
        }
    }
    None
}

/// What was sent in a form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form(Vec<Part>);

/// Reads the form in `body`; none when it isn't one, or is broken off.
pub fn form(content_type: &str, body: &[u8]) -> Option<Form> {
    let mut parts = Parts::of(content_type, body)?;
    let mut all = Vec::new();
    while let Some(part) = parts.next()? {
        if all.len() == MAX_PARTS {
            return None;
        }
        all.push(part);
    }
    Some(Form(all))
}

impl Form {
    /// Where the first field of this name is.
    pub fn text(&self, name: &str) -> Option<Range<usize>> {
        let mut fields = self.0.iter().filter(|p| p.file.is_none());
        fields.find(|p| p.name == name).map(|p| p.at.clone())
    }

    /// The name of the first file sent as the field `name`, and where it is.
    pub fn file(&self, name: &str) -> Option<(&str, Range<usize>)> {
        let mut sent = self.0.iter().filter(|p| p.name == name);
        sent.find_map(|p| Some((p.file.as_deref()?, p.at.clone())))
    }
}

/// The names a part's headers give it: its field's and its file's.
fn named(headers: &str) -> Option<(String, Option<String>)> {
    let mut lines = headers.lines().filter_map(|l| l.split_once(':'));
    let said = lines.find(|(k, _)| k.trim().eq_ignore_ascii_case("content-disposition"));
    let (kind, params) = said?.1.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("form-data") {
        return None;
    }
    let file = param(params, "filename").filter(|f| !f.is_empty());
    Some((param(params, "name")?, file))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const FORM: &str = "multipart/form-data; boundary=xYz";

    fn sent(body: &str) -> Option<&str> {
        file(FORM, body.as_bytes(), "file").map(|r| &body[r])
    }

    #[test]
    fn finds_the_file_among_the_fields() {
        let body = "--xYz\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n\
            --xYz\r\ncontent-type: text/csv\r\ncontent-disposition: form-data; name=\"file\"; filename=\"a \\\"b\\\".csv\"\r\n\r\na,b\r\n1,2\r\n--xY\r\n--xYz--\r\n";
        assert_eq!(sent(body), Some("a,b\r\n1,2\r\n--xY"));
        // Text before the first part is left.
        assert_eq!(sent(&format!("hello\r\n{body}")), sent(body));
        let quoted = "Multipart/Form-Data; charset=utf-8; boundary=\"xYz\"";
        assert!(file(quoted, body.as_bytes(), "file").is_some());
        assert!(file("multipart/mixed; boundary=xYz", body.as_bytes(), "file").is_none());
        assert!(file("multipart/form-data", body.as_bytes(), "file").is_none());
    }

    #[test]
    fn a_field_without_a_file_name_is_no_file() {
        let part = |head: &str| format!("--xYz\r\n{head}\r\n\r\nx\r\n--xYz--");
        assert_eq!(
            sent(&part(
                "Content-Disposition: form-data; name=file; filename=a"
            )),
            Some("x")
        );
        for head in [
            "Content-Disposition: form-data; name=\"file\"",
            "Content-Disposition: form-data; name=\"other\"; filename=\"a\"",
            "Content-Disposition: attachment; name=\"file\"; filename=\"a\"",
            "Content-Type: text/csv",
        ] {
            assert_eq!(sent(&part(head)), None, "{head}");
        }
    }

    #[test]
    fn broken_forms_hold_nothing() {
        let whole = "--xYz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\n\r\nx\r\n--xYz--";
        assert_eq!(sent(whole), Some("x"));
        for end in 0..whole.len() - 2 {
            assert_eq!(sent(&whole[..end]), None, "{end}");
        }
        assert_eq!(sent("--xYz\r\n\r\n--xYz--"), None);
    }

    #[test]
    fn a_form_gives_its_fields_and_files() {
        let body = b"--xYz\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ntiny\r\n\
            --xYz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nRIFF\r\n\
            --xYz\r\nContent-Disposition: form-data; name=\"empty\"\r\n\r\n\r\n--xYz--\r\n";
        let all = form(FORM, body).unwrap();
        let text = |name: &str| all.text(name).map(|at| &body[at]);
        assert_eq!(text("model"), Some(&b"tiny"[..]));
        assert_eq!(text("empty"), Some(&b""[..]));
        assert_eq!(text("file"), None);
        let (name, at) = all.file("file").unwrap();
        assert_eq!((name, &body[at]), ("a.wav", &b"RIFF"[..]));
        assert_eq!(all.file("model"), None);
        assert_eq!(form(FORM, &body[..body.len() - 8]), None);
        assert_eq!(form("application/json", b"{}"), None);
    }
}
