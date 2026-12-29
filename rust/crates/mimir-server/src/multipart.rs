// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files sent in a form (multipart/form-data), read from a body held whole,
//! as Go's `Request.FormFile` finds them.

use std::ops::Range;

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

/// Where in `body`, a form of this content type, the file sent as the
/// field `name` is; none when there is no such file.
pub fn file(content_type: &str, body: &[u8], name: &str) -> Option<Range<usize>> {
    let line = format!("--{}", boundary(content_type)?);
    let before = format!("\r\n{line}");
    let mut at = if body.starts_with(line.as_bytes()) {
        line.len()
    } else {
        find(body, before.as_bytes(), 0)? + before.len()
    };
    loop {
        // "--" after the last one.
        if body.get(at..at + 2)? == b"--" {
            return None;
        }
        let head = find(body, b"\r\n", at)? + 2;
        let from = if body.get(head..head + 2)? == b"\r\n" {
            head
        } else {
            find(body, b"\r\n\r\n", head)? + 2
        };
        let to = find(body, before.as_bytes(), from)?;
        let about = String::from_utf8_lossy(body.get(head..from)?);
        // A part with nothing in it ends where it begins.
        let content = (from + 2).min(to)..to;
        if is_file(&about, name) {
            return Some(content);
        }
        at = to + before.len();
    }
}

/// Whether a part's headers say it is the file `name`.
fn is_file(headers: &str, name: &str) -> bool {
    let mut lines = headers.lines().filter_map(|l| l.split_once(':'));
    let said = lines.find(|(k, _)| k.trim().eq_ignore_ascii_case("content-disposition"));
    let Some((kind, params)) = said.and_then(|(_, v)| v.split_once(';')) else {
        return false;
    };
    kind.trim().eq_ignore_ascii_case("form-data")
        && param(params, "name").as_deref() == Some(name)
        && param(params, "filename").is_some_and(|f| !f.is_empty())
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
}
