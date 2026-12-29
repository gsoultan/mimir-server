// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Release versions, compared the way the Go server compares them:
//! internal/update/version.go.

use std::cmp::Ordering;

/// Whether version `a` is newer than version `b`. Both are release
/// versions such as "0.4.1" or "v0.5.0-rc.1"; a leading "v" is ignored. A
/// version that isn't one, such as "dev", is never newer and everything is
/// newer than it.
pub fn newer(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(a), Some(b)) => a.compare(&b) == Ordering::Greater,
    }
}

/// Whether `v` is a release version rather than a development build.
pub fn is_release(v: &str) -> bool {
    parse(v).is_some()
}

/// `v` without its leading "v".
pub fn bare(v: &str) -> &str {
    v.strip_prefix('v').unwrap_or(v)
}

struct Version<'a> {
    numbers: [i64; 3],
    pre: &'a str,
}

fn parse(v: &str) -> Option<Version<'_>> {
    let v = bare(v.trim());
    let v = v.split_once('+').map_or(v, |(v, _)| v); // build metadata doesn't count
    let (core, pre) = v.split_once('-').unwrap_or((v, ""));
    let mut parts = core.split('.').map(|p| number(p).filter(|n| *n >= 0));
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(Version { numbers, pre })
}

fn number(s: &str) -> Option<i64> {
    s.parse().ok()
}

impl Version<'_> {
    fn compare(&self, other: &Version<'_>) -> Ordering {
        self.numbers
            .cmp(&other.numbers)
            .then_with(|| match (self.pre, other.pre) {
                (a, b) if a == b => Ordering::Equal,
                // 1.0.0 is newer than 1.0.0-rc.1.
                ("", _) => Ordering::Greater,
                (_, "") => Ordering::Less,
                (a, b) => compare_pre(a, b),
            })
    }
}

/// Compares pre-release parts the way semver does: numbers by value, words
/// by text, numbers before words, and more parts after fewer.
fn compare_pre(a: &str, b: &str) -> Ordering {
    let one = |a: &str, b: &str| match (number(a), number(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    };
    a.split('.')
        .zip(b.split('.'))
        .map(|(a, b)| one(a, b))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a.split('.').count().cmp(&b.split('.').count()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go's `TestNewer`, and a few more.
    #[test]
    fn newer_as_go_says() {
        for (a, b, want) in [
            ("0.4.0", "0.3.9", true),
            ("v0.4.0", "0.4.0", false),
            ("0.10.0", "0.9.1", true),
            ("1.0.0", "1.0.0-rc.1", true),
            ("1.0.0-rc.2", "1.0.0-rc.1", true),
            ("1.0.0-rc.10", "1.0.0-rc.9", true),
            ("1.0.0-rc.1", "1.0.0", false),
            ("0.4.0", "dev", true),
            ("dev", "0.4.0", false),
            ("0.4", "0.3.0", false),
            ("0.3.0", "0.4.0", false),
            ("1.0.0-rc.1.1", "1.0.0-rc.1", true),
            ("1.0.0-beta", "1.0.0-1", true),
            ("1.0.0+two", "1.0.0+one", false),
            ("1.0.0.0", "0.9.0", false),
        ] {
            assert_eq!(newer(a, b), want, "newer({a}, {b})");
        }
    }
}
