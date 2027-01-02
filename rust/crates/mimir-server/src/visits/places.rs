// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where each list of a history is read from. A list comes from the request's
//! own upload or connection, as every history did before lists had places of
//! their own, or from a place of its own: a saved connection (a database, an
//! app's web API, or storage) or saved data.
//!
//! However many lists there are, they are held in no more memory than a
//! history of three lists and its details was: the memory for the rows read
//! by a query is shared out between them, and files, storage and saved data
//! together stay within [`MAX_TOTAL_BYTES`].

use kakarot::Result;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::history::{Place, Spec};
use super::reading::MAX_CSV_BYTES;
use super::records::capital;
use super::service::Visits;
use crate::auth::internal;
use crate::connections::conns;
use crate::connections::store as saved;
use crate::datasets;
use crate::files;
use crate::storage;
use crate::text::go_quote;

/// The most lists a history reads.
pub use mimir_visits::records::MAX_LOGS;

/// The most bytes of uploads, storage files and saved data one history holds
/// together: four of the biggest uploads, as much as three lists and their
/// details could hold before.
pub const MAX_TOTAL_BYTES: usize = 4 * MAX_CSV_BYTES;

/// The lists whose rows are read by a query share the memory that three
/// lists and their details each had a share of.
pub const SHARED_BY: usize = 4;

/// How one table of a history is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read<'a> {
    /// Its file in the request, or kept with the model.
    Upload,
    /// Its query on the request's or the model's own connection.
    Shared(&'a str),
    /// Its query (a file's path, for storage) on a saved connection.
    Own {
        connection_id: &'a str,
        query: &'a str,
    },
    /// The rows of saved data.
    Saved(&'a str),
}

impl Read<'_> {
    /// Whether it runs a query, which only people who may query databases
    /// may do.
    pub fn queries(&self) -> bool {
        matches!(self, Read::Shared(_) | Read::Own { .. })
    }
}

/// The query and place of table `i` of a spec, -1 the details.
fn parts(spec: &Spec, i: i64) -> Option<(&str, &Place)> {
    if i < 0 {
        return spec.details.as_ref().map(|d| (d.query.as_str(), &d.from));
    }
    let l = usize::try_from(i).ok().and_then(|i| spec.logs.get(i))?;
    Some((l.query.as_str(), &l.from))
}

/// How table `i` of a spec is read, -1 the details.
pub fn read_of(spec: &Spec, i: i64) -> Read<'_> {
    let Some((query, from)) = parts(spec, i) else {
        return Read::Upload;
    };
    if !from.dataset_id.is_empty() {
        Read::Saved(&from.dataset_id)
    } else if !from.connection_id.is_empty() {
        Read::Own {
            connection_id: &from.connection_id,
            query,
        }
    } else if !query.is_empty() {
        Read::Shared(query)
    } else {
        Read::Upload
    }
}

/// Every table of a spec, the logs in order and then the details as -1.
pub fn tables(spec: &Spec) -> Vec<i64> {
    let logs = (0..spec.logs.len()).map(|i| i as i64);
    logs.chain(spec.details.as_ref().map(|_| -1)).collect()
}

/// Whether any table is read some other way than from an upload: then the
/// model can be taught again on fresh rows.
pub fn reads_again(spec: &Spec) -> bool {
    tables(spec)
        .into_iter()
        .any(|i| read_of(spec, i) != Read::Upload)
}

/// Whether any table runs a query.
pub fn any_query(spec: &Spec) -> bool {
    tables(spec).into_iter().any(|i| read_of(spec, i).queries())
}

/// Whether any table runs a query on the request's or the model's own
/// connection.
pub fn any_shared(spec: &Spec) -> bool {
    tables(spec)
        .into_iter()
        .any(|i| matches!(read_of(spec, i), Read::Shared(_)))
}

/// What table `i` holds, as people call it.
pub fn what(spec: &Spec, i: i64) -> String {
    if i < 0 {
        return "details".into();
    }
    match usize::try_from(i).ok().and_then(|i| spec.logs.get(i)) {
        Some(l) if !l.name.trim().is_empty() => l.name.replace('_', " "),
        _ => format!("list {}", i + 1),
    }
}

/// Why the places of a spec's tables can't be used, for people.
pub fn check(spec: &Spec) -> std::result::Result<(), String> {
    for i in tables(spec) {
        let Some((query, from)) = parts(spec, i) else {
            continue;
        };
        let what = what(spec, i);
        for id in [&from.connection_id, &from.dataset_id] {
            if !id.is_empty() && !crate::accounts::service::valid_id(id) {
                return Err(format!(
                    "The {what} come from a place that isn't there. Pick it again."
                ));
            }
        }
        if !from.connection_id.is_empty() && !from.dataset_id.is_empty() {
            return Err(format!(
                "Give the {what} one place: a saved connection or saved data, not both."
            ));
        }
        if !from.dataset_id.is_empty() && !query.is_empty() {
            return Err(format!(
                "The {what} are saved data, so they are read as they are. Leave their query out."
            ));
        }
        if !from.connection_id.is_empty() && query.is_empty() {
            return Err(format!(
                "Say what to read of the {what}: a query, or the path of a file in storage."
            ));
        }
    }
    Ok(())
}

/// A saved connection a table is read through.
pub enum Opened {
    /// A database or an app: its query runs there.
    Query { driver: String, dsn: String },
    /// Storage: its query is the path of a CSV file, or a folder of them.
    Storage(conns::Storage),
}

/// An answer, or for people why there is none.
pub type Told<T> = std::result::Result<T, String>;

impl Visits {
    /// The saved connection `id` of `team` that the `what` are read through;
    /// or why it can't be, for people.
    pub(super) async fn open_place(
        &self,
        db: &AsyncPgDb,
        team: &str,
        what: &str,
        id: &str,
    ) -> Result<Told<Opened>> {
        let gone = || {
            Ok(Err(format!(
                "The connection the {what} come from isn't there any more. Pick another one."
            )))
        };
        if !crate::accounts::service::valid_id(id) {
            return gone();
        }
        let secrets = self
            .secrets
            .as_ref()
            .ok_or_else(|| internal("connections", "no secret key"))?;
        let c = match saved::get(db, secrets, id).await? {
            Some(c) if c.team_id == team => c,
            _ => return gone(),
        };
        if conns::is_storage(&c.kind) {
            return Ok(Ok(Opened::Storage(conns::storage(
                &c.kind,
                &c.settings,
                &c.secret,
            ))));
        }
        if !conns::is_database(&c.kind) && c.kind != crate::connections::webapi::DRIVER {
            return Ok(Err(format!(
                "The {what} can't be read through {}. Pick a database, an app or storage.",
                go_quote(&c.name)
            )));
        }
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        self.conns.check_source(&driver, dsn.trim())?;
        Ok(Ok(Opened::Query { driver, dsn }))
    }

    /// The rows of saved data `id` of `team`, as a CSV of at most `room`
    /// bytes; or why they can't be read, for people.
    pub(super) async fn saved_rows(
        &self,
        db: &AsyncPgDb,
        team: &str,
        what: &str,
        id: &str,
        room: usize,
    ) -> Result<Told<Vec<u8>>> {
        let gone = || {
            Ok(Err(format!(
                "The saved data the {what} come from isn't there any more. Pick it again."
            )))
        };
        if !crate::accounts::service::valid_id(id) {
            return gone();
        }
        let d = match datasets::store::get(db, id).await? {
            Some(d) if d.team_id.as_deref() == Some(team) => d,
            _ => return gone(),
        };
        if datasets::archives::is_archive(d.kind) {
            return Ok(Err(format!(
                "{} holds photos or sounds, not rows. Pick saved data that is a table for the {what}.",
                go_quote(&d.name)
            )));
        }
        let path = datasets::keep::file_path(&self.data, &d);
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        if usize::try_from(size).unwrap_or(usize::MAX) > room {
            return Ok(Err(too_much()));
        }
        match files::read(&path).await {
            Ok(b) if b.len() <= room => Ok(Ok(b)),
            Ok(_) => Ok(Err(too_much())),
            Err(_) => gone(),
        }
    }
}

/// The file or files at `path` in storage, at most `room` bytes; or why they
/// can't be read, for people.
pub async fn storage_rows(conn: &conns::Storage, path: &str, room: usize) -> Told<Vec<u8>> {
    let said = |why: String| capital(&why) + ".";
    let client = storage::Client::new(conn).map_err(said)?;
    client.table(path, room).await.map_err(said)
}

/// Why the files and saved data of a history are too big.
pub fn too_much() -> String {
    format!(
        "The files and saved data of these lists are too big together. Up to {} MB of them work here; read the bigger lists from a database instead.",
        MAX_TOTAL_BYTES >> 20
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::visits::history::{Details, Log};

    fn log(query: &str, connection_id: &str, dataset_id: &str) -> Log {
        Log {
            name: "visits".into(),
            who: "id".into(),
            when: "day".into(),
            query: query.into(),
            from: Place {
                connection_id: connection_id.into(),
                dataset_id: dataset_id.into(),
            },
            ..Log::default()
        }
    }

    const ID: &str = "0190a4c8-7d0e-7a52-9a4c-3f2b1e0d9c8b";

    #[test]
    fn each_table_is_read_its_own_way() {
        let spec = Spec {
            logs: vec![
                log("", "", ""),
                log("SELECT 1", "", ""),
                log("SELECT 2", ID, ""),
                log("", "", ID),
            ],
            details: Some(Details {
                query: "SELECT d".into(),
                ..Details::default()
            }),
            ..Spec::default()
        };
        assert_eq!(tables(&spec), vec![0, 1, 2, 3, -1]);
        assert_eq!(read_of(&spec, 0), Read::Upload);
        assert_eq!(read_of(&spec, 1), Read::Shared("SELECT 1"));
        assert_eq!(
            read_of(&spec, 2),
            Read::Own {
                connection_id: ID,
                query: "SELECT 2"
            }
        );
        assert_eq!(read_of(&spec, 3), Read::Saved(ID));
        assert_eq!(read_of(&spec, -1), Read::Shared("SELECT d"));
        assert_eq!(read_of(&spec, 9), Read::Upload);
        assert!(reads_again(&spec) && any_query(&spec) && any_shared(&spec));
        assert_eq!(check(&spec), Ok(()));
    }

    #[test]
    fn an_old_spec_reads_as_before() {
        let spec = Spec {
            logs: vec![log("", "", ""), log("", "", "")],
            ..Spec::default()
        };
        assert!(!reads_again(&spec) && !any_query(&spec));
        let spec = Spec {
            logs: vec![log("SELECT 1", "", "")],
            ..Spec::default()
        };
        assert!(reads_again(&spec) && any_shared(&spec));
    }

    #[test]
    fn a_place_must_be_whole() {
        let bad = |l: Log| {
            check(&Spec {
                logs: vec![l],
                ..Spec::default()
            })
            .unwrap_err()
        };
        assert!(bad(log("q", ID, ID)).contains("one place"));
        assert!(bad(log("q", "", ID)).contains("Leave their query out"));
        assert!(bad(log("", ID, "")).contains("a query, or the path"));
        assert!(bad(log("q", "nope", "")).contains("isn't there"));
        let saved = Spec {
            logs: vec![log("", "", ID)],
            ..Spec::default()
        };
        assert!(reads_again(&saved) && !any_query(&saved));
    }

    #[test]
    fn says_what_each_table_is() {
        let mut spec = Spec {
            logs: vec![log("", "", ""), log("", "", "")],
            ..Spec::default()
        };
        spec.logs[0].name = "site_visits".into();
        spec.logs[1].name = " ".into();
        assert_eq!(what(&spec, 0), "site visits");
        assert_eq!(what(&spec, 1), "list 2");
        assert_eq!(what(&spec, -1), "details");
    }
}
