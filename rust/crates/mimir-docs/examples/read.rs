// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Prints the text of a file, as the server reads it.

fn main() {
    for name in std::env::args().skip(1) {
        let Some(kind) = mimir_docs::Kind::of_file(&name) else {
            eprintln!("{name}: this kind of file isn't read");
            continue;
        };
        let b = std::fs::read(&name).unwrap_or_default();
        match mimir_docs::read(kind, &b, &|| false) {
            Ok(text) => println!("{text}"),
            Err(e) => eprintln!("{name}: {e}"),
        }
    }
}
