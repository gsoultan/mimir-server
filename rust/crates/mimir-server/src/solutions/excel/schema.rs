// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `xml.Decoder.Decode` into excelize's structs, driven by a table
//! of those structs (tables.rs): the same element name checks, the same
//! attributes and text read into the same typed fields, the same
//! errors, and what a struct holds after a decode that failed part
//! way. A struct keeps only the fields that were set, and a long list can
//! be handed on item by item ([`decode_each`]), so a part takes little more
//! memory than its own size.

use std::fmt;

use super::gostr::{parse_bool, parse_float, parse_int, parse_uint_err, NumErr};
use super::tables::TYPES;
use super::xml::{Decoder, Start, Tok, XmlErr};

/// How a struct field is read (Go's tag flags).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Elem,
    Attr,
    CharData,
    InnerXml,
    Comment,
    Any,
    AnyAttr,
}

/// What a field holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Str,
    Bytes,
    Bool,
    Int(u32),
    Uint(u32),
    Float(u32),
    /// An `xml.Attr`.
    Attr,
    /// An `xml.Name`.
    Name,
    /// An interface: skipped.
    Skip,
    Struct(usize),
    /// excelize's `attrValBool`, with its own UnmarshalXML.
    AttrValBool,
    /// excelize's `xlsxExt`, with its own UnmarshalXML.
    Ext,
}

pub struct Field {
    pub go: &'static str,
    pub mode: Mode,
    pub ns: &'static str,
    pub name: &'static str,
    pub parents: &'static [&'static str],
    pub kind: Kind,
    pub many: bool,
}

pub struct Ty {
    pub name: &'static str,
    /// The `XMLName` tag: name space and name, when it has one.
    pub xml_name: Option<(&'static str, &'static str)>,
    pub fields: &'static [Field],
}

/// Why a decode stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Xml(XmlErr),
    /// An error Go writes as given.
    Msg(String),
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Xml(e) => e.fmt(f),
            Fail::Msg(m) => f.write_str(m),
        }
    }
}

impl Fail {
    pub fn refused(why: &str) -> Fail {
        Fail::Xml(XmlErr::Refused(why.to_owned()))
    }

    /// Why this server stopped reading, when it did and Go wouldn't have.
    pub fn refusal(&self) -> Option<&str> {
        match self {
            Fail::Xml(XmlErr::Refused(why)) => Some(why),
            _ => None,
        }
    }

    pub fn is_eof(&self) -> bool {
        matches!(self, Fail::Xml(XmlErr::Eof))
    }
}

impl From<XmlErr> for Fail {
    fn from(e: XmlErr) -> Fail {
        Fail::Xml(e)
    }
}

fn num(e: NumErr) -> Fail {
    Fail::Msg(e.message().to_owned())
}

/// One value a field holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Str(String),
    Node(Node),
}

/// A decoded struct: what its fields hold, each value with the place of its
/// field in the table, in the order they were read (one value for a plain
/// field or pointer, any number for a slice).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub ty: usize,
    vals: Vec<(usize, Val)>,
}

impl Node {
    pub fn new(ty: usize) -> Node {
        let vals = Vec::new();
        Node { ty, vals }
    }

    fn slot(&self, go: &str) -> impl Iterator<Item = &Val> {
        let field = TYPES
            .get(self.ty)
            .and_then(|t| t.fields.iter().position(|f| f.go == go));
        let of = move |v: &&(usize, Val)| Some(v.0) == field;
        self.vals.iter().filter(of).map(|(_, v)| v)
    }

    /// The field's text, if it was set.
    pub fn str(&self, go: &str) -> Option<&str> {
        self.slot(go).find_map(|v| match v {
            Val::Str(s) => Some(s.as_str()),
            Val::Node(_) => None,
        })
    }

    /// The structs a field holds.
    pub fn nodes(&self, go: &str) -> impl Iterator<Item = &Node> {
        self.slot(go).filter_map(|v| match v {
            Val::Node(n) => Some(n),
            Val::Str(_) => None,
        })
    }

    pub fn node(&self, go: &str) -> Option<&Node> {
        self.nodes(go).next()
    }

    /// Where field `i`'s value is, putting `empty` there when a slice grows
    /// or nothing was set.
    fn place(&mut self, i: usize, many: bool, empty: Val) -> usize {
        let set = self.vals.iter().position(|(f, _)| *f == i);
        set.filter(|_| !many).unwrap_or_else(|| {
            self.vals.push((i, empty));
            self.vals.len() - 1
        })
    }

    fn set_str(&mut self, i: usize, many: bool, v: String) {
        let at = self.place(i, many, Val::Str(String::new()));
        if let Some((_, val)) = self.vals.get_mut(at) {
            *val = Val::Str(v);
        }
    }
}

/// How deep the structs nest; excelize's nest a few levels.
const MAX_NESTING: usize = 64;
/// The most structs one element is read into: a part of small elements
/// takes many times its size.
const MAX_NODES: usize = 1_000_000;

/// What is done with each item of one of the outermost struct's lists,
/// which then isn't kept in it.
type Each<'a> = (&'static str, &'a mut dyn FnMut(Node) -> Result<(), Fail>);

/// Go's `Decoder.Decode(&v)` for the struct `ty`: the first element
/// read into it. An empty part is Go's `io.EOF`.
pub fn decode(b: &[u8], ty: usize) -> Result<Node, Fail> {
    decode_from(&mut Decoder::new(b), ty, None)
}

/// [`decode`], with every item of the list `field` handed to `item` as it
/// is read.
pub fn decode_each(
    b: &[u8],
    ty: usize,
    field: &'static str,
    mut item: impl FnMut(Node) -> Result<(), Fail>,
) -> Result<Node, Fail> {
    decode_from(&mut Decoder::new(b), ty, Some((field, &mut item)))
}

fn decode_from(d: &mut Decoder<'_>, ty: usize, each: Option<Each<'_>>) -> Result<Node, Fail> {
    let start = loop {
        if let Tok::Start(s) = d.token()? {
            break s;
        }
    };
    let mut node = Node::new(ty);
    Decoding { d, nodes: 0 }.fill(&start, &mut node, 0, each)?;
    Ok(node)
}

/// Go's `DecodeElement` into a struct of kind `ty` already started.
pub fn decode_element(
    d: &mut Decoder<'_>,
    ty: usize,
    start: &Start,
    node: &mut Node,
) -> Result<(), Fail> {
    if node.vals.is_empty() {
        node.ty = ty;
    }
    Decoding { d, nodes: 0 }.fill(start, node, 0, None)
}

/// Go's `DecodeElement` into a string: the element's own text.
pub fn decode_string(d: &mut Decoder<'_>) -> Result<String, Fail> {
    check_depth(d)?;
    let mut data = String::new();
    loop {
        match d.token()? {
            Tok::Start(_) => d.skip()?,
            Tok::End(_) => return Ok(data),
            Tok::Text(t) => data.push_str(&t),
            _ => {}
        }
    }
}

fn check_depth(d: &Decoder<'_>) -> Result<(), Fail> {
    if d.depth() > 10_000 {
        return Err(Fail::Msg("exceeded max depth".into()));
    }
    Ok(())
}

/// Go's `copyValue` into a field of kind k: the text checked, as Go
/// parses it.
fn check_value(k: Kind, s: &str) -> Result<(), Fail> {
    if s.is_empty() {
        return Ok(());
    }
    let t = s.trim();
    match k {
        Kind::Int(bits) => parse_int(t, bits).map(|_| ()).map_err(num),
        Kind::Uint(bits) => parse_uint_err(t, bits).map(|_| ()).map_err(num),
        Kind::Float(bits) => parse_float(t, bits).map(|_| ()).map_err(num),
        Kind::Bool => parse_bool(t).map(|_| ()).map_err(num),
        _ => Ok(()),
    }
}

/// The name space and name Go wants an element to have.
fn check_name(t: &Ty, start: &Start) -> Result<(), Fail> {
    let Some((ns, name)) = t.xml_name else {
        return Ok(());
    };
    if !name.is_empty() && name != start.name.local {
        return Err(Fail::Msg(format!(
            "expected element type <{name}> but have <{}>",
            start.name.local
        )));
    }
    if !ns.is_empty() && ns != start.name.space {
        let have = match start.name.space.as_str() {
            "" => "no name space",
            space => space,
        };
        return Err(Fail::Msg(format!(
            "expected element <{name}> in name space {ns} but have {have}"
        )));
    }
    Ok(())
}

/// Reads an element's attributes into its struct.
fn attributes(t: &Ty, start: &Start, node: &mut Node) -> Result<(), Fail> {
    for a in &start.attrs {
        let mut handled = false;
        let mut any = None;
        for (i, f) in t.fields.iter().enumerate() {
            match f.mode {
                Mode::Attr => {
                    if a.name.local == f.name && (f.ns.is_empty() || f.ns == a.name.space) {
                        check_value(f.kind, &a.value)?;
                        node.set_str(i, f.many, a.value.clone());
                        handled = true;
                    }
                }
                Mode::AnyAttr if any.is_none() => any = Some((i, f)),
                _ => {}
            }
        }
        if let Some((i, f)) = any.filter(|_| !handled) {
            check_value(f.kind, &a.value)?;
            node.set_str(i, f.many, a.value.clone());
        }
    }
    Ok(())
}

/// One element being read into its struct.
struct Decoding<'d, 'a> {
    d: &'d mut Decoder<'a>,
    /// How many structs it has made.
    nodes: usize,
}

impl Decoding<'_, '_> {
    /// Go's `unmarshal` into the struct `node`.
    fn fill(
        &mut self,
        start: &Start,
        node: &mut Node,
        nest: usize,
        mut each: Option<Each<'_>>,
    ) -> Result<(), Fail> {
        check_depth(self.d)?;
        if nest > MAX_NESTING {
            return Err(Fail::refused("its elements nest too deep"));
        }
        let Some(t) = TYPES.get(node.ty) else {
            return self.d.skip().map_err(Fail::from);
        };
        check_name(t, start)?;
        attributes(t, start, node)?;
        let data_field = t.fields.iter().position(|f| f.mode == Mode::CharData);
        let any_field = t.fields.iter().position(|f| f.mode == Mode::Any);
        let mut data = String::new();
        loop {
            match self.d.token()? {
                Tok::Start(s) => match named_field(t, &s).or(any_field) {
                    Some(i) => self.field(t, node, i, &s, nest, &mut each)?,
                    None => self.d.skip()?,
                },
                Tok::End(_) => break,
                Tok::Text(x) if data_field.is_some() => data.push_str(&x),
                _ => {}
            }
        }
        if let Some(i) = data_field {
            if let Some(f) = t.fields.get(i) {
                check_value(f.kind, &data)?;
            }
            node.set_str(i, false, data);
        }
        Ok(())
    }

    /// Go's `unmarshal` into one field: a slice grows by one (and shrinks
    /// back on an error), a pointer is made before it is read into.
    fn field(
        &mut self,
        t: &Ty,
        node: &mut Node,
        i: usize,
        s: &Start,
        nest: usize,
        each: &mut Option<Each<'_>>,
    ) -> Result<(), Fail> {
        let Some(f) = t.fields.get(i) else {
            return self.d.skip().map_err(Fail::from);
        };
        check_depth(self.d)?;
        match f.kind {
            Kind::Struct(ty) => {
                if let Some((_, item)) = each.as_mut().filter(|(name, _)| *name == f.go) {
                    let mut child = Node::new(ty);
                    self.nodes = 0;
                    self.fill(s, &mut child, nest + 1, None)?;
                    return item(child);
                }
                self.nodes += 1;
                if self.nodes > MAX_NODES {
                    return Err(Fail::refused("it holds too many elements"));
                }
                let at = node.place(i, f.many, Val::Node(Node::new(ty)));
                let mut child = match node.vals.get_mut(at) {
                    Some((_, Val::Node(n))) => std::mem::take(n),
                    _ => return self.d.skip().map_err(Fail::from),
                };
                let r = self.fill(s, &mut child, nest + 1, None);
                if r.is_err() && f.many {
                    node.vals.truncate(at);
                } else if let Some((_, val)) = node.vals.get_mut(at) {
                    *val = Val::Node(child);
                }
                r
            }
            Kind::AttrValBool => {
                // excelize's UnmarshalXML: any child element is an error;
                // then val, "" or missing being true.
                let v = attr_val_bool(self.d, s);
                if v.is_ok() || !f.many {
                    let v = v.as_ref().map_or_else(|_| String::new(), bool::to_string);
                    node.set_str(i, f.many, v);
                }
                v.map(|_| ())
            }
            Kind::Ext | Kind::Skip | Kind::Name | Kind::Attr => {
                // xlsxExt reads its element whole into a string; the rest
                // read nothing Go checks.
                self.d.skip().map_err(Fail::from)
            }
            Kind::Str
            | Kind::Bytes
            | Kind::Bool
            | Kind::Int(_)
            | Kind::Uint(_)
            | Kind::Float(_) => {
                let v = decode_string(self.d)?;
                check_value(f.kind, &v)?;
                node.set_str(i, f.many, v);
                Ok(())
            }
        }
    }
}

/// Go's `unmarshalPath` for fields without parents (excelize's have
/// none): the first element field with this name.
fn named_field(t: &Ty, s: &Start) -> Option<usize> {
    t.fields.iter().position(|f| {
        matches!(f.mode, Mode::Elem | Mode::Any)
            && f.parents.is_empty()
            && (f.ns.is_empty() || f.ns == s.name.space)
            && f.name == s.name.local
    })
}

fn attr_val_bool(d: &mut Decoder<'_>, s: &Start) -> Result<bool, Fail> {
    loop {
        match d.token()? {
            Tok::Start(_) => return Err(Fail::Msg("unexpected child of attrValBool".into())),
            Tok::End(_) => break,
            _ => {}
        }
    }
    for a in &s.attrs {
        if a.name.local == "val" {
            if a.value.is_empty() {
                return Ok(true);
            }
            return parse_bool(&a.value).map_err(num);
        }
    }
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::super::tables::{SST, STYLES, WORKBOOK};
    use super::*;

    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    #[test]
    fn the_table_nests_without_cycles() {
        fn walk(ty: usize, seen: &mut Vec<usize>) {
            assert!(!seen.contains(&ty), "{} nests in itself", TYPES[ty].name);
            seen.push(ty);
            for f in TYPES[ty].fields {
                assert!(f.parents.is_empty());
                if let Kind::Struct(t) = f.kind {
                    walk(t, seen);
                }
            }
            seen.pop();
        }
        for ty in 0..TYPES.len() {
            walk(ty, &mut Vec::new());
        }
    }

    #[test]
    fn decodes_as_go_decodes() {
        let x = format!(
            r#"<sst xmlns="{MAIN}" count="2"><si><t>a</t></si><si><r><t>b</t></r><r><rPr><b/></rPr><t>c</t></r></si></sst>"#
        );
        let n = decode(x.as_bytes(), SST).unwrap();
        let si: Vec<&Node> = n.nodes("SI").collect();
        assert_eq!(si.len(), 2);
        assert_eq!(si[0].node("T").unwrap().str("Val"), Some("a"));
        let r: Vec<&Node> = si[1].nodes("R").collect();
        assert_eq!(r[1].node("T").unwrap().str("Val"), Some("c"));
        assert_eq!(n.str("Count"), Some("2"));

        let bad = |x: String, ty: usize| decode(x.as_bytes(), ty).unwrap_err().to_string();
        assert_eq!(
            bad(format!(r#"<sst xmlns="{MAIN}" count="x"/>"#), SST),
            "strconv.ParseInt: parsing \"x\": invalid syntax"
        );
        assert_eq!(
            bad("<sst/>".into(), SST),
            format!("expected element <sst> in name space {MAIN} but have no name space")
        );
        assert_eq!(
            bad(format!(r#"<foo xmlns="{MAIN}"/>"#), SST),
            "expected element type <sst> but have <foo>"
        );
        assert_eq!(
            bad(
                format!(r#"<sst xmlns="{MAIN}"><si><r><rPr><b val="yes"/></rPr></r></si></sst>"#),
                SST
            ),
            "strconv.ParseBool: parsing \"yes\": invalid syntax"
        );
        assert_eq!(
            bad(
                format!(r#"<sst xmlns="{MAIN}"><si><r><rPr><b><x/></b></rPr></r></si></sst>"#),
                SST
            ),
            "unexpected child of attrValBool"
        );
        assert_eq!(
            bad(format!(r#"<sst xmlns="{MAIN}"><si>"#), SST),
            "XML syntax error on line 1: unexpected EOF"
        );
        // A count with spaces around it reads; the empty one is zero.
        assert!(decode(
            format!(r#"<sst xmlns="{MAIN}" count=" 3 " uniqueCount=""/>"#).as_bytes(),
            SST
        )
        .is_ok());
        assert!(decode(b"", SST).unwrap_err().is_eof());
        assert!(decode(b"  <?xml version='1.0'?> ", SST)
            .unwrap_err()
            .is_eof());

        let w = format!(
            r#"<workbook xmlns="{MAIN}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="One" sheetId="1" r:id="rId1"/></sheets></workbook>trailing <junk"#
        );
        let n = decode(w.as_bytes(), WORKBOOK).unwrap();
        let s = n.node("Sheets").unwrap().node("Sheet").unwrap();
        assert_eq!((s.str("Name"), s.str("ID")), (Some("One"), Some("rId1")));
        assert!(decode(
            format!(r#"<workbook xmlns="{MAIN}"><sheets><sheet sheetId="x"/></sheets></workbook>"#)
                .as_bytes(),
            WORKBOOK
        )
        .is_err());

        let st = format!(
            r#"<styleSheet xmlns="{MAIN}"><numFmts><numFmt numFmtId="164" formatCode="0.0"/></numFmts><cellXfs><xf numFmtId="164"/><xf/></cellXfs></styleSheet>"#
        );
        let n = decode(st.as_bytes(), STYLES).unwrap();
        let xfs: Vec<&Node> = n.node("CellXfs").unwrap().nodes("Xf").collect();
        assert_eq!(
            (xfs[0].str("NumFmtID"), xfs[1].str("NumFmtID")),
            (Some("164"), None)
        );
    }
}
