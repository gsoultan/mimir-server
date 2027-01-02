// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A newer file of a model's examples sent by an app, for exports that run on
//! a schedule: POST /api/models/{id}/examples, as a form (the file in "file",
//! and "use" replace or add) or as the body itself
//! (?use=add&name=customers.csv). It answers as `RenewExamples` does, in JSON.

use kakarot::{Code, Error, Result};
use kinetio::time::timeout;
use kinetio_http::protobuf::Message;
use kinetio_http::stream::BodyReader;
use kinetio_http::{Request, StatusCode};
use mimir_api::mimir::v1 as pb;

use super::reply::{Body, Reply};
use super::upload::megabytes;
use crate::again::Again;
use crate::auth::{rate_limited, Principal};
use crate::files;
use crate::multipart::{self, Part};
use crate::uploads::patience;

/// The largest file taken here. The whole body is held in memory while it is
/// checked; only a few are taken at once (see [`crate::uploads`]). A larger
/// ZIP is sent to `/api/uploads` first, and named in `RenewExamples`.
const LARGEST: u64 = 200 << 20;

/// What a form may put around the file.
const FORM: u64 = 1 << 20;

/// How much room a body gets before any of it is here.
const ROOM: usize = 64 << 10;

/// Where an app says how its file is meant.
struct Said<'a> {
    req: &'a Request<'a>,
    /// The form's fields other than the file.
    fields: Vec<(String, String)>,
}

impl Said<'_> {
    /// The form's field, or else the address's.
    fn get(&self, name: &str) -> String {
        // The last one of a name counts.
        let field = self.fields.iter().rev().find(|(k, _)| k == name);
        match field {
            Some((_, v)) => v.clone(),
            None => self.req.query_param(name).unwrap_or_default().into(),
        }
    }
}

/// Reads the file `req` carries, `most` bytes at most, and has model `id`
/// learn from it.
pub async fn take(
    again: &Again,
    req: &Request<'_>,
    body: BodyReader,
    most: u64,
    p: &Principal,
    id: &str,
) -> Result<Reply> {
    let sent = whole(req, body, most.min(LARGEST)).await?;
    let kind = req.header("content-type").unwrap_or_default();
    let (file, file_name, fields) = if multipart::is_form(kind) {
        let kind = kind.to_owned();
        files::aside(move || opened(&kind, sent)).await?
    } else {
        (sent, String::new(), Vec::new())
    };
    let said = Said { req, fields };
    let name = said.get("name");
    let r#use = match said.get("use").to_lowercase().as_str() {
        "" => pb::FileUse::Unspecified,
        "replace" => pb::FileUse::Replace,
        "add" => pb::FileUse::Add,
        _ => return Err(invalid("use is replace or add.")),
    };
    let req = pb::RenewExamplesRequest {
        model_id: id.to_owned(),
        file,
        file_name: if name.is_empty() { file_name } else { name },
        r#use,
        check_only: matches!(said.get("check").as_str(), "true" | "1"),
        ..pb::RenewExamplesRequest::default()
    };
    let done = again.renew(p, req).await?;
    Ok(Reply::new(
        StatusCode::OK,
        "application/json",
        Body::Whole(done.encode_json_to_vec()),
    ))
}

/// A body's bytes, a file of `most` at most, in the time that many may
/// take.
async fn whole(req: &Request<'_>, mut body: BodyReader, most: u64) -> Result<Vec<u8>> {
    let over = || {
        let why = format!(
            "This file is larger than the {} this server takes in one request. Send a ZIP as large as this to /api/uploads in parts, then name that upload in RenewExamples.",
            megabytes(most)
        );
        Error::new(rate_limited(), why)
    };
    let most = most.saturating_add(FORM);
    let said = req.header("content-length");
    let said = said.and_then(|v| v.trim().parse::<u64>().ok());
    if said.is_some_and(|n| n > most) {
        return Err(over());
    }
    let mut out = Vec::with_capacity(ROOM);
    let read = async {
        loop {
            match body.read(&mut out).await {
                Ok(0) => return Ok(()),
                Ok(_) if out.len() as u64 <= most => {}
                Ok(_) => return Err(over()),
                Err(_) => return Err(stopped()),
            }
        }
    };
    let limit = patience(said.unwrap_or(most));
    timeout(limit, read).await.map_err(|_| stopped())??;
    Ok(out)
}

/// The file in a form, its name, and the form's other fields.
type Opened = (Vec<u8>, String, Vec<(String, String)>);

/// Takes a form apart, keeping the file where it was read.
fn opened(kind: &str, mut sent: Vec<u8>) -> Result<Opened> {
    if !multipart::has_boundary(kind) {
        return Err(invalid(
            "The form couldn't be read: no multipart boundary param in Content-Type",
        ));
    }
    let parts = multipart::parts(kind, &sent).ok_or_else(stopped)?;
    let mut file = None;
    let mut fields = Vec::new();
    for Part {
        name,
        file_name,
        content,
    } in parts
    {
        if name == "file" {
            file = Some((content, file_name.unwrap_or_default()));
            continue;
        }
        let value = sent.get(content).unwrap_or_default();
        let value = String::from_utf8_lossy(value).trim().to_owned();
        fields.push((name, value));
    }
    let Some((at, name)) = file else {
        return Err(invalid("Send the file in the form's \"file\" field."));
    };
    sent.truncate(at.end);
    sent.drain(..at.start.min(at.end));
    Ok((sent, name, fields))
}

fn invalid(why: &str) -> Error {
    Error::new(Code::INVALID, why)
}

fn stopped() -> Error {
    invalid("The upload stopped before the whole file arrived. Try again.")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const KIND: &str = "multipart/form-data; boundary=xYz";

    fn part(head: &str, body: &str) -> String {
        format!("--xYz\r\nContent-Disposition: form-data; {head}\r\n\r\n{body}\r\n")
    }

    #[test]
    fn a_form_is_taken_apart() {
        let form = part("name=\"use\"", " add ")
            + &part("name=\"file\"; filename=\"week.csv\"", "a,b\r\n1,2\r\n")
            + &part("name=\"check\"", "1")
            + "--xYz--\r\n";
        let (file, name, fields) = opened(KIND, form.into_bytes()).unwrap();
        assert_eq!(file, b"a,b\r\n1,2\r\n");
        assert_eq!(name, "week.csv");
        let field = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(fields, [field("use", "add"), field("check", "1")]);
    }

    #[test]
    fn a_form_without_the_file_says_so() {
        let why = |kind: &str, form: &str| opened(kind, form.into()).unwrap_err().message;
        let form = part("name=\"use\"", "add") + "--xYz--";
        assert!(why(KIND, &form).contains("\"file\" field"));
        assert!(why("multipart/form-data", &form).contains("no multipart boundary"));
        assert!(why(KIND, &part("name=\"file\"", "a,b")).contains("stopped"));
        // One with no name is still the file, and an empty one is there.
        let form = part("name=\"file\"", "") + "--xYz--";
        assert_eq!(opened(KIND, form.into()).unwrap().0, b"");
    }
}
