// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A visit plan worked out: who visits which customer on which day, the
//! ones worth the most first, as internal/api's `makePlan` works it out.
//!
//! It goes in steps, since asking a model about the customers is the
//! server's work: [`Start`] reads the customers' table, [`Customers`] are
//! those to plan with what to ask about each, and [`Days`] plans each
//! salesperson's days, which many threads may share.

mod customers;
mod dates;
mod days;
mod people;
mod ranker;
mod settings;
mod table;

pub use customers::{check_header, Customers, Fields, Input, Start};
pub use dates::{date_only, plan_dates};
pub use days::{outcome, Days, Made, Outcome, Summary};
pub use people::{check_salespeople, first_n, read_salespeople};
pub use ranker::{about_visits, expected, Answer, Answers, Ranker, WITHIN};
pub use settings::{
    day_off_json, days_off_from_json, Person, Settings, FROM_FORECAST, FROM_QUERY, FROM_UPLOAD,
};
pub use table::{count_rows, Table};

/// The most customers one plan reads.
pub const MAX_CUSTOMERS: usize = 1_000_000;
/// The most salespeople one plan plans for.
pub const MAX_SALESPEOPLE: usize = 5000;
/// The most days ahead a plan looks.
pub const MAX_DAYS: i64 = 7;

/// "1 thing is" or "n things are", from the two forms. Go's `plural`.
pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}
