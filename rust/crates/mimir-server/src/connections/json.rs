// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! JSON read the way Go's encoding/json reads it into an `any` with
//! `UseNumber`: a number keeps the digits it was sent with, so an id of 20
//! digits or a price of 1.50 stays as it was, and what is wrong is said in
//! Go's words. A web API's answer is read with it.
//!
//! A value takes many times the memory of its text, so of a long answer only
//! one row is made at a time: [`find_rows`] says where they are, and
//! [`Objects`] reads them.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::settings::gojson::quote;

/// The deepest nesting read. Writing a value, and letting go of it, take some
/// of the stack for each level, and a thread that work is handed to has 2 MB.
const DEEPEST: usize = 1_000;

/// About the most memory one value may take. A single digit in a list takes
/// thirty times its text.
const MOST: usize = 128 << 20;

/// A value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// As it was written.
    Number(String),
    Text(String),
    List(Vec<Json>),
    /// Each name once, sorted, as Go writes a map. A list takes a fraction
    /// of a map's room, and an answer can hold millions.
    Object(Vec<(String, Json)>),
}

/// The fields of an object as they came: of two by one name the last
/// counts.
fn object(mut fields: Vec<(String, Json)>) -> Json {
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    fields.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            std::mem::swap(later, kept);
        }
        same
    });
    fields.shrink_to_fit();
    Json::Object(fields)
}

impl Json {
    /// The value.
    pub fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) => out.push_str(n),
            Json::Text(s) => out.push_str(&quote(s)),
            Json::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Json::Object(fields) => {
                out.push('{');
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&quote(name));
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// The first value of `b`; what follows it is left, as Go's decoder does. One
/// that would take more than [`MOST`] is refused.
pub fn decode(b: &[u8]) -> Result<Json, String> {
    let mut from = Reader { b, at: 0 };
    from.space();
    from.value()
}

/// Is told what is in a value as it is read, in order, and may stop it with
/// an error.
trait Told {
    /// A list or an object begins, at this byte.
    fn begin(&mut self, _object: bool, _at: usize) -> Result<(), String> {
        Ok(())
    }

    /// The name of a field, whose value comes next.
    fn name(&mut self, _name: String) -> Result<(), String> {
        Ok(())
    }

    /// A value with nothing inside.
    fn plain(&mut self, _value: Json) -> Result<(), String> {
        Ok(())
    }

    /// The list or object that began last ends.
    fn end(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Makes nothing of what is read.
struct Past;

impl Told for Past {}

/// Makes a value of what is read.
#[derive(Default)]
struct Tree {
    /// What is being made when there is more to come.
    open: Vec<Open>,
    made: Option<Json>,
    /// About how much memory it takes, and may take.
    size: usize,
    most: usize,
}

enum Open {
    List(Vec<Json>),
    /// With the name of the field that is next.
    Object(Vec<(String, Json)>, String),
}

/// What a text takes beside its bytes, in the place it is kept in and where
/// the allocator keeps it.
const TEXT: usize = 32;

impl Tree {
    fn takes(&mut self, bytes: usize) -> Result<(), String> {
        self.size += bytes;
        if self.size > self.most {
            return Err("a value is too big to read".to_owned());
        }
        Ok(())
    }

    /// Puts a value into what it is in.
    fn add(&mut self, value: Json) {
        match self.open.last_mut() {
            None => self.made = Some(value),
            Some(Open::List(items)) => items.push(value),
            Some(Open::Object(fields, name)) => fields.push((std::mem::take(name), value)),
        }
    }
}

impl Told for Tree {
    fn begin(&mut self, object: bool, _at: usize) -> Result<(), String> {
        self.open.push(if object {
            Open::Object(Vec::new(), String::new())
        } else {
            Open::List(Vec::new())
        });
        self.takes(size_of::<Json>() + TEXT)
    }

    fn name(&mut self, name: String) -> Result<(), String> {
        self.takes(size_of::<String>() + TEXT + name.len())?;
        if let Some(Open::Object(_, next)) = self.open.last_mut() {
            *next = name;
        }
        Ok(())
    }

    fn plain(&mut self, value: Json) -> Result<(), String> {
        let text = match &value {
            Json::Number(s) | Json::Text(s) => TEXT + s.len(),
            _ => 0,
        };
        self.takes(size_of::<Json>() + text)?;
        self.add(value);
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        match self.open.pop() {
            Some(Open::List(mut items)) => {
                items.shrink_to_fit();
                self.add(Json::List(items));
            }
            Some(Open::Object(fields, _)) => self.add(object(fields)),
            None => {}
        }
        Ok(())
    }
}

/// The most objects, one inside another, whose names are put together.
pub const DEEPEST_NAMES: usize = 32;

/// The longest name that others are put after.
pub const LONGEST_NAME: usize = 1_000;

/// Where in `b`, one JSON value, the rows are: at which byte the first list
/// with an object in it begins, looking at the value itself, then at its
/// fields by name, then at theirs; and the names that lead there, as
/// `data.items`. Of two lists by the same names the last counts. The error
/// says what is wrong with the JSON.
///
/// It holds nothing of the value but those names, and looks for rows in at
/// most [`DEEPEST_NAMES`] objects, under names of at most [`LONGEST_NAME`].
pub fn find_rows(b: &[u8]) -> Result<Option<(usize, String)>, String> {
    let mut from = Reader { b, at: 0 };
    from.space();
    let mut rows = Rows::default();
    from.walk(&mut rows)?;
    let Some((at, names)) = rows.first else {
        return Ok(None);
    };
    let mut path = String::new();
    for name in &names {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(name);
    }
    Ok(Some((at, path)))
}

/// Looks for a list of objects.
#[derive(Default)]
struct Rows {
    open: Vec<Place>,
    /// Where the first one so far is, and the names that lead there: the same
    /// ones for all lists in an object, however many.
    first: Option<(usize, Vec<Rc<str>>)>,
}

/// What is being read while looking for rows.
enum Place {
    /// An object that only objects lead to, and the name of the field that is
    /// next; none when that is too long.
    Object(Option<Rc<str>>),
    /// A list in such an object, or the value itself: where it begins, and
    /// whether an object is in it.
    List(usize, bool),
    /// Where rows aren't looked for.
    Other,
}

impl Told for Rows {
    fn begin(&mut self, object: bool, at: usize) -> Result<(), String> {
        let deep = self.open.len();
        let place = match self.open.last_mut() {
            Some(Place::List(_, rows)) => {
                *rows |= object;
                Place::Other
            }
            Some(Place::Other | Place::Object(None)) => Place::Other,
            _ if !object => Place::List(at, false),
            _ if deep < DEEPEST_NAMES => Place::Object(None),
            _ => Place::Other,
        };
        self.open.push(place);
        Ok(())
    }

    fn name(&mut self, name: String) -> Result<(), String> {
        if let Some(Place::Object(next)) = self.open.last_mut() {
            *next = (name.len() <= LONGEST_NAME).then(|| name.into());
        }
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        let Some(Place::List(at, true)) = self.open.pop() else {
            return Ok(());
        };
        let names = self.open.iter().filter_map(|place| match place {
            Place::Object(name) => name.as_ref(),
            _ => None,
        });
        // The one with fewer names comes first, else the one by the first name
        // where they differ.
        let order = self.first.as_ref().map_or(Ordering::Less, |(_, first)| {
            let by_name = |(a, b): (&Rc<str>, &Rc<str>)| match Rc::ptr_eq(a, b) {
                true => Ordering::Equal,
                false => a.cmp(b),
            };
            let differs = names.clone().zip(first).map(by_name).find(|o| o.is_ne());
            let deep = self.open.len().cmp(&first.len());
            deep.then(differs.unwrap_or(Ordering::Equal))
        });
        if order.is_le() {
            self.first = Some((at, names.cloned().collect()));
        }
        Ok(())
    }
}

/// The objects of a list that [`find_rows`] found, one at a time; what else is
/// in it is passed over.
pub struct Objects<'a> {
    from: Reader<'a>,
}

impl<'a> Objects<'a> {
    /// Those from `at` on, where the list begins or [`Objects::at`] came to.
    pub fn new(b: &'a [u8], at: usize) -> Objects<'a> {
        Objects {
            from: Reader { b, at },
        }
    }

    /// Where to go on.
    pub fn at(&self) -> usize {
        self.from.at
    }

    /// Goes to the next object; whether there is one.
    fn next_object(&mut self) -> Result<bool, String> {
        loop {
            // It is where the list begins, or right after one of its items.
            if !matches!(self.from.peek(), Some(b'[' | b',')) {
                return Ok(false);
            }
            self.from.at += 1;
            self.from.space();
            match self.from.peek() {
                Some(b'{') => return Ok(true),
                Some(b']') => return Ok(false),
                _ => self.from.walk(&mut Past)?,
            }
            self.from.space();
        }
    }
}

impl Iterator for Objects<'_> {
    /// An object's fields, or why it can't be read.
    type Item = Result<Vec<(String, Json)>, String>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_object() {
            Ok(true) => {}
            Ok(false) => return None,
            Err(why) => return Some(Err(why)),
        }
        let value = self.from.value();
        self.from.space();
        match value {
            Ok(Json::Object(fields)) => Some(Ok(fields)),
            Ok(_) => None,
            Err(why) => Some(Err(why)),
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

/// A character.
fn shown(c: u8) -> String {
    match c {
        b'\'' => r"'\''".to_owned(),
        b'"' => "'\"'".to_owned(),
        b'\n' => r"'\n'".to_owned(),
        b'\r' => r"'\r'".to_owned(),
        b'\t' => r"'\t'".to_owned(),
        b'\\' => r"'\\'".to_owned(),
        7 => r"'\a'".to_owned(),
        8 => r"'\b'".to_owned(),
        11 => r"'\v'".to_owned(),
        12 => r"'\f'".to_owned(),
        c if c < 0x20 || c == 0x7f => format!("'\\x{c:02x}'"),
        c if (0x80..0xa0).contains(&c) || c == 0xad => format!("'\\u{c:04x}'"),
        c => format!("'{}'", char::from(c)),
    }
}

fn cut_short() -> String {
    "unexpected EOF".to_owned()
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    /// Why the byte here can't be.
    fn wrong(&self, context: &str) -> String {
        match self.peek() {
            Some(c) => format!("invalid character {} {context}", shown(c)),
            None => cut_short(),
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        let mut tree = Tree {
            most: MOST,
            ..Tree::default()
        };
        self.walk(&mut tree)?;
        tree.made.ok_or_else(cut_short)
    }

    /// Reads the value here, telling `to` what is in it.
    fn walk(&mut self, to: &mut impl Told) -> Result<(), String> {
        // For each thing the value being read is in, whether that is an
        // object. They are kept here rather than on the stack, which outside
        // input could exhaust.
        let mut open: Vec<bool> = Vec::new();
        loop {
            // Here a value begins.
            match self.peek() {
                Some(c @ (b'[' | b'{')) => {
                    let (object, at) = (c == b'{', self.at);
                    self.at += 1;
                    self.space();
                    to.begin(object, at)?;
                    if self.peek() != Some(if object { b'}' } else { b']' }) {
                        if object {
                            to.name(self.name()?)?;
                        }
                        open.push(object);
                        if open.len() > DEEPEST {
                            return Err("exceeded max depth".to_owned());
                        }
                        continue;
                    }
                    self.at += 1;
                    to.end()?;
                }
                _ => to.plain(self.plain()?)?,
            }
            // Here one ended, and what it is in may end with it.
            loop {
                let Some(&object) = open.last() else {
                    return Ok(());
                };
                self.space();
                match self.peek() {
                    Some(b',') => {
                        self.at += 1;
                        self.space();
                        if object {
                            to.name(self.name()?)?;
                        }
                        break;
                    }
                    Some(b']') if !object => {}
                    Some(b'}') if object => {}
                    _ if object => return Err(self.wrong("after object key:value pair")),
                    _ => return Err(self.wrong("after array element")),
                }
                self.at += 1;
                open.pop();
                to.end()?;
            }
        }
    }

    /// A field's name and the colon after it.
    fn name(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(self.wrong("looking for beginning of object key string"));
        }
        let name = self.string()?;
        self.space();
        if self.peek() != Some(b':') {
            return Err(self.wrong("after object key"));
        }
        self.at += 1;
        self.space();
        Ok(name)
    }

    /// A value with nothing inside.
    fn plain(&mut self) -> Result<Json, String> {
        match self.peek() {
            Some(b'"') => self.string().map(Json::Text),
            Some(b'-' | b'0'..=b'9') => self.number().map(Json::Number),
            Some(b't') => self.word("true").map(|()| Json::Bool(true)),
            Some(b'f') => self.word("false").map(|()| Json::Bool(false)),
            Some(b'n') => self.word("null").map(|()| Json::Null),
            _ => Err(self.wrong("looking for beginning of value")),
        }
    }

    fn word(&mut self, word: &str) -> Result<(), String> {
        for want in word.bytes() {
            if self.peek() != Some(want) {
                let want = char::from(want);
                return Err(self.wrong(&format!("in literal {word} (expecting '{want}')")));
            }
            self.at += 1;
        }
        Ok(())
    }

    fn digits(&mut self, context: &str) -> Result<(), String> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.wrong(context));
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<String, String> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits("in numeric literal")?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits("after decimal point in numeric literal")?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits("in exponent of numeric literal")?;
        }
        let digits = self.b.get(start..self.at).unwrap_or_default();
        Ok(String::from_utf8_lossy(digits).into_owned())
    }

    /// Four hexadecimal digits.
    fn hex(&mut self) -> Result<u32, String> {
        let mut n = 0;
        for _ in 0..4 {
            let digit = self.peek().and_then(|c| char::from(c).to_digit(16));
            let Some(digit) = digit else {
                return Err(self.wrong("in \\u hexadecimal character escape"));
            };
            n = n * 16 + digit;
            self.at += 1;
        }
        Ok(n)
    }

    /// The character after `\u`, which may take a second escape; one cut in
    /// half reads, as the replacement character.
    fn escaped(&mut self) -> Result<char, String> {
        const LOST: char = char::REPLACEMENT_CHARACTER;
        let first = self.hex()?;
        if !(0xd800..0xdc00).contains(&first) {
            return Ok(char::from_u32(first).unwrap_or(LOST));
        }
        if self.b.get(self.at..self.at + 2) != Some(b"\\u") {
            return Ok(LOST);
        }
        let back = self.at;
        self.at += 2;
        let second = self.hex()?;
        if (0xdc00..0xe000).contains(&second) {
            let both = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
            return Ok(char::from_u32(both).unwrap_or(LOST));
        }
        // The second is a character of its own.
        self.at = back;
        Ok(LOST)
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            // What needs no care is taken as one piece.
            let rest = self.b.get(self.at..).unwrap_or_default();
            let n = rest
                .iter()
                .position(|&c| c == b'"' || c == b'\\' || c < 0x20)
                .unwrap_or(rest.len());
            let (piece, _) = rest.split_at_checked(n).unwrap_or((rest, &[]));
            push_text(&mut out, piece);
            self.at += piece.len();
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => self.at += 1,
                _ => return Err(self.wrong("in string literal")),
            }
            let c = match self.peek() {
                Some(c @ (b'"' | b'\\' | b'/')) => char::from(c),
                Some(b'b') => '\u{8}',
                Some(b'f') => '\u{c}',
                Some(b'n') => '\n',
                Some(b'r') => '\r',
                Some(b't') => '\t',
                Some(b'u') => {
                    self.at += 1;
                    let c = self.escaped()?;
                    out.push(c);
                    continue;
                }
                _ => return Err(self.wrong("in string escape code")),
            };
            out.push(c);
            self.at += 1;
        }
    }
}

/// Adds bytes that should be text, each one that isn't.
fn push_text(out: &mut String, piece: &[u8]) {
    for chunk in piece.utf8_chunks() {
        out.push_str(chunk.valid());
        for _ in chunk.invalid() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn again(s: &str) -> String {
        let mut out = String::new();
        decode(s.as_bytes()).unwrap().write(&mut out);
        out
    }

    #[test]
    fn keeps_numbers_as_written() {
        assert_eq!(
            again(
                r#" {"b":[1.50,1e5,-0,12345678901234567890],"a":{"x":null,"y":[true,false,{}]}} tail"#
            ),
            r#"{"a":{"x":null,"y":[true,false,{}]},"b":[1.50,1e5,-0,12345678901234567890]}"#
        );
        assert_eq!(
            again(r#""a\u00e9\ud83d\ude00\ud800x\n<""#),
            "\"aé😀\u{fffd}x\\n\\u003c\""
        );
        assert_eq!(
            decode(b"\"\xff\xfe\"").unwrap(),
            Json::Text("\u{fffd}\u{fffd}".into())
        );
    }

    /// The words are Go's own for the same input.
    #[test]
    fn says_what_is_wrong_as_go_does() {
        for (input, want) in [
            ("[1,", "unexpected EOF"),
            ("{\"a\" 1}", "invalid character '1' after object key"),
            (
                "{a:1}",
                "invalid character 'a' looking for beginning of object key string",
            ),
            (
                "{\"a\":1 2}",
                "invalid character '2' after object key:value pair",
            ),
            ("[1 2]", "invalid character '2' after array element"),
            (
                "[1,]",
                "invalid character ']' looking for beginning of value",
            ),
            (
                "[tru]",
                "invalid character ']' in literal true (expecting 'e')",
            ),
            ("[-x]", "invalid character 'x' in numeric literal"),
            (
                "[1.x]",
                "invalid character 'x' after decimal point in numeric literal",
            ),
            (
                "[1ex]",
                "invalid character 'x' in exponent of numeric literal",
            ),
            ("[\"\\q\"]", "invalid character 'q' in string escape code"),
            (
                "[\"\\u00g0\"]",
                "invalid character 'g' in \\u hexadecimal character escape",
            ),
            ("[\"a\nb\"]", "invalid character '\\n' in string literal"),
        ] {
            assert_eq!(decode(input.as_bytes()).unwrap_err(), want, "{input}");
        }
        let deep = "[".repeat(20_000);
        assert_eq!(decode(deep.as_bytes()).unwrap_err(), "exceeded max depth");
    }

    /// A stack that runs out ends the whole server.
    #[test]
    fn deep_values_fit_a_helper_threads_stack() {
        let nested = |deep: usize| format!("{}1{}", "[{\"a\":".repeat(deep), "}]".repeat(deep));
        let read = move || {
            let deepest = nested(DEEPEST / 2);
            let whole = again(&deepest);
            (whole == deepest, decode(nested(5_000).as_bytes()))
        };
        let thread = std::thread::Builder::new().stack_size(2 << 20).spawn(read);
        let (whole, deeper) = thread.unwrap().join().unwrap();
        assert!(whole);
        assert_eq!(deeper.unwrap_err(), "exceeded max depth");
    }

    #[test]
    fn a_value_takes_bounded_memory() {
        let made = |text: &str, most| {
            let mut from = Reader {
                b: text.as_bytes(),
                at: 0,
            };
            let mut tree = Tree {
                most,
                ..Tree::default()
            };
            from.walk(&mut tree).map(|()| tree.size)
        };
        // Whatever it is made of, it counts for more than its text.
        for (part, end) in [
            ("0,", "0"),
            ("[],", "0"),
            ("{\"a\":0},", "0"),
            ("\"text\",", "0"),
        ] {
            let text = format!("[{}{end}]", part.repeat(1000));
            let size = made(&text, usize::MAX).unwrap();
            assert!(
                size > 1000 * size_of::<Json>() && size > 7 * text.len(),
                "{part}"
            );
            assert_eq!(made(&text, size), Ok(size));
            assert_eq!(
                made(&text, size - 1).unwrap_err(),
                "a value is too big to read"
            );
        }
    }

    /// Where a value's rows are, and what is in them.
    fn rows_of(s: &str) -> Option<(String, Vec<Json>)> {
        let (at, path) = find_rows(s.as_bytes()).unwrap()?;
        let rows = Objects::new(s.as_bytes(), at).map(|row| Json::Object(row.unwrap()));
        Some((path, rows.collect()))
    }

    #[test]
    fn rows_are_where_the_first_list_of_objects_is() {
        for (value, path, rows) in [
            (r#" [ {"a":1} , 2, [{"a":3}], {} ,{"a":4}]"#, "", 3),
            (r#"{"z":[{}],"y":{"a":[{},{}]},"x":[1]}"#, "z", 1),
            (
                r#"{"b":{"a":[{}]},"a":{"c":[{},{}],"b":[{},{},{}]}}"#,
                "a.b",
                3,
            ),
            // Of two by one name the last counts.
            (r#"{"a":[{}],"\u0061":[{},{}]}"#, "a", 2),
            // A list in a list isn't a table.
            (r#"{"a":[[{}]],"b":{"c":[7,{}]}}"#, "b.c", 1),
            (r#"{"":{"x":[{}]}}"#, "x", 1),
        ] {
            let (at, found) = rows_of(value).unwrap();
            assert_eq!((at.as_str(), found.len()), (path, rows), "{value}");
        }
        for none in ["[]", "{}", "1", r#"{"a":{"b":[1,[{}]]}}"#] {
            assert_eq!(rows_of(none), None, "{none}");
        }
        let under = |name: &str, deep| {
            let open = format!("{{\"{name}\":").repeat(deep);
            format!("{open}[{{}}]{}", "}".repeat(deep))
        };
        assert_eq!(rows_of(&under("a", DEEPEST_NAMES)).unwrap().1.len(), 1);
        assert_eq!(rows_of(&under("a", DEEPEST_NAMES + 1)), None);
        assert_eq!(
            rows_of(&under(&"a".repeat(LONGEST_NAME), 1))
                .unwrap()
                .1
                .len(),
            1
        );
        assert_eq!(rows_of(&under(&"a".repeat(LONGEST_NAME + 1), 1)), None);
        let broken = b"[{},{]";
        assert_eq!(find_rows(broken).unwrap_err(), decode(broken).unwrap_err());
    }

    #[test]
    fn rows_can_be_read_in_parts() {
        let value = br#"{"a":[{"n":1},0,{"n":2},{"n":3}]}"#;
        let (mut at, _) = find_rows(value).unwrap().unwrap();
        for n in ["1", "2", "3"] {
            let mut rows = Objects::new(value, at);
            let row = rows.next().unwrap().unwrap();
            assert_eq!(row, [("n".to_owned(), Json::Number(n.into()))]);
            at = rows.at();
        }
        assert!(Objects::new(value, at).next().is_none());
    }
}
