// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls answered at once: the models an app may use, embeddings of
//! texts, and passages put in order.

use base64::Engine as _;
use chrono::{DateTime, Utc};
use kinetio_http::StatusCode;
use mimir_runtime::Purpose;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};

use super::{parse, Answered, Caller, OpenAi, Refused};
use crate::documents::service::api_name;
use crate::downloads::reply::Reply;
use crate::files;
use crate::settings::gojson::{quote, Obj};

#[derive(Deserialize)]
struct EmbeddingRequest {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    input: Option<Box<RawValue>>,
    #[serde(default)]
    encoding_format: Option<String>,
    #[serde(default)]
    dimensions: Option<i64>,
}

#[derive(Deserialize)]
struct RerankRequest {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    documents: Option<Vec<Value>>,
    #[serde(default)]
    top_n: Option<i64>,
    #[serde(default)]
    return_documents: Option<bool>,
}

/// A string, or each of a list of them.
pub(super) fn one_or_many(raw: &str) -> Option<Vec<String>> {
    if let Ok(one) = serde_json::from_str::<String>(raw) {
        return Some(vec![one]);
    }
    serde_json::from_str(raw).ok()
}

/// A document to score: a string, or an object with a text.
fn text_of(document: Value) -> Option<String> {
    match document {
        Value::String(s) => Some(s),
        Value::Null => Some(String::new()),
        Value::Object(mut m) => match m.remove("text") {
            Some(Value::String(s)) => Some(s),
            Some(Value::Null) | None => Some(String::new()),
            Some(_) => None,
        },
        _ => None,
    }
}

fn model(name: &str, made: DateTime<Utc>, owner: &str) -> String {
    Obj::new()
        .str("id", &api_name(name))
        .str("object", "model")
        .int("created", made.timestamp())
        .str("owned_by", owner)
        .end()
}

/// Embeddings as the answer writes them.
fn written(vectors: &[Vec<f32>], base64: bool) -> String {
    let mut out = String::from("[");
    for (i, v) in vectors.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"embedding\":");
        if base64 {
            out.push_str(&quote(&encoded(v)));
        } else {
            // Numbers never fail to be written.
            out.push_str(&serde_json::to_string(v).unwrap_or_default());
        }
        out.push_str(&format!(",\"index\":{i},\"object\":\"embedding\"}}"));
    }
    out.push(']');
    out
}

/// Numbers as OpenAI's base64 encoding writes them: little-endian 32-bit
/// floats, in standard base64.
fn encoded(v: &[f32]) -> String {
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl OpenAi {
    pub(super) async fn models(&self, by: &Caller) -> Answered {
        let mut data = Vec::new();
        for m in self.asks.language_models(&by.p).await? {
            data.push(model(&m.name, m.create_time, "mimir"));
        }
        // Embedding models and re-rankers answer /v1/embeddings and
        // /v1/rerank.
        for m in self.asks.search_models(&by.p).await? {
            data.push(model(&m.name, m.create_time, "mimir"));
        }
        // Collections answer chats from their documents, under their own
        // names; a language model of the same name comes first.
        for c in self.library.collections(&by.p).await? {
            data.push(model(&c.name, c.create_time, "mimir-documents"));
        }
        let all = Obj::new()
            .str("object", "list")
            .raw("data", &format!("[{}]", data.join(",")));
        Ok(Reply::json(StatusCode::OK, all.end()))
    }

    /// Answers /v1/embeddings: an embedding of each input text, of length
    /// 1, from an embedding model, or from the mean of a language model's
    /// last hidden states. Texts go to an embedding model as they are: an
    /// app adds the prompts the model wants, such as E5's "query: ".
    pub(super) async fn embeddings(&self, by: &Caller, sent: &str) -> Answered {
        let req: EmbeddingRequest = parse(sent)?;
        let input = req.input.as_deref().map_or("null", RawValue::get);
        let Some(texts) = one_or_many(input) else {
            return Err(Refused::invalid(
                "input must be a string or a list of strings; lists of tokens aren't taken.",
            ));
        };
        let base64 = match req.encoding_format.as_deref().unwrap_or("") {
            "" | "float" => false,
            "base64" => true,
            other => {
                return Err(Refused::invalid(format!(
                    "encoding_format is float or base64, not {}.",
                    quote(other)
                )))
            }
        };
        let name = req.model.unwrap_or_default();
        let m = self.asks.embedding_model(&by.p, &name).await?;
        let made = self.asks.embed(by.asker(), &m, texts, Purpose::AsIs);
        let made = made.await?;
        let size = made.vectors.first().map_or(0, Vec::len);
        let wanted = req.dimensions.map(usize::try_from);
        if wanted.is_some_and(|d| d != Ok(size)) {
            return Err(Refused::invalid(format!(
                "{} makes embeddings of {size} dimensions; leave dimensions out or send {size}.",
                m.row.name
            )));
        }
        let (vectors, tokens) = (made.vectors, made.tokens);
        let data = files::work(vectors.len() * size * 8, move || written(&vectors, base64)).await;
        let usage = json!({"prompt_tokens": tokens, "total_tokens": tokens});
        let out = Obj::new()
            .raw("data", &data)
            .str("model", &api_name(&m.row.name))
            .str("object", "list")
            .raw("usage", &usage.to_string());
        Ok(Reply::json(StatusCode::OK, out.end()))
    }

    /// Answers /v1/rerank, as Cohere's, Jina's and vLLM's do: a re-ranker's
    /// score of how well each document answers the query, from 0 to 1, best
    /// first.
    pub(super) async fn rerank(&self, by: &Caller, sent: &str) -> Answered {
        let req: RerankRequest = parse(sent)?;
        let docs = req.documents.unwrap_or_default();
        let Some(docs) = docs.into_iter().map(text_of).collect::<Option<Vec<_>>>() else {
            return Err(Refused::invalid(
                "documents must be a list of strings, or of objects with a text.",
            ));
        };
        if req.top_n.is_some_and(|n| n < 1) {
            return Err(Refused::invalid("top_n must be at least 1."));
        }
        let name = req.model.unwrap_or_default();
        let m = self.asks.rerank_model(&by.p, &name).await?;
        let query = req.query.unwrap_or_default();
        let ranked = self.asks.rank(by.asker(), &m, &query, docs.clone());
        let mut best: Vec<(usize, f64)> = ranked.await?.into_iter().enumerate().collect();
        best.sort_by(|a, b| b.1.total_cmp(&a.1));
        if let Some(n) = req.top_n.and_then(|n| usize::try_from(n).ok()) {
            best.truncate(n);
        }
        let shown = req.return_documents.unwrap_or(true);
        let results = best.into_iter().map(|(i, score)| {
            let mut one = json!({"index": i, "relevance_score": score});
            if let (true, Some(text), Some(o)) = (shown, docs.get(i), one.as_object_mut()) {
                o.insert("document".to_owned(), json!({"text": text}));
            }
            one
        });
        let results: Vec<Value> = results.collect();
        let out = json!({"object": "list", "model": api_name(&m.row.name), "results": results});
        Ok(Reply::json(StatusCode::OK, out.to_string()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_are_short_numbers_or_base64() {
        let v = vec![vec![0.1f32, -2.0], vec![1e-7, 3.0]];
        let out: Value = serde_json::from_str(&written(&v, false)).unwrap();
        assert_eq!(out[1]["index"], 1);
        assert!(written(&v, false).contains("{\"embedding\":[0.1,-2.0],\"index\":0"));
        let out: Value = serde_json::from_str(&written(&v, true)).unwrap();
        assert_eq!(out[0]["embedding"], "zczMPQAAAMA=");
    }

    #[test]
    fn inputs_and_documents_as_go_reads_them() {
        assert_eq!(one_or_many("\"a\""), Some(vec!["a".to_owned()]));
        assert_eq!(one_or_many("[\"a\",\"b\"]").unwrap().len(), 2);
        assert_eq!(one_or_many("[]"), Some(Vec::new()));
        assert_eq!(one_or_many("[[1,2]]"), None);
        assert_eq!(text_of(json!({"text": "a", "id": 3})).as_deref(), Some("a"));
        assert_eq!(text_of(json!("b")).as_deref(), Some("b"));
        assert_eq!(text_of(json!({"id": 3})).as_deref(), Some(""));
        assert_eq!(text_of(json!(3)), None);
        assert_eq!(text_of(json!({"text": 3})), None);
    }
}
