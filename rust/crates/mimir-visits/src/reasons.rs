// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Why a customer is worth a visit, worded in a language: Go's
//! `forecast.ReasonPart` and `forecast.Word`. A reason is kept as parts,
//! each a code and the values its wording needs; the wording of each code
//! is the Go server's own internal/forecast/reasons/<language>.json, built
//! in from its place in the Go tree (the web app reads the same files).

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

/// One sentence or phrase of a reason. Go's `forecast.ReasonPart`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub code: String,
    pub values: HashMap<String, String>,
    pub parts: HashMap<String, Part>,
    pub items: Vec<Part>,
}

/// The language every code has wording in.
pub const ENGLISH: &str = "en";

const EN: &str = include_str!("reasons/en.json");
const ID: &str = include_str!("reasons/id.json");

type Catalog = HashMap<String, String>;

fn catalogs() -> &'static HashMap<&'static str, Catalog> {
    static ALL: OnceLock<HashMap<&'static str, Catalog>> = OnceLock::new();
    ALL.get_or_init(|| {
        let read = |s: &str| -> Catalog {
            let v: Value = serde_json::from_str(s).unwrap_or_default();
            v.as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|w| (k.clone(), w.to_owned())))
                        .collect()
                })
                .unwrap_or_default()
        };
        HashMap::from([(ENGLISH, read(EN)), ("id", read(ID))])
    })
}

/// Go's `forecast.Language`: lang when reasons have wording in it ("id",
/// "id-ID", "ID"), else English.
pub fn language(lang: &str) -> &'static str {
    let lang = lang.trim().to_lowercase();
    let all = catalogs();
    if let Some((k, _)) = all.get_key_value(lang.as_str()) {
        return k;
    }
    if let Some((base, _)) = lang.split_once('-') {
        if let Some((k, _)) = all.get_key_value(base) {
            return k;
        }
    }
    ENGLISH
}

/// Go's `wording`: the singular form when one is asked for and there is
/// one, then the usual form, then English's.
fn wording(lang: &str, code: &str, one: bool) -> &'static str {
    let all = catalogs();
    for l in [lang, ENGLISH] {
        let Some(c) = all.get(l) else { continue };
        if one {
            if let Some(w) = c.get(&format!("{code}.one")) {
                return w;
            }
        }
        if let Some(w) = c.get(code) {
            return w;
        }
    }
    ""
}

impl Part {
    /// Go's `ReasonPart.Word`: the part worded in lang.
    pub fn word(&self, lang: &str) -> String {
        let lang = language(lang);
        let one = self.values.get("n").is_some_and(|n| n == "1");
        let mut w = wording(lang, &self.code, one);
        if w.is_empty() {
            return String::new();
        }
        let mut b = String::new();
        loop {
            let Some(i) = w.find('{') else {
                b.push_str(w);
                break;
            };
            let Some(j) = w.get(i..).and_then(|r| r.find('}')) else {
                b.push_str(w);
                break;
            };
            b.push_str(w.get(..i).unwrap_or(""));
            let name = w.get(i + 1..i + j).unwrap_or("");
            if name == "items" {
                let words: Vec<String> = self.items.iter().map(|it| it.word(lang)).collect();
                b.push_str(&words.join(wording(lang, "list.sep", false)));
            } else if let Some(q) = self.parts.get(name) {
                b.push_str(&q.word(lang));
            } else {
                b.push_str(self.values.get(name).map_or("", String::as_str));
            }
            w = w.get(i + j + 1..).unwrap_or("");
        }
        b
    }

    /// Go's `With`: the part holding phrase `q` by `name`.
    pub fn with(mut self, name: &str, q: Part) -> Part {
        self.parts.insert(name.to_owned(), q);
        self
    }

    /// The part as Go keeps it in JSON.
    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("code".into(), self.code.as_str().into());
        if !self.values.is_empty() {
            let values = self.values.iter();
            let values = values.map(|(k, v)| (k.clone(), v.as_str().into()));
            m.insert("values".into(), Value::Object(values.collect()));
        }
        if !self.parts.is_empty() {
            let parts = self.parts.iter().map(|(k, p)| (k.clone(), p.to_json()));
            m.insert("parts".into(), Value::Object(parts.collect()));
        }
        if !self.items.is_empty() {
            let items = self.items.iter().map(Part::to_json);
            m.insert("items".into(), items.collect());
        }
        Value::Object(m)
    }

    /// A part as Go keeps it in JSON: code, values, parts and items.
    pub fn from_json(v: &Value) -> Part {
        Part {
            code: v["code"].as_str().unwrap_or("").to_owned(),
            values: v["values"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default(),
            parts: v["parts"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.clone(), Part::from_json(v)))
                        .collect()
                })
                .unwrap_or_default(),
            items: parts_from_json(&v["items"]),
        }
    }
}

/// A list of parts as Go keeps it in JSON.
pub fn parts_from_json(v: &Value) -> Vec<Part> {
    v.as_array()
        .map(|a| a.iter().map(Part::from_json).collect())
        .unwrap_or_default()
}

/// Go's `forecast.Word`: the parts worded in lang, one sentence after
/// another.
pub fn word(lang: &str, parts: &[Part]) -> String {
    let lang = language(lang);
    let words: Vec<String> = parts
        .iter()
        .map(|p| p.word(lang))
        .filter(|s| !s.is_empty())
        .collect();
    words.join(wording(lang, "sentence.sep", false))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn part(code: &str, kv: &[(&str, &str)]) -> Part {
        Part {
            code: code.into(),
            values: kv.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
            ..Part::default()
        }
    }

    #[test]
    fn every_language_file_is_read() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/reasons");
        let mut langs: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .trim_end_matches(".json")
                    .to_owned()
            })
            .collect();
        langs.sort();
        assert_eq!(langs, vec!["en", "id"]);
    }

    /// The names in braces of a text, once each.
    fn placeholders(text: &str) -> BTreeSet<&str> {
        let named =
            |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        text.split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}'))
            .map(|(name, _)| name)
            .filter(|name| named(name))
            .collect()
    }

    /// Every language words only codes English has, with the same
    /// placeholders, and the web app carries the same wordings.
    #[test]
    fn catalogs_agree() {
        let all = catalogs();
        let english = &all[ENGLISH];
        for (lang, words) in all {
            for (code, text) in words {
                let base = english
                    .get(code)
                    .unwrap_or_else(|| panic!("{lang}: {code}"));
                assert_eq!(placeholders(text), placeholders(base), "{lang}: {code}");
            }
            let web = format!(
                "{}/../../../web/src/i18n/reasons/{lang}.json",
                env!("CARGO_MANIFEST_DIR")
            );
            let web: Catalog =
                serde_json::from_str(&std::fs::read_to_string(web).unwrap()).unwrap();
            assert_eq!(&web, words, "{lang}");
        }
    }

    #[test]
    fn picks_languages_as_go_does() {
        assert_eq!(language("id"), "id");
        assert_eq!(language(" ID-id "), "id");
        assert_eq!(language("fr"), "en");
        assert_eq!(language(""), "en");
    }

    #[test]
    fn words_reasons_as_go_does() {
        let s = part("season", &[("n", "1")]);
        assert_eq!(
            s.word("en"),
            "Season: last year they ordered once in these weeks."
        );
        let s = part("season", &[("n", "3")]);
        assert_eq!(
            s.word("en"),
            "Season: last year they ordered 3 times in these weeks."
        );
        let d = part("dropping", &[("pct", "40")]);
        let both = word("en", &[d.clone(), part("no_such_code", &[]), s]);
        assert_eq!(
            both,
            "Orders down 40% on the 3 months before. Season: last year they ordered 3 times in these weeks."
        );
        // Indonesian has its own words; a missing value reads as nothing.
        assert!(!d.word("id").is_empty());
        assert_ne!(d.word("id"), d.word("en"));
        assert_eq!(
            part("dropping", &[]).word("en"),
            "Orders down % on the 3 months before."
        );
    }
}
