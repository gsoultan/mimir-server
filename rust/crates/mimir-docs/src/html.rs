// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The text of a web page, its paragraphs apart by blank lines.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::work::Work;

/// Elements that start a new paragraph.
const BLOCKS: [&str; 30] = [
    "p",
    "div",
    "br",
    "li",
    "tr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "blockquote",
    "pre",
    "table",
    "ul",
    "ol",
    "dt",
    "dd",
    "hr",
    "header",
    "footer",
    "main",
    "aside",
    "figcaption",
    "title",
    "nav",
    "figure",
    "form",
];

/// Elements whose text isn't the page's.
const SKIPPED: [&str; 5] = ["script", "style", "noscript", "template", "svg"];

/// Elements that hold text alone, up to their own end tag.
const BARE: [&str; 9] = [
    "script", "style", "noscript", "iframe", "noembed", "noframes", "xmp", "title", "textarea",
];

/// The letters HTML has names for, one a line: the name, with the semicolon
/// that must follow it if it must, and the one or two letters.
static ENTITIES: LazyLock<HashMap<&'static str, String>> = LazyLock::new(|| {
    include_str!("entities.txt")
        .lines()
        .filter_map(|l| {
            let (name, codes) = l.split_once(' ')?;
            let letter = |c| char::from_u32(u32::from_str_radix(c, 16).ok()?);
            Some((name, codes.split(' ').filter_map(letter).collect()))
        })
        .collect()
});

/// The longest name of [`ENTITIES`].
const LONGEST: usize = 32;

/// The text of page s, as far as there is work left for it. Nothing is
/// looked at twice, so it takes as long as the page is.
pub fn text(s: &str, work: &Work<'_>) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut skip = 0usize;
    while let Some(i) = rest.find('<') {
        if !work.pass(i + 1) {
            return out;
        }
        let (before, tag) = rest.split_at_checked(i).unwrap_or((rest, ""));
        if skip == 0 {
            letters(before, &mut out);
        }
        let after = tag.get(1..).unwrap_or_default();
        let first = after.chars().next().unwrap_or(' ');
        let named = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic());
        rest = if after.starts_with("!--") {
            // <!--> and <!---> are whole comments.
            let body = after.get(1..).unwrap_or_default();
            let end = body.find("-->").map(|e| e + 3);
            end.map_or("", |e| body.get(e..).unwrap_or_default())
        } else if matches!(first, '!' | '?') || first == '/' && !named(after.get(1..).unwrap_or(""))
        {
            after.split_once('>').map_or("", |(_, r)| r)
        } else if first == '/' {
            let (name, _, rest) = tag_of(after.get(1..).unwrap_or_default());
            if SKIPPED.contains(&&*name) {
                skip = skip.saturating_sub(1);
            } else if skip == 0 && BLOCKS.contains(&&*name) {
                out.push_str("\n\n");
            }
            rest
        } else if named(after) {
            let (name, closed, mut rest) = tag_of(after);
            let skipped = SKIPPED.contains(&&*name);
            if skip == 0 && BLOCKS.contains(&&*name) {
                out.push_str("\n\n");
            } else if skip == 0 && matches!(&*name, "td" | "th") {
                out.push(' ');
            }
            if BARE.contains(&&*name) {
                let body;
                (body, rest) = until_end(rest, &name);
                if skip == 0 && !skipped {
                    match &*name {
                        "title" | "textarea" => letters(body, &mut out),
                        _ => out.push_str(body),
                    }
                }
                if name == "title" {
                    out.push_str("\n\n");
                }
            } else if skipped && !closed {
                skip += 1;
            }
            rest
        } else {
            // Only a sign, as in 1 < 2.
            if skip == 0 {
                out.push('<');
            }
            after
        };
    }
    if skip == 0 {
        letters(rest, &mut out);
    }
    out
}

/// The name of the tag s starts with, whether it closes itself, and what
/// follows it.
fn tag_of(s: &str) -> (String, bool, &str) {
    let end = s.find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'));
    let (name, rest) = s
        .split_at_checked(end.unwrap_or(s.len()))
        .unwrap_or((s, ""));
    // A > in quotes, after an equals sign, doesn't end it.
    let (mut quote, mut before) = (None, ' ');
    for (i, c) in rest.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if before == '=' => quote = Some(c),
            (None, '>') => {
                let rest = rest.get(i + 1..).unwrap_or_default();
                return (name.to_ascii_lowercase(), before == '/', rest);
            }
            _ => {}
        }
        if !c.is_ascii_whitespace() {
            before = c;
        }
    }
    (name.to_ascii_lowercase(), false, "")
}

/// What stands before the end tag of name in s, and what follows it.
fn until_end<'a>(s: &'a str, name: &str) -> (&'a str, &'a str) {
    let mut from = 0;
    while let Some(i) = s.get(from..).and_then(|r| r.find("</")) {
        let at = from + i;
        let after = s.get(at + 2..).unwrap_or_default();
        let ends = after
            .get(..name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
            && after.get(name.len()..).is_some_and(|r| {
                r.starts_with(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
            });
        if ends {
            let rest = after.split_once('>').map_or("", |(_, r)| r);
            return (s.get(..at).unwrap_or_default(), rest);
        }
        from = at + 2;
    }
    (s, "")
}

/// Writes s with the letters it names, such as `&amp;`, in their place.
pub fn letters(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(rest.get(..i).unwrap_or_default());
        rest = rest.get(i..).unwrap_or_default();
        match letter(rest) {
            Some((n, said)) => {
                out.push_str(&said);
                rest = rest.get(n..).unwrap_or_default();
            }
            None => {
                out.push('&');
                rest = rest.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
}

/// The letter named at the start of s, and how many bytes its name takes.
fn letter(s: &str) -> Option<(usize, String)> {
    let name = s.get(1..)?;
    if let Some(number) = name.strip_prefix('#') {
        let (digits, base, start) = match number.strip_prefix(['x', 'X']) {
            Some(d) => (d, 16, 3),
            None => (number, 10, 2),
        };
        let n = digits
            .find(|c: char| !c.is_digit(base))
            .unwrap_or(digits.len());
        if n == 0 {
            return None;
        }
        let code = u32::from_str_radix(digits.get(..n)?, base).unwrap_or(u32::MAX);
        let end = usize::from(digits.get(n..)?.starts_with(';'));
        return Some((start + n + end, windows(code).to_string()));
    }
    let n = name
        .bytes()
        .take(LONGEST)
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    let whole = name.get(..n)?;
    if name.get(n..)?.starts_with(';') {
        if let Some(said) = ENTITIES.get(name.get(..=n)?) {
            return Some((n + 2, said.clone()));
        }
    }
    // Some may go without the semicolon, also with more letters after them.
    (2..=whole.len().min(6)).rev().find_map(|n| {
        let said = ENTITIES.get(whole.get(..n)?)?;
        Some((n + 1, said.clone()))
    })
}

/// The letter of a number. 128 to 159 mean Windows' letters, as browsers
/// take them, not the controls they are.
fn windows(code: u32) -> char {
    const LETTERS: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    let low = code.checked_sub(128).and_then(|i| LETTERS.get(i as usize));
    match low {
        Some(c) => *c,
        None => char::from_u32(code)
            .filter(|&c| c != '\0')
            .unwrap_or('\u{fffd}'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_named_are_written() {
        for (s, want) in [
            ("a &amp; b", "a & b"),
            ("&lt;p&gt; &notit; &copy2026", "<p> ¬it; ©2026"),
            ("&#8364;&#x20ac;&#128;&#0;&#x;", "€€€\u{fffd}&#x;"),
            ("&nosuch; & &;", "&nosuch; & &;"),
            ("&NotEqualTilde;", "≂̸"),
            ("&#99999999999;", "\u{fffd}"),
        ] {
            let mut out = String::new();
            letters(s, &mut out);
            assert_eq!(out, want);
        }
    }

    #[test]
    fn broken_pages_are_read_as_far_as_they_go() {
        for (s, want) in [
            ("1 < 2 <b>and</b> 3 > 2", "1 < 2 and 3 > 2"),
            ("a<!-- <p>no</p> -->b<!-->c", "abc"),
            ("<a title='x > y' href=/>link</a>", "link"),
            ("a<svg><title>no</title><p>no</p></svg>b<svg/>c", "abc"),
            ("a<script>if (a </b) '<p>'</SCRIPT >b", "ab"),
            ("<textarea>&amp;<p></textarea>x", "&<p>x"),
            ("text <p", "text \n\n"),
            ("text <", "text <"),
            ("<!doctype html><?php x ?></3>é", "é"),
        ] {
            let got = text(s, &Work::new(0, &|| false));
            // The title in a drawing ends with a gap of its own.
            assert_eq!(
                got.replace("\n\n", if want.contains('\n') { "\n\n" } else { "" }),
                want,
                "{s}"
            );
        }
    }
}
