// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading the XML that AWS answers in. It takes what EC2 and STS write:
//! elements and text, with attributes, comments and declarations skipped.

/// How deep elements may be inside each other; EC2 stays under ten.
const DEEPEST: usize = 64;

/// An element: its name without a prefix, the text directly in it, and
/// the elements in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Element {
    pub name: String,
    pub text: String,
    pub inside: Vec<Element>,
}

impl Element {
    /// The first element at `path`, names one inside the other.
    pub fn at(&self, path: &[&str]) -> Option<&Element> {
        path.iter().try_fold(self, |here, name| {
            here.inside.iter().find(|e| e.name == *name)
        })
    }

    /// The text at `path`; empty when there is none.
    pub fn text_at(&self, path: &[&str]) -> &str {
        self.at(path).map_or("", |e| e.text.trim())
    }

    /// The elements called "item" in the list at `path`.
    pub fn items(&self, path: &[&str]) -> impl Iterator<Item = &Element> {
        let inside = self.at(path).map_or(&[][..], |e| e.inside.as_slice());
        inside.iter().filter(|e| e.name == "item")
    }
}

/// Reads a document's outermost element; `None` when it is damaged.
pub(super) fn parse(text: &str) -> Option<Element> {
    // The elements begun and not yet ended; the first holds the document.
    let mut open = vec![Element::default()];
    let mut rest = text;
    while let Some((before, tag)) = rest.split_once('<') {
        unescape(before, &mut open.last_mut()?.text)?;
        if let Some(comment) = tag.strip_prefix("!--") {
            rest = comment.split_once("-->")?.1;
            continue;
        }
        if let Some(data) = tag.strip_prefix("![CDATA[") {
            let (data, after) = data.split_once("]]>")?;
            open.last_mut()?.text.push_str(data);
            rest = after;
            continue;
        }
        let end = tag_end(tag)?;
        let (inner, after) = (tag.get(..end)?, tag.get(end.checked_add(1)?..)?);
        rest = after;
        if inner.starts_with(['?', '!']) {
            continue;
        }
        if let Some(name) = inner.strip_prefix('/') {
            let done = open.pop().filter(|e| e.name == local(name))?;
            open.last_mut()?.inside.push(done);
            continue;
        }
        let empty = inner.ends_with('/');
        let element = Element {
            name: local(inner.trim_end_matches('/')).to_owned(),
            ..Element::default()
        };
        if element.name.is_empty() || open.len() > DEEPEST {
            return None;
        }
        if empty {
            open.last_mut()?.inside.push(element);
        } else {
            open.push(element);
        }
    }
    let document = open.pop().filter(|_| open.is_empty())?;
    document.inside.into_iter().next()
}

/// Where a tag ends: a `>` outside quotes.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    tag.char_indices().find_map(|(at, c)| {
        match quote {
            Some(q) if q == c => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(at),
            _ => {}
        }
        None
    })
}

/// A tag's name without its attributes and prefix.
fn local(tag: &str) -> &str {
    let name = tag.split_ascii_whitespace().next().unwrap_or("");
    name.rsplit_once(':').map_or(name, |(_, n)| n)
}

/// Adds `text` to `out` with its entities read.
fn unescape(text: &str, out: &mut String) -> Option<()> {
    let mut rest = text;
    while let Some((before, entity)) = rest.split_once('&') {
        out.push_str(before);
        let (name, after) = entity.split_once(';')?;
        out.push(match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(code.ok()?)?
            }
        });
        rest = after;
    }
    out.push_str(rest);
    Some(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn elements_are_read() {
        let doc = "<?xml version=\"1.0\"?>\n<!-- a > b --><a:R xmlns=\"x>y\"><set>\n<item><id> 1 </id></item><x/><item><id>&lt;2&#x26;&#51;</id></item></set><e k='1'/><c><![CDATA[<raw>]]></c></a:R>";
        let read = parse(doc).unwrap();
        assert_eq!(read.name, "R");
        let ids: Vec<&str> = read.items(&["set"]).map(|i| i.text_at(&["id"])).collect();
        assert_eq!(ids, ["1", "<2&3"]);
        assert_eq!(read.text_at(&["c"]), "<raw>");
        assert_eq!(read.text_at(&["no", "such"]), "");
        assert_eq!(read.items(&["no"]).count(), 0);
    }

    #[test]
    fn damaged_text_is_refused() {
        for bad in [
            "",
            "text",
            "<",
            "<a",
            "<a>",
            "</a>",
            "<a></b>",
            "<a>&;</a>",
            "<a>&nope;</a>",
            "<a>&#xffffffff;</a>",
            "<>",
            "<!--",
            "<a><![CDATA[</a>",
            "<a b='>",
            "é<é",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(&"<a>".repeat(100_000)), None);
        // Every start of a good one is refused, never a panic.
        let good = "<a x=\"é\"><b>é&amp;</b><!-- é --></a>";
        for (at, _) in good.char_indices() {
            assert_eq!(parse(good.get(..at).unwrap()), None);
        }
        assert!(parse(good).is_some());
    }
}
