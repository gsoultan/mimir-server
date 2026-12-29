// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What storage answers with: a page of a bucket's list, and why it
//! refused, both as XML.

use super::{Bad, Object};
use crate::outbound::http::status_text;
use crate::solutions::excel::xml::{Decoder, Tok, XmlErr};

/// One page of a bucket's list.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub objects: Vec<Object>,
    /// Whether there are more, asked for with `next`.
    pub truncated: bool,
    pub next: String,
}

/// Calls `field` as each element ends, with its name after the names it is
/// inside of and the text since the last one began or ended.
fn walk(xml: &[u8], mut field: impl FnMut(&[String], &str)) -> Result<(), XmlErr> {
    let mut from = Decoder::new(xml);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        match from.token()? {
            Tok::Start(start) => {
                path.push(start.name.local);
                text.clear();
            }
            Tok::Text(t) => text.push_str(&t),
            Tok::End(_) => {
                field(&path, &text);
                path.pop();
                text.clear();
                if path.is_empty() {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}

/// The names below an answer's outermost element.
fn within(path: &[String]) -> Vec<&str> {
    path.iter().skip(1).map(String::as_str).collect()
}

/// Reads one page of a list.
pub fn page(xml: &[u8]) -> Result<Page, Bad> {
    let mut page = Page::default();
    let mut current: Option<Object> = None;
    let mut broken = false;
    let mut done: Vec<Object> = Vec::new();
    let read = walk(xml, |path, text| match within(path).as_slice() {
        ["Contents", "Key"] => {
            object(&mut current).key = text.to_owned();
        }
        ["Contents", "Size"] => match text.trim().parse::<i64>() {
            Ok(n) => object(&mut current).size = u64::try_from(n).unwrap_or(0),
            Err(_) => broken |= !text.trim().is_empty(),
        },
        ["Contents"] => done.push(current.take().unwrap_or(Object {
            key: String::new(),
            size: 0,
        })),
        ["IsTruncated"] => match text.trim() {
            "" => page.truncated = false,
            t => match go_bool(t) {
                Some(b) => page.truncated = b,
                None => broken = true,
            },
        },
        ["NextContinuationToken"] => page.next = text.to_owned(),
        _ => {}
    });
    if read.is_err() || broken {
        return Err(
            "the storage gave a list it couldn't read; is the address an S3-compatible storage?"
                .to_owned(),
        );
    }
    page.objects = done;
    Ok(page)
}

fn object(current: &mut Option<Object>) -> &mut Object {
    current.get_or_insert_with(|| Object {
        key: String::new(),
        size: 0,
    })
}

/// Go's `strconv.ParseBool`.
fn go_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// Turns an answer that isn't a file or a list into words.
pub fn refusal(status: u16, body: &[u8], bucket: &str) -> Bad {
    let (mut code, mut message) = (String::new(), String::new());
    // What came before a break still says something, as in Go.
    let _ = walk(body, |path, text| match within(path).as_slice() {
        ["Code"] => code = text.to_owned(),
        ["Message"] => message = text.to_owned(),
        _ => {}
    });
    match code.as_str() {
        "NoSuchBucket" => return format!("there's no bucket called {bucket}"),
        "NoSuchKey" => return "that file isn't in the bucket".to_owned(),
        "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "InvalidToken" | "Unauthorized" => {
            return "the storage didn't accept the access key; check the key ID and secret"
                .to_owned()
        }
        "AccessDenied" => {
            return format!("the access key can't read bucket {bucket}; give it read access")
        }
        "AuthorizationHeaderMalformed" | "InvalidRegion" => {
            return format!("the region is wrong for this bucket: {message}")
        }
        "PermanentRedirect" => {
            return "the bucket lives in another region; set its region".to_owned()
        }
        _ => {}
    }
    match status {
        401 | 403 => "the storage refused the access key".to_owned(),
        404 => format!("the storage has no bucket called {bucket}"),
        _ if !message.is_empty() => format!("the storage said: {message}"),
        _ => format!("the storage answered {status} {}", status_text(status)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_page_of_a_list() {
        let page = page(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>b</Name>
<Contents><Key>a &amp; b.csv</Key><LastModified>2026</LastModified><Size>12</Size>
<Owner><ID>Key</ID></Owner></Contents>
<Contents><Key>c</Key><Size>3</Size></Contents>
<IsTruncated>true</IsTruncated><NextContinuationToken>n==</NextContinuationToken></ListBucketResult>"#,
        )
        .unwrap();
        assert_eq!(page.objects.len(), 2);
        assert_eq!(page.objects[0].key, "a & b.csv");
        assert_eq!(page.objects[1].size, 3);
        assert!(page.truncated);
        assert_eq!(page.next, "n==");
        for broken in [
            "",
            "hello",
            "<html><body>",
            "<a><IsTruncated>x</IsTruncated></a>",
        ] {
            assert!(super::page(broken.as_bytes()).is_err(), "{broken}");
        }
    }

    #[test]
    fn says_why_it_was_refused() {
        let say = |status, code: &str, message: &str| {
            refusal(
                status,
                format!("<Error><Code>{code}</Code><Message>{message}</Message></Error>")
                    .as_bytes(),
                "shop",
            )
        };
        assert_eq!(
            say(404, "NoSuchBucket", ""),
            "there's no bucket called shop"
        );
        assert_eq!(
            say(400, "AuthorizationHeaderMalformed", "expecting 'eu-west-1'"),
            "the region is wrong for this bucket: expecting 'eu-west-1'"
        );
        assert_eq!(say(400, "Odd", "slow down"), "the storage said: slow down");
        assert_eq!(
            refusal(403, b"", "shop"),
            "the storage refused the access key"
        );
        assert_eq!(
            refusal(500, b"oops", "shop"),
            "the storage answered 500 Internal Server Error"
        );
    }
}
