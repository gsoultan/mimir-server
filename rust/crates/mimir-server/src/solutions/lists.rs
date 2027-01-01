// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The lists a solution keeps besides its rows, as its steps name them, and
//! their rows added under the solution's own.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::plan::{list_key, normal};
use super::room::Room;
use super::steps::{arr, s};
use super::table::{Row, Table, Unread, MAX_LIST_ROWS};
use crate::csv;

/// The column that says which list a row came from.
const COL_ROW_KIND: &str = "Kind";

/// Another list as read for one run, try or answer: what it is called there,
/// and its rows, which all who read it share.
#[derive(Clone, Debug)]
pub struct List {
    pub name: String,
    table: Arc<Table>,
}

/// A solution's lists, by [`list_key`].
pub type Lists = HashMap<String, Arc<List>>;

impl Unread {
    /// Why the list called `name` can't be read, for people, without its
    /// point.
    pub fn words(self, name: &str) -> String {
        match self {
            Unread::NoHeader => format!("{name} has no header row"),
            Unread::TooManyRows => format!("{name} has more than {MAX_LIST_ROWS} rows"),
            Unread::TooLarge(_) => format!(
                "{name} takes more memory than this server has for a list; keep fewer rows or columns in it"
            ),
            Unread::Gone => format!("{name} isn't there any more"),
        }
    }
}

impl List {
    pub fn new(name: &str, table: Arc<Table>) -> List {
        List {
            name: name.to_owned(),
            table,
        }
    }

    /// A list made here, of a few rows.
    pub fn made(name: &str, header: Vec<String>, rows: &[Vec<String>]) -> List {
        List::new(name, Arc::new(Table::made(header, rows)))
    }

    /// A list read from its CSV; the error is for people, without its point.
    /// It takes at most four times the CSV, one of nothing but commas.
    pub fn read(name: &str, b: &[u8]) -> Result<List, String> {
        match Table::read(b, &Room::own(usize::MAX)) {
            Ok(table) => Ok(List::new(name, Arc::new(table))),
            Err(why) => Err(why.words(name)),
        }
    }

    pub(super) fn table(&self) -> &Arc<Table> {
        &self.table
    }

    pub fn header(&self) -> &[String] {
        self.table.header()
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.table.rows()
    }

    /// The column called `name`, case and spacing aside.
    pub fn col(&self, name: &str) -> Option<usize> {
        let named = Some(name).filter(|name| !name.trim().is_empty());
        self.table.columns().like(named?)
    }
}

/// The rows of the lists the steps add under `rows`, a CSV with a header.
/// Columns are matched by name; one only some lists have is empty in the
/// others' rows. With any kind set, a Kind column says where each row came
/// from. They come to at most twice [`MAX_LIST_ROWS`] and `most` bytes. The
/// error is for people, without its point.
pub fn union_rows(
    rows: Vec<u8>,
    steps: &Value,
    lists: &Lists,
    most: usize,
) -> Result<Vec<u8>, String> {
    let adds = arr(steps, "adds");
    if adds.is_empty() {
        return Ok(rows);
    }
    let main = List::read("The list", &rows)?;
    drop(rows);
    let main_kind = s(steps, "main_kind").trim().to_owned();
    let mut out = main.header().to_vec();
    let mut there: HashSet<String> = out.iter().map(|h| normal(h)).collect();
    let mut parts: Vec<(&List, String)> = Vec::with_capacity(adds.len());
    for a in adds {
        let name = s(a, "list");
        let Some(l) = lists.get(&list_key(&name)) else {
            return Err(format!(
                "there's no list called {} to add rows from",
                crate::text::go_quote(&name)
            ));
        };
        for h in l.header() {
            let n = normal(h);
            if !n.is_empty() && there.insert(n) {
                out.push(h.clone());
            }
        }
        parts.push((l, s(a, "kind").trim().to_owned()));
    }
    let marked = !main_kind.is_empty() || parts.iter().any(|(_, k)| !k.is_empty());
    let is_kind = |h: &String| normal(h) == normal(COL_ROW_KIND);
    if marked && !out.iter().any(is_kind) {
        out.push(COL_ROW_KIND.to_owned());
    }
    let kind_at = out.iter().position(is_kind).filter(|_| marked);
    let own = main.header().len();
    let mut text = String::new();
    csv::write_record(&mut text, &out);
    // Columns past the list's own have no cell to keep.
    let fill = |at: usize, cell: &str| at >= own || cell.is_empty();
    let mut put = |row: Row<'_>, from: &[Option<usize>], kind: &str| -> Result<(), String> {
        let cells = from.iter().enumerate().map(|(i, j)| {
            let cell = j.and_then(|j| row.get(j)).unwrap_or("");
            if kind_at == Some(i) && fill(i, cell) {
                kind
            } else {
                cell
            }
        });
        csv::write_cells(&mut text, cells);
        if text.len() > most {
            let most = most >> 20;
            return Err(format!("the lists together have more than {most} MB"));
        }
        Ok(())
    };
    let from: Vec<Option<usize>> = (0..out.len()).map(|i| (i < own).then_some(i)).collect();
    for row in main.rows() {
        put(row, &from, &main_kind)?;
    }
    let mut n = main.table.count();
    // Found once for a list, however often it is added.
    let mut found: HashMap<String, Vec<Option<usize>>> = HashMap::new();
    for (l, kind) in &parts {
        let find = || out.iter().map(|h| l.col(h)).collect();
        let from = found.entry(list_key(&l.name)).or_insert_with(find);
        for row in l.rows() {
            n += 1;
            if n > MAX_LIST_ROWS * 2 {
                return Err(format!(
                    "the lists together have more than {} rows",
                    MAX_LIST_ROWS * 2
                ));
            }
            put(row, from, kind)?;
        }
    }
    Ok(text.into_bytes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn lists(all: &[(&str, &str)]) -> Lists {
        let read = |(name, csv): &(&str, &str)| {
            let list = List::read(name, csv.as_bytes()).unwrap();
            (list_key(name), Arc::new(list))
        };
        all.iter().map(read).collect()
    }

    fn added(rows: &str, steps: &Value, lists: &Lists, most: usize) -> Result<String, String> {
        let all = union_rows(rows.as_bytes().to_vec(), steps, lists, most)?;
        Ok(String::from_utf8(all).unwrap())
    }

    #[test]
    fn rows_of_other_lists_go_under_its_own() {
        let lists = lists(&[
            ("Leads", "Full Name,Kind,City\nCy,Shop,Bandung\nDi\n"),
            ("More", "NAME,name\nEd,other\n"),
        ]);
        let rows = "\u{feff}full_name,name\nAna,A\n\"Bo, B\",\n";
        let mut steps = json!({"adds": [{"list": "leads"}, {"list": "More"}, {"list": "Leads"}]});
        let plain = "full_name,name,Kind,City\nAna,A,,\n\"Bo, B\",,,\nCy,,Shop,Bandung\nDi,,,\n,Ed,,\nCy,,Shop,Bandung\nDi,,,\n";
        assert_eq!(added(rows, &steps, &lists, 1 << 20).unwrap(), plain);
        // Any kind given says where each row is from.
        steps["main_kind"] = " Customer ".into();
        steps["adds"] = json!([{"list": "Leads", "kind": "Lead"}]);
        let kinds = "full_name,name,Kind,City\nAna,A,Customer,\n\"Bo, B\",,Customer,\nCy,,Lead,Bandung\nDi,,Lead,\n";
        assert_eq!(added(rows, &steps, &lists, 1 << 20).unwrap(), kinds);
        // Unless the rows have a column that says so already.
        let own = "Full name,KIND\nAna,\nBo,Friend\n";
        let kept = "Full name,KIND,City\nAna,Customer,\nBo,Friend,\nCy,Shop,Bandung\nDi,Lead,\n";
        assert_eq!(added(own, &steps, &lists, 1 << 20).unwrap(), kept);
        let none = added(rows, &json!({}), &lists, 0).unwrap();
        assert_eq!(none, rows);
        steps["adds"] = json!([{"list": "Gone"}]);
        let why = added(rows, &steps, &lists, 1 << 20).unwrap_err();
        assert_eq!(why, "there's no list called \"Gone\" to add rows from");
    }

    #[test]
    fn a_list_added_over_and_over_takes_no_more_than_there_is() {
        // A few long rows are few rows, however many bytes they are.
        let long = format!("note\n{}\n", "x".repeat(100_000));
        let lists = lists(&[("Notes", &long)]);
        let steps = json!({"adds": vec![json!({"list": "Notes"}); 50]});
        let all = added("note\n", &steps, &lists, 6 << 20).unwrap();
        assert_eq!(all.len(), 5 + 50 * 100_001);
        let why = added("note\n", &steps, &lists, 3 << 20).unwrap_err();
        assert_eq!(why, "the lists together have more than 3 MB");
    }
}
