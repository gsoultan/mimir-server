// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A parsed table checked as Go's package templates checks one
//! (`CheckTable`, `suggest`, `Match`, `Hints`), against a template when
//! there is one: what each column holds, what to fix and what else the
//! data can answer.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use mimir_api::mimir::v1 as pb;
use regex::Regex;

use super::pictures;
use super::schema::{self, go_lower};
use super::service::sample;
use super::table::{read_table, Table};
use crate::templates::{self, Template};
use crate::text::go_quote;

pub(super) const BAD: &str = "bad";
pub(super) const WARN: &str = "warn";
pub(crate) const INFO: &str = "info";

pub const MAX_MISSING_PHOTOS: usize = 1000;

/// Go's `Ranked` template kind.
const RANKED: &str = "ranked";

/// The model types that read only the columns their template names.
const CELLS_ONLY: [&str; 3] = ["recommend", "recommend-nearby", "forecast"];

/// The built-in model types whose learner reads a table's cells itself, as
/// testdata/check.json has Go list them.
pub const CELLS_LEARNERS: [&str; 24] = [
    "best-action",
    "discount-response",
    "few-answers",
    "find-duplicates",
    "find-groups",
    "forecast",
    "goes-together",
    "look-alike",
    "map-rows",
    "multi-label",
    "number-range",
    "odd-one",
    "odd-one-local",
    "plan-ahead",
    "pull-details",
    "put-in-order",
    "rating-scale",
    "recommend",
    "recommend-nearby",
    "several-numbers",
    "text-topics",
    "time-to-event",
    "unusual-days",
    "who-to-target",
];

/// Each template column paired with a column of the header, given pairs first,
/// then by name.
pub fn match_columns(
    t: &Template,
    header: &[String],
    given: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    for c in &t.columns {
        if let Some(h) = given.get(&c.name) {
            if header.contains(h) && !used.contains(h) {
                out.insert(c.name.clone(), h.clone());
                used.insert(h.clone());
            }
        }
    }
    for c in &t.columns {
        if out.contains_key(&c.name) {
            continue;
        }
        let k = templates::key(&c.name);
        if let Some(h) = header
            .iter()
            .find(|h| !used.contains(*h) && templates::key(h) == k)
        {
            out.insert(c.name.clone(), h.clone());
            used.insert(h.clone());
        }
    }
    out
}

/// The kinds the template gives matched columns.
pub fn hints(t: &Template, m: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for c in t.inputs() {
        if let Some(h) = m.get(&c.name) {
            out.insert(h.clone(), c.kind.clone());
        }
    }
    out
}

fn answer_of(t: &Template) -> templates::Column {
    t.columns.last().cloned().unwrap_or_default()
}

/// A check being made.
pub(super) struct Check(pub(super) pb::DataCheck);

impl Check {
    pub(super) fn note(&mut self, level: &str, title: impl Into<String>, body: impl Into<String>) {
        self.0.notes.push(pb::CheckNote {
            level: level.into(),
            title: title.into(),
            body: body.into(),
        });
    }

    /// The notes worst first, and the verdict.
    pub(super) fn finish(mut self) -> pb::DataCheck {
        let rank = |l: &str| match l {
            BAD => 0,
            WARN => 1,
            INFO => 2,
            _ => 0,
        };
        self.0.notes.sort_by_key(|n| rank(&n.level));
        self.0.verdict = match self.0.notes.first().map(|n| n.level.as_str()) {
            Some(BAD) => "bad",
            Some(WARN) => "warn",
            _ => "good",
        }
        .into();
        self.0
    }
}

pub(super) fn plural(n: i64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn kind_word(k: &str) -> &str {
    match k {
        schema::NUMBER => "numbers",
        schema::CATEGORY => "categories",
        schema::YES_NO => "yes or no",
        schema::TEXT => "free text",
        schema::PHOTO => "photo names",
        k => k,
    }
}

/// 12,000.
fn thousands(n: i64) -> String {
    let s = n.to_string();
    let b = s.as_bytes();
    let mut out = String::new();
    let start = usize::from(b.first() == Some(&b'-'));
    for (i, c) in s.char_indices() {
        let left = b.len() - i;
        if i > start && left.is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(super) fn balance(t: Option<&Template>) -> String {
    match t {
        Some(t) if !t.balance.is_empty() => format!(" {}", t.balance),
        _ => String::new(),
    }
}

static ID_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    // RE2's \s is ASCII space only.
    Regex::new(r"(^|[_\t\n\f\r -])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\t\n\f\r -]|^(id|uuid|guid)$")
        .ok()
});

/// How many words a cell of text has on average when these say something,
/// rather than name what the row is about.
const SAYS: f64 = 3.0;

/// How much of a number column a number answer may say before it is asked
/// whether the column is known in time.
const CLOSE: f64 = 0.95;

/// A checked column that looks like an ID: each row has another.
pub fn is_id(cc: &pb::ColumnCheck, rows: i64) -> bool {
    let filled = rows - cc.empty;
    // More than a thousand are counted give or take one in a hundred.
    let all = match cc.values {
        ..=1000 => cc.distinct >= filled,
        values => values as f64 >= 0.95 * filled as f64,
    };
    let kind = match cc.found_kind.as_str() {
        schema::DATE => false,
        schema::TEXT => cc.words < SAYS,
        schema::NUMBER => ID_NAME
            .as_ref()
            .is_some_and(|r| r.is_match(&go_lower(&cc.found))),
        _ => true,
    };
    filled >= 20 && all && kind
}

fn cells_model(t: Option<&Template>) -> bool {
    t.is_some_and(|t| CELLS_LEARNERS.contains(&t.architecture()))
}

fn quote_join(vs: &[String]) -> String {
    let q: Vec<String> = vs.iter().map(|v| go_quote(v)).collect();
    match q.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

fn round(f: f64) -> i64 {
    f.round() as i64
}

/// That a column is an ID, never changes or gives the answer away. True when
/// it was an ID or empty. `own` says that no template asked for the column.
fn column_notes(c: &mut Check, cc: &pb::ColumnCheck, tab: &Table, own: bool) -> bool {
    let rows = i64::try_from(tab.rows).unwrap_or(0);
    let filled = rows - cc.empty;
    if filled == 0 {
        c.note(
            INFO,
            format!("{} is empty.", cc.found),
            "It tells the model nothing. Fill it in or leave it out; it does no harm.",
        );
        return true;
    }
    let id = is_id(cc, rows);
    if id {
        c.note(INFO, format!("{} looks like an ID.", cc.found),
            "It only tells rows apart, so it tells the model nothing about a new row. It does no harm; just don't expect it to help.");
    } else if cc.found_kind == schema::ID {
        let each = filled as f64 / cc.values.max(1) as f64;
        let each = if each >= 1.5 {
            format!("Each one is in about {} rows.", thousands(round(each)))
        } else {
            "Some are in more than one row.".to_owned()
        };
        c.note(INFO, format!("{} is an ID that comes back.", cc.found),
            format!("{each} The model doesn't learn from the ID itself, as that says nothing about a new one. But it knows which rows belong together: when you teach a model, pick it under \"Keep rows of the same one together\", and the score holds for new ones too."));
        return true;
    } else if cc.distinct == 1 && cc.found_kind != schema::NUMBER {
        c.note(
            INFO,
            format!("{} is the same in every row.", cc.found),
            "It tells the model nothing. It does no harm.",
        );
    } else if cc.tells_answer && cc.found_kind == schema::NUMBER {
        c.note(WARN, format!("{} gives the answer away.", cc.found),
            format!("{} on its own tells the answer in nearly every row. If it's only known once the answer is (like days until a ticket closed), or worked out from the answer, take it out of the file: the model would score well here and poorly in use.", cc.found));
    } else if cc.tells_answer {
        c.note(WARN, format!("{} gives the answer away.", cc.found),
            format!("Every value of {} goes with exactly one answer. If it's the answer under another name, or only known once the answer is (like a reason for leaving), take it out of the file: the model would score well here and poorly in use.", cc.found));
    } else if own && follows(tab, &cc.found) >= CLOSE {
        c.note(WARN, format!("{} nearly gives the answer away.", cc.found),
            format!("It goes up and down with {}. If you know it only once you know the answer, like a total that the answer is a part of, take it out of the file: the model would score well here and poorly in use. If you know it before, keep it.", tab.target));
    }
    id
}

/// How much the numbers of a column go along with the answer, from 0 to 1.
fn follows(tab: &Table, column: &str) -> f64 {
    let at = tab.columns.iter().position(|c| c.name == column);
    at.and_then(|at| tab.profile.get(at))
        .map_or(0.0, |p| p.follows)
}

fn rows_note(c: &mut Check, t: Option<&Template>, rows: i64, unit: &str) {
    let Some(t) = t.filter(|t| t.rows_min != 0) else {
        return;
    };
    if rows < t.rows_min {
        c.note(
            WARN,
            format!("{} {unit}, fewer than this usually needs.", thousands(rows)),
            format!(
                "{} is a good start. It can still learn, but don't rely on its answers yet.",
                thousands(t.rows_min)
            ),
        );
    } else if rows < t.rows_good {
        c.note(
            INFO,
            format!("{} {unit}, enough to start.", thousands(rows)),
            format!("{} would make it better.", thousands(t.rows_good)),
        );
    }
}

/// A parsed table checked, against t when given. `m` pairs template columns
/// with the table's; `missing` names rows whose photo isn't there.
pub fn check_table(
    t: Option<&Template>,
    tab: &Table,
    m: &HashMap<String, String>,
    missing: &[String],
) -> pb::DataCheck {
    let rows = i64::try_from(tab.rows).unwrap_or(0);
    let mut c = Check(pb::DataCheck {
        rows,
        skipped: i64::try_from(tab.skipped).unwrap_or(0),
        answer_column: tab.target.clone(),
        number_answer: tab.numeric,
        ..pb::DataCheck::default()
    });
    let by_name: HashMap<&str, usize> = tab
        .columns
        .iter()
        .enumerate()
        .map(|(i, col)| (col.name.as_str(), i))
        .collect();
    let column = |name: &str, kind: &str, found: &str| -> pb::ColumnCheck {
        let mut cc = pb::ColumnCheck {
            name: name.into(),
            kind: kind.into(),
            found: found.into(),
            status: "ok".into(),
            ..pb::ColumnCheck::default()
        };
        if found.is_empty() {
            cc.status = "missing".into();
        } else if found == tab.target {
            cc.answer = true;
            if found != name {
                cc.status = "renamed".into();
            }
        } else {
            // Go reads column 0 for a name the table doesn't have.
            let i = by_name.get(found).copied().unwrap_or(0);
            let col = tab.columns.get(i).cloned().unwrap_or_default();
            let p = tab.profile.get(i).cloned().unwrap_or_default();
            cc.found_kind = col.kind.clone();
            cc.empty = i64::try_from(p.empty).unwrap_or(0);
            cc.unreadable = i64::try_from(p.unreadable).unwrap_or(0);
            cc.words = p.words;
            cc.codes = p.codes;
            cc.distinct = i64::try_from(p.distinct).unwrap_or(0);
            cc.values = i64::try_from(p.values).unwrap_or(0);
            cc.tells_answer = p.tells_answer;
            if found != name {
                cc.status = "renamed".into();
            } else if !kind.is_empty() && col.kind != kind {
                cc.status = "kind".into();
            }
        }
        cc
    };

    if let Some(t) = t {
        c.0.rows_min = t.rows_min;
        c.0.rows_good = t.rows_good;
        c.0.rows_great = t.rows_great;
        let mut used: HashSet<String> = HashSet::new();
        let (mut lost, mut more) = (Vec::new(), Vec::new());
        let answer = answer_of(t);
        for tc in &t.columns {
            let found = m.get(&tc.name).cloned().unwrap_or_default();
            used.insert(found.clone());
            let mut cc = column(&tc.name, &tc.kind, &found);
            cc.optional = tc.optional;
            c.0.columns.push(cc);
            if !found.is_empty() || tc.name == answer.name {
            } else if tc.optional {
                more.push(tc.name.clone());
            } else {
                lost.push(tc.name.clone());
            }
        }
        for h in &tab.header {
            if !used.contains(h) {
                c.0.extra_columns.push(h.clone());
            }
        }
        if m.get(&answer.name).map_or("", String::as_str) != tab.target {
            let meaning = answer.meaning.strip_suffix('.').unwrap_or(&answer.meaning);
            c.note(BAD, "Which column is the answer?",
                format!("There is no column called {}, so the last column, {}, is the answer for now. Pick the column that holds {}.", answer.name, tab.target, go_lower(meaning)));
        }
        if !lost.is_empty() {
            let n = i64::try_from(lost.len()).unwrap_or(0);
            c.note(
                WARN,
                format!(
                    "{}: {}.",
                    plural(n, "column isn't there", "columns aren't there"),
                    lost.join(", ")
                ),
                "If they're under other names, pick them. Otherwise it learns from the columns you have, and may guess less well.",
            );
        }
        if !more.is_empty() {
            c.note(INFO, "More columns make answers more specific:", format!("{}. You don't need them, but each one you add that tells rows apart lets the model answer more precisely for each row.", more.join(", ")));
        }
        if !c.0.extra_columns.is_empty() {
            let extra = c.0.extra_columns.join(", ");
            if CELLS_ONLY.contains(&t.architecture()) {
                c.note(INFO, "Your own columns aren't used by this model type:", format!("{extra}. It learns only from the columns the template names. A yes-or-no or group template can learn from all of them."));
            } else {
                c.note(INFO, "Your own columns are used too:", format!("{extra}. Any column known before the answer, and that tells rows apart, can make answers more specific. After teaching, the model's page shows which columns mattered most."));
            }
        }
        let kinds: Vec<(String, String, String)> =
            c.0.columns
                .iter()
                .filter(|cc| cc.status == "kind")
                .map(|cc| (cc.found.clone(), cc.found_kind.clone(), cc.kind.clone()))
                .collect();
        for (found, fk, k) in kinds {
            c.note(
                INFO,
                format!("{found} reads as {}.", kind_word(&fk)),
                format!(
                    "The template expects {}. It still learns; check the column holds what the template describes.",
                    kind_word(&k)
                ),
            );
        }
        if t.kind == templates::NUMBER && !tab.numeric {
            c.note(
                BAD,
                "The answer needs a number in every row.",
                format!(
                    "Some rows of {} hold words. Fix or remove them, then upload again.",
                    tab.target
                ),
            );
        }
    } else {
        for col in &tab.columns {
            let cc = column(&col.name, &col.kind, &col.name);
            c.0.columns.push(cc);
        }
        let cc = column(&tab.target, "", &tab.target);
        c.0.columns.push(cc);
    }

    rows_note(&mut c, t, rows, "rows");
    c.0.date_column = tab.date_column.clone();
    c.0.date_columns = tab.date_columns.clone();
    c.0.date_picked = tab.date_picked.clone();
    if cells_model(t) {
    } else if !tab.date_picked.is_empty() && tab.date_column != tab.date_picked {
        c.note(WARN, format!("{} doesn't hold dates in most rows.", tab.date_picked),
            "So the model is scored on random rows, which can make it look better than it will do in use. Pick the column that says when each row happened, or let mimir pick.");
    } else if !tab.date_column.is_empty() {
        c.note(INFO, format!("Scored on the latest rows by {}.", tab.date_column),
            "The rows held out to score the model are the most recent ones, not random ones, so its accuracy is what to expect when it learns from the past and answers the future.");
    } else if !tab.date_columns.is_empty() {
        c.note(INFO, "Scored on random rows.",
            "If the rows come from over time, pick the column that says when each row happened. The model is then scored on the latest rows, which is what to expect in use.");
    }
    if tab.skipped > 0 {
        c.note(
            INFO,
            format!(
                "{} no answer.",
                plural(
                    i64::try_from(tab.skipped).unwrap_or(0),
                    "row has",
                    "rows have"
                )
            ),
            "They are left out.",
        );
    }
    let checked = c.0.columns.clone();
    for cc in &checked {
        if cc.status == "missing" || cc.answer {
            continue;
        }
        if cc.unreadable > 0 {
            c.note(
                WARN,
                format!(
                    "{} has {} that aren't numbers.",
                    cc.found,
                    plural(cc.unreadable, "cell", "cells")
                ),
                "They read as the column's average. Fix them if they're typos.",
            );
        }
        let share = cc.empty as f64 / tab.rows.max(1) as f64;
        if share > 0.2 {
            let means = if tab.columns.iter().any(|x| x.blank && x.name == cc.found) {
                "The model is told which are empty, so it can learn from that too. Fill in what you can."
            } else {
                "Empty number cells read as the column's average; empty words read as unknown. Fill in what you can."
            };
            c.note(
                WARN,
                format!(
                    "{} is empty in {}% of rows.",
                    cc.found,
                    round(share * 100.0)
                ),
                means,
            );
        }
        if column_notes(&mut c, cc, tab, t.is_none()) {
            continue;
        }
        if cc.codes && cc.values * 2 <= rows - cc.empty {
            c.note(
                INFO,
                format!("{} holds {} codes that come back.", cc.found, thousands(cc.values)),
                "The model learns what goes with each of them, and can only guess for a code it has never seen.",
            );
        } else if cc.codes {
            c.note(
                INFO,
                format!("{} holds codes, not words.", cc.found),
                "A code helps the model only when the same one comes back in other rows, and most of these don't.",
            );
        } else if cc.found_kind == schema::TEXT {
            c.note(
                INFO,
                format!(
                    "{} holds about {} per row.",
                    cc.found,
                    plural(round(cc.words), "word", "words")
                ),
                "Text is read word by word. A few words per row is enough to help.",
            );
        }
    }

    // The answers.
    let mut counts: Vec<(&str, usize)> =
        tab.answers.iter().map(|(v, &n)| (v.as_str(), n)).collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    for (v, n) in counts.iter().take(20) {
        c.0.answers.push(pb::AnswerCount {
            value: (*v).to_owned(),
            count: i64::try_from(*n).unwrap_or(0),
        });
    }
    if tab.classes.is_some() {
        let mut alike: HashMap<String, Vec<String>> = HashMap::new();
        for (v, _) in &counts {
            let k = go_lower(&v.replace(['_', '-'], " "))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            alike.entry(k).or_default().push((*v).to_owned());
        }
        let mut groups: Vec<Vec<String>> = alike.into_values().filter(|g| g.len() > 1).collect();
        groups.sort_by(|a, b| a.first().cmp(&b.first()));
        for g in groups.iter().take(3) {
            c.note(WARN, format!("{} look like the same answer.", quote_join(g)),
                format!("They differ only in capitals or spaces, so the model learns them as {} answers. Make them the same in the file, then upload again.", g.len()));
        }
    }
    let balanced = match t {
        None => true,
        Some(t) => {
            t.kind != templates::NUMBER
                && t.kind != RANKED
                && t.architecture() != "multi-label"
                && t.architecture() != "pull-details"
        }
    };
    if balanced {
        if tab.classes.is_some() {
            if let Some(&(v, n)) = counts.last() {
                let rows = plural(i64::try_from(n).unwrap_or(0), "row", "rows");
                if n < 20 {
                    c.note(
                        WARN,
                        format!("Only {rows} say {v}."),
                        format!(
                            "That's too few to learn that answer well. Aim for 100 or more.{}",
                            balance(t)
                        ),
                    );
                } else if n < 100 {
                    c.note(INFO, format!("Only {rows} say {v}."),
                        format!("That's enough to start, but 100 or more would make it much more reliable.{}", balance(t)));
                }
            }
        }
    } else if tab.numeric && !tab.v.is_empty() {
        let mut vs = tab.v.clone();
        vs.sort_by(f32::total_cmp);
        let median = f64::from(vs.get(vs.len() / 2).copied().unwrap_or(0.0)).abs();
        let big = vs
            .iter()
            .filter(|&&v| median > 0.0 && f64::from(v).abs() > 10.0 * median)
            .count();
        if big > 0 {
            c.note(
                INFO,
                "A few very large numbers.",
                format!(
                    "{} more than ten times the usual value. Check they aren't typos; they're still used.",
                    plural(i64::try_from(big).unwrap_or(0), "row is", "rows are")
                ),
            );
        }
    }

    if !missing.is_empty() {
        c.0.missing_photo_count = i64::try_from(missing.len()).unwrap_or(0);
        c.0.missing_photos = missing.iter().take(MAX_MISSING_PHOTOS).cloned().collect();
        c.note(
            WARN,
            format!(
                "{} no photo in the ZIP.",
                plural(c.0.missing_photo_count, "row has", "rows have")
            ),
            "They are left out. Download the list to see which, then add the photos and upload again.",
        );
    }
    suggest(&mut c, t, tab);
    c.finish()
}

fn re(p: &str) -> Option<Regex> {
    Regex::new(p).ok()
}

struct Names {
    who: Option<Regex>,
    item: Option<Regex>,
    order: Option<Regex>,
    lat: Option<Regex>,
    lon: Option<Regex>,
    category: Option<Regex>,
    step: Option<Regex>,
    date: Option<Regex>,
    amount: Option<Regex>,
    action: Option<Regex>,
    outcome: Option<Regex>,
    duration: Option<Regex>,
}

static NAMES: LazyLock<Names> = LazyLock::new(|| {
    Names {
    who: re("customer|client|account|buyer|member|user|shop|store|outlet|company|lead"),
    item: re("product|item|sku|article|service|menu|part|material"),
    order: re("order|invoice|transaction|receipt|basket|cart|ticket|checkout"),
    lat: re("^lat$|latitude|^lat_|_lat$"),
    lon: re("^lon$|^lng$|longitude|^lon_|^lng_|_lon$|_lng$"),
    category: re("categor|segment|type|class|industry|tier|channel|group|kind"),
    step: re("^(step|turn|visit|seq|sequence|period|round|stage|week|month|day)s?([_ ]?(no|nr|number|num|index))?$"),
    date: re("date|^day$|^week$|^month$|period|^time$|timestamp"),
    amount: re("quantity|qty|units|amount|revenue|sales|total|value|volume|orders"),
    action: re("action|step|offer|treatment|campaign|channel|activity"),
    outcome: re("converted|won|success|outcome|result|accepted|bought|reward|revenue"),
    duration: re("days|duration|tenure|weeks|months|time_to|age"),
}
});

fn yes_no(v: &str) -> Option<bool> {
    match go_lower(v.trim()).as_str() {
        "yes" | "y" | "true" | "1" => Some(true),
        "no" | "n" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn yes_share(tab: &Table) -> (String, i64) {
    let classes = tab.classes.as_deref().unwrap_or_default();
    let mut yes = classes.get(1).cloned().unwrap_or_default();
    for v in classes {
        if yes_no(v) == Some(true) {
            yes = v.clone();
        }
    }
    let total: usize = tab.answers.values().sum();
    let n = tab.answers.get(&yes).copied().unwrap_or(0);
    let share = (n as f64 * 100.0 / total.max(1) as f64 + 0.5) as i64;
    (yes, share)
}

/// Customer_id becomes customer.
fn readable(name: &str) -> String {
    let mut n = go_lower(name);
    for s in ["_id", "_code", "_name", " id"] {
        if n.ends_with(s) && n.len() > s.len() {
            n.truncate(n.len() - s.len());
            break;
        }
    }
    n.replace('_', " ")
}

/// Customer_id becomes customers.
fn plural2(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let n = readable(name);
    if n.ends_with('s') {
        n
    } else if n.ends_with('y') && !n.ends_with("ey") {
        format!("{}ies", &n[..n.len() - 1])
    } else {
        format!("{n}s")
    }
}

fn title(name: &str) -> String {
    mimir_arch::lookup(name).map_or_else(|| name.to_owned(), |a| a.title.clone())
}

const MAX_IDEAS: usize = 4;

/// What else the table can answer, the templates that fit it, and the columns
/// that would let it answer more.
fn suggest(c: &mut Check, t: Option<&Template>, tab: &Table) {
    let header = &tab.header;
    let lower: Vec<String> = header.iter().map(|h| go_lower(h)).collect();
    let kind: HashMap<&str, &str> = tab
        .columns
        .iter()
        .map(|col| (col.name.as_str(), col.kind.as_str()))
        .collect();
    let find = |re: &Option<Regex>, ok: &dyn Fn(&str) -> bool| -> String {
        let Some(re) = re else { return String::new() };
        for (i, h) in lower.iter().enumerate() {
            let name = header.get(i).map_or("", String::as_str);
            if re.is_match(h) && ok(name) {
                return name.to_owned();
            }
        }
        String::new()
    };
    let number = |name: &str| {
        kind.get(name).copied() == Some(schema::NUMBER) || name == tab.target && tab.numeric
    };
    let words = |name: &str| !number(name);
    let any = |_: &str| true;
    let n = &*NAMES;
    let who = find(&n.who, &words);
    let item = find(&n.item, &|x| words(x) && x != who);
    let (lat, lon) = (find(&n.lat, &number), find(&n.lon, &number));
    let category = find(&n.category, &|x| words(x) && x != who && x != item);
    let date = find(&n.date, &any);
    let amount = find(&n.amount, &|x| number(x) && x != lat && x != lon);
    let action = find(&n.action, &|x| {
        words(x) && x != who && x != item && x != category
    });
    let outcome = find(&n.outcome, &|x| x != action);
    let duration = find(&n.duration, &|x| number(x) && x != date);

    let mut ideas: Vec<String> = Vec::new();
    let mut unlock: Vec<String> = Vec::new();
    let classes = tab.classes.as_ref().map_or(0, Vec::len);
    if t.is_some() {
    } else if tab.classes.is_some() && classes == 2 {
        let (yes, share) = yes_share(tab);
        ideas.push(format!("How likely {} is {yes} for a new row, from 0 to 100%. {share}% of these rows say {yes}, so a model that does better than that has learned something.", tab.target));
    } else if tab.numeric {
        ideas.push(format!(
            "A number for {} on a new row, with how far off it usually is. Pick {}.",
            tab.target,
            title("number-auto")
        ));
    } else if tab.classes.is_some() && classes <= schema::MAX_VALUES {
        ideas.push(format!(
            "Which of the {classes} values of {} fits a new row, with how likely each is.",
            tab.target
        ));
    }
    let order = find(&n.order, &|x| words(x) && x != who && x != item);
    if !order.is_empty() && !item.is_empty() {
        ideas.push(format!("Which {} are bought in the same {} as any other, far more often than chance. Pick {} and make {item} the answer.", plural2(&item), readable(&order), title("goes-together")));
    }
    if !who.is_empty() && !item.is_empty() {
        ideas.push(format!(
            "The 10 {} each {} is likeliest to want next. Pick {} and make {item} the answer.",
            plural2(&item),
            readable(&who),
            title("recommend")
        ));
        if !lat.is_empty() && !lon.is_empty() {
            let extra = if category.is_empty() {
                String::new()
            } else {
                format!(" of the same {}", readable(&category))
            };
            ideas.push(format!(
                "What {}{extra} within a distance you choose buy, for a {} or a new lead. Pick {}.",
                plural2(&who),
                readable(&who),
                title("recommend-nearby")
            ));
            if category.is_empty() {
                unlock.push(format!("a category column, like customer_category, so nearby recommendations count only {} of the same kind", plural2(&who)));
            }
        } else {
            unlock.push(format!(
                "latitude and longitude of each {}, to recommend what {} of the same kind within N km buy",
                readable(&who),
                plural2(&who)
            ));
        }
    }
    if !date.is_empty() && !amount.is_empty() {
        let by = if who.is_empty() {
            String::new()
        } else {
            format!(" for each {}", readable(&who))
        };
        ideas.push(format!("How much {amount} comes next, day by day or week by week{by}. Pick {} and make {amount} the answer.", title("forecast")));
    }
    if !action.is_empty()
        && !outcome.is_empty()
        && !who.is_empty()
        && (!date.is_empty() || !find(&n.step, &number).is_empty())
    {
        ideas.push(format!("Which {action} to take next with each {} to bring the most {outcome} over the steps that follow, not just at once. Pick {} and make {action} the answer.", readable(&who), title("plan-ahead")));
    }
    if !action.is_empty() && !outcome.is_empty() {
        ideas.push(format!("Which {action} works best in each situation, with the {outcome} each would likely bring. Pick {} and make {action} the answer.", title("best-action")));
    }
    if !duration.is_empty()
        && tab.classes.is_some()
        && classes == 2
        && mimir_arch::lookup("time-to-event").is_some()
    {
        ideas.push(format!("The chance {} happens within any number of days you ask, counting rows where it hasn't happened yet. Pick {}.", tab.target, title("time-to-event")));
    }
    if tab.columns.len() >= 3 {
        let kinds = plural2(&who);
        let kinds = if kinds.is_empty() {
            "rows".to_owned()
        } else {
            kinds
        };
        ideas.push(format!(
            "Groups of similar rows, like kinds of {kinds}, named after what sets each apart. Pick {}; it needs no answer column.",
            title("find-groups")
        ));
    }
    for s in ideas.into_iter().take(MAX_IDEAS) {
        c.note(INFO, "This data can answer:", s);
    }
    if !unlock.is_empty() {
        c.note(
            INFO,
            "Add a column to answer more:",
            format!("{}.", unlock.join("; ")),
        );
    }

    // Templates whose columns are mostly here.
    if t.is_none() {
        let mut fits: Vec<(&Template, f64)> = Vec::new();
        let none = HashMap::new();
        for tp in templates::all().1 {
            if tp.data != templates::TABLE && tp.data != templates::TEXT || tp.columns.is_empty() {
                continue;
            }
            let m = match_columns(tp, header, &none);
            if m.get(&answer_of(tp).name).is_none_or(String::is_empty) {
                continue;
            }
            let share = m.len() as f64 / tp.columns.len() as f64;
            if share >= 0.6 {
                fits.push((tp, share));
            }
        }
        fits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let names: Vec<String> = fits
            .iter()
            .take(3)
            .map(|(tp, share)| {
                format!(
                    "{} ({}% of its columns)",
                    tp.name,
                    (share * 100.0 + 0.5) as i64
                )
            })
            .collect();
        if !names.is_empty() {
            c.note(INFO, "Templates that fit these columns:", format!("{}. A template checks your data against what it needs and explains each column.", names.join(", ")));
        }
    }
}

/// A table parsed, its columns read as tpl says when given; `given` pairs
/// template columns with differently named ones. The error is the message for
/// people.
pub fn parse_matched(
    b: &[u8],
    target: &str,
    tpl: Option<&Template>,
    given: &HashMap<String, String>,
    known: &[schema::Column],
) -> Result<(Table, HashMap<String, String>), String> {
    let mut m = HashMap::new();
    let mut target = target.to_owned();
    let mut h = HashMap::new();
    if let Some(t) = tpl {
        let header = sample(b, 0).into_iter().next().unwrap_or_default();
        m = match_columns(t, &header, given);
        if target.is_empty() {
            target = m.get(&answer_of(t).name).cloned().unwrap_or_default();
        }
        h = hints(t, &m);
    }
    let tab = read_table(b, &target, &h, known)?;
    Ok((tab, m))
}

/// An uploaded table read and checked, against tpl when given, with its
/// pictures. `known` are its columns as tidy or an earlier read found them.
pub fn describe_table(
    b: &[u8],
    target: &str,
    tpl: Option<&Template>,
    given: &HashMap<String, String>,
    known: &[schema::Column],
) -> Result<(Table, pb::DataCheck), String> {
    let (mut tab, m) = parse_matched(b, target, tpl, given, known)?;
    if let Some(name) = schema::photo_column(&tab.columns)
        .and_then(|i| tab.columns.get(i))
        .map(|c| c.name.clone())
    {
        if tpl.is_some_and(|t| t.data == templates::PHOTO_TABLE) {
            return Err("This template looks at photos too. Upload a ZIP with the table as data.csv and a photos folder.".into());
        }
        // File names that look like photos, with no photos to go with
        // them: read them as words.
        let mut h = HashMap::from([(name.clone(), schema::TEXT.to_owned())]);
        if let Some(t) = tpl {
            for (k, v) in hints(t, &m) {
                if k != name {
                    h.insert(k, v);
                }
            }
        }
        let target = tab.target.clone();
        tab = read_table(b, &target, &h, known)?;
    }
    let mut check = check_table(tpl, &tab, &m, &[]);
    check.pictures = pictures::pictures(&tab, b);
    Ok((tab, check))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) mod tests {
    use super::*;
    use std::fmt::Write as _;

    use kinetio_http::protobuf::Message;
    use serde_json::Value;

    #[test]
    fn writes_counts() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(12000), "12,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(-1234), "-1,234");
        assert_eq!(thousands(-123), "-123");
        assert_eq!(plural2("customer_id"), "customers");
        assert_eq!(plural2("Category"), "categories");
        assert_eq!(plural2("key"), "keys");
        assert_eq!(readable("Product Name"), "product name");
        assert_eq!(
            quote_join(&["a".into(), "b".into(), "c".into()]),
            "\"a\", \"b\" and \"c\""
        );
    }

    fn big(kind: &str) -> String {
        let cats = [
            "Jakarta", "jakarta", "Bandung", "Surabaya", "Medan", "Bali", "JAKARTA ",
        ];
        let mut b = String::new();
        if kind == "rows" {
            b.push_str("n,c,k,answer\n");
            for i in 0..60_000usize {
                let a = ["yes", "no", "no"][(i * 31) % 3];
                b.push_str(&format!(
                    "{},{},{},{a}\n",
                    (i * 7919) % 100_003,
                    cats[i % 7],
                    i % 13
                ));
            }
        } else {
            b.push_str("visits,price,region,promo,sales\n");
            for i in 0..9000i64 {
                let visits = (i * 7919) % 1000;
                let price = 10 + (i * 31) % 90;
                let promo = ["yes", "no"][((i * 17) % 2) as usize];
                let sales = visits * 3 - price * 2 + (i % 11) * 5 + i64::from(promo == "yes") * 40;
                b.push_str(&format!(
                    "{visits},{price}.{},{},{promo},{sales}\n",
                    i % 10,
                    cats[((i * 13) % 7) as usize]
                ));
            }
        }
        b
    }

    /// Go adds up entropies over its maps in a random order, so a score
    /// that should be 0 can come out 1e-16, and a float32 can be one step
    /// off: numbers are compared to 1e-5, and signals that tie at about 0
    /// in either order.
    pub fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                x == y || (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1e-9)
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
            }
            (Value::Object(x), Value::Object(y)) => {
                let keys: HashSet<&String> = x.keys().chain(y.keys()).collect();
                keys.into_iter().all(|k| {
                    let (p, q) = (x.get(k), y.get(k));
                    match (p, q) {
                        (Some(p), Some(q)) => same(p, q),
                        // A score of 0 isn't written; 1e-16 is.
                        (Some(v), None) | (None, Some(v)) => {
                            k == "score" && v.as_f64().is_some_and(|f| f.abs() < 1e-12)
                        }
                        _ => true,
                    }
                })
            }
            _ => a == b,
        }
    }

    /// The signals in a fixed order where Go's order is chance: by score
    /// with tiny ones as 0, then by column.
    pub fn settle(v: &mut Value) {
        let Some(sig) = v
            .pointer_mut("/pictures/signals")
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        let score = |s: &Value| {
            let f = s["score"].as_f64().unwrap_or(0.0);
            if f.abs() < 1e-12 {
                0.0
            } else {
                f
            }
        };
        sig.sort_by(|a, b| {
            score(b)
                .partial_cmp(&score(a))
                .unwrap()
                .then_with(|| a["column"].as_str().cmp(&b["column"].as_str()))
        });
    }

    /// Takes out what is meant to differ from Go's, which called a column of
    /// dates or of sentences an ID when no two rows have the same, and counted
    /// the words of codes.
    pub fn since_go(got: &mut Value, want: &mut Value) {
        let notes = |v: &mut Value, drop: &dyn Fn(&str) -> bool| {
            if let Some(notes) = v.pointer_mut("/notes").and_then(Value::as_array_mut) {
                notes.retain(|n| !drop(n["title"].as_str().unwrap()));
            }
        };
        let columns = got["columns"].as_array().cloned().unwrap_or_default();
        for c in &columns {
            let (Some(name), Some(kind)) = (c["found"].as_str(), c["foundKind"].as_str()) else {
                continue;
            };
            let id = format!("{name} looks like an ID.");
            let holds = format!("{name} holds ");
            let sentences = kind == schema::TEXT && c["words"].as_f64() >= Some(SAYS);
            let was_id = want["notes"]
                .as_array()
                .is_some_and(|notes| notes.iter().any(|n| n["title"] == id.as_str()));
            if kind == schema::DATE || sentences && was_id {
                notes(want, &|t| t == id);
            }
            if c["codes"] == true || sentences && was_id {
                notes(got, &|t| t.starts_with(&holds));
                notes(want, &|t| t.starts_with(&holds));
            }
        }
        // A template's check doesn't say how columns it has no use for are
        // read, but those of dates are named for it.
        if let Some(out) = want
            .pointer_mut("/pictures/leftOut")
            .and_then(Value::as_array_mut)
        {
            let is =
                |n: &str| n.starts_with("created") || n.ends_with("_date") || n.ends_with("_at");
            out.retain(|c| !is(c.as_str().unwrap()));
        }
        let columns = got.pointer_mut("/columns").and_then(Value::as_array_mut);
        for c in columns.into_iter().flatten() {
            if let Some(c) = c.as_object_mut() {
                c.remove("values");
                c.remove("codes");
            }
        }
        for v in [got, want] {
            if v.pointer("/pictures/leftOut")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                v["pictures"].as_object_mut().unwrap().remove("leftOut");
            }
        }
    }

    #[test]
    fn tables_are_checked() {
        let all: Value = serde_json::from_str(include_str!("../../testdata/check.json")).unwrap();
        let tables: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../mimir-data/testdata/tables.json"
        )))
        .unwrap();
        let mut cells: Vec<&str> = all["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        cells.sort_unstable();
        let mut ours = CELLS_LEARNERS.to_vec();
        ours.sort_unstable();
        assert_eq!(ours, cells, "the model types that read cells");

        let mut bad = Vec::new();
        let cases = all["checks"].as_array().unwrap();
        let mut drawn = 0;
        for (n, c) in cases.iter().enumerate() {
            let csv = if let Some(i) = c["TableAt"].as_u64() {
                tables["tables"][i as usize]["CSV"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            } else if let Some(id) = c["ExampleOf"].as_str() {
                let s = all["examples"][id].as_str().unwrap();
                match c["Header"].as_str() {
                    Some(h) => format!("{h}\n{}", s.split_once('\n').unwrap().1),
                    None => s.to_owned(),
                }
            } else if let Some(k) = c["Big"].as_str() {
                big(k)
            } else {
                c["CSV"].as_str().unwrap_or_default().to_owned()
            };
            let tpl = c["Template"]
                .as_str()
                .map(|id| templates::get(id).unwrap_or_else(|| panic!("template {id}")));
            let given: HashMap<String, String> = c["Given"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                        .collect()
                })
                .unwrap_or_default();
            let known: Vec<schema::Column> = c["Known"]
                .as_array()
                .map(|a| a.iter().map(schema::Column::from_json).collect())
                .unwrap_or_default();
            let got = describe_table(
                csv.as_bytes(),
                c["Target"].as_str().unwrap_or_default(),
                tpl,
                &given,
                &known,
            );
            match (got, c["Err"].as_str()) {
                (Err(e), Some(want)) if e == want => {}
                (Ok((_, check)), None) => {
                    let mut got: Value =
                        serde_json::from_slice(&check.encode_json_to_vec()).unwrap();
                    let mut want = c["Check"].clone();
                    if let Some(pts) = got
                        .pointer_mut("/pictures/points")
                        .and_then(Value::as_array_mut)
                    {
                        if drawn >= 30 {
                            let n = pts.len();
                            *pts = pts.iter().step_by(8).cloned().collect();
                            got["pictures"]["pointCount"] = Value::from(n);
                        }
                        drawn += 1;
                    }
                    since_go(&mut got, &mut want);
                    settle(&mut got);
                    settle(&mut want);
                    if !same(&got, &want) {
                        bad.push(format!("#{n}: {got}\n   want {want}"));
                    }
                }
                (got, want) => bad.push(format!(
                    "#{n}: {:?}\n   want {want:?}",
                    got.map(|(_, c)| c.verdict)
                )),
            }
        }
        assert!(cases.len() > 650);
        assert!(
            bad.is_empty(),
            "{} of {} differ:\n{}",
            bad.len(),
            cases.len(),
            bad.join("\n")
        );
    }

    fn notes_of(csv: &str, target: &str) -> (pb::DataCheck, Vec<String>) {
        let none = HashMap::new();
        let (_, check) = describe_table(csv.as_bytes(), target, None, &none, &[]).unwrap();
        let titles = check.notes.iter().map(|n| n.title.clone()).collect();
        (check, titles)
    }

    /// Orders: who sold and bought each, as codes that come back, the day, a
    /// remark that is never the same, and a total that the answer is a part of.
    #[test]
    fn orders_are_read() {
        let code = |kind: u64, i: u64| {
            let n = (kind * 1_000 + i).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            format!("{:08x}-{:04x}-7659-959b-{:012x}", n >> 32, n & 0xffff, i)
        };
        let orders = |sellers: u64, buyers: u64, rows: u64| {
            let mut csv =
                "sales_person_id,customer_id,remark,ordered,pieces,total,amount\n".to_owned();
            for i in 0..rows {
                let n = i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 20;
                let (day, amount) = (n % 28 + 1, 20 + n % 977);
                let _ = writeln!(
                    csv,
                    "{},{},please leave order {i} at the door,2026-{:02}-{day:02},{},{},{amount}",
                    code(1, n % sellers),
                    code(2, if i < buyers { i } else { n % buyers }),
                    i % 12 + 1,
                    n % 7 + 1,
                    amount + amount / 10 + n % 150,
                );
            }
            csv
        };

        let (check, notes) = notes_of(&orders(40, 400, 3_000), "amount");
        let kind = |name: &str| {
            let c = check.columns.iter().find(|c| c.found == name).unwrap();
            (c.found_kind.as_str(), c.values, c.codes)
        };
        assert_eq!(kind("sales_person_id"), (schema::CATEGORY, 40, false));
        assert_eq!(kind("customer_id"), (schema::TEXT, 400, true));
        let has = |notes: &[String], title: &str| notes.iter().any(|n| n == title);
        for title in [
            "customer_id holds 400 codes that come back.",
            "total nearly gives the answer away.",
            "remark holds about 7 words per row.",
        ] {
            assert!(has(&notes, title), "no {title:?} in {notes:?}");
        }
        for not in ["looks like an ID", "pieces", "sales_person_id"] {
            assert!(
                !notes.iter().any(|n| n.contains(not)),
                "{not:?} in {notes:?}"
            );
        }

        // More than a thousand customers, in about three rows each.
        let (check, notes) = notes_of(&orders(40, 2_000, 6_000), "amount");
        let customers = check
            .columns
            .iter()
            .find(|c| c.found == "customer_id")
            .unwrap();
        assert_eq!(customers.found_kind, schema::ID);
        assert!(
            (1_900..=2_100).contains(&customers.values),
            "{}",
            customers.values
        );
        assert!(
            has(&notes, "customer_id is an ID that comes back."),
            "{notes:?}"
        );
        let id = check
            .notes
            .iter()
            .find(|n| n.title.starts_with("customer_id"))
            .unwrap();
        assert!(
            id.body.starts_with("Each one is in about 3 rows."),
            "{}",
            id.body
        );

        // A customer who buys but once says nothing about the next one.
        let (_, notes) = notes_of(&orders(40, 6_000, 6_000), "amount");
        assert!(has(&notes, "customer_id looks like an ID."), "{notes:?}");
    }
}
