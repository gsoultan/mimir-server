// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `xml.Decoder.Decode` into excelize's structs, driven by a table
//! of those structs (tables.rs): the same element name checks, the same
//! attributes and text read into the same typed fields, the same
//! errors, and what a struct holds after a decode that failed part
//! way.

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
    NotHere(&'static str),
}

impl Fail {
    /// Go's message, or None for what only the Go server reads.
    pub fn message(&self) -> Option<String> {
        match self {
            Fail::Xml(XmlErr::NotHere(_)) | Fail::NotHere(_) => None,
            Fail::Xml(e) => Some(e.to_string()),
            Fail::Msg(m) => Some(m.clone()),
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
    match e.message() {
        Some(m) => Fail::Msg(m),
        None => Fail::NotHere("This number is read by the Go server."),
    }
}

/// One value a field holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Str(String),
    Node(Node),
}

/// A decoded struct: per field, in the table's order, what it holds
/// (one value for a plain field or pointer, any number for a slice).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub ty: usize,
    pub slots: Vec<Vec<Val>>,
}

impl Node {
    fn new(ty: usize) -> Node {
        let n = TYPES.get(ty).map_or(0, |t| t.fields.len());
        Node {
            ty,
            slots: vec![Vec::new(); n],
        }
    }

    fn slot(&self, go: &str) -> &[Val] {
        TYPES
            .get(self.ty)
            .and_then(|t| t.fields.iter().position(|f| f.go == go))
            .and_then(|i| self.slots.get(i))
            .map_or(&[], Vec::as_slice)
    }

    /// The field's text, if it was set.
    pub fn str(&self, go: &str) -> Option<&str> {
        self.slot(go).iter().find_map(|v| match v {
            Val::Str(s) => Some(s.as_str()),
            Val::Node(_) => None,
        })
    }

    /// The structs a field holds.
    pub fn nodes(&self, go: &str) -> impl Iterator<Item = &Node> {
        self.slot(go).iter().filter_map(|v| match v {
            Val::Node(n) => Some(n),
            Val::Str(_) => None,
        })
    }

    pub fn node(&self, go: &str) -> Option<&Node> {
        self.nodes(go).next()
    }
}

/// How deep the structs nest before this port leaves a part to Go;
/// excelize's structs nest a few levels.
const MAX_NESTING: usize = 64;

/// Go's `Decoder.Decode(&v)` for the struct `ty`: the first element
/// read into it. An empty part is Go's `io.EOF`.
pub fn decode(b: &[u8], ty: usize) -> Result<Node, Fail> {
    let mut d = Decoder::new(b);
    let start = loop {
        if let Tok::Start(s) = d.token()? {
            break s;
        }
    };
    let mut node = Node::new(ty);
    unmarshal_struct(&mut d, ty, &start, &mut node, 0)?;
    Ok(node)
}

/// Go's `DecodeElement` into a struct already started.
pub fn decode_element(
    d: &mut Decoder<'_>,
    ty: usize,
    start: &Start,
    node: &mut Node,
) -> Result<(), Fail> {
    if node.slots.is_empty() {
        *node = Node::new(ty);
    }
    unmarshal_struct(d, ty, start, node, 0)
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

fn unmarshal_struct(
    d: &mut Decoder<'_>,
    ty: usize,
    start: &Start,
    node: &mut Node,
    nest: usize,
) -> Result<(), Fail> {
    check_depth(d)?;
    if nest > MAX_NESTING {
        return Err(Fail::NotHere(
            "This workbook nests too deep for this server.",
        ));
    }
    let Some(t) = TYPES.get(ty) else {
        return Err(Fail::NotHere("This workbook is read by the Go server."));
    };
    if let Some((ns, name)) = t.xml_name {
        if !name.is_empty() && name != start.name.local {
            return Err(Fail::Msg(format!(
                "expected element type <{name}> but have <{}>",
                start.name.local
            )));
        }
        if !ns.is_empty() && ns != start.name.space {
            let have = if start.name.space.is_empty() {
                "no name space".to_owned()
            } else {
                start.name.space.clone()
            };
            return Err(Fail::Msg(format!(
                "expected element <{name}> in name space {ns} but have {have}"
            )));
        }
    }
    for a in &start.attrs {
        let mut handled = false;
        let mut any = None;
        for (i, f) in t.fields.iter().enumerate() {
            match f.mode {
                Mode::Attr => {
                    if a.name.local == f.name && (f.ns.is_empty() || f.ns == a.name.space) {
                        check_value(f.kind, &a.value)?;
                        if let Some(slot) = node.slots.get_mut(i) {
                            set_str(slot, f.many, a.value.clone());
                        }
                        handled = true;
                    }
                }
                Mode::AnyAttr if any.is_none() => any = Some(i),
                _ => {}
            }
        }
        if !handled {
            if let Some(i) = any {
                let f = t.fields.get(i);
                if let Some(f) = f {
                    check_value(f.kind, &a.value)?;
                }
                if let Some(slot) = node.slots.get_mut(i) {
                    set_str(slot, f.is_some_and(|f| f.many), a.value.clone());
                }
            }
        }
    }
    let data_field = t.fields.iter().position(|f| f.mode == Mode::CharData);
    let any_field = t.fields.iter().position(|f| f.mode == Mode::Any);
    let mut data = String::new();
    loop {
        match d.token()? {
            Tok::Start(s) => {
                let consumed = unmarshal_path(d, t, node, &s, nest)?;
                if !consumed {
                    if let Some(i) = any_field {
                        unmarshal_field(d, t, node, i, &s, nest)?;
                    } else {
                        d.skip()?;
                    }
                }
            }
            Tok::End(_) => break,
            Tok::Text(x) if data_field.is_some() => data.push_str(&x),
            _ => {}
        }
    }
    if let Some(i) = data_field {
        if let Some(f) = t.fields.get(i) {
            check_value(f.kind, &data)?;
        }
        if let Some(slot) = node.slots.get_mut(i) {
            set_str(slot, false, data);
        }
    }
    Ok(())
}

fn set_str(slot: &mut Vec<Val>, many: bool, v: String) {
    if many || slot.is_empty() {
        slot.push(Val::Str(v));
    } else if let Some(first) = slot.first_mut() {
        *first = Val::Str(v);
    }
}

/// Go's `unmarshalPath` for fields without parents (excelize's have
/// none): the first element field with this name.
fn unmarshal_path(
    d: &mut Decoder<'_>,
    t: &Ty,
    node: &mut Node,
    s: &Start,
    nest: usize,
) -> Result<bool, Fail> {
    for (i, f) in t.fields.iter().enumerate() {
        if !matches!(f.mode, Mode::Elem | Mode::Any) || !f.parents.is_empty() {
            continue;
        }
        if !f.ns.is_empty() && f.ns != s.name.space {
            continue;
        }
        if f.name == s.name.local {
            unmarshal_field(d, t, node, i, s, nest)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Go's `unmarshal` into one field: a slice grows by one (and shrinks
/// back on an error), a pointer is made before it is read into.
fn unmarshal_field(
    d: &mut Decoder<'_>,
    t: &Ty,
    node: &mut Node,
    i: usize,
    s: &Start,
    nest: usize,
) -> Result<(), Fail> {
    let Some(f) = t.fields.get(i) else {
        return d.skip().map_err(Fail::from);
    };
    check_depth(d)?;
    let Some(slot) = node.slots.get_mut(i) else {
        return d.skip().map_err(Fail::from);
    };
    match f.kind {
        Kind::Struct(ty) => {
            if f.many || slot.is_empty() {
                slot.push(Val::Node(Node::new(ty)));
            }
            let at = if f.many { slot.len() - 1 } else { 0 };
            let r = match slot.get_mut(at) {
                Some(Val::Node(n)) => unmarshal_struct(d, ty, s, n, nest + 1),
                _ => d.skip().map_err(Fail::from),
            };
            if r.is_err() && f.many {
                slot.pop();
            }
            r
        }
        Kind::AttrValBool => {
            // excelize's UnmarshalXML: any child element is an error;
            // then val, "" or missing being true.
            let at = if f.many || slot.is_empty() {
                slot.push(Val::Str(String::new()));
                slot.len() - 1
            } else {
                0
            };
            let r = attr_val_bool(d, s);
            match &r {
                Ok(v) => {
                    if let Some(x) = slot.get_mut(at) {
                        *x = Val::Str(v.to_string());
                    }
                }
                Err(_) if f.many => {
                    slot.pop();
                }
                Err(_) => {}
            }
            r.map(|_| ())
        }
        Kind::Ext | Kind::Skip | Kind::Name | Kind::Attr => {
            // xlsxExt reads its element whole into a string; the rest
            // read nothing Go checks.
            d.skip().map_err(Fail::from)
        }
        Kind::Str | Kind::Bytes | Kind::Bool | Kind::Int(_) | Kind::Uint(_) | Kind::Float(_) => {
            if f.many {
                slot.push(Val::Str(String::new()));
            }
            let r = decode_string(d).and_then(|v| check_value(f.kind, &v).map(|()| v));
            let slot = node.slots.get_mut(i);
            match (r, slot) {
                (Ok(v), Some(slot)) => {
                    if f.many {
                        if let Some(last) = slot.last_mut() {
                            *last = Val::Str(v);
                        }
                    } else {
                        set_str(slot, false, v);
                    }
                    Ok(())
                }
                (Err(e), Some(slot)) => {
                    if f.many {
                        slot.pop();
                    }
                    Err(e)
                }
                (r, None) => r.map(|_| ()),
            }
        }
    }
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

        let bad = |x: String, ty: usize| decode(x.as_bytes(), ty).unwrap_err().message().unwrap();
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
