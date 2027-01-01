// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a program that logs says when something in it panics.
#![allow(clippy::panic, clippy::unwrap_used)]

use std::panic::catch_unwind;
use std::process::Command;

/// Set in the program this test starts, which is itself.
const INSIDE: &str = "MIMIR_LOG_TEST_PANICS";

#[test]
fn a_panic_is_one_line_that_says_where_it_was() {
    if std::env::var_os(INSIDE).is_some() {
        mimir_log::panics();
        assert!(catch_unwind(|| panic!("no luck {}", 7)).is_err());
        assert!(catch_unwind(|| std::panic::panic_any(7)).is_err());
        return;
    }
    let ran = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_panic_is_one_line_that_says_where_it_was"])
        .arg("--nocapture")
        .env(INSIDE, "1")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stderr).unwrap();
    let lines: Vec<serde_json::Value> = said
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{said}");
    for (line, panic) in lines.iter().zip(["no luck 7", ""]) {
        assert_eq!(line["level"], "ERROR");
        assert_eq!(line["msg"], "panic");
        assert_eq!(line["panic"], panic);
        let at = line["at"].as_str().unwrap().replace('\\', "/");
        assert!(at.contains("mimir-log/tests/panics.rs:"), "{at}");
    }
}
