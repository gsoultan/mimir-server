// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Who takes the rows of an assignment or a plan: people typed, from a
//! list, or from the rows themselves, and the days they don't work.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use mimir_api::mimir::v1::SolutionResult as Settings;

use super::cells::{day_of, lower, number, on_earth, or, parse_date, Cells};
use super::held::Held;
use super::ready::Checking;
use super::{List, Lists};
use crate::solutions::cond::{eq_fold, go_lower};
use crate::solutions::plan::{list_key, normal};
use crate::text::go_quote;

/// The list a plan's company days off go by, with the columns who, first
/// day and last day. No list of people's can have it, as it starts with a
/// character they can't type. Go's `companyDaysOffName`.
pub const COMPANY_DAYS_OFF: &str = "\0company days off";

/// Go's `maxPeople`.
const MAX_PEOPLE: usize = 500;

/// Days off longer than this are read as their first day alone.
const LONGEST_OFF: i64 = 62 * 86_400;

/// Someone who takes rows. Go's `SolutionPerson`.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub name: String,
    /// The values of the match column they take rows with.
    pub of: String,
    /// The most rows they take; 0 for no limit.
    pub limit: i64,
    /// The days they don't work, as days since 1970-01-01.
    pub off: HashSet<i64>,
    pub lat: f64,
    pub lon: f64,
    /// When their day starts and ends, as written.
    pub start: String,
    pub end: String,
}

/// Where the people come from.
pub enum From {
    /// Typed or from a list, with what of their days off didn't fit.
    Known(Vec<Person>, Vec<String>),
    /// From the rows, read when they come.
    Rows(Box<FromRows>),
}

/// The rows' columns people are read from.
pub struct FromRows {
    name: Option<usize>,
    lat: Option<usize>,
    lon: Option<usize>,
    start: Option<usize>,
    end: Option<usize>,
    settings: Settings,
    lists: Arc<Lists>,
}

/// The first of `header` named like one of `names`. Go's `guessColumn`.
pub fn guess<'a>(header: &'a [String], names: &[&str]) -> &'a str {
    names
        .iter()
        .find_map(|n| header.iter().find(|h| normal(h) == *n))
        .map_or("", String::as_str)
}

/// The people of the settings, and the column that says whose a row is.
pub fn of_settings(c: &Checking<'_>) -> Result<(From, Option<usize>), String> {
    let r = c.r;
    if !r.people_from_rows {
        let (people, warnings) = typed_and_listed(r, c.lists)?;
        check(&people)?;
        let takes = c.find.any(&r.match_column, "to match people by")?;
        return Ok((From::Known(people, warnings), takes));
    }
    let takes = c.find.need(
        &r.match_column,
        "that says whose each row is, such as salesperson_id",
    )?;
    let place = "with where each person starts the day";
    let from = FromRows {
        name: c.find.any(&r.people_name, "with each person's name")?,
        lat: c.find.any(&r.people_lat, place)?,
        lon: c.find.any(&r.people_lon, place)?,
        start: c
            .find
            .any(&r.people_start, "with when each person starts")?,
        end: c
            .find
            .any(&r.people_end, "with when each person finishes")?,
        settings: r.clone(),
        lists: Arc::clone(c.lists),
    };
    Ok((From::Rows(Box::new(from)), Some(takes)))
}

impl From {
    /// The people for these rows, with what of their days off didn't fit.
    /// `takes` is the column that says whose a row is, called `column`.
    pub fn people(
        &self,
        rows: &[Held],
        takes: Option<usize>,
        column: &str,
    ) -> Result<(Vec<Person>, Vec<String>), String> {
        let from = match self {
            From::Known(people, warnings) => return Ok((people.clone(), warnings.clone())),
            From::Rows(from) => from,
        };
        let (people, warnings) = days_off(&from.settings, &from.lists, from.read(rows, takes))?;
        if people.is_empty() {
            return Err(format!(
                "No row says whose it is: the {column} column is empty"
            ));
        }
        check(&people)?;
        Ok((people, warnings))
    }
}

/// Says what is wrong with the people, if anything. Go's `checkPeople`.
fn check(people: &[Person]) -> Result<(), String> {
    if people.is_empty() {
        return Err("Add the people who take the rows".into());
    }
    if people.len() > MAX_PEOPLE {
        return Err(format!("Add up to {MAX_PEOPLE} people"));
    }
    let mut seen = HashSet::new();
    for p in people {
        let name = p.name.trim();
        if name.is_empty() {
            return Err("Give each person a name".into());
        }
        if !seen.insert(go_lower(name)) {
            return Err(format!("{name} is on the list twice"));
        }
        if p.limit < 0 {
            return Err(format!("{name} can't take fewer than 0 rows"));
        }
    }
    Ok(())
}

/// A column of `l` by its name, none when that is empty; `what` says what
/// it holds.
fn column(l: &List, name: &str, what: &str) -> Result<Option<usize>, String> {
    if name.trim().is_empty() {
        return Ok(None);
    }
    match l.col(name) {
        Some(i) => Ok(Some(i)),
        None => Err(format!(
            "{} has no column called {} for {what}",
            l.name,
            go_quote(name)
        )),
    }
}

/// Those typed, then those of the people list, with their days off. Go's
/// `peopleOf`.
fn typed_and_listed(r: &Settings, lists: &Lists) -> Result<(Vec<Person>, Vec<String>), String> {
    let mut people: Vec<Person> = r
        .people
        .iter()
        .map(|p| Person {
            name: p.name.clone(),
            of: p.r#match.clone(),
            limit: p.limit.into(),
            off: p
                .off
                .iter()
                .filter_map(|d| parse_date(d))
                .map(|t| day_of(&t))
                .collect(),
            lat: p.lat,
            lon: p.lon,
            start: p.start.clone(),
            end: p.end.clone(),
        })
        .collect();
    if !r.people_list.is_empty() {
        let l = lists.get(&list_key(&r.people_list)).ok_or_else(|| {
            format!(
                "There's no list called {} for the people",
                go_quote(&r.people_list)
            )
        })?;
        read_list(r, l, &mut people)?;
        if people.is_empty() {
            return Err(format!("{} has nobody in it", l.name));
        }
    }
    days_off(r, lists, people)
}

fn read_list(r: &Settings, l: &List, people: &mut Vec<Person>) -> Result<(), String> {
    let find =
        |set: &str, names: &[&str], what: &str| column(l, or(set, guess(&l.header, names)), what);
    let name = find(
        &r.people_name,
        &["name", "salesperson", "person", "employee"],
        "each person's name",
    )?
    .ok_or_else(|| format!("Pick the column of {} with each person's name", l.name))?;
    let of = find(
        &r.people_match,
        &["area", "region", "territory", "zone"],
        "what they take",
    )?;
    let lat = find(&r.people_lat, &["lat", "latitude"], "where they start")?;
    let lon = find(
        &r.people_lon,
        &["lon", "lng", "long", "longitude"],
        "where they start",
    )?;
    let start = find(
        &r.people_start,
        &["start", "starts", "starttime", "from"],
        "when they start",
    )?;
    let end = find(
        &r.people_end,
        &["end", "ends", "endtime", "finish", "until"],
        "when they finish",
    )?;
    let limit = find(
        &r.people_limit,
        &["limit", "most", "max", "maxvisits"],
        "the most they take",
    )?;
    for row in &l.rows {
        let row = row.as_slice();
        let name = row.cell(Some(name));
        if name.is_empty() {
            continue;
        }
        let limit = number(row.cell(limit)).filter(|n| *n > 0.0);
        #[allow(clippy::cast_possible_truncation)]
        people.push(Person {
            name: name.to_owned(),
            of: row.cell(of).to_owned(),
            limit: limit.map_or(0, |n| n as i64),
            off: HashSet::new(),
            lat: number(row.cell(lat)).unwrap_or(0.0),
            lon: number(row.cell(lon)).unwrap_or(0.0),
            start: row.cell(start).to_owned(),
            end: row.cell(end).to_owned(),
        });
    }
    Ok(())
}

/// The columns of a list of days off.
struct OffColumns {
    date: Option<usize>,
    who: Option<usize>,
    end: Option<usize>,
}

/// Gives people their days off, from the plan's list of them and from the
/// company's. Also says which names in the plan's list nobody has. Go's
/// `withDaysOff`.
fn days_off(
    r: &Settings,
    lists: &Lists,
    mut people: Vec<Person>,
) -> Result<(Vec<Person>, Vec<String>), String> {
    // A day off names its person by name, or by the value they take rows
    // with, such as their salesperson_id. A name goes first.
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, p) in people.iter().enumerate() {
        let of = go_lower(p.of.trim());
        if !of.is_empty() && !of.contains([',', ';']) {
            by_name.insert(of, i);
        }
    }
    for (i, p) in people.iter().enumerate() {
        by_name.insert(go_lower(p.name.trim()), i);
    }
    let mut unknown = BTreeSet::new();
    if !r.days_off_list.is_empty() {
        let l = lists.get(&list_key(&r.days_off_list)).ok_or_else(|| {
            format!(
                "There's no list called {} for the days off",
                go_quote(&r.days_off_list)
            )
        })?;
        let find = |set: &str, names: &[&str]| l.col(or(set, guess(&l.header, names)));
        let date = find(
            &r.days_off_date,
            &["date", "dayoff", "startdate", "from", "leavedate"],
        );
        if date.is_none() {
            return Err(format!(
                "Pick the column of {} with each day off's date",
                l.name
            ));
        }
        let who = find(
            &r.days_off_person,
            &["person", "name", "salesperson", "employee", "who"],
        );
        let end = find(
            &r.days_off_end,
            &["end", "enddate", "to", "until", "lastday"],
        );
        if !r.days_off_person.is_empty() && who.is_none() {
            return Err(format!(
                "{} has no column called {}",
                l.name,
                go_quote(&r.days_off_person)
            ));
        }
        add_days_off(
            l,
            &OffColumns { date, who, end },
            &by_name,
            &mut people,
            &mut |who| {
                if !unknown.contains(who) {
                    unknown.insert(who.to_owned());
                }
            },
        );
    }
    if let Some(l) = lists.get(&list_key(COMPANY_DAYS_OFF)) {
        if !r.ignore_company_days_off {
            let at = OffColumns {
                who: Some(0),
                date: Some(1),
                end: Some(2),
            };
            // The company's days off name people of every plan; one not in
            // this plan is no news.
            add_days_off(l, &at, &by_name, &mut people, &mut |_| {});
        }
    }
    let warnings = unknown
        .into_iter()
        .map(|who| format!("{who} has days off but isn't among the people"))
        .collect();
    Ok((people, warnings))
}

fn add_days_off(
    l: &List,
    at: &OffColumns,
    by_name: &HashMap<String, usize>,
    people: &mut [Person],
    unknown: &mut dyn FnMut(&str),
) {
    for row in &l.rows {
        let row = row.as_slice();
        let Some(from) = parse_date(row.cell(at.date)) else {
            continue;
        };
        let start = (from.unix(), from.nsec);
        let last = parse_date(row.cell(at.end))
            .map(|t| (t.unix(), t.nsec))
            .filter(|t| *t >= start && *t < (start.0 + LONGEST_OFF, start.1))
            .unwrap_or(start);
        let first_day = day_of(&from);
        let days = (0..)
            .take_while(|n| (start.0 + n * 86_400, start.1) <= last)
            .map(|n| first_day + n);
        let who = row.cell(at.who);
        if who.is_empty() {
            for d in days {
                for p in people.iter_mut() {
                    p.off.insert(d);
                }
            }
            continue;
        }
        match by_name
            .get(lower(who).as_ref())
            .and_then(|i| people.get_mut(*i))
        {
            Some(p) => p.off.extend(days),
            None => unknown(who),
        }
    }
}

/// Keeps the first value that isn't empty.
fn first(kept: &mut String, v: &str) {
    if kept.is_empty() && !v.is_empty() {
        v.clone_into(kept);
    }
}

impl FromRows {
    /// One person for each value of the match column, in the order they
    /// first come, named by the name column when there is one. Go's
    /// `peopleFromRows`.
    fn read(&self, rows: &[Held], takes: Option<usize>) -> Vec<Person> {
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut people: Vec<Person> = Vec::new();
        for h in rows {
            let of = h.row.cell(takes);
            if of.is_empty() {
                continue;
            }
            let low = lower(of);
            let i = match at.get(low.as_ref()) {
                Some(&i) => i,
                None => {
                    people.push(Person {
                        of: of.to_owned(),
                        ..Person::default()
                    });
                    *at.entry(low.into_owned()).or_insert(people.len() - 1)
                }
            };
            let Some(p) = people.get_mut(i) else {
                continue;
            };
            first(&mut p.name, h.row.cell(self.name));
            first(&mut p.start, h.row.cell(self.start));
            first(&mut p.end, h.row.cell(self.end));
            if p.lat == 0.0 && p.lon == 0.0 {
                let lat = number(h.row.cell(self.lat));
                if let (Some(lat), Some(lon)) = (lat, number(h.row.cell(self.lon))) {
                    if on_earth(lat, lon) {
                        (p.lat, p.lon) = (lat, lon);
                    }
                }
            }
        }
        let mut names: HashMap<String, usize> = HashMap::new();
        for p in &mut people {
            if p.name.is_empty() {
                p.name.clone_from(&p.of);
            }
            *names.entry(go_lower(&p.name)).or_default() += 1;
        }
        // Two people with the same name, such as two Budis, keep their
        // value beside it so the plan tells them apart.
        for p in &mut people {
            let several = names.get(&go_lower(&p.name)).is_some_and(|n| *n > 1);
            if several && !eq_fold(&p.name, &p.of) {
                p.name = format!("{} ({})", p.name, p.of);
            }
        }
        people
    }
}

/// Whose values are remembered at most, so that a column of millions of
/// them takes no more memory.
const REMEMBERED: usize = 10_000;

/// Who may take which rows. Go's `takes`.
pub struct Takers {
    col: Option<usize>,
    /// The values each person takes; none when they take any row.
    values: Vec<Option<Vec<String>>>,
    /// Who takes the values met so far.
    met: HashMap<String, Arc<[usize]>>,
    everyone: Arc<[usize]>,
}

impl Takers {
    pub fn new(col: Option<usize>, people: &[Person]) -> Takers {
        let values = people.iter().map(|p| {
            // A person can match several values, such as "north, east".
            let of = p.of.trim();
            let parts = of.split([',', ';']).filter(|v| !v.is_empty());
            (!of.is_empty()).then(|| parts.map(|v| v.trim().to_owned()).collect())
        });
        Takers {
            col,
            values: values.collect(),
            met: HashMap::new(),
            everyone: (0..people.len()).collect(),
        }
    }

    /// Whether rows go to people by a column of theirs.
    pub fn by_column(&self) -> bool {
        self.col.is_some()
    }

    /// The people who may take a row, in their order.
    pub fn of(&mut self, row: &(impl Cells + ?Sized)) -> Arc<[usize]> {
        if self.col.is_none() {
            return Arc::clone(&self.everyone);
        }
        let v = row.cell(self.col);
        if let Some(who) = self.met.get(v) {
            return Arc::clone(who);
        }
        let takes = |values: &Option<Vec<String>>| match values {
            None => true,
            Some(values) => values.iter().any(|of| eq_fold(of, v)),
        };
        let who = self.values.iter().enumerate();
        let who: Arc<[usize]> = who.filter(|(_, of)| takes(of)).map(|(i, _)| i).collect();
        if self.met.len() < REMEMBERED {
            self.met.insert(v.to_owned(), Arc::clone(&who));
        }
        who
    }
}
