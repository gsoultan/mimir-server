// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! JSON passed on as it was sent, but for the space in it: what a model
//! reads keeps the order its writer gave it.

/// `json`, which is valid, without the space between its values. Go's
/// `json.Compact`.
pub fn compact(json: &str) -> String {
    squeeze(json, false)
}

/// The same with `<`, `>` and `&` written as `\u003c`, `\u003e` and
/// `\u0026`, as Go's `json.Marshal` writes raw JSON.
pub fn compact_safe(json: &str) -> String {
    squeeze(json, true)
}

fn squeeze(json: &str, safe: bool) -> String {
    let mut out = String::with_capacity(json.len());
    let (mut quoted, mut escaped) = (false, false);
    for c in json.chars() {
        match c {
            ' ' | '\t' | '\r' | '\n' if !quoted => continue,
            '"' if !escaped => quoted = !quoted,
            _ => {}
        }
        escaped = quoted && c == '\\' && !escaped;
        match c {
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' if safe => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_space_between_values_goes() {
        let sent = "{ \"b\" : [1, 2.50,\n\"a \\\" b <c>\"] , \"a\\\\\" :null }";
        let want = r#"{"b":[1,2.50,"a \" b <c>"],"a\\":null}"#;
        assert_eq!(compact(sent), want);
        let safe = want.replace('<', "\\u003c").replace('>', "\\u003e");
        assert_eq!(compact_safe(sent), safe);
    }
}
