// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Values written the way Go's fmt writes them in messages and the audit
//! log.

/// A float64 as Go's `fmt.Sprint` and `%v` write it: the shortest digits
/// that read back the same, with an exponent when it is below -4 or at
/// least 6 (`strconv.FormatFloat(x, 'g', -1, 64)` with fmt's rule).
pub fn sprint_float(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0" } else { "0" }.into();
    }
    // Rust's `{:e}` gives the shortest digits too: "1.234567e6".
    let e = format!("{x:e}");
    let Some((mantissa, exp)) = e.split_once('e') else {
        return format!("{x}");
    };
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exp.unsigned_abs());
    }
    format!("{x}")
}

/// A whole number of seconds as Go's `time.Duration.String` writes it:
/// "24h0m0s", "15m0s", "59s".
pub fn duration_secs(secs: i64) -> String {
    let neg = secs < 0;
    let s = secs.unsigned_abs();
    let body = if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{}s", s / 60, s % 60)
    } else {
        format!("{}h{}m{}s", s / 3600, s / 60 % 60, s % 60)
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn floats_as_go_prints_them() {
        // What Go 1.25's fmt.Sprint wrote for each.
        for (x, want) in [
            (1234567.0, "1.234567e+06"),
            (123456.0, "123456"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e20, "1e+20"),
            (1e100, "1e+100"),
            (2.5, "2.5"),
            (-3.0, "-3"),
            (0.1 + 0.2, "0.30000000000000004"),
            (0.0, "0"),
            (f64::INFINITY, "+Inf"),
        ] {
            assert_eq!(sprint_float(x), want, "{x}");
        }
    }

    #[test]
    fn durations_as_go_prints_them() {
        for (s, want) in [
            (86400, "24h0m0s"),
            (90000, "25h0m0s"),
            (3600, "1h0m0s"),
            (31622400, "8784h0m0s"),
            (86401, "24h0m1s"),
            (900, "15m0s"),
            (59, "59s"),
            (0, "0s"),
        ] {
            assert_eq!(duration_secs(s), want);
        }
    }
}
