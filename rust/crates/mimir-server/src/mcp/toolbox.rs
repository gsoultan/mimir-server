// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The tools, run in the server itself as whoever asks: for MCP clients,
//! and for the app's own chat about the user's data.

use std::collections::HashMap;
use std::rc::Rc;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use kakarot::{Code, Ctx, Error};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::{Message, ROLE_USER};
use mimir_store as tables;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::{to_raw_value, RawValue};
use serde_json::Value;

use super::answers::Answer;
pub use super::rows::{Found, Scored};
use super::tools::{named, Tool};
use crate::accounts::service::valid_id;
use crate::auth::{principal, Principal, MODELS_READ};
use crate::datasets::service::Datasets;
use crate::documents::library::Library;
use crate::documents::service::api_name;
use crate::log;
use crate::models::archs::{self, Registry};
use crate::models::service::Models;
use crate::models::store as models;
use crate::predict::writing::{Start, Writing};
use crate::predict::{Asker, Asks};
use crate::text::go_quote;

/// How many values of a column are listed: the commonest; others are read
/// too.
const MAX_VALUES: usize = 30;
/// The most labels listed of a model.
const MAX_LABELS: usize = 100;
/// How many passages a question is answered from when it doesn't say, and
/// at most.
const SOURCES: usize = 5;
const MOST_SOURCES: usize = 10;

/// Why a tool has no answer.
#[derive(Debug)]
pub(super) enum Why {
    /// Its arguments are wrong, so the assistant is told why.
    Args(String),
    Failed(Error),
}

impl From<Error> for Why {
    fn from(e: Error) -> Why {
        Why::Failed(e)
    }
}

impl Why {
    /// It in words for whoever asked. What broke in the server is only
    /// logged.
    fn told(self) -> String {
        match self {
            Why::Args(why) => format!("bad arguments: {why}"),
            Why::Failed(e) if e.is(Code::INTERNAL) => {
                log::error("mcp", &[("error", e.message.into())]);
                "Something went wrong on the server.".to_owned()
            }
            Why::Failed(e) => e.message,
        }
    }
}

pub(super) type Done<T> = Result<T, Why>;

pub(super) fn bad<T>(why: impl Into<String>) -> Done<T> {
    Err(Why::Args(why.into()))
}

/// What a tool gave.
#[derive(Debug)]
pub struct Output {
    pub json: Box<RawValue>,
    /// The same with a line for each value, for assistants to read.
    pub text: String,
    /// The rows score_dataset found.
    pub found: Option<Found>,
}

impl Output {
    pub fn of(out: &impl Serialize) -> Result<Output, String> {
        let broken = |e: serde_json::Error| e.to_string();
        Ok(Output {
            json: to_raw_value(out).map_err(broken)?,
            text: serde_json::to_string_pretty(out).map_err(broken)?,
            found: None,
        })
    }
}

/// A field that may be left out or null.
pub(crate) fn or_default<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

/// A tool's arguments; those it doesn't have are refused.
fn read<T: DeserializeOwned>(args: &str) -> Done<T> {
    let args = if args == "null" { "{}" } else { args };
    serde_json::from_str(args).or_else(|e| bad(e.to_string()))
}

/// JSON values as the text a model's columns read.
pub(super) fn fields(row: HashMap<String, Value>) -> Done<HashMap<String, String>> {
    let mut out = HashMap::with_capacity(row.len());
    for (name, v) in row {
        let text = match v {
            Value::Null => String::new(),
            Value::String(s) => s,
            Value::Bool(yes) => yes.to_string(),
            Value::Number(n) if n.is_f64() => n.as_f64().unwrap_or_default().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Array(_) | Value::Object(_) => {
                return bad(format!(
                    "the value of {name} must be text, a number or true/false"
                ))
            }
        };
        out.insert(name, text);
    }
    Ok(out)
}

/// How many guesses to list, as predictions are asked for them.
pub(super) fn top_k(asked: i32) -> Done<i32> {
    if !(0..=100).contains(&asked) {
        return bad("top_k must be between 1 and 100");
    }
    Ok(asked)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Predict {
    #[serde(default, deserialize_with = "or_default")]
    model: String,
    #[serde(default, deserialize_with = "or_default")]
    fields: HashMap<String, Value>,
    #[serde(default, deserialize_with = "or_default")]
    top_k: i32,
    #[serde(default, deserialize_with = "or_default")]
    photo_base64: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default, deserialize_with = "or_default")]
    collection: String,
    #[serde(default, deserialize_with = "or_default")]
    query: String,
    #[serde(default, deserialize_with = "or_default")]
    limit: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    #[serde(default, deserialize_with = "or_default")]
    collection: String,
    #[serde(default, deserialize_with = "or_default")]
    question: String,
    #[serde(default, deserialize_with = "or_default")]
    sources: i32,
}

#[derive(Serialize)]
struct ColumnInfo {
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    values: Vec<String>,
}

#[derive(Serialize)]
struct ModelInfo {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    answers: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    columns: Vec<ColumnInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    labels: Vec<String>,
    #[serde(skip_serializing_if = "str::is_empty")]
    note: &'static str,
}

/// A table dataset.
#[derive(Serialize)]
struct DatasetInfo {
    id: String,
    name: String,
    rows: i64,
    columns: Vec<String>,
    /// The column models taught from it learn to answer.
    #[serde(skip_serializing_if = "String::is_empty")]
    answer_column: String,
}

#[derive(Serialize)]
struct CollectionInfo {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Listed {
    models: Vec<ModelInfo>,
    datasets: Vec<DatasetInfo>,
    collections: Vec<CollectionInfo>,
}

#[derive(Serialize)]
struct Passage {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<usize>,
    document: String,
    #[serde(rename = "passage")]
    number: i32,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f64>,
}

#[derive(Serialize)]
struct Passages {
    passages: Vec<Passage>,
}

#[derive(Serialize)]
struct Told {
    answer: String,
    finished: bool,
    sources: Vec<Passage>,
}

const TEXT: &str = "text";

/// What a model of this type answers with, in a word or two.
fn answers(types: &Registry, architecture: &str) -> &'static str {
    use mimir_arch::registry::output;
    let Some(a) = types.lookup(architecture) else {
        return "unavailable";
    };
    match a.answers.as_str() {
        archs::NUMBER => "number",
        output::SEVERAL => "numbers",
        archs::BOXES => "things found",
        archs::DETAILS => "details from text",
        archs::OUTLINE => "outlines in photos",
        archs::WRITTEN => TEXT,
        _ => "label",
    }
}

fn model_info(m: pb::Model, types: &Registry) -> ModelInfo {
    let answers = answers(types, &m.architecture);
    let writes = answers == TEXT;
    let column = |c: pb::Column| {
        let mut values = c.values;
        values.truncate(MAX_VALUES);
        ColumnInfo {
            name: c.name,
            kind: c.kind,
            values,
        }
    };
    let few = !writes && m.labels.len() <= MAX_LABELS;
    ModelInfo {
        id: m.id,
        name: m.name,
        description: m.description,
        answers,
        columns: m.columns.into_iter().map(column).collect(),
        labels: if few { m.labels } else { Vec::new() },
        note: if writes {
            "A language model: use it through the OpenAI-compatible API at /v1, not predict."
        } else {
            ""
        },
    }
}

fn dataset_info(d: tables::Dataset) -> DatasetInfo {
    let mut columns = d.features;
    if !d.target.is_empty() {
        columns.push(d.target.clone());
    }
    DatasetInfo {
        id: d.id,
        name: d.name,
        rows: d.rows,
        columns,
        answer_column: d.target,
    }
}

/// Whether people call `name` what `asked` says.
fn called(name: &str, asked: &str) -> bool {
    name.to_lowercase() == asked.to_lowercase() || api_name(name) == api_name(asked)
}

/// What the tools ask, on one core.
pub struct Toolbox {
    pub(super) asks: Rc<Asks>,
    library: Rc<Library>,
    models: Models,
    pub(super) datasets: Datasets,
}

impl Toolbox {
    pub fn new(
        asks: Rc<Asks>,
        library: Rc<Library>,
        models: Models,
        datasets: Datasets,
    ) -> Rc<Toolbox> {
        Rc::new(Toolbox {
            asks,
            library,
            models,
            datasets,
        })
    }

    /// Runs the tool `name` on `args` as whoever asks in `ctx`, and gives
    /// its answer, or why it failed in words; a failure is an answer too, so
    /// the caller can read it and try again. `None` when there's no such
    /// tool.
    pub async fn call(&self, ctx: &Ctx, name: &str, args: &str) -> Option<Result<Output, String>> {
        let tool = named(name)?.tool;
        let Some(p) = principal(ctx) else {
            return Some(Err("Sign in to use the tools.".to_owned()));
        };
        let done = self.run(ctx, p, tool, args).await;
        Some(done.map_err(Why::told).and_then(|made| made))
    }

    async fn run(
        &self,
        ctx: &Ctx,
        p: &Principal,
        tool: Tool,
        args: &str,
    ) -> Done<Result<Output, String>> {
        Ok(match tool {
            Tool::ListModels => {
                read::<Nothing>(args)?;
                Output::of(&self.list(p).await?)
            }
            Tool::Predict => Output::of(&self.predict(ctx, p, read(args)?).await?),
            Tool::ScoreTable => Output::of(&self.score_table(ctx, p, read(args)?).await?),
            Tool::ScoreDataset => {
                let found = self.score_dataset(ctx, p, read(args)?).await?;
                Output::of(&found).map(|out| Output {
                    found: Some(found),
                    ..out
                })
            }
            Tool::SearchDocuments => Output::of(&self.search(ctx, p, read(args)?).await?),
            Tool::AskDocuments => Output::of(&self.ask(ctx, p, read(args)?).await?),
        })
    }

    async fn list(&self, p: &Principal) -> Done<Listed> {
        if !p.can(MODELS_READ) {
            let msg = "This key may not list models.";
            return Err(Error::new(Code::FORBIDDEN, msg).into());
        }
        let (mut models, types) = self.models.listed(p).await?;
        models.retain(|m| m.status == pb::ModelStatus::Ready);
        let models = models.into_iter().map(|m| model_info(m, &types)).collect();
        let datasets = self.datasets.tables(p).await?;
        let collections = self.library.collections(p).await?;
        let collection = |c: tables::Collection| CollectionInfo {
            id: c.id,
            name: c.name,
        };
        Ok(Listed {
            models,
            datasets: datasets.into_iter().map(dataset_info).collect(),
            collections: collections.into_iter().map(collection).collect(),
        })
    }

    /// The model a name or id stands for, among those the caller may use.
    pub(super) async fn model(&self, p: &Principal, asked: &str) -> Done<String> {
        let asked = asked.trim();
        if asked.is_empty() {
            return bad("name the model");
        }
        if valid_id(asked) {
            return Ok(asked.to_owned());
        }
        let mut all = models::models(&self.models.db().await?, p.team()).await?;
        all.retain(|m| p.access.allows(&m.id) && called(&m.name, asked));
        match (all.pop(), all.is_empty()) {
            (Some(m), true) => Ok(m.id),
            (Some(_), false) => bad(format!(
                "several models are called {asked}; send the model's id instead"
            )),
            (None, _) => Err(missing("model", asked)),
        }
    }

    /// The table dataset a name or id stands for.
    pub(super) async fn dataset(&self, p: &Principal, asked: &str) -> Done<String> {
        let asked = asked.trim();
        if asked.is_empty() {
            return bad("name a dataset");
        }
        let all = self.datasets.tables(p).await?;
        let is =
            |d: &tables::Dataset| d.id == asked || d.name.to_lowercase() == asked.to_lowercase();
        match all.into_iter().find(is) {
            Some(d) => Ok(d.id),
            None => bad(format!(
                "there's no table dataset called {}; list_models lists them",
                go_quote(asked)
            )),
        }
    }

    /// The collection a name or id stands for, among those the caller may
    /// use.
    async fn collection(&self, p: &Principal, asked: &str) -> Done<tables::Collection> {
        let asked = asked.trim();
        if asked.is_empty() {
            return bad("name the collection");
        }
        let mut all = self.library.collections(p).await?;
        all.retain(|c| c.id == asked || called(&c.name, asked));
        match (all.pop(), all.is_empty()) {
            (Some(c), true) => Ok(c),
            (Some(_), false) => bad(format!(
                "several collections are called {asked}; send its id instead"
            )),
            (None, _) => Err(missing("collection", asked)),
        }
    }

    async fn predict(&self, ctx: &Ctx, p: &Principal, asked: Predict) -> Done<Answer> {
        let top_k = top_k(asked.top_k)?;
        let model_id = self.model(p, &asked.model).await?;
        let fields = fields(asked.fields)?;
        let Ok(photo) = BASE64_STANDARD.decode(&asked.photo_base64) else {
            return bad("photo_base64 isn't valid base64");
        };
        let req = pb::PredictRequest {
            model_id,
            fields,
            top_k,
            photo,
            ..pb::PredictRequest::default()
        };
        Ok(self.asks.predict(ctx.clone(), req).await?.into())
    }

    async fn search(&self, ctx: &Ctx, p: &Principal, asked: Search) -> Done<Passages> {
        let req = pb::SearchRequest {
            collection_id: self.collection(p, &asked.collection).await?.id,
            query: asked.query,
            limit: asked.limit,
            ..pb::SearchRequest::default()
        };
        let found = self.library.search(ctx.clone(), req).await?;
        let passage = |p: pb::Passage| Passage {
            source: None,
            document: p.document_name,
            number: p.number,
            text: p.text,
            score: (p.score != 0.0).then_some(p.score),
        };
        Ok(Passages {
            passages: found.passages.into_iter().map(passage).collect(),
        })
    }

    async fn ask(&self, ctx: &Ctx, p: &Principal, asked: Question) -> Done<Told> {
        if asked.question.trim().is_empty() {
            return bad("write the question");
        }
        let n = match usize::try_from(asked.sources) {
            Ok(0) => SOURCES,
            Ok(n) if n <= MOST_SOURCES => n,
            _ => return bad("sources must be between 1 and 10"),
        };
        let c = self.collection(p, &asked.collection).await?;
        let chat = vec![Message::new(ROLE_USER, asked.question)];
        let g = self.library.ground(ctx, p, c, chat, "", n).await?;
        let w = Writing {
            start: Start::Chat(Vec::new()),
            max_tokens: g.model.row.max_tokens,
            temperature: g.model.row.temperature,
            seed: 0,
            stop: Vec::new(),
            json: None,
        };
        let by = Asker::Caller(ctx, p);
        let (written, used) = self.library.write_grounded(by, &g, w).await?;
        let sources = g.sources.into_iter().take(used).enumerate();
        let source = |(i, p): (usize, pb::Passage)| Passage {
            source: Some(i + 1),
            document: p.document_name,
            number: p.number,
            text: p.text,
            score: None,
        };
        Ok(Told {
            answer: written.text.text.trim().to_owned(),
            finished: written.text.finished,
            sources: sources.map(source).collect(),
        })
    }
}

fn missing(what: &str, asked: &str) -> Why {
    let msg =
        format!("There's no {what} called {asked} that this key may use; list_models lists them.");
    Error::new(Code::NOT_FOUND, msg).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_as_people_write_them() {
        let row: HashMap<String, Value> = serde_json::from_str(
            r#"{"a": 1234567, "b": 2.0, "c": 0.1, "d": true, "e": null, "f": " x "}"#,
        )
        .unwrap();
        let read = fields(row).unwrap();
        for (name, want) in [
            ("a", "1234567"),
            ("b", "2"),
            ("c", "0.1"),
            ("d", "true"),
            ("e", ""),
            ("f", " x "),
        ] {
            assert_eq!(read[name], want, "{name}");
        }
        let list = HashMap::from([("a".to_owned(), Value::Array(Vec::new()))]);
        let why = fields(list).unwrap_err().told();
        assert!(why.ends_with("the value of a must be text, a number or true/false"));
    }

    #[test]
    fn arguments_a_tool_doesn_t_have_are_refused() {
        let why = read::<Predict>(r#"{"model":"Fruit","colour":"red"}"#);
        let why = why.err().unwrap().told();
        assert!(
            why.starts_with("bad arguments: unknown field `colour`"),
            "{why}"
        );
        assert!(read::<Nothing>("null").is_ok());
        let some: Predict = read(r#"{"model":null,"top_k":null}"#).unwrap();
        assert_eq!((some.model.as_str(), some.top_k), ("", 0));
    }
}
