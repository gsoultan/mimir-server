// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers held to a JSON schema.
//!
//! While the model writes, each token it may pick next is checked against
//! the shape and those that would break it are left out, so the answer is
//! always valid JSON of that shape, which an app can read without hoping.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use serde_json::{Map, Value};

use super::quoted;
use crate::error::{bad_input, Result};

/// The shape a language model's answer must take: a JSON object, and
/// optionally one that a JSON Schema describes.
///
/// It covers the schemas apps send for structured answers, as OpenAI's
/// structured outputs do: type (one or a list), properties, required,
/// additionalProperties, items, minItems and maxItems, enum and const,
/// anyOf whose choices start differently (an object or a string, say), and
/// $ref to $defs or definitions. Formats, patterns, lengths and ranges
/// aren't checked while writing, but for maxLength.
///
/// A clone is the same shape.
#[derive(Clone, Debug)]
pub struct JsonShape {
    shapes: Arc<Vec<Shape>>,
    root: Id,
}

/// A place in a shape's list of shapes, which may refer to one another in
/// circles.
type Id = usize;

/// Any JSON value: an object of any properties, a list of any values, and
/// so on. Every list of shapes starts with it.
const ANY: Id = 0;

/// The types of JSON value, as bits.
mod types {
    pub const OBJECT: u8 = 1;
    pub const ARRAY: u8 = 2;
    pub const STRING: u8 = 4;
    pub const NUMBER: u8 = 8;
    pub const INTEGER: u8 = 16;
    pub const BOOLEAN: u8 = 32;
    pub const NULL: u8 = 64;
    pub const ANY: u8 = 127;
}

const NUMBERS: u8 = types::NUMBER | types::INTEGER;

/// What the first character of a value tells of its type: an integer and a
/// number both start with a digit.
const STARTS: [u8; 6] = [
    types::OBJECT,
    types::ARRAY,
    types::STRING,
    NUMBERS,
    types::BOOLEAN,
    types::NULL,
];

/// The most properties of an object and values of an enum, which a state
/// tracks as bits of a word.
const MAX_CHOICES: usize = 64;

/// How deep a schema may nest.
const MAX_SCHEMA_DEPTH: usize = 32;

/// The most white space between two tokens of JSON, and the longest
/// number, so a model can't write either forever.
const MAX_WHITE: usize = 16;
const MAX_NUMBER: usize = 32;

/// The most characters of a key.
const MAX_KEY: usize = 256;

/// A compiled schema.
#[derive(Clone, Debug)]
struct Shape {
    types: u8,
    /// The listed properties, by name.
    props: Vec<Prop>,
    required: u64,
    /// The shape of properties not listed; `None` allows none.
    extra: Option<Id>,
    items: Id,
    min_items: usize,
    max_items: Option<usize>,
    /// The most characters of a string.
    max_len: Option<usize>,
    /// The allowed values, written as compact JSON.
    one_of: Vec<String>,
    /// Of a shape that stands for others, as an anyOf does: the shape a
    /// value takes by what it starts with, one of [`STARTS`] each. It is
    /// where all the choices of choices lead, so there is no way to follow
    /// while the model writes.
    any_of: Vec<(u8, Id)>,
}

/// A listed property of an object: its name as written between the quotes
/// of a JSON key.
#[derive(Clone, Debug)]
struct Prop {
    name: String,
    shape: Id,
}

impl Shape {
    fn of(types: u8) -> Shape {
        Shape {
            types,
            props: Vec::new(),
            required: 0,
            extra: None,
            items: ANY,
            min_items: 0,
            max_items: None,
            max_len: None,
            one_of: Vec::new(),
            any_of: Vec::new(),
        }
    }

    fn anything() -> Shape {
        Shape {
            extra: Some(ANY),
            ..Shape::of(types::ANY)
        }
    }

    /// Whether an object that has the properties seen can take another.
    fn more_keys(&self, seen: u64) -> bool {
        self.extra.is_some() || seen & all(self.props.len()) != all(self.props.len())
    }

    /// Which first characters its own values can have, as type bits.
    fn starts(&self) -> u8 {
        if !self.one_of.is_empty() {
            let first = |v: &String| v.bytes().next().map_or(0, start_of);
            return self.one_of.iter().fold(0, |bits, v| bits | first(v));
        }
        if self.types & NUMBERS != 0 {
            self.types | NUMBERS
        } else {
            self.types
        }
    }
}

/// The lowest n bits.
fn all(n: usize) -> u64 {
    match n {
        0 => 0,
        n if n >= MAX_CHOICES => u64::MAX,
        n => (1 << n) - 1,
    }
}

impl JsonShape {
    /// The shape of any JSON object, as OpenAI's json_object response
    /// format asks for.
    pub fn any_object() -> JsonShape {
        static SHAPE: LazyLock<JsonShape> = LazyLock::new(|| JsonShape {
            shapes: Arc::new(vec![
                Shape::anything(),
                Shape {
                    extra: Some(ANY),
                    ..Shape::of(types::OBJECT)
                },
            ]),
            root: 1,
        });
        SHAPE.clone()
    }

    /// Compiles a JSON Schema whose top is an object. Fails with
    /// [`BadInput`](crate::Error::BadInput), saying why, for a schema it
    /// can't hold an answer to.
    pub fn new(schema: &[u8]) -> Result<JsonShape> {
        // What follows the first value is left alone, as Go's decoder does.
        let mut values = serde_json::Deserializer::from_slice(schema).into_iter::<Value>();
        let doc = match values.next() {
            Some(Ok(Value::Object(m))) => m,
            Some(Ok(Value::Null)) => Map::new(),
            Some(Ok(v)) => {
                let what = go_type(&v);
                return bad_input(format!("the schema isn't a JSON object: it is a {what}"));
            }
            Some(Err(e)) => return bad_input(format!("the schema isn't a JSON object: {e}")),
            None => return bad_input("the schema isn't a JSON object: EOF"),
        };
        let mut c = Compiler::new(&doc);
        let root = match c.object(&doc, 0) {
            Ok(id) => id,
            Err(e) => return bad_input(format!("the schema: {e}")),
        };
        let shapes = c.finish();
        let top = shapes.get(root);
        if !top.is_some_and(|s| s.types == types::OBJECT && s.one_of.is_empty()) {
            return bad_input("the schema must describe a JSON object, with type object");
        }
        Ok(JsonShape {
            shapes: Arc::new(shapes),
            root,
        })
    }

    /// The state of an answer nothing is written of yet.
    pub(crate) fn start(&self) -> State {
        State {
            shapes: Arc::clone(&self.shapes),
            stack: vec![Frame::Value(self.root)],
            white: 0,
            done: false,
            kept: 0,
            old: Vec::new(),
        }
    }
}

/// Compiles a schema in time and memory that grow with its size: each
/// definition is compiled once and never copied, and what a value of a
/// choice can start with is noted once and told to the choices over it,
/// rather than looked up again along every way that leads to it. Those
/// ways can be more than anyone could count, where definitions go in
/// circles or share parts.
struct Compiler<'a> {
    doc: &'a Map<String, Value>,
    refs: HashMap<&'a str, Id>,
    /// The references being followed: shapes that aren't known yet, each
    /// inside the one before.
    open: Vec<Id>,
    drafts: Vec<Draft>,
}

/// A shape, and what the others need of it while not all are known.
struct Draft {
    shape: Shape,
    /// Which first characters its values can have, as type bits, as far as
    /// is known.
    starts: u8,
    /// The shapes it stands for, in the order of the schema.
    choices: Vec<Id>,
    /// The shapes it is a choice of, which can start as it can.
    over: Vec<Id>,
    /// The shape itself, or the one a reference turned out to be.
    is: Id,
}

/// A shape's place, or why the schema can't be kept.
type Compiled = std::result::Result<Id, String>;

impl<'a> Compiler<'a> {
    fn new(doc: &'a Map<String, Value>) -> Compiler<'a> {
        let mut c = Compiler {
            doc,
            refs: HashMap::new(),
            open: Vec::new(),
            drafts: Vec::new(),
        };
        // The first, [`ANY`].
        c.add(Shape::anything());
        c
    }

    fn add(&mut self, shape: Shape) -> Id {
        let is = self.drafts.len();
        self.drafts.push(Draft {
            starts: shape.starts(),
            shape,
            choices: Vec::new(),
            over: Vec::new(),
            is,
        });
        is
    }

    fn starts(&self, id: Id) -> u8 {
        self.drafts.get(id).map_or(0, |d| d.starts)
    }

    /// Makes the shape at `id` stand for others.
    fn stand_for(&mut self, id: Id, choices: Vec<Id>) {
        let mut starts = 0;
        for &c in &choices {
            if let Some(c) = self.drafts.get_mut(c) {
                c.over.push(id);
                starts |= c.starts;
            }
        }
        if let Some(d) = self.drafts.get_mut(id) {
            d.choices = choices;
        }
        self.can_start(id, starts);
    }

    /// Notes that a value of the shape at `id` can start so too, and with
    /// it one of every shape that stands for it. A shape learns of each
    /// start once, so this ends, in circles as well.
    fn can_start(&mut self, id: Id, starts: u8) {
        let mut told = vec![id];
        while let Some(id) = told.pop() {
            let Some(d) = self.drafts.get_mut(id) else {
                continue;
            };
            if d.starts | starts != d.starts {
                d.starts |= starts;
                told.extend(&d.over);
            }
        }
    }

    /// The shapes, once all of them are known.
    fn finish(mut self) -> Vec<Shape> {
        for start in STARTS {
            for (end, d) in self.ends(start).into_iter().zip(&mut self.drafts) {
                d.shape.any_of.extend(end.map(|id| (start, id)));
            }
        }
        self.drafts.into_iter().map(|d| d.shape).collect()
    }

    /// Where a value that starts so ends up in each shape that stands for
    /// others: it takes the first choice that can start so, and in that
    /// one the first again, until there is no choice left. `None` where
    /// none can, and where the way goes in a circle: no value is of that.
    fn ends(&self, start: u8) -> Vec<Option<Id>> {
        let first = |(id, d): (Id, &Draft)| {
            let is = |&c: &Id| self.drafts.get(c).map_or(c, |c| c.is);
            // A choice that is the shape itself again adds nothing.
            let fits = |&c: &Id| c != id && self.starts(c) & start != 0;
            d.choices.iter().map(is).find(fits)
        };
        let mut next: Vec<Option<Id>> = self.drafts.iter().enumerate().map(first).collect();
        let mut way = Vec::new();
        for id in 0..next.len() {
            let mut at = id;
            // Each step is taken off, so that a circle ends where it began;
            // then all of the way leads straight to the end.
            while let Some(to) = next.get_mut(at).and_then(Option::take) {
                way.push(at);
                at = to;
            }
            let whole = |d: &Draft| d.choices.is_empty();
            let end = self.drafts.get(at).is_some_and(whole).then_some(at);
            for passed in way.drain(..) {
                if let Some(next) = next.get_mut(passed) {
                    *next = end;
                }
            }
        }
        next
    }

    fn compile(&mut self, v: &'a Value, depth: usize) -> Compiled {
        if depth > MAX_SCHEMA_DEPTH {
            return Err(format!("it nests more than {MAX_SCHEMA_DEPTH} deep"));
        }
        match v {
            Value::Bool(true) => Ok(ANY),
            Value::Bool(false) => Err("a false schema allows nothing".into()),
            Value::Object(m) => self.object(m, depth),
            v => Err(format!("a schema is an object, not {}", go_type(v))),
        }
    }

    fn object(&mut self, m: &'a Map<String, Value>, depth: usize) -> Compiled {
        if let Some(Value::String(r)) = m.get("$ref") {
            return self.follow(r, depth);
        }
        let mut s = Shape::of(match m.get("type") {
            Some(t) => types_of(t)?,
            None => types::ANY,
        });
        let listed = match (m.get("const"), m.get("enum")) {
            (Some(v), _) => Some(std::slice::from_ref(v)),
            (None, Some(Value::Array(l))) => Some(&l[..]),
            _ => None,
        };
        if let Some(values) = listed {
            if values.is_empty() || values.len() > MAX_CHOICES {
                let n = values.len();
                return Err(format!("an enum lists 1 to {MAX_CHOICES} values, not {n}"));
            }
            s.one_of = values.iter().map(compact).collect();
            return Ok(self.add(s));
        }
        if let Some(Value::Array(choices)) = m.get("anyOf") {
            return self.choices(choices, depth);
        }
        if s.types & types::OBJECT != 0 {
            self.properties(&mut s, m, depth)?;
        }
        if let (Some(n), true) = (whole(m, "maxLength"), s.types & types::STRING != 0) {
            s.max_len = Some(n);
        }
        if s.types & types::ARRAY != 0 {
            if let Some(items) = m.get("items") {
                s.items = self
                    .compile(items, depth + 1)
                    .map_err(|e| format!("items: {e}"))?;
            }
            s.min_items = whole(m, "minItems").unwrap_or(0);
            s.max_items = whole(m, "maxItems");
            if s.max_items.is_some_and(|most| most < s.min_items) {
                return Err("maxItems is under minItems".into());
            }
        }
        Ok(self.add(s))
    }

    fn choices(&mut self, list: &'a [Value], depth: usize) -> Compiled {
        let mut out = Vec::with_capacity(list.len());
        let mut seen = 0;
        for v in list {
            let id = self.compile(v, depth + 1)?;
            let starts = self.starts(id);
            if starts & seen != 0 {
                return Err("the choices of an anyOf must start differently, as an object, a list, a string, a number, true or false, or null".into());
            }
            seen |= starts;
            out.push(id);
        }
        if out.is_empty() {
            return Err("an anyOf lists no choices".into());
        }
        let id = self.add(Shape::of(0));
        self.stand_for(id, out);
        Ok(id)
    }

    fn properties(
        &mut self,
        s: &mut Shape,
        m: &'a Map<String, Value>,
        depth: usize,
    ) -> std::result::Result<(), String> {
        let mut props: Vec<(&String, &Value)> = match m.get("properties") {
            Some(Value::Object(p)) => p.iter().collect(),
            _ => Vec::new(),
        };
        props.sort_by_key(|(name, _)| *name);
        if props.len() > MAX_CHOICES {
            let n = props.len();
            return Err(format!(
                "an object lists at most {MAX_CHOICES} properties, not {n}"
            ));
        }
        for (name, v) in &props {
            let shape = self
                .compile(v, depth + 1)
                .map_err(|e| format!("property {}: {e}", quoted(name)))?;
            s.props.push(Prop {
                name: escaped(name),
                shape,
            });
        }
        if let Some(Value::Array(required)) = m.get("required") {
            for r in required {
                let at = props.iter().position(|(n, _)| r.as_str() == Some(n));
                let Some(i) = at else {
                    let r = plain(r);
                    return Err(format!("required property {r} isn't listed in properties"));
                };
                s.required |= 1 << i;
            }
        }
        s.extra = match m.get("additionalProperties") {
            None => props.is_empty().then_some(ANY),
            Some(Value::Null | Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(ANY),
            Some(v) => {
                let id = self.compile(v, depth + 1);
                Some(id.map_err(|e| format!("additionalProperties: {e}"))?)
            }
        };
        Ok(())
    }

    /// Compiles a reference to a schema of $defs or definitions; one that
    /// refers back to itself, as a tree's does, shares the shape.
    fn follow(&mut self, r: &'a str, depth: usize) -> Compiled {
        if let Some(&id) = self.refs.get(r) {
            return Ok(id);
        }
        let doc = self.doc;
        let of = |section: &str, name: &str| match doc.get(section) {
            Some(Value::Object(defs)) => defs.get(name),
            _ => None,
        };
        let def = if r == "#" {
            None
        } else if let Some(name) = r.strip_prefix("#/$defs/") {
            Some(of("$defs", name))
        } else if let Some(name) = r.strip_prefix("#/definitions/") {
            Some(of("definitions", name))
        } else {
            let r = quoted(r);
            return Err(format!(
                "$ref {r}: only #, #/$defs/... and #/definitions/... are followed"
            ));
        };
        if def == Some(None) {
            return Err(format!("$ref {} isn't defined", quoted(r)));
        }
        // Stands for the shape until it is known.
        let id = self.add(Shape::of(0));
        self.refs.insert(r, id);
        self.open.push(id);
        let made = match def.flatten() {
            None if depth >= MAX_SCHEMA_DEPTH => {
                return Err(format!("it nests more than {MAX_SCHEMA_DEPTH} deep"))
            }
            None => self.object(doc, depth + 1)?,
            Some(def) => self
                .compile(def, depth + 1)
                .map_err(|e| format!("$ref {}: {e}", quoted(r)))?,
        };
        let unknown = self.open.contains(&made);
        self.open.pop();
        if unknown {
            // It is only another name for a shape it is inside of, or for
            // itself, and takes no value.
            return Ok(id);
        }
        self.refs.insert(r, made);
        self.stand_for(id, vec![made]);
        if let Some(d) = self.drafts.get_mut(id) {
            d.is = made;
        }
        Ok(made)
    }
}

/// The types a schema's "type" names, as bits.
fn types_of(t: &Value) -> std::result::Result<u8, String> {
    let names = match t {
        Value::Array(l) => &l[..],
        one => std::slice::from_ref(one),
    };
    names.iter().try_fold(0, |bits, n| {
        let bit = match n.as_str() {
            Some("object") => types::OBJECT,
            Some("array") => types::ARRAY,
            Some("string") => types::STRING,
            Some("number") => types::NUMBER | types::INTEGER,
            Some("integer") => types::INTEGER,
            Some("boolean") => types::BOOLEAN,
            Some("null") => types::NULL,
            _ => return Err(format!("unknown type {}", plain(n))),
        };
        Ok(bits | bit)
    })
}

/// A size a schema gives, at least 0; one that isn't whole counts as 0.
fn whole(m: &Map<String, Value>, key: &str) -> Option<usize> {
    match m.get(key) {
        Some(Value::Number(n)) => Some(
            n.as_i64()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0),
        ),
        _ => None,
    }
}

/// What Go calls the type of a value, in its messages.
fn go_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::Number(_) => "json.Number",
        Value::String(_) => "string",
        Value::Array(_) => "[]interface {}",
        Value::Object(_) => "map[string]interface {}",
    }
}

/// A value as a message shows it: a string without its quotes.
fn plain(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// A value as compact JSON, with the escapes Go writes.
fn compact(v: &Value) -> String {
    match v {
        Value::String(s) => format!("\"{}\"", escaped(s)),
        Value::Array(l) => {
            let l: Vec<String> = l.iter().map(compact).collect();
            format!("[{}]", l.join(","))
        }
        Value::Object(m) => {
            let mut m: Vec<_> = m.iter().collect();
            m.sort_by_key(|(k, _)| *k);
            let m: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("\"{}\":{}", escaped(k), compact(v)))
                .collect();
            format!("{{{}}}", m.join(","))
        }
        v => v.to_string(),
    }
}

/// A string as Go writes it between the quotes of JSON.
fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{0}'..'\u{20}' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Which type a value starting with b is.
fn start_of(b: u8) -> u8 {
    match b {
        b'{' => types::OBJECT,
        b'[' => types::ARRAY,
        b'"' => types::STRING,
        b'-' | b'0'..=b'9' => NUMBERS,
        b't' | b'f' => types::BOOLEAN,
        b'n' => types::NULL,
        _ => 0,
    }
}

/// How far an answer is into its shape.
#[derive(Clone, Debug)]
pub(crate) struct State {
    shapes: Arc<Vec<Shape>>,
    stack: Vec<Frame>,
    /// White space written in a row.
    white: usize,
    /// The top value is complete.
    done: bool,
    /// While a piece is tried: how many of the frames, from the bottom,
    /// are as they were before it, and those that aren't, the top first.
    kept: usize,
    old: Vec<Frame>,
}

/// One level of a value being written. It is plain numbers, so a copy of
/// the stack is a copy of the state.
#[derive(Clone, Copy, Debug)]
enum Frame {
    /// Before a value, perhaps after white space.
    Value(Id),
    Object {
        shape: Id,
        step: Step,
        /// The listed properties written.
        seen: u64,
        /// The shape the value of the last key takes.
        next: Id,
        /// Nothing is written inside yet.
        first: bool,
    },
    Array {
        shape: Id,
        /// Values written.
        count: usize,
        first: bool,
    },
    Text(Text),
    Number {
        integer: bool,
        at: Digits,
        n: usize,
    },
    /// In one of the values of an enum, or true, false or null.
    Choice {
        of: Choices,
        /// The values it can still be.
        left: u64,
        /// How many bytes of it are written.
        n: usize,
    },
}

/// Where in an object the answer is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// After { or a comma: a key, or } right after {.
    Key,
    /// After a key.
    Colon,
    /// After a value: a comma or }.
    Value,
}

/// A string, a key or a value. A key keeps its object's shape, whose names
/// it matches.
#[derive(Clone, Copy, Debug)]
struct Text {
    shape: Id,
    key: bool,
    /// The listed names it can still be.
    left: u64,
    /// How many bytes of it are written.
    n: usize,
    /// Characters written, each escape counting as one.
    chars: usize,
    /// Whether one that is none of the listed names is allowed.
    free: bool,
    /// An escape being written: 1 after a backslash, 2 to 5 in a \u one.
    escape: u8,
}

/// Where in a number the answer is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Digits {
    Start,
    Minus,
    /// After a leading 0.
    Zero,
    Whole,
    Point,
    Fraction,
    /// After e or E.
    Exponent,
    Sign,
    Power,
}

/// The values a choice is among.
#[derive(Clone, Copy, Debug)]
enum Choices {
    Enum(Id),
    Bool,
    Null,
}

/// What became of a byte offered to a frame.
#[derive(Clone, Copy, PartialEq)]
enum Fate {
    Refused,
    Taken,
    /// The frame ended before the byte, which goes to the frame below.
    Ended,
}

impl From<bool> for Fate {
    fn from(taken: bool) -> Fate {
        if taken {
            Fate::Taken
        } else {
            Fate::Refused
        }
    }
}

fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\t' | b'\r')
}

impl State {
    /// Whether the answer is a whole value of its shape.
    pub fn complete(&self) -> bool {
        self.done
    }

    /// Whether the shape allows p next. Nothing is written: the frames p
    /// changes are put back, and only those, so that however deep the
    /// answer nests, this takes as long as p.
    pub fn allows(&mut self, p: &[u8]) -> bool {
        let (white, done) = (self.white, self.done);
        self.kept = self.stack.len();
        let fits = self.feed(p);
        self.stack.truncate(self.kept);
        self.stack.extend(self.old.drain(..).rev());
        (self.white, self.done, self.kept) = (white, done, 0);
        fits
    }

    /// Writes p, and says whether the shape allows it. A state p isn't
    /// allowed in is left broken; see [`State::allows`] to try.
    pub fn feed(&mut self, p: &[u8]) -> bool {
        p.iter().all(|&b| self.byte(b))
    }

    /// Takes the top frame off, and remembers it if a try must put it back.
    fn pop(&mut self) -> Option<Frame> {
        let top = self.stack.pop()?;
        if self.stack.len() < self.kept {
            self.kept = self.stack.len();
            self.old.push(top);
        }
        Some(top)
    }

    fn byte(&mut self, b: u8) -> bool {
        while !self.done {
            // The frame is put back unless it ended, which pops it.
            let Some(mut top) = self.pop() else {
                return false;
            };
            match self.step(&mut top, b) {
                Fate::Refused => return false,
                Fate::Taken => return true,
                Fate::Ended => {}
            }
        }
        false
    }

    /// Ends a complete value or key, and tells the frame below.
    fn end(&mut self, f: &Frame) {
        let Some(mut parent) = self.pop() else {
            self.done = true;
            return;
        };
        match &mut parent {
            Frame::Object {
                shape,
                step,
                seen,
                next,
                ..
            } => match (f, self.shapes.get(*shape)) {
                (Frame::Text(t), Some(s)) if t.key => {
                    *step = Step::Colon;
                    *next = s.extra.unwrap_or(ANY);
                    if let Some(i) = matched(s, t) {
                        *next = s.props.get(i).map_or(ANY, |p| p.shape);
                        *seen |= 1 << i;
                    }
                }
                _ => *step = Step::Value,
            },
            Frame::Array { count, .. } => *count += 1,
            _ => {}
        }
        self.stack.push(parent);
    }

    /// Counts a byte of white space between tokens.
    fn blank(&mut self, f: Frame) -> Fate {
        self.stack.push(f);
        self.white += 1;
        (self.white <= MAX_WHITE).into()
    }

    /// Offers b to frame f, which is off the stack: it goes back on unless
    /// it ended.
    fn step(&mut self, f: &mut Frame, b: u8) -> Fate {
        let between = matches!(
            f,
            Frame::Value(_) | Frame::Object { .. } | Frame::Array { .. }
        );
        if between {
            if is_white(b) {
                // Not before the answer: it starts with its value.
                if self.stack.is_empty() && matches!(f, Frame::Value(_)) {
                    return Fate::Refused;
                }
                return self.blank(*f);
            }
            self.white = 0;
        }
        match f {
            Frame::Value(shape) => self.begin(*shape, b),
            Frame::Object { .. } => self.in_object(f, b),
            Frame::Array { .. } => self.in_array(f, b),
            Frame::Text(t) => self.in_text(t, b),
            Frame::Number { .. } => self.in_number(f, b),
            Frame::Choice { .. } => self.in_choice(f, b),
        }
    }

    fn in_object(&mut self, f: &mut Frame, b: u8) -> Fate {
        let shapes = Arc::clone(&self.shapes);
        let Frame::Object {
            shape,
            step,
            seen,
            next,
            first,
        } = f
        else {
            return Fate::Refused;
        };
        let Some(s) = shapes.get(*shape) else {
            return Fate::Refused;
        };
        match (*step, b) {
            (Step::Key, b'}') if !*first => Fate::Refused,
            (Step::Key | Step::Value, b'}') => {
                if *seen & s.required != s.required {
                    return Fate::Refused;
                }
                self.end(f);
                Fate::Taken
            }
            (Step::Key, b'"') if s.more_keys(*seen) => {
                *first = false;
                let key = Text {
                    shape: *shape,
                    key: true,
                    left: all(s.props.len()) & !*seen,
                    n: 0,
                    chars: 0,
                    free: s.extra.is_some(),
                    escape: 0,
                };
                self.stack.extend([*f, Frame::Text(key)]);
                Fate::Taken
            }
            (Step::Colon, b':') => {
                *step = Step::Value;
                let value = Frame::Value(*next);
                self.stack.extend([*f, value]);
                Fate::Taken
            }
            (Step::Value, b',') if s.more_keys(*seen) => {
                *step = Step::Key;
                self.stack.push(*f);
                Fate::Taken
            }
            _ => Fate::Refused,
        }
    }

    fn in_array(&mut self, f: &mut Frame, b: u8) -> Fate {
        let Frame::Array {
            shape,
            count,
            first,
        } = f
        else {
            return Fate::Refused;
        };
        let Some(s) = self.shapes.get(*shape) else {
            return Fate::Refused;
        };
        let (items, most) = (s.items, s.max_items);
        if b == b']' && (*first || *count > 0) && *count >= s.min_items {
            self.end(f);
            return Fate::Taken;
        }
        if *first {
            if most == Some(0) {
                return Fate::Refused;
            }
            *first = false;
            self.stack.push(*f);
            return self.begin(items, b);
        }
        if b == b',' && most.is_none_or(|most| *count < most) {
            self.stack.extend([*f, Frame::Value(items)]);
            return Fate::Taken;
        }
        Fate::Refused
    }

    /// Starts a value of a shape, or of the one it stands for, with b.
    fn begin(&mut self, id: Id, b: u8) -> Fate {
        let shapes = Arc::clone(&self.shapes);
        let choices = shapes.get(id).map_or(&[][..], |s| &s.any_of);
        let mut choices = choices.iter();
        let id = match choices.find(|(starts, _)| starts & start_of(b) != 0) {
            Some(&(_, choice)) => choice,
            None => id,
        };
        match shapes.get(id) {
            Some(s) => self.begin_with(id, s, b),
            None => Fate::Refused,
        }
    }

    fn begin_with(&mut self, shape: Id, s: &Shape, b: u8) -> Fate {
        let choose = |of, n| Frame::Choice {
            of,
            left: all(n),
            n: 0,
        };
        if !s.one_of.is_empty() {
            let mut f = choose(Choices::Enum(shape), s.one_of.len());
            return self.in_choice(&mut f, b);
        }
        let first = true;
        let f = match start_of(b) & s.types {
            types::OBJECT => Frame::Object {
                shape,
                step: Step::Key,
                seen: 0,
                next: ANY,
                first,
            },
            types::ARRAY => Frame::Array {
                shape,
                count: 0,
                first,
            },
            types::STRING => Frame::Text(Text {
                shape,
                key: false,
                left: 0,
                n: 0,
                chars: 0,
                free: true,
                escape: 0,
            }),
            types::BOOLEAN => return self.in_choice(&mut choose(Choices::Bool, 2), b),
            types::NULL => return self.in_choice(&mut choose(Choices::Null, 1), b),
            0 => return Fate::Refused,
            _ => {
                let mut f = Frame::Number {
                    integer: s.types & types::NUMBER == 0,
                    at: Digits::Start,
                    n: 0,
                };
                return self.in_number(&mut f, b);
            }
        };
        self.stack.push(f);
        Fate::Taken
    }

    fn in_text(&mut self, t: &mut Text, b: u8) -> Fate {
        let shapes = Arc::clone(&self.shapes);
        let Some(s) = shapes.get(t.shape) else {
            return Fate::Refused;
        };
        // A byte that starts a character, counted against the most a value
        // may hold, or a key's longest name.
        if t.escape == 0 && b != b'"' && b & 0xC0 != 0x80 {
            let most = if t.key { Some(MAX_KEY) } else { s.max_len };
            if most.is_some_and(|most| t.chars >= most) {
                return Fate::Refused;
            }
            t.chars += 1;
        }
        match (t.escape, b) {
            (1, b'u') => t.escape = 2,
            (1, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => t.escape = 0,
            (1, _) => return Fate::Refused,
            (2.., _) if !b.is_ascii_hexdigit() => return Fate::Refused,
            (5.., _) => t.escape = 0,
            (2.., _) => t.escape += 1,
            (0, b'"') => {
                // A key must be one of the names it can still be.
                if t.key && !t.free && matched(s, t).is_none() {
                    return Fate::Refused;
                }
                self.end(&Frame::Text(*t));
                return Fate::Taken;
            }
            (0, 0..0x20) => return Fate::Refused,
            (0, b'\\') => t.escape = 1,
            (0, _) => {}
        }
        if t.key {
            let names = s.props.iter().map(|p| p.name.as_bytes());
            t.left = narrow(names, t.left, t.n, b);
            if t.left == 0 && !t.free {
                return Fate::Refused;
            }
        }
        t.n += 1;
        self.stack.push(Frame::Text(*t));
        Fate::Taken
    }

    fn in_number(&mut self, f: &mut Frame, b: u8) -> Fate {
        let Frame::Number { integer, at, n } = f else {
            return Fate::Refused;
        };
        use Digits::*;
        let next = match (*at, b) {
            (Start, b'-') => Some(Minus),
            (Start | Minus, b'0') => Some(Zero),
            (Start | Minus | Whole, b'0'..=b'9') => Some(Whole),
            (Zero | Whole, b'.') if !*integer => Some(Point),
            (Zero | Whole, b'e' | b'E') if !*integer => Some(Exponent),
            (Point | Fraction, b'0'..=b'9') => Some(Fraction),
            (Fraction, b'e' | b'E') => Some(Exponent),
            (Exponent, b'+' | b'-') => Some(Sign),
            (Exponent | Sign | Power, b'0'..=b'9') => Some(Power),
            _ => None,
        };
        if let Some(next) = next {
            *n += 1;
            *at = next;
            let fits = *n <= MAX_NUMBER;
            self.stack.push(*f);
            return fits.into();
        }
        // b isn't part of the number: it ends here, if it can.
        if matches!(at, Zero | Whole | Fraction | Power) {
            self.end(f);
            return Fate::Ended;
        }
        Fate::Refused
    }

    fn in_choice(&mut self, f: &mut Frame, b: u8) -> Fate {
        let shapes = Arc::clone(&self.shapes);
        let Frame::Choice { of, left, n } = f else {
            return Fate::Refused;
        };
        let bools = ["true".to_owned(), "false".to_owned()];
        let null = ["null".to_owned()];
        let values: &[String] = match of {
            Choices::Enum(id) => shapes.get(*id).map_or(&[], |s| &s.one_of),
            Choices::Bool => &bools,
            Choices::Null => &null,
        };
        let longer = narrow(values.iter().map(String::as_bytes), *left, *n, b);
        if longer != 0 {
            (*left, *n) = (longer, *n + 1);
            self.stack.push(*f);
            return Fate::Taken;
        }
        let whole = |(i, v): (usize, &String)| *left & (1 << i) != 0 && v.len() == *n;
        if values.iter().take(MAX_CHOICES).enumerate().any(whole) {
            self.end(f);
            return Fate::Ended;
        }
        Fate::Refused
    }
}

/// Which of the texts still left have b as their nth byte.
fn narrow<'a>(texts: impl Iterator<Item = &'a [u8]>, left: u64, n: usize, b: u8) -> u64 {
    texts.take(MAX_CHOICES).enumerate().fold(0, |out, (i, t)| {
        if t.get(n) == Some(&b) {
            out | left & (1 << i)
        } else {
            out
        }
    })
}

/// Which listed property a whole key is.
fn matched(s: &Shape, t: &Text) -> Option<usize> {
    let is = |(i, p): (usize, &Prop)| t.left & (1 << i) != 0 && p.name.len() == t.n;
    s.props.iter().take(MAX_CHOICES).enumerate().position(is)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::error::Error;

    const CUSTOMER: &str = r##"{
  "type": "object",
  "properties": {
    "name": {"type": "string"},
    "age": {"type": "integer"},
    "score": {"type": "number"},
    "vip": {"type": "boolean"},
    "plan": {"enum": ["basic", "pro", 3]},
    "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 2},
    "note": {"type": ["string", "null"]},
    "address": {"$ref": "#/$defs/address"},
    "either": {"anyOf": [{"type": "string"}, {"type": "object", "properties": {"x": {"type": "number"}}, "required": ["x"], "additionalProperties": false}]}
  },
  "required": ["name", "age"],
  "additionalProperties": false,
  "$defs": {"address": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"], "additionalProperties": false}}
}"##;

    fn takes(s: &JsonShape, text: &str) -> bool {
        let mut st = s.start();
        st.feed(text.as_bytes()) && st.complete()
    }

    #[test]
    fn a_shape_takes_what_its_schema_allows() {
        let shape = JsonShape::new(CUSTOMER.as_bytes()).unwrap();
        for good in [
            r#"{"name":"Ani","age":31}"#,
            r#"{ "age": -4, "name": "B\"oé" }"#,
            "{\n  \"name\": \"x\",\n  \"age\": 0,\n  \"score\": 1.5e-3,\n  \"vip\": false,\n  \"plan\": \"pro\",\n  \"tags\": [\"a\", \"b\"],\n  \"note\": null\n}",
            r#"{"name":"x","age":1,"plan":3,"tags":[],"note":"n","address":{"city":"Surabaya"}}"#,
            r#"{"name":"x","age":1,"either":"s"}"#,
            r#"{"name":"x","age":1,"either":{"x":2}}"#,
        ] {
            assert!(takes(&shape, good), "refused {good}");
        }
        let blanks = format!(r#"{{"name":"x","age":1{}}}"#, " ".repeat(53));
        for bad in [
            r#"{"name":"Ani"}"#,                       // age is required
            r#"{"name":"Ani","age":3.5}"#,             // age is an integer
            r#"{"name":"Ani","age":1,"other":1}"#,     // no other properties
            r#"{"name":"Ani","age":1,"name":"B"}"#,    // a property twice
            r#"{"name":"Ani","age":1,"plan":"gold"}"#, // not in the enum
            r#"{"name":"Ani","age":1,"tags":["a","b","c"]}"#,
            r#"{"name":"Ani","age":1,"vip":"yes"}"#,
            r#"{"name":"Ani","age":01}"#,
            r#"{"name":"Ani","age":1,}"#,
            r#"{"name":"Ani","age":1,"address":{}}"#,
            r#"{"name":"Ani","age":1,"either":{"x":2,"y":1}}"#,
            r#"{"name":"Ani","age":1} extra"#,
            r#"Sure! {"name":"Ani","age":1}"#,
            "{\"name\":\"Ani\n\",\"age\":1}",
            &blanks,
        ] {
            assert!(!takes(&shape, bad), "took {bad}");
        }
        // A partial answer is allowed but not complete.
        let mut st = shape.start();
        assert!(st.feed(br#"{"na"#) && !st.complete());
    }

    /// Trying a piece says what writing it would, and leaves the answer as
    /// it was, however many levels the piece ends or begins.
    #[test]
    fn trying_a_piece_changes_nothing() {
        let shape = JsonShape::new(CUSTOMER.as_bytes()).unwrap();
        let answer = br#"{ "name":"A\u00e9", "age":-12,"tags":["a","b"], "either":{"x":1.5e3},"address":{"city":"x"},"vip":true}"#;
        let about = |st: &State| format!("{:?}", (&st.stack, st.white, st.done, st.kept, &st.old));
        let mut st = shape.start();
        for (at, next) in answer.iter().enumerate() {
            for n in [1, 2, 7, 25] {
                for piece in answer.windows(n) {
                    let (before, mut written) = (about(&st), st.clone());
                    assert_eq!(st.allows(piece), written.feed(piece), "{piece:?} at {at}");
                    assert_eq!(about(&st), before, "{piece:?} at {at}");
                }
            }
            assert!(st.allows(&answer[at..]));
            assert!(st.feed(&[*next]));
        }
        assert!(st.complete() && !st.allows(b"}"));
    }

    #[test]
    fn any_object_is_an_object() {
        let any = JsonShape::any_object();
        for good in ["{}", r#"{"a":[1,{"b":null}],"c":true}"#] {
            assert!(takes(&any, good), "refused {good}");
        }
        for bad in ["[]", r#""x""#, r#"{"a":}"#] {
            assert!(!takes(&any, bad), "took {bad}");
        }
    }

    #[test]
    fn texts_and_keys_have_a_longest() {
        let shape = JsonShape::new(br#"{"type":"object","properties":{"city":{"type":"string","maxLength":4}},"additionalProperties":{"type":"string"}}"#).unwrap();
        for good in [
            r#"{"city":"Bali"}"#,
            r#"{"city":"é\nüx"}"#,
            r#"{"city":"Abcd"}"#,
            r#"{"city":""}"#,
            r#"{"city":"\u00e9abc"}"#,
        ] {
            assert!(takes(&shape, good), "refused {good}");
        }
        let long = format!(r#"{{"{}":"v"}}"#, "k".repeat(MAX_KEY + 1));
        for bad in [r#"{"city":"Jakarta"}"#, r#"{"city":"Abcde"}"#, &long] {
            assert!(!takes(&shape, bad), "took {bad}");
        }
    }

    #[test]
    fn schemas_it_cannot_keep_are_refused() {
        for (schema, why) in [
            ("[]", "the schema isn't a JSON object: "),
            ("", "the schema isn't a JSON object: "),
            (r#"{"type":"string"}"#, "the schema must describe a JSON object, with type object"),
            (r#"{"type":"object","properties":{"a":{"anyOf":[{"type":"string"},{"enum":["x"]}]}}}"#,
             "the schema: property \"a\": the choices of an anyOf must start differently, "),
            (r#"{"type":"object","properties":{"a":{"$ref":"https://example.com/s.json"}}}"#,
             "the schema: property \"a\": $ref \"https://example.com/s.json\": only #, #/$defs/... and #/definitions/... are followed"),
            (r#"{"type":"object","required":["b"],"properties":{"a":{}}}"#,
             "the schema: required property b isn't listed in properties"),
            (r#"{"type":"object","properties":{"a":3}}"#,
             "the schema: property \"a\": a schema is an object, not json.Number"),
        ] {
            let got = JsonShape::new(schema.as_bytes());
            let right = matches!(&got, Err(Error::BadInput(m)) if m.starts_with(why));
            assert!(right, "{schema}: {got:?}");
        }
    }

    /// What `work` gives, which must not keep an answer waiting: a walk
    /// through every way of these schemas would take years.
    fn soon<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(work()));
        wait.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
    }

    /// A schema of an object with these properties and definitions.
    fn schema(props: &str, defs: &[(String, String)]) -> String {
        let defs: Vec<String> = defs.iter().map(|(n, d)| format!(r#""{n}":{d}"#)).collect();
        let defs = defs.join(",");
        format!(r#"{{"type":"object","properties":{{{props}}},"$defs":{{{defs}}}}}"#)
    }

    /// An anyOf of these definitions.
    fn any_of(names: &[String]) -> String {
        let refs = names
            .iter()
            .map(|n| format!(r##"{{"$ref":"#/$defs/{n}"}}"##));
        format!(r#"{{"anyOf":[{}]}}"#, refs.collect::<Vec<_>>().join(","))
    }

    /// Definitions that are each a choice among all the others.
    fn all_of_each_other(names: &[&str]) -> Vec<(String, String)> {
        let others = |n: &&str| {
            let others = names.iter().filter(|o| *o != n);
            any_of(&others.map(|&o| o.to_owned()).collect::<Vec<_>>())
        };
        names.iter().map(|n| ((*n).to_owned(), others(n))).collect()
    }

    #[test]
    fn choices_in_circles_are_told_apart_at_once() {
        let five = all_of_each_other(&["a", "b", "c", "d", "e"]);
        let a = ["a".to_owned()];
        let two = [
            ("a".to_owned(), any_of(&["b", "b", "b"].map(str::to_owned))),
            ("b".to_owned(), any_of(&["a", "a", "a"].map(str::to_owned))),
        ];
        for lost in [
            schema(r##""x":{"$ref":"#/$defs/a"}"##, &five),
            schema(&format!(r#""x":{}"#, any_of(&a)), &five),
            schema(&format!(r#""x":{}"#, any_of(&a)), &two),
        ] {
            let started = soon(move || {
                let shape = JsonShape::new(lost.as_bytes()).unwrap();
                let mut st = shape.start();
                assert!(st.feed(br#"{"x":"#));
                // Nothing is ever one of these.
                b"{[\"1tn".iter().any(|&b| st.clone().feed(&[b]))
            });
            assert!(!started);
        }
    }

    /// Choices that share what they lead to, thirty of them one over the
    /// other. Each is compiled before the one over it, so that the schema
    /// doesn't nest deep.
    fn tower(top: &str) -> Vec<(String, String)> {
        let name = |i: usize| format!("d{i:02}");
        let over = |i: usize| match i {
            30 => (name(i), top.to_owned()),
            i => (name(i), any_of(&vec![name(i + 1); 3])),
        };
        (0..=30).map(over).collect()
    }

    /// The properties p00 to p30, each a floor of a tower, the top first.
    fn floors() -> String {
        let floor = |i| format!(r##""p{i:02}":{{"$ref":"#/$defs/d{:02}"}}"##, 30 - i);
        (0..=30).map(floor).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn choices_that_share_what_they_lead_to_are_followed_once() {
        let nothing = schema(&floors(), &tower(r#"{"type":[]}"#));
        let started = soon(move || {
            let shape = JsonShape::new(nothing.as_bytes()).unwrap();
            let mut st = shape.start();
            assert!(st.feed(br#"{"p30":"#));
            b"{[\"1tn".iter().any(|&b| st.clone().feed(&[b]))
        });
        assert!(!started);
        // The top is known only once every floor is.
        let mut defs = tower(&any_of(&["node".to_owned()]));
        let node = format!(r#"{{"type":"object","properties":{{{}}}}}"#, floors());
        defs.push(("node".to_owned(), node));
        let deep = schema(r##""x":{"$ref":"#/$defs/node"}"##, &defs);
        soon(move || {
            let shape = JsonShape::new(deep.as_bytes()).unwrap();
            assert!(takes(
                &shape,
                r#"{"x":{"p30":{"p00":{},"p15":{"p29":{}}}}}"#
            ));
            assert!(!takes(&shape, r#"{"x":{"p30":[]}}"#));
        });
    }

    #[test]
    fn a_long_list_of_choices_does_not_slow_the_writing() {
        let none = r#"{"type":[]},"#.repeat(40_000);
        let x = format!(r#""x":{{"anyOf":[{none}{{"type":"null"}}]}}"#);
        let long = schema(&x, &[]);
        soon(move || {
            let shape = JsonShape::new(long.as_bytes()).unwrap();
            let mut st = shape.start();
            assert!(st.feed(br#"{"x":"#));
            assert!((0..20_000).all(|_| !st.clone().feed(b"[")));
            assert!(st.feed(b"null}") && st.complete());
        });
    }

    /// Another name for a shape doesn't copy it: a schema of many names for
    /// a big one would take thousands of times its size.
    #[test]
    fn other_names_for_a_shape_take_no_room() {
        let props = (0..60).map(|i| format!(r#""{i}{}":{{}}"#, "k".repeat(200)));
        let big = props.collect::<Vec<_>>().join(",");
        let mut defs = vec![(
            "n00".to_owned(),
            format!(r#"{{"type":"object","properties":{{{big}}}}}"#),
        )];
        let mut uses = Vec::new();
        for i in 1..60 {
            let to = format!(r##"{{"$ref":"#/$defs/n{:02}"}}"##, i - 1);
            defs.push((format!("n{i:02}"), to));
            uses.push(format!(r##""u{i:02}":{{"$ref":"#/$defs/n{i:02}"}}"##));
        }
        let text = schema(&uses.join(","), &defs);
        let shape = JsonShape::new(text.as_bytes()).unwrap();
        let names = shape.shapes.iter().flat_map(|s| &s.props);
        let held: usize = names.map(|p| p.name.len()).sum();
        assert!(held < text.len(), "{held} of {}", text.len());
        assert!(takes(
            &shape,
            &format!(r#"{{"u59":{{"7{}":[1]}}}}"#, "k".repeat(200))
        ));
        assert!(!takes(&shape, r#"{"u59":[]}"#));
        assert!(!takes(&shape, r#"{"u59":{"other":1}}"#));
    }

    #[test]
    fn schemas_may_go_in_circles() {
        let tree = JsonShape::new(br##"{"type":"object","properties":{"v":{"type":"integer"},"kids":{"type":"array","items":{"$ref":"#"}}},"required":["v"],"additionalProperties":false}"##).unwrap();
        assert!(takes(
            &tree,
            r#"{"v":1,"kids":[{"v":2},{"kids":[],"v":3}]}"#
        ));
        assert!(!takes(&tree, r#"{"v":1,"kids":[{}]}"#));
        for lost in [
            r##"{"type":"object","properties":{"a":{"$ref":"#/$defs/a"}},"$defs":{"a":{"$ref":"#/$defs/a"}}}"##,
            r##"{"type":"object","properties":{"a":{"$ref":"#/$defs/a"}},"$defs":{"a":{"anyOf":[{"$ref":"#/$defs/a"},{"type":"null"}]}}}"##,
            r##"{"type":"object","properties":{"a":{"$ref":"#/$defs/a"}},"$defs":{"a":{"anyOf":[{"$ref":"#/$defs/b"}]},"b":{"anyOf":[{"$ref":"#/$defs/a"}]}}}"##,
        ] {
            let shape = JsonShape::new(lost.as_bytes()).unwrap();
            assert!(!takes(&shape, r#"{"a":1}"#), "{lost}");
        }
    }
}
