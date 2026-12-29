// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The memory a server has for training when nobody set a budget
//! (`memguard.Detect` in the Go server, the part a sample needs).

use std::path::Path;

/// The share of the container's or machine's memory the server may use.
const SHARE: f64 = 0.85;

/// What `$GOMEMLIMIT`, the container or the machine allows, in bytes; 0
/// when nothing says.
pub fn memory() -> i64 {
    if let Some(n) = std::env::var("GOMEMLIMIT").ok().and_then(|s| limit(&s)) {
        return n;
    }
    let machine = machine(Path::new("/proc/meminfo"));
    let all = match container(Path::new("/sys/fs/cgroup"), machine) {
        0 => machine,
        n => n,
    };
    (all as f64 * SHARE) as i64
}

/// Reads `$GOMEMLIMIT` as Go's runtime does: bytes, or with one of its
/// units.
fn limit(s: &str) -> Option<i64> {
    let units = [
        ("KiB", 1_i64 << 10),
        ("MiB", 1 << 20),
        ("GiB", 1 << 30),
        ("TiB", 1 << 40),
        ("B", 1),
    ];
    let (digits, unit) = units
        .iter()
        .find_map(|(unit, n)| Some((s.strip_suffix(unit)?, *n)))
        .unwrap_or((s, 1));
    digits
        .parse::<i64>()
        .ok()?
        .checked_mul(unit)
        .filter(|&n| n > 0 && n < i64::MAX)
}

/// The memory limit of this process's container, or 0 without one.
fn container(root: &Path, machine: i64) -> i64 {
    for file in ["memory.max", "memory/memory.limit_in_bytes"] {
        let Ok(text) = std::fs::read_to_string(root.join(file)) else {
            continue;
        };
        // The older one says "no limit" with a number near the largest.
        return match text.trim().parse::<i64>() {
            Ok(n) if n > 0 && (machine <= 0 || n < machine) => n,
            _ => 0,
        };
    }
    0
}

/// The machine's memory, or 0 where it can't be read.
fn machine(meminfo: &Path) -> i64 {
    let text = std::fs::read_to_string(meminfo).unwrap_or_default();
    text.lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| {
            rest.trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<i64>()
                .ok()
        })
        .and_then(|kb| kb.checked_mul(1024))
        .unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_machine_allows() {
        assert_eq!(limit("4GiB"), Some(4 << 30));
        assert_eq!(limit("1000"), Some(1000));
        assert_eq!(limit("off"), None);
        assert!(memory() > 0);
        let dir = std::env::temp_dir().join(format!("mimir-cgroup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (text, want) in [("max\n", 0), ("4096\n", 4096), ("9999999\n", 0)] {
            std::fs::write(dir.join("memory.max"), text).unwrap();
            assert_eq!(container(&dir, 1 << 20), want, "{text}");
        }
        std::fs::write(
            dir.join("meminfo"),
            "MemFree: 1 kB\nMemTotal:     2048 kB\n",
        )
        .unwrap();
        assert_eq!(machine(&dir.join("meminfo")), 2 << 20);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
