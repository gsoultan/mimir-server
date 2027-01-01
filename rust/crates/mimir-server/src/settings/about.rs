// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GetAbout`: which version runs and what it is built on.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use kakarot::{grpcx, Ctx};
use mimir_api::mimir::v1 as pb;

use super::service::{endpoint, Settings};
use super::updates::version;
use crate::accounts::service::{timestamp, SettingsService};

/// The versions the connected workers told when they joined, one entry for
/// each link. Whoever keeps the links fills it in.
pub type WorkerVersions = Rc<dyn Fn() -> Vec<String>>;

/// The mimir projects the server is built on, by crate name, in the order
/// the About page lists them.
const PARTS: [(&str, &str); 7] = [
    ("ferrostat", "github.com/gsoultan/ferrostat"),
    ("mim", "github.com/gsoultan/mimir-model"),
    ("stormbreaker", "github.com/gsoultan/stormbreaker"),
    ("kinetio", "github.com/gsoultan/kinetio"),
    ("kinetio-http", "github.com/gsoultan/kinetio-http"),
    ("dbio-core", "github.com/gsoultan/dbio"),
    ("kakarot", "github.com/gsoultan/beerus"),
];

/// Every crate this workspace builds with, and at which version.
const LOCK: &str = include_str!("../../../../Cargo.lock");

/// The source revision the program was built from, when it was committed
/// and whether there were uncommitted changes, told by whoever builds it.
const COMMIT: Option<&str> = option_env!("MIMIR_COMMIT");
const COMMIT_TIME: Option<&str> = option_env!("MIMIR_COMMIT_TIME");
const MODIFIED: Option<&str> = option_env!("MIMIR_MODIFIED");

static STARTED: OnceLock<DateTime<Utc>> = OnceLock::new();

/// When this process started: when this was first asked, which `main` does
/// before anything else.
pub fn started() -> DateTime<Utc> {
    *STARTED.get_or_init(Utc::now)
}

/// Whether `args` only ask which version this is.
#[must_use]
pub fn version_asked(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "version")
        || args.iter().any(|a| a == "-version" || a == "--version")
}

/// Adds the call to `settings`.
pub(super) fn serve(
    s: &Rc<Settings>,
    workers: Option<WorkerVersions>,
    settings: &grpcx::Service<SettingsService>,
) {
    let answer = async move |_: &Settings, _: Ctx, _: pb::GetAboutRequest| {
        let mut res = about();
        res.worker_versions = workers.as_ref().map(|w| w()).unwrap_or_default();
        Ok(res)
    };
    settings.unary("GetAbout", endpoint(s, answer));
}

fn about() -> pb::GetAboutResponse {
    let (parts, dependencies) = modules(LOCK, "mimir-server");
    pb::GetAboutResponse {
        version: version().to_owned(),
        commit: COMMIT.unwrap_or_default().to_owned(),
        modified: MODIFIED == Some("true"),
        built: COMMIT_TIME
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| timestamp(t.to_utc())),
        started: Some(timestamp(started())),
        schema_version: mimir_store::schema::SCHEMA_VERSION,
        parts,
        dependencies,
        built_with: env!("MIMIR_BUILT_WITH").to_owned(),
        ..Default::default()
    }
}

/// One package in Cargo.lock.
#[derive(Default)]
struct Package<'a> {
    name: &'a str,
    version: &'a str,
    /// Not one of this workspace's own.
    outside: bool,
    /// "name", or "name version" where there are several.
    needs: Vec<&'a str>,
}

fn packages(lock: &str) -> Vec<Package<'_>> {
    let mut all: Vec<Package<'_>> = Vec::new();
    for line in lock.lines() {
        if line == "[[package]]" {
            all.push(Package::default());
        }
        let Some(package) = all.last_mut() else {
            continue;
        };
        let text = |rest: &'static str| line.strip_prefix(rest)?.strip_suffix('"');
        if let Some(name) = text("name = \"") {
            package.name = name;
        } else if let Some(version) = text("version = \"") {
            package.version = version;
        } else if line.starts_with("source = ") {
            package.outside = true;
        } else if let Some(need) = line.strip_prefix(" \"").and_then(|l| l.strip_suffix("\",")) {
            package.needs.push(need);
        }
    }
    all
}

/// The mimir projects and the other crates `root` is built with. Cargo.lock
/// covers every system, so a few may be for another one.
fn modules(lock: &str, root: &str) -> (Vec<pb::AboutModule>, Vec<pb::AboutModule>) {
    let all = packages(lock);
    let mut by_name: HashMap<&str, Vec<&Package<'_>>> = HashMap::new();
    for package in &all {
        by_name.entry(package.name).or_default().push(package);
    }
    let mut used = BTreeMap::new();
    let mut next = vec![root];
    while let Some(need) = next.pop() {
        let mut words = need.split(' ');
        let (name, version) = (words.next().unwrap_or_default(), words.next());
        let found = by_name
            .get(name)
            .and_then(|p| p.iter().find(|p| version.is_none_or(|v| v == p.version)));
        if let Some(package) = found {
            if used.insert((name, package.version), package).is_none() {
                next.extend(&package.needs);
            }
        }
    }
    let module = |path: &str, version: &str| pb::AboutModule {
        path: path.to_owned(),
        version: version.to_owned(),
    };
    let parts = PARTS.iter().filter_map(|(name, path)| {
        let (_, p) = used.iter().find(|((n, _), _)| n == name)?;
        Some(module(path, p.version))
    });
    let others = used
        .values()
        .filter(|p| p.outside && !PARTS.iter().any(|(name, _)| *name == p.name))
        .map(|p| module(p.name, p.version));
    (parts.collect(), others.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go's `TestAbout`, with a lock file of a few crates.
    #[test]
    fn what_it_is_built_on() {
        let lock = r#"
[[package]]
name = "a"
version = "1.0.0"
source = "registry"
dependencies = [
 "b 2.0.0",
]

[[package]]
name = "b"
version = "1.0.0"
source = "registry"

[[package]]
name = "b"
version = "2.0.0"
source = "registry"
dependencies = [
 "a",
 "kinetio",
]

[[package]]
name = "kinetio"
version = "0.3.4"
source = "registry"

[[package]]
name = "own"
version = "0.1.0"

[[package]]
name = "server"
version = "0.1.0"
dependencies = [
 "a",
 "own",
]

[[package]]
name = "unused"
version = "1.0.0"
source = "registry"
"#;
        let of = |modules: Vec<pb::AboutModule>| -> Vec<String> {
            let one = |m: &pb::AboutModule| format!("{} {}", m.path, m.version);
            modules.iter().map(one).collect()
        };
        let (parts, dependencies) = modules(lock, "server");
        assert_eq!(of(parts), ["github.com/gsoultan/kinetio 0.3.4"]);
        assert_eq!(of(dependencies), ["a 1.0.0", "b 2.0.0"]);
    }

    #[test]
    fn this_build() {
        let about = about();
        assert_eq!(about.version, version());
        assert_eq!(about.schema_version, 56);
        assert!(about.started.is_some());
        assert!(
            about.built_with.starts_with("Rust 1."),
            "{}",
            about.built_with
        );
        let has = |path: &str| about.parts.iter().any(|p| p.path == path);
        assert!(has("github.com/gsoultan/kinetio-http") && has("github.com/gsoultan/stormbreaker"));
        assert!(about.dependencies.iter().any(|d| d.path == "rustls"));
        assert!(!about
            .dependencies
            .iter()
            .any(|d| d.path.starts_with("mimir-")));
    }
}
