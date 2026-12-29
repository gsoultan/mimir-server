// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A solution's results over plain HTTP: its first API, which gives them as
//! CSV, JSON, Excel or PDF files, as internal/api/solutionsbuilt.go does,
//! and the standard one under /api/v2, as internal/api/solutionapi.go does.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{SecondsFormat, SubsecRound};
use kakarot::{Code, Ctx, Error, Result};
use kinetio_http::protobuf::Message as _;
use kinetio_http::stream::BodyReader;
use kinetio_http::{Request, StatusCode};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::excel::Workbook;
use super::fields::{self, Field, Saved};
use super::reply::{file_name, json_value, Body, Make, Reply};
use super::report::{About, Report};
use crate::auth::{failed_precondition, internal, Principal};
use crate::connections::json::{self, Json};
use crate::csv::Record;
use crate::rows::Rows;
use crate::scorings::models::JOB_SUCCEEDED;
use crate::settings::gojson::{quote, Obj};
use crate::settings::store as settings;
use crate::solutions::calls::Solved;
use crate::solutions::cond::eq_fold;
use crate::solutions::lookup::cell;
use crate::solutions::plan::COL_PROBLEM;
use crate::solutions::service::{no_run, run_proto, Solutions};
use crate::solutions::shape::shape_name;
use crate::solutions::sources::MAX_CSV_BYTES;
use crate::solutions::steps;
use crate::solutions::store::{self, Solution};
use crate::uploads::patience;
use crate::{files, multipart};

/// The largest body read here: a solution's fields. What is past it is
/// left, as Go's `io.LimitReader` leaves it.
const MAX_BODY: usize = 1 << 20;

/// The largest body of rows to answer read here.
const MAX_ROWS_BODY: usize = 8 << 20;

/// How long those bodies may take to arrive.
const BODY_WAIT: Duration = Duration::from_secs(60);

fn removed() -> Error {
    Error::new(Code::NOT_FOUND, "These results were removed; run it again.")
}

fn unfinished() -> Error {
    Error::new(
        failed_precondition(),
        "This run has no results; it hasn't finished.",
    )
}

/// Whether the call asks for every row with all its answers.
fn all_rows(req: &Request<'_>) -> bool {
    req.query_param("rows").is_some_and(|v| v == "all")
}

/// A run of the solution `id`, by the run's own id.
async fn run_of(
    s: &Solutions,
    p: &Principal,
    id: &str,
    run: &str,
) -> Result<(Solution, tables::SolutionRun)> {
    let db = s.db().await?;
    match s.owned_run(&db, p, run).await {
        Ok((sol, run)) if sol.row.id == id => Ok((sol, run)),
        _ => Err(no_run()),
    }
}

/// Go's `SolutionResultsHandler`: the newest result.
pub async fn results(s: &Solutions, req: &Request<'_>, p: &Principal, id: &str) -> Result<Reply> {
    let db = s.db().await?;
    let sol = s.owned(&db, p, id).await?;
    match store::latest_result(&db, &sol.row.id).await {
        Ok(Some(run)) => download(s, req, &sol, &run).await,
        _ => Err(Error::new(
            Code::NOT_FOUND,
            "This solution has no results yet.",
        )),
    }
}

/// Go's `SolutionRunResultsHandler`: one run's result.
pub async fn run_results(
    s: &Solutions,
    req: &Request<'_>,
    p: &Principal,
    id: &str,
    run: &str,
) -> Result<Reply> {
    let (sol, run) = run_of(s, p, id, run).await?;
    if run.status != JOB_SUCCEEDED {
        return Err(unfinished());
    }
    download(s, req, &sol, &run).await
}

/// Go's `SolutionRunHandler`: how far a run is.
pub async fn run(s: &Solutions, p: &Principal, id: &str, run: &str) -> Result<Reply> {
    let (_, run) = run_of(s, p, id, run).await?;
    Ok(Reply::new(
        StatusCode::OK,
        "application/json",
        Body::Whole(run_proto(&run).encode_json_to_vec()),
    ))
}

/// Go's `SolutionKeyHandler`: the newest result's rows for one id.
pub async fn key(s: &Solutions, p: &Principal, id: &str, key: &str) -> Result<Reply> {
    let db = s.db().await?;
    let sol = s.owned(&db, p, id).await?;
    let (run, res) = s.lookup_keys(&db, &sol, vec![key.to_owned()]).await?;
    let Some(found) = res.found.first() else {
        return Err(not_in(key));
    };
    let rows: Vec<String> = found
        .rows
        .iter()
        .map(|row| {
            let mut o = Obj::new();
            for c in &res.columns {
                let v = row.fields.get(c).map_or("", String::as_str);
                o = o.raw(c, &json_value(v));
            }
            o.end()
        })
        .collect();
    // Go writes a map, whose keys come sorted.
    let mut o = Obj::new();
    if let Some(t) = run.end_time {
        o = o.str("finished", &t.to_rfc3339_opts(SecondsFormat::AutoSi, true));
    }
    let o = o
        .str("key", &found.key)
        .raw("rows", &format!("[{}]", rows.join(",")))
        .str("run", &run.id);
    Ok(Reply::json(StatusCode::OK, o.end()))
}

fn not_in(key: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!("{} isn't in the latest result.", crate::text::go_quote(key)),
    )
}

/// Go's `download`: a run's result in the format asked for, CSV when none.
async fn download(
    s: &Solutions,
    req: &Request<'_>,
    sol: &Solution,
    run: &tables::SolutionRun,
) -> Result<Reply> {
    let format = req.query_param("format").unwrap_or_default().to_lowercase();
    let all = all_rows(req);
    let mut name = file_name(&sol.row.name);
    let path = if all {
        name.push_str("-all-answers");
        store::all_path(&s.data, run)
    } else {
        store::result_path(&s.data, run)
    };
    match format.as_str() {
        "" | "csv" => {
            let file = kinetio::fs::File::open(&path)
                .await
                .map_err(|_| removed())?;
            let meta = file.metadata().await.map_err(|_| removed())?;
            let body = Body::File {
                file,
                from: 0,
                len: meta.len(),
            };
            Ok(Reply::download(
                "text/csv; charset=utf-8",
                &format!("{name}.csv"),
                body,
            ))
        }
        "json" => {
            let (header, rows) = open(path).await?;
            let body = Body::Made(Box::new(Objects::new(header, rows)));
            Ok(Reply::download(
                "application/json",
                &format!("{name}.json"),
                body,
            ))
        }
        "xlsx" => {
            let (header, rows) = open(path).await?;
            let body = Body::Made(Box::new(Workbook::new(&sol.row.name, header, rows)));
            Ok(Reply::download(
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &format!("{name}.xlsx"),
                body,
            ))
        }
        "pdf" => {
            let (header, rows) = open(path).await?;
            let about = about(sol, run, all, &header);
            let body = Body::Made(Box::new(Report::new(about, header, rows)));
            Ok(Reply::download(
                "application/pdf",
                &format!("{name}.pdf"),
                body,
            ))
        }
        _ => Err(Error::new(Code::INVALID, "Ask for csv, json, xlsx or pdf.")),
    }
}

/// What a report of a run says besides its rows. A summary's first sum and
/// the number a ranking goes by get bars.
fn about(sol: &Solution, run: &tables::SolutionRun, all: bool, header: &[String]) -> About {
    let result = &sol.steps()["result"];
    let shape = steps::s(result, "shape");
    let by = steps::s(result, "by");
    About {
        title: sol.row.name.clone(),
        about: sol.row.about.clone(),
        shape: match shape_name(&shape) {
            _ if all => "every row with all its answers".into(),
            name => name.unwrap_or_default().into(),
        },
        read: run.rows,
        results: run.results,
        failed: run.failed,
        made: run.end_time.unwrap_or_else(chrono::Utc::now),
        bar: match shape.as_str() {
            "summary" if !all => Some(1),
            "ranked" if !all => header.iter().position(|h| eq_fold(h, &by)),
            _ => None,
        },
    }
}

async fn open(path: PathBuf) -> Result<(Vec<String>, Rows)> {
    files::aside(move || Rows::open(&path))
        .await
        .map_err(|_| removed())
}

/// Rows as a JSON array of objects, by column. Go's `writeJSON`.
struct Objects {
    /// The columns' names, quoted.
    names: Vec<String>,
    rows: Rows,
    row: Record,
    started: bool,
}

impl Objects {
    fn new(header: Vec<String>, rows: Rows) -> Objects {
        Objects {
            names: header.iter().map(|h| quote(h)).collect(),
            rows,
            row: Record::default(),
            started: false,
        }
    }
}

impl Make for Objects {
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        while out.len() < most {
            let some = self.rows.next(&mut self.row)?;
            let first = !std::mem::replace(&mut self.started, true);
            if first {
                out.push(b'[');
            }
            if !some {
                out.extend_from_slice(b"]\n");
                return Ok(false);
            }
            if !first {
                out.push(b',');
            }
            out.extend_from_slice(b"\n{");
            for (i, name) in self.names.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(name.as_bytes());
                out.push(b':');
                out.extend_from_slice(json_value(&cell(self.row.fields(), i)).as_bytes());
            }
            out.extend_from_slice(b"}\n");
        }
        Ok(true)
    }
}

/// A run's whole result as the standard API gives it: its fields and what
/// it is from first, then its rows as they are read.
struct Rows2 {
    /// What comes before the rows; taken once sent.
    head: Option<String>,
    fields: Vec<Field>,
    rows: Rows,
    row: Record,
    first: bool,
}

impl Make for Rows2 {
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        if let Some(head) = self.head.take() {
            out.extend_from_slice(head.as_bytes());
        }
        let mut text = String::new();
        while out.len() + text.len() < most {
            if !self.rows.next(&mut self.row)? {
                text.push_str("]}\n");
                out.extend_from_slice(text.as_bytes());
                return Ok(false);
            }
            if !std::mem::take(&mut self.first) {
                text.push(',');
            }
            text.push('\n');
            fields::row_json(&self.fields, self.row.fields(), &mut text);
            text.push('\n');
        }
        out.extend_from_slice(text.as_bytes());
        Ok(true)
    }
}

/// What the standard API says about the run a result is of. Go's
/// `runMeta`, a map whose keys come sorted.
fn meta(sol: &Solution, run: &tables::SolutionRun, key: Option<&str>) -> String {
    let mut o = Obj::new();
    if let Some(t) = run.end_time {
        o = o.str(
            "finishedAt",
            &t.trunc_subsecs(0)
                .to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    }
    if let Some(key) = key {
        o = o.str("key", key);
    }
    o.str("runId", &run.id).str("solutionId", &sol.row.id).end()
}

/// What the person set for the solution's fields. Go's
/// `SolutionAPIFields`.
async fn saved(s: &Solutions, db: &AsyncPgDb, sol: &Solution) -> Result<Vec<Saved>> {
    let kept = settings::get(db, s.secrets.as_ref(), &store::api_setting(&sol.row.id)).await?;
    if kept.is_empty() {
        return Ok(Vec::new());
    }
    Saved::list(&kept).ok_or_else(|| internal("solution api fields", "the setting isn't a list"))
}

/// The fields of the result file at `path`, and its rows from the first.
/// Go's `runFields`.
async fn open_fields(
    s: &Solutions,
    db: &AsyncPgDb,
    sol: &Solution,
    path: PathBuf,
) -> Result<(Vec<Field>, Rows)> {
    let read = files::aside(move || -> io::Result<_> {
        let (header, mut rows) = Rows::open(&path)?;
        let mut sample = Vec::new();
        let mut row = Record::default();
        while sample.len() < fields::SAMPLE && rows.next(&mut row)? {
            sample.push(row.fields().to_vec());
        }
        rows.rewind()?;
        Ok((header, sample, rows))
    });
    let (header, sample, rows) = read.await.map_err(|_| removed())?;
    let saved = saved(s, db, sol).await?;
    let main = steps::s(&sol.steps()["result"], "main");
    Ok((
        fields::build(sol.steps(), &header, &sample, &saved, &main),
        rows,
    ))
}

/// Go's `latestRun`, for the standard API.
async fn latest(db: &AsyncPgDb, sol: &Solution) -> Result<tables::SolutionRun> {
    store::latest_result(db, &sol.row.id).await?.ok_or_else(|| {
        Error::new(
            failed_precondition(),
            "This solution has no results yet. Run it once.",
        )
    })
}

/// Go's `serveAPIResult`.
async fn serve(
    s: &Solutions,
    req: &Request<'_>,
    db: &AsyncPgDb,
    sol: &Solution,
    run: &tables::SolutionRun,
) -> Result<Reply> {
    let path = if all_rows(req) {
        store::all_path(&s.data, run)
    } else {
        store::result_path(&s.data, run)
    };
    let (all, rows) = open_fields(s, db, sol, path).await?;
    let head = format!(
        "{{\"fields\":{},\"meta\":{},\"data\":[",
        fields::fields_json(&all),
        meta(sol, run, None)
    );
    let body = Rows2 {
        head: Some(head),
        fields: all,
        rows,
        row: Record::default(),
        first: true,
    };
    Ok(Reply::new(
        StatusCode::OK,
        "application/json",
        Body::Made(Box::new(body)),
    ))
}

/// Go's `SolutionResultsV2Handler`: the newest result, every row.
pub async fn results2(s: &Solutions, req: &Request<'_>, p: &Principal, id: &str) -> Result<Reply> {
    let db = s.db().await?;
    let sol = s.owned(&db, p, id).await?;
    let run = latest(&db, &sol).await?;
    serve(s, req, &db, &sol, &run).await
}

/// Go's `SolutionRunResultsV2Handler`: one run's result.
pub async fn run_results2(
    s: &Solutions,
    req: &Request<'_>,
    p: &Principal,
    id: &str,
    run: &str,
) -> Result<Reply> {
    let (sol, run) = run_of(s, p, id, run).await?;
    if run.status != JOB_SUCCEEDED {
        return Err(unfinished());
    }
    let db = s.db().await?;
    serve(s, req, &db, &sol, &run).await
}

/// Go's `SolutionKeyV2Handler`: one id's rows of the newest result.
pub async fn key2(s: &Solutions, p: &Principal, id: &str, key: &str) -> Result<Reply> {
    let db = s.db().await?;
    let sol = s.owned(&db, p, id).await?;
    let key = key.trim();
    let (run, res) = s.lookup_keys(&db, &sol, vec![key.to_owned()]).await?;
    let Some(found) = res.found.first() else {
        return Err(not_in(key));
    };
    let (all, _) = open_fields(s, &db, &sol, store::result_path(&s.data, &run)).await?;
    let mut data = String::from("[");
    for (i, found) in found.rows.iter().enumerate() {
        if i > 0 {
            data.push(',');
        }
        let row: Vec<String> = all
            .iter()
            .map(|f| found.fields.get(&f.column).cloned().unwrap_or_default())
            .collect();
        fields::row_json(&all, &row, &mut data);
    }
    data.push(']');
    let o = Obj::new()
        .raw("data", &data)
        .raw("fields", &fields::fields_json(&all))
        .raw("meta", &meta(&sol, &run, Some(key)));
    Ok(Reply::json(StatusCode::OK, o.end()))
}

/// Go's `SolutionFieldsV2Handler`: what the standard API gives for each
/// column, after keeping what the person set when they sent any.
pub async fn fields(
    s: &Solutions,
    p: &Principal,
    id: &str,
    set: Option<BodyReader>,
) -> Result<Reply> {
    let db = s.db().await?;
    let sol = s.owned(&db, p, id).await?;
    let run = latest(&db, &sol).await?;
    if let Some(body) = set {
        let set = Saved::sent(&read_body(body, MAX_BODY).await)?;
        settings::set(
            &db,
            s.secrets.as_ref(),
            &store::api_setting(&sol.row.id),
            &Saved::json(&set),
        )
        .await?;
    }
    let (all, _) = open_fields(s, &db, &sol, store::result_path(&s.data, &run)).await?;
    let all: Vec<String> = all.iter().map(Field::setting_json).collect();
    let o = Obj::new()
        .raw("data", &format!("[{}]", all.join(",")))
        .raw("meta", &meta(&sol, &run, None));
    Ok(Reply::json(StatusCode::OK, o.end()))
}

/// Go's `SolutionRunsHandler`: a whole list to run the solution on, as the
/// body or as a form's field "file".
pub async fn runs(
    s: &Solved,
    ctx: &Ctx,
    req: &Request<'_>,
    body: BodyReader,
    p: &Principal,
    id: &str,
) -> Result<Reply> {
    let db = s.solutions.db().await?;
    let sol = s.solutions.owned(&db, p, id).await?;
    let mut sent = whole(req, body).await.ok_or_else(|| {
        Error::new(
            Code::INVALID,
            format!(
                "That file is too big. Lists up to {} MB work here.",
                MAX_CSV_BYTES >> 20
            ),
        )
    })?;
    let kind = req.header("content-type").unwrap_or("");
    if kind.starts_with("multipart/") {
        let Some(at) = multipart::file(kind, &sent, "file") else {
            return Err(Error::new(
                Code::INVALID,
                "Send the list in a form field called file.",
            ));
        };
        sent.truncate(at.end);
        sent.drain(..at.start);
    }
    let rows = s.sent_list(ctx, p, &sol, sent).await?;
    let run = s.begin(&db, p, &sol, Some(rows)).await?;
    Ok(Reply::new(
        StatusCode::ACCEPTED,
        "application/json",
        Body::Whole(run_proto(&run).encode_json_to_vec()),
    ))
}

/// A list's whole body; none when it is too big or stops short.
async fn whole(req: &Request<'_>, mut body: BodyReader) -> Option<Vec<u8>> {
    // The largest list, and what a form puts around one.
    let most = MAX_CSV_BYTES + (1 << 20);
    let said = req.header("content-length");
    let said = said.and_then(|v| v.trim().parse::<usize>().ok());
    if said.is_some_and(|n| n > most) {
        return None;
    }
    let mut out = Vec::new();
    let read = async {
        loop {
            match body.read(&mut out).await {
                Ok(0) => return true,
                Ok(_) if out.len() <= most => {}
                _ => return false,
            }
        }
    };
    let limit = u64::try_from(said.unwrap_or(most)).unwrap_or(u64::MAX);
    let read = kinetio::time::timeout(patience(limit), read).await;
    matches!(read, Ok(true)).then_some(out)
}

/// Go's `SolutionAnswersV2Handler`: rows answered straight away, nothing
/// kept.
pub async fn answers(s: &Solved, body: BodyReader, p: &Principal, id: &str) -> Result<Reply> {
    let db = s.solutions.db().await?;
    let sol = s.solutions.owned(&db, p, id).await?;
    let sent = rows_sent(&read_body(body, MAX_ROWS_BODY).await).ok_or_else(|| {
        Error::new(
            Code::INVALID,
            "Send the rows as JSON: {\"rows\": [{\"customer_id\": \"...\"}]}.",
        )
    })?;
    let out = s.answer_rows(&db, &sol, sent).await?;
    let columns = out.columns.iter().filter(|c| *c != COL_PROBLEM);
    let header: Vec<String> = columns.cloned().collect();
    let cells = |a: &pb::SolutionAnswer| -> Vec<String> {
        let cell = |c: &String| a.values.get(c).cloned().unwrap_or_default();
        header.iter().map(cell).collect()
    };
    let rows: Vec<Vec<String>> = out.answers.iter().map(cells).collect();
    let saved = saved(&s.solutions, &db, &sol).await?;
    let all = fields::build(sol.steps(), &header, &rows, &saved, &out.main);
    let mut data = String::from("[");
    for (i, (row, a)) in rows.iter().zip(&out.answers).enumerate() {
        if i > 0 {
            data.push(',');
        }
        fields::row_json(&all, row, &mut data);
        // What went wrong comes last.
        data.pop();
        if !data.ends_with('{') {
            data.push(',');
        }
        let problem = match a.problem.as_str() {
            "" => "null".to_owned(),
            why => quote(why),
        };
        data.push_str(&format!("\"problem\":{problem}}}"));
    }
    data.push(']');
    let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let meta = Obj::new().int("rows", count).str("solutionId", &sol.row.id);
    let o = Obj::new()
        .raw("data", &data)
        .raw("fields", &fields::fields_json(&all))
        .raw("meta", &meta.end());
    Ok(Reply::json(StatusCode::OK, o.end()))
}

/// The rows of `{"rows": [{"column": value}]}`, each value as a cell; none
/// when it isn't that.
fn rows_sent(body: &[u8]) -> Option<Vec<HashMap<String, String>>> {
    let sent = match json::decode(body).ok()? {
        Json::Object(sent) => sent,
        Json::Null => return Some(Vec::new()),
        _ => return None,
    };
    // Go takes a field's name in any case.
    let rows = sent
        .into_iter()
        .rfind(|(name, _)| name.eq_ignore_ascii_case("rows"));
    let rows = match rows {
        None | Some((_, Json::Null)) => return Some(Vec::new()),
        Some((_, Json::List(rows))) => rows,
        Some(_) => return None,
    };
    rows.into_iter()
        .map(|row| match row {
            Json::Null => Some(HashMap::new()),
            Json::Object(row) => Some(row.into_iter().map(|(k, v)| (k, cell_of(v))).collect()),
            _ => None,
        })
        .collect()
}

/// A JSON value as a cell: a number as written, true or false, null as
/// empty. Go's `cellOf`.
fn cell_of(v: Json) -> String {
    match v {
        Json::Null => String::new(),
        Json::Text(s) | Json::Number(s) => s,
        v => {
            let mut out = String::new();
            v.write(&mut out);
            out
        }
    }
}

/// The start of a call's body, up to `most`; what came of it when it stops
/// short, which then fails to read as JSON.
async fn read_body(mut body: BodyReader, most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let read = async {
        while out.len() < most {
            match body.read(&mut out).await {
                Ok(n) if n > 0 => {}
                _ => break,
            }
        }
    };
    // Slower than this reads as cut short.
    let _ = kinetio::time::timeout(BODY_WAIT, read).await;
    out.truncate(most);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rows_come_as_go_reads_them() {
        let sent = br#"{"Rows":[{"id":"a","n":1.50,"yes":true,"no":null,"l":[1,"x"]},null]} left"#;
        let rows = rows_sent(sent).unwrap();
        let cell = |k: &str| rows[0][k].as_str();
        assert_eq!((cell("id"), cell("n"), cell("yes")), ("a", "1.50", "true"));
        assert_eq!((cell("no"), cell("l")), ("", "[1,\"x\"]"));
        assert_eq!((rows.len(), rows[1].len()), (2, 0));
        for none in ["{}", "null", r#"{"rows":null}"#] {
            assert_eq!(rows_sent(none.as_bytes()), Some(Vec::new()), "{none}");
        }
        for bad in [
            "",
            "[]",
            r#"{"rows":{}}"#,
            r#"{"rows":[1]}"#,
            r#"{"rows":["#,
        ] {
            assert_eq!(rows_sent(bad.as_bytes()), None, "{bad}");
        }
    }
}
