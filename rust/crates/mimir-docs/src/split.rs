// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Cuts a text into passages, each long enough to stand on its own and
//! short enough that several fit in a question.

use crate::read::Kind;

/// Passage sizes, in characters: a passage grows by paragraphs up to
/// TARGET, and a paragraph longer than MAX is cut at sentences, then at
/// spaces. About 4 characters make a token, so a passage is 200 to 400
/// tokens.
pub const TARGET: usize = 1000;
pub const MAX: usize = 1600;

/// How many characters of a heading every passage below it starts with. A
/// longer one is more than a passage needs to say what it is about, and with
/// many below it, more text than there is memory for.
const HEADING: usize = 200;

/// A pause in a recording, in seconds, that often means a new topic.
const PAUSE: f64 = 4.0;

fn count(s: &str) -> usize {
    s.chars().count()
}

/// Passages being put together.
#[derive(Default)]
struct Passages {
    out: Vec<String>,
    now: String,
    chars: usize,
}

impl Passages {
    fn end(&mut self) {
        let t = self.now.trim();
        if !t.is_empty() {
            self.out.push(t.to_owned());
        }
        self.now.clear();
        self.chars = 0;
    }

    fn push(&mut self, s: &str, chars: usize) {
        self.now.push_str(s);
        self.chars += chars;
    }

    fn full(&self, more: usize) -> bool {
        self.chars > 0 && self.chars + more > TARGET
    }
}

/// Cuts text into passages: paragraphs kept whole and together up to
/// [`TARGET`] characters, each passage starting with the last heading seen
/// when the text is Markdown, so it says what it is about. None as soon as
/// there are more than `most`, so all together hold the text once and that
/// many headings.
pub fn split(text: &str, kind: Kind, most: usize) -> Option<Vec<String>> {
    let mut all = Passages::default();
    let mut heading = "";
    let mut pieces = Vec::new();
    for para in text.split("\n\n").map(str::trim) {
        if para.is_empty() {
            continue;
        }
        let mut is_heading = false;
        if kind == Kind::Markdown && para.starts_with('#') && !para.contains('\n') {
            all.end();
            heading = start_of(para);
            if heading == para {
                continue;
            }
            // A longer one is text too, said in full once.
            is_heading = true;
        }
        cut(para, &mut pieces);
        for p in pieces.drain(..) {
            let n = count(&p);
            if all.full(n) {
                all.end();
            }
            if all.out.len() > most {
                return None;
            }
            if all.chars == 0 && !heading.is_empty() && !is_heading {
                all.push(heading, count(heading));
            }
            is_heading = false;
            if all.chars > 0 {
                all.push("\n\n", 2);
            }
            all.push(&p, n);
        }
    }
    all.end();
    (all.out.len() <= most).then_some(all.out)
}

/// A heading, or the first [`HEADING`] characters of a longer one.
fn start_of(heading: &str) -> &str {
    match heading.chars().nth(HEADING) {
        None => heading,
        Some(_) => at_space(heading, HEADING).0.trim_end(),
    }
}

/// Splits a paragraph longer than [`MAX`] at sentence ends, and a sentence
/// longer than that at spaces.
fn cut(p: &str, out: &mut Vec<String>) {
    if count(p) <= MAX {
        out.push(p.to_owned());
        return;
    }
    let mut all = Passages::default();
    for mut s in sentences(p) {
        let mut n = count(s);
        if all.full(n) {
            all.end();
        }
        while n > MAX {
            let (head, rest) = at_space(s, TARGET);
            all.end();
            all.push(head, 1);
            all.end();
            // Not counted anew, which takes minutes where there are no breaks
            // in megabytes of text.
            (s, n) = (rest, n - count(head));
        }
        all.push(s, n);
    }
    all.end();
    out.append(&mut all.out);
}

/// The text's sentences, each with the sign and line end that closes it.
fn sentences(p: &str) -> impl Iterator<Item = &str> {
    let mut last = ' ';
    p.split_inclusive(move |c: char| {
        let ends = c == '\n' || c == ' ' && matches!(last, '.' | '!' | '?');
        last = c;
        ends
    })
}

/// Cuts s near n characters, after the last space before it when there is
/// one in its second half.
fn at_space(s: &str, n: usize) -> (&str, &str) {
    let end = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    let space = s.get(..end).and_then(|h| h.rfind(' '));
    let at = space.filter(|&i| i > n / 2).map_or(end, |i| i + 1);
    s.split_at_checked(at).unwrap_or((s, ""))
}

/// A stretch of a recording and what was said in it, from seconds start to
/// end.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Groups the stretches of a transcript into passages of about [`TARGET`]
/// bytes, never splitting a stretch, each with when it starts and ends. A
/// passage also ends at a pause of more than a few seconds. None as soon as
/// there are more than `most`.
pub fn split_said(parts: &[Said], most: usize) -> Option<Vec<Said>> {
    let mut out: Vec<Said> = Vec::new();
    let mut end = 0.0;
    for p in parts {
        if out.len() > most {
            return None;
        }
        let mut words = p.text.split_whitespace();
        let Some(first) = words.next() else { continue };
        let mut text = first.to_owned();
        for w in words {
            text.push(' ');
            text.push_str(w);
        }
        let more = out
            .last_mut()
            .filter(|l| l.text.len() + 1 + text.len() <= TARGET && p.start - end <= PAUSE);
        match more {
            Some(l) => {
                l.text.push(' ');
                l.text.push_str(&text);
                l.end = p.end.max(l.start);
            }
            None => {
                let start = p.start.max(0.0);
                let end = p.end.max(start);
                out.push(Said { start, end, text });
            }
        }
        end = p.end;
    }
    (out.len() <= most).then_some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn split(text: &str, kind: Kind) -> Vec<String> {
        super::split(text, kind, usize::MAX).unwrap()
    }

    #[test]
    fn paragraphs_stay_together() {
        let para = "Word ".repeat(120);
        let long = "A long sentence that goes on. ".repeat(200);
        let text = format!("# Shipping\n\n{para}\n\n{para}\n\n## Returns\n\nShort one.\n\n{long}");
        let all = split(&text, Kind::Markdown);
        assert!(all.len() >= 4);
        for (p, start) in all.iter().zip([
            "# Shipping\n\nWord",
            "# Shipping\n\nWord",
            "## Returns\n\nShort one.",
            "## Returns\n\nA long",
        ]) {
            assert!(p.starts_with(start), "{p}");
        }
        for p in &all {
            assert!((1..=MAX + 30).contains(&count(p)));
        }
        // Headings only mean something in Markdown.
        assert!(split(&text, Kind::Text)[0].starts_with("# Shipping\n\nWord"));
        // One with text right below it is no more than that text.
        let all = split("# One\n\n# One\nTwo", Kind::Markdown);
        assert_eq!(all, ["# One\n\n# One\nTwo"]);
    }

    #[test]
    fn a_text_without_breaks_is_cut() {
        let all = split(&"é".repeat(5000), Kind::Text);
        let sizes: Vec<usize> = all.iter().map(|p| count(p)).collect();
        assert_eq!(sizes, [1000, 1000, 1000, 1000, 1000]);
        let all = split(&"some words ".repeat(400), Kind::Text);
        assert!(all
            .iter()
            .all(|p| p.ends_with("words") || p.ends_with("some")));
        assert!(split("  \n\n ", Kind::Text).is_empty());
    }

    #[test]
    fn what_is_said_is_grouped() {
        let said = |start, end, text: &str| Said {
            start,
            end,
            text: text.to_owned(),
        };
        let long = "word ".repeat(TARGET / 5);
        let parts = [
            said(0.0, 2.0, " Hello there. "),
            said(2.0, 4.0, "How are you?"),
            said(4.0, 5.0, "  "),
            said(11.0, 13.0, "After a pause."),
            said(13.0, 20.0, &long),
            said(20.0, 21.0, "The end."),
        ];
        let got = split_said(&parts, 4).unwrap();
        let want = [
            said(0.0, 4.0, "Hello there. How are you?"),
            said(11.0, 13.0, "After a pause."),
            said(13.0, 20.0, long.trim()),
            said(20.0, 21.0, "The end."),
        ];
        assert_eq!(got, want);
        assert_eq!(split_said(&parts, 3), None);
    }

    #[test]
    fn a_long_heading_is_only_repeated_in_short() {
        let long = format!("# {}", "All of it ".repeat(2000));
        let para = "Word ".repeat(180);
        let text = format!("{long}\n\n{}", format!("{para}\n\n").repeat(50));
        let all = split(&text, Kind::Markdown);
        // Every passage starts with its first words.
        let short = format!("# {}All of", "All of it ".repeat(19));
        let (said, below) = all.split_at(all.len() - 50);
        for p in below {
            assert_eq!(*p, format!("{short}\n\n{}", para.trim()));
        }
        // It is said in full once, over as many passages as it takes.
        let again = format!("{short}\n\n");
        let said = said.iter().map(|p| p.strip_prefix(&again).unwrap_or(p));
        assert_eq!(said.collect::<Vec<_>>().join(" "), long.trim());
        // One without a space is cut where it is too long.
        let all = split(&format!("#{}\n\nText", "é".repeat(300)), Kind::Markdown);
        assert_eq!(all.len(), 1);
        assert_eq!(count(all.first().unwrap()), 301 + 2 + 4);
        let all = split(&format!("#{}\n\n{para}", "é".repeat(300)), Kind::Markdown);
        assert!(all
            .last()
            .unwrap()
            .starts_with(&format!("#{}\n\nWord", "é".repeat(199))));
    }

    #[test]
    fn too_many_passages_are_none() {
        let para = "Word ".repeat(120);
        let text = format!("# Shipping\n\n{para}\n\n").repeat(5);
        for kind in [
            Kind::Text,
            Kind::Markdown,
            Kind::Html,
            Kind::Docx,
            Kind::Pdf,
        ] {
            let all = super::split(&text, kind, 5).unwrap();
            assert_eq!(all.len(), 5, "{kind:?}");
            assert_eq!(super::split(&text, kind, 4), None, "{kind:?}");
            assert_eq!(super::split("", kind, 0), Some(Vec::new()));
        }
        // One that is a single paragraph too.
        let all = super::split(&"é".repeat(5000), Kind::Text, 4);
        assert_eq!(all, None);
    }
}
