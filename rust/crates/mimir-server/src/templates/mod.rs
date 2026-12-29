// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Templates: internal/templates' catalog and the templates teams make
//! (internal/api's usertemplates.go).
//!
//! The catalog is the Go server's own `catalog.json`, read from its place
//! in the Go tree until the switch, so the two servers list the same ones.

mod draft;
pub mod example;
pub(crate) mod flate;
pub(crate) mod jpeg;
pub mod service;
pub mod store;
pub(crate) mod zip;

use std::sync::OnceLock;

use serde_json::{Map, Value};

/// The category of the templates a team makes.
pub const TEAM_CATEGORY: &str = "team";

/// What a template's answer is.
pub const YES_NO: &str = "yes_no";
pub const GROUP: &str = "group";
pub const NUMBER: &str = "number";

/// What a template's data is.
pub const TABLE: &str = "table";
pub const TEXT: &str = "text";
pub const PHOTOS: &str = "photos";
pub const PHOTO_TABLE: &str = "photo_table";

/// A heading the catalog's templates are grouped under.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Category {
    pub id: String,
    pub label: String,
    pub blurb: String,
    pub icon: String,
}

/// One column of a template's table; the last is the answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub meaning: String,
    pub examples: Vec<String>,
    pub optional: bool,
}

/// One folder of a photo template.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub name: String,
    pub meaning: String,
    pub count: i64,
}

/// A template, as Go's `templates.Template` holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template {
    pub id: String,
    pub category: String,
    pub kind: String,
    pub data: String,
    pub name: String,
    pub question: String,
    pub predicts: String,
    pub row_means: String,
    pub source: String,
    pub source_short: String,
    pub rows_min: i64,
    pub rows_good: i64,
    pub rows_great: i64,
    pub balance: String,
    pub table: String,
    pub tips: Vec<String>,
    pub columns: Vec<Column>,
    pub folders: Vec<Folder>,
    pub arch: String,
    pub also: Vec<String>,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn n(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or_default()
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn list<T>(v: &Value, k: &str, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().map(f).collect())
        .unwrap_or_default()
}

/// A list as Go's encoding/json writes a slice: `null` when it is nil.
fn nullable(v: Vec<Value>) -> Value {
    if v.is_empty() {
        Value::Null
    } else {
        Value::Array(v)
    }
}

impl Template {
    /// Reads one as Go's encoding/json does: what is missing stays empty.
    pub fn from_json(v: &Value) -> Template {
        Template {
            id: s(v, "id"),
            category: s(v, "category"),
            kind: s(v, "kind"),
            data: s(v, "data"),
            name: s(v, "name"),
            question: s(v, "question"),
            predicts: s(v, "predicts"),
            row_means: s(v, "row_means"),
            source: s(v, "source"),
            source_short: s(v, "source_short"),
            rows_min: n(v, "rows_min"),
            rows_good: n(v, "rows_good"),
            rows_great: n(v, "rows_great"),
            balance: s(v, "balance"),
            table: s(v, "table"),
            tips: strings(v, "tips"),
            columns: list(v, "columns", |c| Column {
                name: s(c, "name"),
                kind: s(c, "kind"),
                meaning: s(c, "meaning"),
                examples: strings(c, "examples"),
                optional: c.get("optional").and_then(Value::as_bool).unwrap_or(false),
            }),
            folders: list(v, "folders", |f| Folder {
                name: s(f, "name"),
                meaning: s(f, "meaning"),
                count: n(f, "count"),
            }),
            arch: s(v, "architecture"),
            also: strings(v, "also"),
        }
    }

    /// Writes one as Go's `json.Marshal` does, for a team's template body.
    pub fn to_json(&self) -> Value {
        let strs = |v: &[String]| v.iter().map(|x| Value::String(x.clone())).collect();
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_owned(), v);
        };
        put("id", self.id.clone().into());
        put("category", self.category.clone().into());
        put("kind", self.kind.clone().into());
        put("data", self.data.clone().into());
        put("name", self.name.clone().into());
        put("question", self.question.clone().into());
        put("predicts", self.predicts.clone().into());
        put("row_means", self.row_means.clone().into());
        put("source", self.source.clone().into());
        put("source_short", self.source_short.clone().into());
        put("rows_min", self.rows_min.into());
        put("rows_good", self.rows_good.into());
        put("rows_great", self.rows_great.into());
        put("balance", self.balance.clone().into());
        put("table", self.table.clone().into());
        put("tips", nullable(strs(&self.tips)));
        put(
            "columns",
            nullable(
                self.columns
                    .iter()
                    .map(|c| {
                        let mut o = Map::new();
                        o.insert("name".into(), c.name.clone().into());
                        o.insert("kind".into(), c.kind.clone().into());
                        o.insert("meaning".into(), c.meaning.clone().into());
                        o.insert("examples".into(), nullable(strs(&c.examples)));
                        if c.optional {
                            o.insert("optional".into(), true.into());
                        }
                        Value::Object(o)
                    })
                    .collect(),
            ),
        );
        put(
            "folders",
            nullable(
                self.folders
                    .iter()
                    .map(|f| {
                        let mut o = Map::new();
                        o.insert("name".into(), f.name.clone().into());
                        o.insert("meaning".into(), f.meaning.clone().into());
                        o.insert("count".into(), f.count.into());
                        Value::Object(o)
                    })
                    .collect(),
            ),
        );
        put("architecture", self.arch.clone().into());
        if !self.also.is_empty() {
            put("also", Value::Array(strs(&self.also)));
        }
        Value::Object(m)
    }

    /// The columns the model reads: all but the answer.
    pub fn inputs(&self) -> &[Column] {
        match self.columns.split_last() {
            Some((_, rest)) => rest,
            None => &[],
        }
    }

    /// The model kind the template trains. Go's `Template.Architecture`.
    pub fn architecture(&self) -> &str {
        if !self.arch.is_empty() {
            &self.arch
        } else if self.data == PHOTOS {
            "photo-cnn"
        } else if self.data == PHOTO_TABLE {
            "photo-table"
        } else if self.kind == NUMBER {
            "number-boost"
        } else if self.inputs().iter().any(|c| c.kind == "text") {
            "text-mlp"
        } else {
            "table-boost"
        }
    }

    /// A query that pulls the template's columns. Go's `Template.Query`.
    pub fn query(&self) -> String {
        if self.columns.is_empty() || self.table.is_empty() {
            return String::new();
        }
        let mut b = String::from("SELECT\n");
        for (i, c) in self.columns.iter().enumerate() {
            b.push_str("  ");
            b.push_str(&c.name);
            if i < self.columns.len() - 1 {
                b.push(',');
            }
            b.push('\n');
        }
        let per = self
            .row_means
            .strip_prefix("One ")
            .unwrap_or(&self.row_means);
        let per = per.strip_suffix('.').unwrap_or(per);
        b.push_str(&format!(
            "FROM {}\n-- one row per {}\nLIMIT 100000;",
            self.table,
            lower(per)
        ));
        b
    }
}

/// Lower case letter by letter, as Go's `strings.ToLower`.
fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// A name's letters and digits in lower case, for matching column names.
/// Go's `templates.Key`.
pub fn key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphabetic() || c.is_numeric())
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

struct Catalog {
    categories: Vec<Category>,
    templates: Vec<Template>,
}

const CATALOG_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../internal/templates/catalog.json"
));

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        // The file is built in and checked by a test, so it always reads.
        let v: Value = serde_json::from_str(CATALOG_JSON).unwrap_or(Value::Null);
        Catalog {
            categories: list(&v, "categories", |c| Category {
                id: s(c, "id"),
                label: s(c, "label"),
                blurb: s(c, "blurb"),
                icon: s(c, "icon"),
            }),
            templates: list(&v, "templates", Template::from_json),
        }
    })
}

/// The catalog's categories and templates, in its order.
pub fn all() -> (&'static [Category], &'static [Template]) {
    let c = catalog();
    (&c.categories, &c.templates)
}

/// A template from the catalog.
pub fn get(id: &str) -> Option<&'static Template> {
    catalog().templates.iter().find(|t| t.id == id)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn catalog_reads() {
        let v: Value = serde_json::from_str(CATALOG_JSON).unwrap();
        let (cats, tpls) = all();
        assert_eq!(cats.len(), v["categories"].as_array().unwrap().len());
        assert_eq!(tpls.len(), v["templates"].as_array().unwrap().len());
        assert!(!tpls.is_empty());
        let first = &tpls[0];
        assert_eq!(get(&first.id), Some(first));
        assert!(get("no-such-template").is_none());
    }

    #[test]
    fn keys_like_go() {
        assert_eq!(key("Monthly Spend ($)"), "monthlyspend");
        assert_eq!(key("Çağrı_2"), "çağrı2");
        assert_eq!(key("--"), "");
    }

    #[test]
    fn bodies_round_trip() {
        for t in all().1 {
            assert_eq!(&Template::from_json(&t.to_json()), t);
        }
    }
}
