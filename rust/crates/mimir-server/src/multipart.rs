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

/// Whether a content type is a form's.
pub fn is_form(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or_default();
    kind.trim().eq_ignore_ascii_case("multipart/form-data")
}

/// Whether a form's content type says what comes between its fields.
pub fn has_boundary(content_type: &str) -> bool {
    boundary(content_type).is_some()
}

/// A field of a form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    /// The last part of the file's path, for one that is a file.
    pub file_name: Option<String>,
    /// Where in the body its content is.
    pub content: Range<usize>,
}

/// The parts of a form, as they are found.
struct Parts<'a> {
    body: &'a [u8],
    /// What comes before each part, and after the last one.
    before: String,
    at: usize,
}

/// What comes next in a form.
enum Next {
    Part {
        headers: String,
        content: Range<usize>,
    },
    End,
}

impl<'a> Parts<'a> {
    /// The parts of `body`, a form of this content type; none when it is
    /// no form or holds no part.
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

    /// The next part, or the end; none when the form stops short of it.
    fn next(&mut self) -> Option<Next> {
        let (body, at) = (self.body, self.at);
        // "--" after the last one.
        if body.get(at..at + 2)? == b"--" {
            return Some(Next::End);
        }
        let head = find(body, b"\r\n", at)? + 2;
        let from = if body.get(head..head + 2)? == b"\r\n" {
            head
        } else {
            find(body, b"\r\n\r\n", head)? + 2
        };
        let to = find(body, self.before.as_bytes(), from)?;
        let headers = String::from_utf8_lossy(body.get(head..from)?).into_owned();
        self.at = to + self.before.len();
        // A part with nothing in it ends where it begins.
        let content = (from + 2).min(to)..to;
        Some(Next::Part { headers, content })
    }
}

/// Where in `body`, a form of this content type, the file sent as the
/// field `name` is; none when there is no such file.
pub fn file(content_type: &str, body: &[u8], name: &str) -> Option<Range<usize>> {
    let mut parts = Parts::of(content_type, body)?;
    while let Next::Part { headers, content } = parts.next()? {
        let file = |f: Option<String>| f.is_some_and(|f| !f.is_empty());
        if disposition(&headers).is_some_and(|(n, f)| n == name && file(f)) {
            return Some(content);
        }
    }
    None
}

/// Every field of `body`, a form of this content type, in order; none when
/// it is no form, stops before its end or has too many.
pub fn parts(content_type: &str, body: &[u8]) -> Option<Vec<Part>> {
    let mut parts = Parts::of(content_type, body)?;
    let mut out = Vec::new();
    while let Next::Part { headers, content } = parts.next()? {
        let Some((name, file)) = disposition(&headers) else {
            continue;
        };
        if out.len() == MAX_PARTS {
            return None;
        }
        // Some browsers send the whole path; only its end is a name.
        let last = |f: String| f.rsplit('/').next().unwrap_or_default().to_owned();
        out.push(Part {
            name,
            file_name: file.map(last),
            content,
        });
    }
    Some(out)
}

/// What was sent in a form, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form(Vec<Part>);

/// Reads the form in `body`; none when it isn't one, or is broken off.
pub fn form(content_type: &str, body: &[u8]) -> Option<Form> {
    parts(content_type, body).map(Form)
}

impl Form {
    /// Where the first field of this name is.
    pub fn text(&self, name: &str) -> Option<Range<usize>> {
        let mut fields = self.0.iter().filter(|p| p.named().is_none());
        fields.find(|p| p.name == name).map(|p| p.content.clone())
    }

    /// The name of the first file sent as the field `name`, and where it is.
    pub fn file(&self, name: &str) -> Option<(&str, Range<usize>)> {
        let mut sent = self.0.iter().filter(|p| p.name == name);
        sent.find_map(|p| Some((p.named()?, p.content.clone())))
    }
}

impl Part {
    /// The name of the file it is, if it is one.
    fn named(&self) -> Option<&str> {
        self.file_name.as_deref().filter(|name| !name.is_empty())
    }
}

/// The names a part's headers give it: the field's, and the file's when it
/// is one.
fn disposition(headers: &str) -> Option<(String, Option<String>)> {
    let mut lines = headers.lines().filter_map(|l| l.split_once(':'));
    let said = lines.find(|(k, _)| k.trim().eq_ignore_ascii_case("content-disposition"));
    let (kind, params) = said?.1.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("form-data") {
        return None;
    }
    Some((param(params, "name")?, param(params, "filename")))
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
    fn every_field_is_given_in_order() {
        let body = "--xYz\r\nContent-Disposition: form-data; name=\"use\"\r\n\r\nadd\r\n\
            --xYz\r\nContent-Type: text/plain\r\n\r\nno name\r\n\
            --xYz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a/b.csv\"\r\n\r\n\r\n--xYz--";
        let got = parts(FORM, body.as_bytes()).unwrap();
        let got: Vec<_> = got
            .iter()
            .map(|p| {
                (
                    p.name.as_str(),
                    p.file_name.as_deref(),
                    &body[p.content.clone()],
                )
            })
            .collect();
        assert_eq!(got, [("use", None, "add"), ("file", Some("b.csv"), "")]);
        for end in 0..body.len() - 2 {
            assert!(parts(FORM, &body.as_bytes()[..end]).is_none(), "{end}");
        }
        assert!(is_form("Multipart/form-data ; boundary=x") && !is_form("text/csv"));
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
