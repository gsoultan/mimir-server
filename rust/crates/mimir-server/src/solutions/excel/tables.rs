// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How Go's encoding/xml reads the structs excelize v2.11.1 decodes a
//! workbook with: one entry per struct, dumped from those structs by
//! reflection, following encoding/xml's getTypeInfo. Not edited by hand.
//!
//! To write it again, copy `tables_gen.go.txt` as `zz_schema_test.go`
//! into a copy of the excelize v2.11.1 package (it reads the package's
//! own unexported structs) and run
//! `ZZ_OUT=tables.rs GOFLAGS=-mod=mod go test -run TestZZSchema` there;
//! then `cargo fmt` leaves the table as it is.

use super::schema::{Field, Kind as K, Mode as M, Ty};

pub const SST: usize = 0;
pub const SI: usize = 1;
pub const F: usize = 11;
pub const WORKBOOK: usize = 12;
pub const RELATIONSHIPS: usize = 35;
pub const STYLES: usize = 37;
pub const THEME: usize = 64;
pub const CALC_CHAIN: usize = 80;
pub const CONTENT_TYPES: usize = 82;
pub const EXT: usize = 85;

#[rustfmt::skip]
pub static TYPES: &[Ty] = &[
    // 0
    Ty { name: "xlsxSST", xml_name: Some(("http://schemas.openxmlformats.org/spreadsheetml/2006/main", "sst")), fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "UniqueCount", mode: M::Attr, ns: "", name: "uniqueCount", parents: &[], kind: K::Int(64), many: false },
        Field { go: "SI", mode: M::Elem, ns: "", name: "si", parents: &[], kind: K::Struct(1), many: true },
    ] },
    // 1
    Ty { name: "xlsxSI", xml_name: None, fields: &[
        Field { go: "T", mode: M::Elem, ns: "", name: "t", parents: &[], kind: K::Struct(2), many: false },
        Field { go: "R", mode: M::Elem, ns: "", name: "r", parents: &[], kind: K::Struct(3), many: true },
        Field { go: "RPh", mode: M::Elem, ns: "", name: "rPh", parents: &[], kind: K::Struct(9), many: true },
        Field { go: "PhoneticPr", mode: M::Elem, ns: "", name: "phoneticPr", parents: &[], kind: K::Struct(10), many: false },
    ] },
    // 2
    Ty { name: "xlsxT", xml_name: Some(("", "t")), fields: &[
        Field { go: "Space", mode: M::Attr, ns: "", name: "space", parents: &[], kind: K::Attr, many: false },
        Field { go: "Val", mode: M::CharData, ns: "", name: "Val", parents: &[], kind: K::Str, many: false },
    ] },
    // 3
    Ty { name: "xlsxR", xml_name: Some(("", "r")), fields: &[
        Field { go: "RPr", mode: M::Elem, ns: "", name: "rPr", parents: &[], kind: K::Struct(4), many: false },
        Field { go: "T", mode: M::Elem, ns: "", name: "t", parents: &[], kind: K::Struct(2), many: false },
    ] },
    // 4
    Ty { name: "xlsxRPr", xml_name: None, fields: &[
        Field { go: "RFont", mode: M::Elem, ns: "", name: "rFont", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "Charset", mode: M::Elem, ns: "", name: "charset", parents: &[], kind: K::Struct(6), many: false },
        Field { go: "Family", mode: M::Elem, ns: "", name: "family", parents: &[], kind: K::Struct(6), many: false },
        Field { go: "B", mode: M::Elem, ns: "", name: "b", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "I", mode: M::Elem, ns: "", name: "i", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Strike", mode: M::Elem, ns: "", name: "strike", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Outline", mode: M::Elem, ns: "", name: "outline", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Shadow", mode: M::Elem, ns: "", name: "shadow", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Condense", mode: M::Elem, ns: "", name: "condense", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Extend", mode: M::Elem, ns: "", name: "extend", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Color", mode: M::Elem, ns: "", name: "color", parents: &[], kind: K::Struct(7), many: false },
        Field { go: "Sz", mode: M::Elem, ns: "", name: "sz", parents: &[], kind: K::Struct(8), many: false },
        Field { go: "U", mode: M::Elem, ns: "", name: "u", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "VertAlign", mode: M::Elem, ns: "", name: "vertAlign", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "Scheme", mode: M::Elem, ns: "", name: "scheme", parents: &[], kind: K::Struct(5), many: false },
    ] },
    // 5
    Ty { name: "attrValString", xml_name: None, fields: &[
        Field { go: "Val", mode: M::Attr, ns: "", name: "val", parents: &[], kind: K::Str, many: false },
    ] },
    // 6
    Ty { name: "attrValInt", xml_name: None, fields: &[
        Field { go: "Val", mode: M::Attr, ns: "", name: "val", parents: &[], kind: K::Int(64), many: false },
    ] },
    // 7
    Ty { name: "xlsxColor", xml_name: None, fields: &[
        Field { go: "Auto", mode: M::Attr, ns: "", name: "auto", parents: &[], kind: K::Bool, many: false },
        Field { go: "RGB", mode: M::Attr, ns: "", name: "rgb", parents: &[], kind: K::Str, many: false },
        Field { go: "Indexed", mode: M::Attr, ns: "", name: "indexed", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Theme", mode: M::Attr, ns: "", name: "theme", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Tint", mode: M::Attr, ns: "", name: "tint", parents: &[], kind: K::Float(64), many: false },
    ] },
    // 8
    Ty { name: "attrValFloat", xml_name: None, fields: &[
        Field { go: "Val", mode: M::Attr, ns: "", name: "val", parents: &[], kind: K::Float(64), many: false },
    ] },
    // 9
    Ty { name: "xlsxPhoneticRun", xml_name: None, fields: &[
        Field { go: "Sb", mode: M::Attr, ns: "", name: "sb", parents: &[], kind: K::Uint(32), many: false },
        Field { go: "Eb", mode: M::Attr, ns: "", name: "eb", parents: &[], kind: K::Uint(32), many: false },
        Field { go: "T", mode: M::Elem, ns: "", name: "t", parents: &[], kind: K::Str, many: false },
    ] },
    // 10
    Ty { name: "xlsxPhoneticPr", xml_name: Some(("", "phoneticPr")), fields: &[
        Field { go: "Alignment", mode: M::Attr, ns: "", name: "alignment", parents: &[], kind: K::Str, many: false },
        Field { go: "FontID", mode: M::Attr, ns: "", name: "fontId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Type", mode: M::Attr, ns: "", name: "type", parents: &[], kind: K::Str, many: false },
    ] },
    // 11
    Ty { name: "xlsxF", xml_name: None, fields: &[
        Field { go: "Content", mode: M::CharData, ns: "", name: "Content", parents: &[], kind: K::Str, many: false },
        Field { go: "T", mode: M::Attr, ns: "", name: "t", parents: &[], kind: K::Str, many: false },
        Field { go: "Aca", mode: M::Attr, ns: "", name: "aca", parents: &[], kind: K::Bool, many: false },
        Field { go: "Ref", mode: M::Attr, ns: "", name: "ref", parents: &[], kind: K::Str, many: false },
        Field { go: "Dt2D", mode: M::Attr, ns: "", name: "dt2D", parents: &[], kind: K::Bool, many: false },
        Field { go: "Dtr", mode: M::Attr, ns: "", name: "dtr", parents: &[], kind: K::Bool, many: false },
        Field { go: "Del1", mode: M::Attr, ns: "", name: "del1", parents: &[], kind: K::Bool, many: false },
        Field { go: "Del2", mode: M::Attr, ns: "", name: "del2", parents: &[], kind: K::Bool, many: false },
        Field { go: "R1", mode: M::Attr, ns: "", name: "r1", parents: &[], kind: K::Str, many: false },
        Field { go: "R2", mode: M::Attr, ns: "", name: "r2", parents: &[], kind: K::Str, many: false },
        Field { go: "Ca", mode: M::Attr, ns: "", name: "ca", parents: &[], kind: K::Bool, many: false },
        Field { go: "Si", mode: M::Attr, ns: "", name: "si", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Bx", mode: M::Attr, ns: "", name: "bx", parents: &[], kind: K::Bool, many: false },
    ] },
    // 12
    Ty { name: "xlsxWorkbook", xml_name: Some(("http://schemas.openxmlformats.org/spreadsheetml/2006/main", "workbook")), fields: &[
        Field { go: "Conformance", mode: M::Attr, ns: "", name: "conformance", parents: &[], kind: K::Str, many: false },
        Field { go: "FileVersion", mode: M::Elem, ns: "", name: "fileVersion", parents: &[], kind: K::Struct(13), many: false },
        Field { go: "FileSharing", mode: M::Elem, ns: "", name: "fileSharing", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "WorkbookPr", mode: M::Elem, ns: "", name: "workbookPr", parents: &[], kind: K::Struct(15), many: false },
        Field { go: "AlternateContent", mode: M::Elem, ns: "", name: "mc:AlternateContent", parents: &[], kind: K::Struct(16), many: false },
        Field { go: "DecodeAlternateContent", mode: M::Elem, ns: "http://schemas.openxmlformats.org/markup-compatibility/2006", name: "AlternateContent", parents: &[], kind: K::Struct(17), many: false },
        Field { go: "WorkbookProtection", mode: M::Elem, ns: "", name: "workbookProtection", parents: &[], kind: K::Struct(18), many: false },
        Field { go: "BookViews", mode: M::Elem, ns: "", name: "bookViews", parents: &[], kind: K::Struct(19), many: false },
        Field { go: "Sheets", mode: M::Elem, ns: "", name: "sheets", parents: &[], kind: K::Struct(21), many: false },
        Field { go: "FunctionGroups", mode: M::Elem, ns: "", name: "functionGroups", parents: &[], kind: K::Struct(23), many: false },
        Field { go: "ExternalReferences", mode: M::Elem, ns: "", name: "externalReferences", parents: &[], kind: K::Struct(25), many: false },
        Field { go: "DefinedNames", mode: M::Elem, ns: "", name: "definedNames", parents: &[], kind: K::Struct(27), many: false },
        Field { go: "CalcPr", mode: M::Elem, ns: "", name: "calcPr", parents: &[], kind: K::Struct(29), many: false },
        Field { go: "OleSize", mode: M::Elem, ns: "", name: "oleSize", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "CustomWorkbookViews", mode: M::Elem, ns: "", name: "customWorkbookViews", parents: &[], kind: K::Struct(30), many: false },
        Field { go: "PivotCaches", mode: M::Elem, ns: "", name: "pivotCaches", parents: &[], kind: K::Struct(32), many: false },
        Field { go: "SmartTagPr", mode: M::Elem, ns: "", name: "smartTagPr", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "SmartTagTypes", mode: M::Elem, ns: "", name: "smartTagTypes", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "WebPublishing", mode: M::Elem, ns: "", name: "webPublishing", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "FileRecoveryPr", mode: M::Elem, ns: "", name: "fileRecoveryPr", parents: &[], kind: K::Struct(34), many: false },
        Field { go: "WebPublishObjects", mode: M::Elem, ns: "", name: "webPublishObjects", parents: &[], kind: K::Struct(14), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 13
    Ty { name: "xlsxFileVersion", xml_name: None, fields: &[
        Field { go: "AppName", mode: M::Attr, ns: "", name: "appName", parents: &[], kind: K::Str, many: false },
        Field { go: "CodeName", mode: M::Attr, ns: "", name: "codeName", parents: &[], kind: K::Str, many: false },
        Field { go: "LastEdited", mode: M::Attr, ns: "", name: "lastEdited", parents: &[], kind: K::Str, many: false },
        Field { go: "LowestEdited", mode: M::Attr, ns: "", name: "lowestEdited", parents: &[], kind: K::Str, many: false },
        Field { go: "RupBuild", mode: M::Attr, ns: "", name: "rupBuild", parents: &[], kind: K::Str, many: false },
    ] },
    // 14
    Ty { name: "xlsxExtLst", xml_name: None, fields: &[
        Field { go: "Ext", mode: M::InnerXml, ns: "", name: "Ext", parents: &[], kind: K::Str, many: false },
    ] },
    // 15
    Ty { name: "xlsxWorkbookPr", xml_name: None, fields: &[
        Field { go: "Date1904", mode: M::Attr, ns: "", name: "date1904", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowObjects", mode: M::Attr, ns: "", name: "showObjects", parents: &[], kind: K::Str, many: false },
        Field { go: "ShowBorderUnselectedTables", mode: M::Attr, ns: "", name: "showBorderUnselectedTables", parents: &[], kind: K::Bool, many: false },
        Field { go: "FilterPrivacy", mode: M::Attr, ns: "", name: "filterPrivacy", parents: &[], kind: K::Bool, many: false },
        Field { go: "PromptedSolutions", mode: M::Attr, ns: "", name: "promptedSolutions", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowInkAnnotation", mode: M::Attr, ns: "", name: "showInkAnnotation", parents: &[], kind: K::Bool, many: false },
        Field { go: "BackupFile", mode: M::Attr, ns: "", name: "backupFile", parents: &[], kind: K::Bool, many: false },
        Field { go: "SaveExternalLinkValues", mode: M::Attr, ns: "", name: "saveExternalLinkValues", parents: &[], kind: K::Bool, many: false },
        Field { go: "UpdateLinks", mode: M::Attr, ns: "", name: "updateLinks", parents: &[], kind: K::Str, many: false },
        Field { go: "CodeName", mode: M::Attr, ns: "", name: "codeName", parents: &[], kind: K::Str, many: false },
        Field { go: "HidePivotFieldList", mode: M::Attr, ns: "", name: "hidePivotFieldList", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowPivotChartFilter", mode: M::Attr, ns: "", name: "showPivotChartFilter", parents: &[], kind: K::Bool, many: false },
        Field { go: "AllowRefreshQuery", mode: M::Attr, ns: "", name: "allowRefreshQuery", parents: &[], kind: K::Bool, many: false },
        Field { go: "PublishItems", mode: M::Attr, ns: "", name: "publishItems", parents: &[], kind: K::Bool, many: false },
        Field { go: "CheckCompatibility", mode: M::Attr, ns: "", name: "checkCompatibility", parents: &[], kind: K::Bool, many: false },
        Field { go: "AutoCompressPictures", mode: M::Attr, ns: "", name: "autoCompressPictures", parents: &[], kind: K::Bool, many: false },
        Field { go: "RefreshAllConnections", mode: M::Attr, ns: "", name: "refreshAllConnections", parents: &[], kind: K::Bool, many: false },
        Field { go: "DefaultThemeVersion", mode: M::Attr, ns: "", name: "defaultThemeVersion", parents: &[], kind: K::Str, many: false },
    ] },
    // 16
    Ty { name: "xlsxAlternateContent", xml_name: None, fields: &[
        Field { go: "XMLNSMC", mode: M::Attr, ns: "", name: "xmlns:mc", parents: &[], kind: K::Str, many: false },
        Field { go: "Content", mode: M::InnerXml, ns: "", name: "Content", parents: &[], kind: K::Str, many: false },
    ] },
    // 17
    Ty { name: "xlsxInnerXML", xml_name: None, fields: &[
        Field { go: "Content", mode: M::InnerXml, ns: "", name: "Content", parents: &[], kind: K::Str, many: false },
    ] },
    // 18
    Ty { name: "xlsxWorkbookProtection", xml_name: None, fields: &[
        Field { go: "LockRevision", mode: M::Attr, ns: "", name: "lockRevision", parents: &[], kind: K::Bool, many: false },
        Field { go: "LockStructure", mode: M::Attr, ns: "", name: "lockStructure", parents: &[], kind: K::Bool, many: false },
        Field { go: "LockWindows", mode: M::Attr, ns: "", name: "lockWindows", parents: &[], kind: K::Bool, many: false },
        Field { go: "RevisionsAlgorithmName", mode: M::Attr, ns: "", name: "revisionsAlgorithmName", parents: &[], kind: K::Str, many: false },
        Field { go: "RevisionsHashValue", mode: M::Attr, ns: "", name: "revisionsHashValue", parents: &[], kind: K::Str, many: false },
        Field { go: "RevisionsSaltValue", mode: M::Attr, ns: "", name: "revisionsSaltValue", parents: &[], kind: K::Str, many: false },
        Field { go: "RevisionsSpinCount", mode: M::Attr, ns: "", name: "revisionsSpinCount", parents: &[], kind: K::Int(64), many: false },
        Field { go: "WorkbookAlgorithmName", mode: M::Attr, ns: "", name: "workbookAlgorithmName", parents: &[], kind: K::Str, many: false },
        Field { go: "WorkbookHashValue", mode: M::Attr, ns: "", name: "workbookHashValue", parents: &[], kind: K::Str, many: false },
        Field { go: "WorkbookSaltValue", mode: M::Attr, ns: "", name: "workbookSaltValue", parents: &[], kind: K::Str, many: false },
        Field { go: "WorkbookSpinCount", mode: M::Attr, ns: "", name: "workbookSpinCount", parents: &[], kind: K::Int(64), many: false },
    ] },
    // 19
    Ty { name: "xlsxBookViews", xml_name: None, fields: &[
        Field { go: "WorkBookView", mode: M::Elem, ns: "", name: "workbookView", parents: &[], kind: K::Struct(20), many: true },
    ] },
    // 20
    Ty { name: "xlsxWorkBookView", xml_name: None, fields: &[
        Field { go: "Visibility", mode: M::Attr, ns: "", name: "visibility", parents: &[], kind: K::Str, many: false },
        Field { go: "Minimized", mode: M::Attr, ns: "", name: "minimized", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowHorizontalScroll", mode: M::Attr, ns: "", name: "showHorizontalScroll", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowVerticalScroll", mode: M::Attr, ns: "", name: "showVerticalScroll", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowSheetTabs", mode: M::Attr, ns: "", name: "showSheetTabs", parents: &[], kind: K::Bool, many: false },
        Field { go: "XWindow", mode: M::Attr, ns: "", name: "xWindow", parents: &[], kind: K::Str, many: false },
        Field { go: "YWindow", mode: M::Attr, ns: "", name: "yWindow", parents: &[], kind: K::Str, many: false },
        Field { go: "WindowWidth", mode: M::Attr, ns: "", name: "windowWidth", parents: &[], kind: K::Int(64), many: false },
        Field { go: "WindowHeight", mode: M::Attr, ns: "", name: "windowHeight", parents: &[], kind: K::Int(64), many: false },
        Field { go: "TabRatio", mode: M::Attr, ns: "", name: "tabRatio", parents: &[], kind: K::Float(64), many: false },
        Field { go: "FirstSheet", mode: M::Attr, ns: "", name: "firstSheet", parents: &[], kind: K::Int(64), many: false },
        Field { go: "ActiveTab", mode: M::Attr, ns: "", name: "activeTab", parents: &[], kind: K::Int(64), many: false },
        Field { go: "AutoFilterDateGrouping", mode: M::Attr, ns: "", name: "autoFilterDateGrouping", parents: &[], kind: K::Bool, many: false },
    ] },
    // 21
    Ty { name: "xlsxSheets", xml_name: None, fields: &[
        Field { go: "Sheet", mode: M::Elem, ns: "", name: "sheet", parents: &[], kind: K::Struct(22), many: true },
    ] },
    // 22
    Ty { name: "xlsxSheet", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "SheetID", mode: M::Attr, ns: "", name: "sheetId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "ID", mode: M::Attr, ns: "http://schemas.openxmlformats.org/officeDocument/2006/relationships", name: "id", parents: &[], kind: K::Str, many: false },
        Field { go: "State", mode: M::Attr, ns: "", name: "state", parents: &[], kind: K::Str, many: false },
    ] },
    // 23
    Ty { name: "xlsxFunctionGroups", xml_name: None, fields: &[
        Field { go: "BuiltInGroupCount", mode: M::Attr, ns: "", name: "builtInGroupCount", parents: &[], kind: K::Int(64), many: false },
        Field { go: "FunctionGroup", mode: M::Elem, ns: "", name: "functionGroup", parents: &[], kind: K::Struct(24), many: true },
    ] },
    // 24
    Ty { name: "xlsxFunctionGroup", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
    ] },
    // 25
    Ty { name: "xlsxExternalReferences", xml_name: None, fields: &[
        Field { go: "ExternalReference", mode: M::Elem, ns: "", name: "externalReference", parents: &[], kind: K::Struct(26), many: true },
    ] },
    // 26
    Ty { name: "xlsxExternalReference", xml_name: None, fields: &[
        Field { go: "RID", mode: M::Attr, ns: "http://schemas.openxmlformats.org/officeDocument/2006/relationships", name: "id", parents: &[], kind: K::Str, many: false },
    ] },
    // 27
    Ty { name: "xlsxDefinedNames", xml_name: None, fields: &[
        Field { go: "DefinedName", mode: M::Elem, ns: "", name: "definedName", parents: &[], kind: K::Struct(28), many: true },
    ] },
    // 28
    Ty { name: "xlsxDefinedName", xml_name: None, fields: &[
        Field { go: "Comment", mode: M::Attr, ns: "", name: "comment", parents: &[], kind: K::Str, many: false },
        Field { go: "CustomMenu", mode: M::Attr, ns: "", name: "customMenu", parents: &[], kind: K::Str, many: false },
        Field { go: "Description", mode: M::Attr, ns: "", name: "description", parents: &[], kind: K::Str, many: false },
        Field { go: "Function", mode: M::Attr, ns: "", name: "function", parents: &[], kind: K::Bool, many: false },
        Field { go: "FunctionGroupID", mode: M::Attr, ns: "", name: "functionGroupId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Help", mode: M::Attr, ns: "", name: "help", parents: &[], kind: K::Str, many: false },
        Field { go: "Hidden", mode: M::Attr, ns: "", name: "hidden", parents: &[], kind: K::Bool, many: false },
        Field { go: "LocalSheetID", mode: M::Attr, ns: "", name: "localSheetId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "PublishToServer", mode: M::Attr, ns: "", name: "publishToServer", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShortcutKey", mode: M::Attr, ns: "", name: "shortcutKey", parents: &[], kind: K::Str, many: false },
        Field { go: "StatusBar", mode: M::Attr, ns: "", name: "statusBar", parents: &[], kind: K::Str, many: false },
        Field { go: "VbProcedure", mode: M::Attr, ns: "", name: "vbProcedure", parents: &[], kind: K::Bool, many: false },
        Field { go: "WorkbookParameter", mode: M::Attr, ns: "", name: "workbookParameter", parents: &[], kind: K::Bool, many: false },
        Field { go: "Xlm", mode: M::Attr, ns: "", name: "xml", parents: &[], kind: K::Bool, many: false },
        Field { go: "Data", mode: M::CharData, ns: "", name: "Data", parents: &[], kind: K::Str, many: false },
    ] },
    // 29
    Ty { name: "xlsxCalcPr", xml_name: None, fields: &[
        Field { go: "CalcID", mode: M::Attr, ns: "", name: "calcId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "CalcMode", mode: M::Attr, ns: "", name: "calcMode", parents: &[], kind: K::Str, many: false },
        Field { go: "FullCalcOnLoad", mode: M::Attr, ns: "", name: "fullCalcOnLoad", parents: &[], kind: K::Bool, many: false },
        Field { go: "RefMode", mode: M::Attr, ns: "", name: "refMode", parents: &[], kind: K::Str, many: false },
        Field { go: "Iterate", mode: M::Attr, ns: "", name: "iterate", parents: &[], kind: K::Bool, many: false },
        Field { go: "IterateCount", mode: M::Attr, ns: "", name: "iterateCount", parents: &[], kind: K::Int(64), many: false },
        Field { go: "IterateDelta", mode: M::Attr, ns: "", name: "iterateDelta", parents: &[], kind: K::Float(64), many: false },
        Field { go: "FullPrecision", mode: M::Attr, ns: "", name: "fullPrecision", parents: &[], kind: K::Bool, many: false },
        Field { go: "CalcCompleted", mode: M::Attr, ns: "", name: "calcCompleted", parents: &[], kind: K::Bool, many: false },
        Field { go: "CalcOnSave", mode: M::Attr, ns: "", name: "calcOnSave", parents: &[], kind: K::Bool, many: false },
        Field { go: "ConcurrentCalc", mode: M::Attr, ns: "", name: "concurrentCalc", parents: &[], kind: K::Bool, many: false },
        Field { go: "ConcurrentManualCount", mode: M::Attr, ns: "", name: "concurrentManualCount", parents: &[], kind: K::Int(64), many: false },
        Field { go: "ForceFullCalc", mode: M::Attr, ns: "", name: "forceFullCalc", parents: &[], kind: K::Bool, many: false },
    ] },
    // 30
    Ty { name: "xlsxCustomWorkbookViews", xml_name: None, fields: &[
        Field { go: "CustomWorkbookView", mode: M::Elem, ns: "", name: "customWorkbookView", parents: &[], kind: K::Struct(31), many: true },
    ] },
    // 31
    Ty { name: "xlsxCustomWorkbookView", xml_name: None, fields: &[
        Field { go: "ActiveSheetID", mode: M::Attr, ns: "", name: "activeSheetId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "AutoUpdate", mode: M::Attr, ns: "", name: "autoUpdate", parents: &[], kind: K::Bool, many: false },
        Field { go: "ChangesSavedWin", mode: M::Attr, ns: "", name: "changesSavedWin", parents: &[], kind: K::Bool, many: false },
        Field { go: "GUID", mode: M::Attr, ns: "", name: "guid", parents: &[], kind: K::Str, many: false },
        Field { go: "IncludeHiddenRowCol", mode: M::Attr, ns: "", name: "includeHiddenRowCol", parents: &[], kind: K::Bool, many: false },
        Field { go: "IncludePrintSettings", mode: M::Attr, ns: "", name: "includePrintSettings", parents: &[], kind: K::Bool, many: false },
        Field { go: "Maximized", mode: M::Attr, ns: "", name: "maximized", parents: &[], kind: K::Bool, many: false },
        Field { go: "MergeInterval", mode: M::Attr, ns: "", name: "mergeInterval", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Minimized", mode: M::Attr, ns: "", name: "minimized", parents: &[], kind: K::Bool, many: false },
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "OnlySync", mode: M::Attr, ns: "", name: "onlySync", parents: &[], kind: K::Bool, many: false },
        Field { go: "PersonalView", mode: M::Attr, ns: "", name: "personalView", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowComments", mode: M::Attr, ns: "", name: "showComments", parents: &[], kind: K::Str, many: false },
        Field { go: "ShowFormulaBar", mode: M::Attr, ns: "", name: "showFormulaBar", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowHorizontalScroll", mode: M::Attr, ns: "", name: "showHorizontalScroll", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowObjects", mode: M::Attr, ns: "", name: "showObjects", parents: &[], kind: K::Str, many: false },
        Field { go: "ShowSheetTabs", mode: M::Attr, ns: "", name: "showSheetTabs", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowStatusbar", mode: M::Attr, ns: "", name: "showStatusbar", parents: &[], kind: K::Bool, many: false },
        Field { go: "ShowVerticalScroll", mode: M::Attr, ns: "", name: "showVerticalScroll", parents: &[], kind: K::Bool, many: false },
        Field { go: "TabRatio", mode: M::Attr, ns: "", name: "tabRatio", parents: &[], kind: K::Float(64), many: false },
        Field { go: "WindowHeight", mode: M::Attr, ns: "", name: "windowHeight", parents: &[], kind: K::Int(64), many: false },
        Field { go: "WindowWidth", mode: M::Attr, ns: "", name: "windowWidth", parents: &[], kind: K::Int(64), many: false },
        Field { go: "XWindow", mode: M::Attr, ns: "", name: "xWindow", parents: &[], kind: K::Int(64), many: false },
        Field { go: "YWindow", mode: M::Attr, ns: "", name: "yWindow", parents: &[], kind: K::Int(64), many: false },
    ] },
    // 32
    Ty { name: "xlsxPivotCaches", xml_name: None, fields: &[
        Field { go: "PivotCache", mode: M::Elem, ns: "", name: "pivotCache", parents: &[], kind: K::Struct(33), many: true },
    ] },
    // 33
    Ty { name: "xlsxPivotCache", xml_name: None, fields: &[
        Field { go: "CacheID", mode: M::Attr, ns: "", name: "cacheId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "RID", mode: M::Attr, ns: "http://schemas.openxmlformats.org/officeDocument/2006/relationships", name: "id", parents: &[], kind: K::Str, many: false },
    ] },
    // 34
    Ty { name: "xlsxFileRecoveryPr", xml_name: None, fields: &[
        Field { go: "AutoRecover", mode: M::Attr, ns: "", name: "autoRecover", parents: &[], kind: K::Bool, many: false },
        Field { go: "CrashSave", mode: M::Attr, ns: "", name: "crashSave", parents: &[], kind: K::Bool, many: false },
        Field { go: "DataExtractLoad", mode: M::Attr, ns: "", name: "dataExtractLoad", parents: &[], kind: K::Bool, many: false },
        Field { go: "RepairLoad", mode: M::Attr, ns: "", name: "repairLoad", parents: &[], kind: K::Bool, many: false },
    ] },
    // 35
    Ty { name: "xlsxRelationships", xml_name: Some(("http://schemas.openxmlformats.org/package/2006/relationships", "Relationships")), fields: &[
        Field { go: "Relationships", mode: M::Elem, ns: "", name: "Relationship", parents: &[], kind: K::Struct(36), many: true },
    ] },
    // 36
    Ty { name: "xlsxRelationship", xml_name: None, fields: &[
        Field { go: "ID", mode: M::Attr, ns: "", name: "Id", parents: &[], kind: K::Str, many: false },
        Field { go: "Target", mode: M::Attr, ns: "", name: "Target", parents: &[], kind: K::Str, many: false },
        Field { go: "Type", mode: M::Attr, ns: "", name: "Type", parents: &[], kind: K::Str, many: false },
        Field { go: "TargetMode", mode: M::Attr, ns: "", name: "TargetMode", parents: &[], kind: K::Str, many: false },
    ] },
    // 37
    Ty { name: "xlsxStyleSheet", xml_name: Some(("http://schemas.openxmlformats.org/spreadsheetml/2006/main", "styleSheet")), fields: &[
        Field { go: "NumFmts", mode: M::Elem, ns: "", name: "numFmts", parents: &[], kind: K::Struct(38), many: false },
        Field { go: "Fonts", mode: M::Elem, ns: "", name: "fonts", parents: &[], kind: K::Struct(40), many: false },
        Field { go: "Fills", mode: M::Elem, ns: "", name: "fills", parents: &[], kind: K::Struct(42), many: false },
        Field { go: "Borders", mode: M::Elem, ns: "", name: "borders", parents: &[], kind: K::Struct(47), many: false },
        Field { go: "CellStyleXfs", mode: M::Elem, ns: "", name: "cellStyleXfs", parents: &[], kind: K::Struct(50), many: false },
        Field { go: "CellXfs", mode: M::Elem, ns: "", name: "cellXfs", parents: &[], kind: K::Struct(54), many: false },
        Field { go: "CellStyles", mode: M::Elem, ns: "", name: "cellStyles", parents: &[], kind: K::Struct(55), many: false },
        Field { go: "Dxfs", mode: M::Elem, ns: "", name: "dxfs", parents: &[], kind: K::Struct(57), many: false },
        Field { go: "TableStyles", mode: M::Elem, ns: "", name: "tableStyles", parents: &[], kind: K::Struct(60), many: false },
        Field { go: "Colors", mode: M::Elem, ns: "", name: "colors", parents: &[], kind: K::Struct(62), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 38
    Ty { name: "xlsxNumFmts", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "NumFmt", mode: M::Elem, ns: "", name: "numFmt", parents: &[], kind: K::Struct(39), many: true },
    ] },
    // 39
    Ty { name: "xlsxNumFmt", xml_name: None, fields: &[
        Field { go: "NumFmtID", mode: M::Attr, ns: "", name: "numFmtId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "FormatCode", mode: M::Attr, ns: "", name: "formatCode", parents: &[], kind: K::Str, many: false },
        Field { go: "FormatCode16", mode: M::Attr, ns: "http://schemas.microsoft.com/office/spreadsheetml/2015/02/main", name: "formatCode16", parents: &[], kind: K::Str, many: false },
    ] },
    // 40
    Ty { name: "xlsxFonts", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Font", mode: M::Elem, ns: "", name: "font", parents: &[], kind: K::Struct(41), many: true },
    ] },
    // 41
    Ty { name: "xlsxFont", xml_name: None, fields: &[
        Field { go: "B", mode: M::Elem, ns: "", name: "b", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "I", mode: M::Elem, ns: "", name: "i", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Strike", mode: M::Elem, ns: "", name: "strike", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Condense", mode: M::Elem, ns: "", name: "condense", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Extend", mode: M::Elem, ns: "", name: "extend", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Outline", mode: M::Elem, ns: "", name: "outline", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "Shadow", mode: M::Elem, ns: "", name: "shadow", parents: &[], kind: K::AttrValBool, many: false },
        Field { go: "U", mode: M::Elem, ns: "", name: "u", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "VertAlign", mode: M::Elem, ns: "", name: "vertAlign", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "Sz", mode: M::Elem, ns: "", name: "sz", parents: &[], kind: K::Struct(8), many: false },
        Field { go: "Color", mode: M::Elem, ns: "", name: "color", parents: &[], kind: K::Struct(7), many: false },
        Field { go: "Name", mode: M::Elem, ns: "", name: "name", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "Family", mode: M::Elem, ns: "", name: "family", parents: &[], kind: K::Struct(6), many: false },
        Field { go: "Charset", mode: M::Elem, ns: "", name: "charset", parents: &[], kind: K::Struct(6), many: false },
        Field { go: "Scheme", mode: M::Elem, ns: "", name: "scheme", parents: &[], kind: K::Struct(5), many: false },
    ] },
    // 42
    Ty { name: "xlsxFills", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Fill", mode: M::Elem, ns: "", name: "fill", parents: &[], kind: K::Struct(43), many: true },
    ] },
    // 43
    Ty { name: "xlsxFill", xml_name: None, fields: &[
        Field { go: "PatternFill", mode: M::Elem, ns: "", name: "patternFill", parents: &[], kind: K::Struct(44), many: false },
        Field { go: "GradientFill", mode: M::Elem, ns: "", name: "gradientFill", parents: &[], kind: K::Struct(45), many: false },
    ] },
    // 44
    Ty { name: "xlsxPatternFill", xml_name: None, fields: &[
        Field { go: "PatternType", mode: M::Attr, ns: "", name: "patternType", parents: &[], kind: K::Str, many: false },
        Field { go: "FgColor", mode: M::Elem, ns: "", name: "fgColor", parents: &[], kind: K::Struct(7), many: false },
        Field { go: "BgColor", mode: M::Elem, ns: "", name: "bgColor", parents: &[], kind: K::Struct(7), many: false },
    ] },
    // 45
    Ty { name: "xlsxGradientFill", xml_name: None, fields: &[
        Field { go: "Bottom", mode: M::Attr, ns: "", name: "bottom", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Degree", mode: M::Attr, ns: "", name: "degree", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Left", mode: M::Attr, ns: "", name: "left", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Right", mode: M::Attr, ns: "", name: "right", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Top", mode: M::Attr, ns: "", name: "top", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Type", mode: M::Attr, ns: "", name: "type", parents: &[], kind: K::Str, many: false },
        Field { go: "Stop", mode: M::Elem, ns: "", name: "stop", parents: &[], kind: K::Struct(46), many: true },
    ] },
    // 46
    Ty { name: "xlsxGradientFillStop", xml_name: None, fields: &[
        Field { go: "Position", mode: M::Attr, ns: "", name: "position", parents: &[], kind: K::Float(64), many: false },
        Field { go: "Color", mode: M::Elem, ns: "", name: "color", parents: &[], kind: K::Struct(7), many: false },
    ] },
    // 47
    Ty { name: "xlsxBorders", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Border", mode: M::Elem, ns: "", name: "border", parents: &[], kind: K::Struct(48), many: true },
    ] },
    // 48
    Ty { name: "xlsxBorder", xml_name: None, fields: &[
        Field { go: "DiagonalDown", mode: M::Attr, ns: "", name: "diagonalDown", parents: &[], kind: K::Bool, many: false },
        Field { go: "DiagonalUp", mode: M::Attr, ns: "", name: "diagonalUp", parents: &[], kind: K::Bool, many: false },
        Field { go: "Outline", mode: M::Attr, ns: "", name: "outline", parents: &[], kind: K::Bool, many: false },
        Field { go: "Left", mode: M::Elem, ns: "", name: "left", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Right", mode: M::Elem, ns: "", name: "right", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Top", mode: M::Elem, ns: "", name: "top", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Bottom", mode: M::Elem, ns: "", name: "bottom", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Diagonal", mode: M::Elem, ns: "", name: "diagonal", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Vertical", mode: M::Elem, ns: "", name: "vertical", parents: &[], kind: K::Struct(49), many: false },
        Field { go: "Horizontal", mode: M::Elem, ns: "", name: "horizontal", parents: &[], kind: K::Struct(49), many: false },
    ] },
    // 49
    Ty { name: "xlsxLine", xml_name: None, fields: &[
        Field { go: "Style", mode: M::Attr, ns: "", name: "style", parents: &[], kind: K::Str, many: false },
        Field { go: "Color", mode: M::Elem, ns: "", name: "color", parents: &[], kind: K::Struct(7), many: false },
    ] },
    // 50
    Ty { name: "xlsxCellStyleXfs", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Xf", mode: M::Elem, ns: "", name: "xf", parents: &[], kind: K::Struct(51), many: true },
    ] },
    // 51
    Ty { name: "xlsxXf", xml_name: None, fields: &[
        Field { go: "NumFmtID", mode: M::Attr, ns: "", name: "numFmtId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "FontID", mode: M::Attr, ns: "", name: "fontId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "FillID", mode: M::Attr, ns: "", name: "fillId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "BorderID", mode: M::Attr, ns: "", name: "borderId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "XfID", mode: M::Attr, ns: "", name: "xfId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "QuotePrefix", mode: M::Attr, ns: "", name: "quotePrefix", parents: &[], kind: K::Bool, many: false },
        Field { go: "PivotButton", mode: M::Attr, ns: "", name: "pivotButton", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyNumberFormat", mode: M::Attr, ns: "", name: "applyNumberFormat", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyFont", mode: M::Attr, ns: "", name: "applyFont", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyFill", mode: M::Attr, ns: "", name: "applyFill", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyBorder", mode: M::Attr, ns: "", name: "applyBorder", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyAlignment", mode: M::Attr, ns: "", name: "applyAlignment", parents: &[], kind: K::Bool, many: false },
        Field { go: "ApplyProtection", mode: M::Attr, ns: "", name: "applyProtection", parents: &[], kind: K::Bool, many: false },
        Field { go: "Alignment", mode: M::Elem, ns: "", name: "alignment", parents: &[], kind: K::Struct(52), many: false },
        Field { go: "Protection", mode: M::Elem, ns: "", name: "protection", parents: &[], kind: K::Struct(53), many: false },
    ] },
    // 52
    Ty { name: "xlsxAlignment", xml_name: None, fields: &[
        Field { go: "Horizontal", mode: M::Attr, ns: "", name: "horizontal", parents: &[], kind: K::Str, many: false },
        Field { go: "Indent", mode: M::Attr, ns: "", name: "indent", parents: &[], kind: K::Int(64), many: false },
        Field { go: "JustifyLastLine", mode: M::Attr, ns: "", name: "justifyLastLine", parents: &[], kind: K::Bool, many: false },
        Field { go: "ReadingOrder", mode: M::Attr, ns: "", name: "readingOrder", parents: &[], kind: K::Uint(64), many: false },
        Field { go: "RelativeIndent", mode: M::Attr, ns: "", name: "relativeIndent", parents: &[], kind: K::Int(64), many: false },
        Field { go: "ShrinkToFit", mode: M::Attr, ns: "", name: "shrinkToFit", parents: &[], kind: K::Bool, many: false },
        Field { go: "TextRotation", mode: M::Attr, ns: "", name: "textRotation", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Vertical", mode: M::Attr, ns: "", name: "vertical", parents: &[], kind: K::Str, many: false },
        Field { go: "WrapText", mode: M::Attr, ns: "", name: "wrapText", parents: &[], kind: K::Bool, many: false },
    ] },
    // 53
    Ty { name: "xlsxProtection", xml_name: None, fields: &[
        Field { go: "Hidden", mode: M::Attr, ns: "", name: "hidden", parents: &[], kind: K::Bool, many: false },
        Field { go: "Locked", mode: M::Attr, ns: "", name: "locked", parents: &[], kind: K::Bool, many: false },
    ] },
    // 54
    Ty { name: "xlsxCellXfs", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Xf", mode: M::Elem, ns: "", name: "xf", parents: &[], kind: K::Struct(51), many: true },
    ] },
    // 55
    Ty { name: "xlsxCellStyles", xml_name: Some(("", "cellStyles")), fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "CellStyle", mode: M::Elem, ns: "", name: "cellStyle", parents: &[], kind: K::Struct(56), many: true },
    ] },
    // 56
    Ty { name: "xlsxCellStyle", xml_name: Some(("", "cellStyle")), fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "XfID", mode: M::Attr, ns: "", name: "xfId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "BuiltInID", mode: M::Attr, ns: "", name: "builtinId", parents: &[], kind: K::Int(64), many: false },
        Field { go: "ILevel", mode: M::Attr, ns: "", name: "iLevel", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Hidden", mode: M::Attr, ns: "", name: "hidden", parents: &[], kind: K::Bool, many: false },
        Field { go: "CustomBuiltIn", mode: M::Attr, ns: "", name: "customBuiltin", parents: &[], kind: K::Bool, many: false },
    ] },
    // 57
    Ty { name: "xlsxDxfs", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Dxfs", mode: M::Elem, ns: "", name: "dxf", parents: &[], kind: K::Struct(58), many: true },
    ] },
    // 58
    Ty { name: "xlsxDxf", xml_name: None, fields: &[
        Field { go: "Font", mode: M::Elem, ns: "", name: "font", parents: &[], kind: K::Struct(41), many: false },
        Field { go: "NumFmt", mode: M::Elem, ns: "", name: "numFmt", parents: &[], kind: K::Struct(39), many: false },
        Field { go: "Fill", mode: M::Elem, ns: "", name: "fill", parents: &[], kind: K::Struct(43), many: false },
        Field { go: "Alignment", mode: M::Elem, ns: "", name: "alignment", parents: &[], kind: K::Struct(52), many: false },
        Field { go: "Border", mode: M::Elem, ns: "", name: "border", parents: &[], kind: K::Struct(48), many: false },
        Field { go: "Protection", mode: M::Elem, ns: "", name: "protection", parents: &[], kind: K::Struct(53), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(59), many: false },
    ] },
    // 59
    Ty { name: "xlsxPositiveSize2D", xml_name: None, fields: &[
        Field { go: "Cx", mode: M::Attr, ns: "", name: "cx", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Cy", mode: M::Attr, ns: "", name: "cy", parents: &[], kind: K::Int(64), many: false },
    ] },
    // 60
    Ty { name: "xlsxTableStyles", xml_name: None, fields: &[
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "DefaultPivotStyle", mode: M::Attr, ns: "", name: "defaultPivotStyle", parents: &[], kind: K::Str, many: false },
        Field { go: "DefaultTableStyle", mode: M::Attr, ns: "", name: "defaultTableStyle", parents: &[], kind: K::Str, many: false },
        Field { go: "TableStyles", mode: M::Elem, ns: "", name: "tableStyle", parents: &[], kind: K::Struct(61), many: true },
    ] },
    // 61
    Ty { name: "xlsxTableStyle", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "Pivot", mode: M::Attr, ns: "", name: "pivot", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Count", mode: M::Attr, ns: "", name: "count", parents: &[], kind: K::Int(64), many: false },
        Field { go: "Table", mode: M::Attr, ns: "", name: "table", parents: &[], kind: K::Bool, many: false },
        Field { go: "TableStyleElement", mode: M::InnerXml, ns: "", name: "TableStyleElement", parents: &[], kind: K::Str, many: false },
    ] },
    // 62
    Ty { name: "xlsxStyleColors", xml_name: None, fields: &[
        Field { go: "IndexedColors", mode: M::Elem, ns: "", name: "indexedColors", parents: &[], kind: K::Struct(63), many: false },
        Field { go: "MruColors", mode: M::Elem, ns: "", name: "mruColors", parents: &[], kind: K::Struct(17), many: false },
    ] },
    // 63
    Ty { name: "xlsxIndexedColors", xml_name: None, fields: &[
        Field { go: "RgbColor", mode: M::Elem, ns: "", name: "rgbColor", parents: &[], kind: K::Struct(7), many: true },
    ] },
    // 64
    Ty { name: "decodeTheme", xml_name: Some(("http://schemas.openxmlformats.org/drawingml/2006/main", "theme")), fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "ThemeElements", mode: M::Elem, ns: "", name: "themeElements", parents: &[], kind: K::Struct(65), many: false },
        Field { go: "ObjectDefaults", mode: M::Elem, ns: "", name: "objectDefaults", parents: &[], kind: K::Struct(78), many: false },
        Field { go: "ExtraClrSchemeLst", mode: M::Elem, ns: "", name: "extraClrSchemeLst", parents: &[], kind: K::Struct(79), many: false },
        Field { go: "CustClrLst", mode: M::Elem, ns: "", name: "custClrLst", parents: &[], kind: K::Struct(17), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 65
    Ty { name: "decodeBaseStyles", xml_name: None, fields: &[
        Field { go: "ClrScheme", mode: M::Elem, ns: "", name: "clrScheme", parents: &[], kind: K::Struct(66), many: false },
        Field { go: "FontScheme", mode: M::Elem, ns: "", name: "fontScheme", parents: &[], kind: K::Struct(69), many: false },
        Field { go: "FmtScheme", mode: M::Elem, ns: "", name: "fmtScheme", parents: &[], kind: K::Struct(73), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 66
    Ty { name: "decodeColorScheme", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "Dk1", mode: M::Elem, ns: "", name: "dk1", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Lt1", mode: M::Elem, ns: "", name: "lt1", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Dk2", mode: M::Elem, ns: "", name: "dk2", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Lt2", mode: M::Elem, ns: "", name: "lt2", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent1", mode: M::Elem, ns: "", name: "accent1", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent2", mode: M::Elem, ns: "", name: "accent2", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent3", mode: M::Elem, ns: "", name: "accent3", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent4", mode: M::Elem, ns: "", name: "accent4", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent5", mode: M::Elem, ns: "", name: "accent5", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Accent6", mode: M::Elem, ns: "", name: "accent6", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "Hlink", mode: M::Elem, ns: "", name: "hlink", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "FolHlink", mode: M::Elem, ns: "", name: "folHlink", parents: &[], kind: K::Struct(67), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 67
    Ty { name: "decodeCTColor", xml_name: None, fields: &[
        Field { go: "ScrgbClr", mode: M::Elem, ns: "", name: "scrgbClr", parents: &[], kind: K::Struct(17), many: false },
        Field { go: "SrgbClr", mode: M::Elem, ns: "", name: "srgbClr", parents: &[], kind: K::Struct(5), many: false },
        Field { go: "HslClr", mode: M::Elem, ns: "", name: "hslClr", parents: &[], kind: K::Struct(17), many: false },
        Field { go: "SysClr", mode: M::Elem, ns: "", name: "sysClr", parents: &[], kind: K::Struct(68), many: false },
        Field { go: "SchemeClr", mode: M::Elem, ns: "", name: "schemeClr", parents: &[], kind: K::Struct(17), many: false },
        Field { go: "PrstClr", mode: M::Elem, ns: "", name: "prstClr", parents: &[], kind: K::Struct(17), many: false },
    ] },
    // 68
    Ty { name: "xlsxSysClr", xml_name: None, fields: &[
        Field { go: "Val", mode: M::Attr, ns: "", name: "val", parents: &[], kind: K::Str, many: false },
        Field { go: "LastClr", mode: M::Attr, ns: "", name: "lastClr", parents: &[], kind: K::Str, many: false },
    ] },
    // 69
    Ty { name: "decodeFontScheme", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "MajorFont", mode: M::Elem, ns: "", name: "majorFont", parents: &[], kind: K::Struct(70), many: false },
        Field { go: "MinorFont", mode: M::Elem, ns: "", name: "minorFont", parents: &[], kind: K::Struct(70), many: false },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 70
    Ty { name: "decodeFontCollection", xml_name: None, fields: &[
        Field { go: "Latin", mode: M::Elem, ns: "", name: "latin", parents: &[], kind: K::Struct(71), many: false },
        Field { go: "Ea", mode: M::Elem, ns: "", name: "ea", parents: &[], kind: K::Struct(71), many: false },
        Field { go: "Cs", mode: M::Elem, ns: "", name: "cs", parents: &[], kind: K::Struct(71), many: false },
        Field { go: "Font", mode: M::Elem, ns: "", name: "font", parents: &[], kind: K::Struct(72), many: true },
        Field { go: "ExtLst", mode: M::Elem, ns: "", name: "extLst", parents: &[], kind: K::Struct(14), many: false },
    ] },
    // 71
    Ty { name: "xlsxCTTextFont", xml_name: None, fields: &[
        Field { go: "Typeface", mode: M::Attr, ns: "", name: "typeface", parents: &[], kind: K::Str, many: false },
        Field { go: "Panose", mode: M::Attr, ns: "", name: "panose", parents: &[], kind: K::Str, many: false },
        Field { go: "PitchFamily", mode: M::Attr, ns: "", name: "pitchFamily", parents: &[], kind: K::Str, many: false },
        Field { go: "Charset", mode: M::Attr, ns: "", name: "Charset", parents: &[], kind: K::Str, many: false },
    ] },
    // 72
    Ty { name: "xlsxCTSupplementalFont", xml_name: None, fields: &[
        Field { go: "Script", mode: M::Attr, ns: "", name: "script", parents: &[], kind: K::Str, many: false },
        Field { go: "Typeface", mode: M::Attr, ns: "", name: "typeface", parents: &[], kind: K::Str, many: false },
    ] },
    // 73
    Ty { name: "decodeStyleMatrix", xml_name: None, fields: &[
        Field { go: "Name", mode: M::Attr, ns: "", name: "name", parents: &[], kind: K::Str, many: false },
        Field { go: "FillStyleLst", mode: M::Elem, ns: "", name: "fillStyleLst", parents: &[], kind: K::Struct(74), many: false },
        Field { go: "LnStyleLst", mode: M::Elem, ns: "", name: "lnStyleLst", parents: &[], kind: K::Struct(75), many: false },
        Field { go: "EffectStyleLst", mode: M::Elem, ns: "", name: "effectStyleLst", parents: &[], kind: K::Struct(76), many: false },
        Field { go: "BgFillStyleLst", mode: M::Elem, ns: "", name: "bgFillStyleLst", parents: &[], kind: K::Struct(77), many: false },
    ] },
    // 74
    Ty { name: "xlsxFillStyleLst", xml_name: None, fields: &[
        Field { go: "FillStyleLst", mode: M::InnerXml, ns: "", name: "FillStyleLst", parents: &[], kind: K::Str, many: false },
    ] },
    // 75
    Ty { name: "xlsxLnStyleLst", xml_name: None, fields: &[
        Field { go: "LnStyleLst", mode: M::InnerXml, ns: "", name: "LnStyleLst", parents: &[], kind: K::Str, many: false },
    ] },
    // 76
    Ty { name: "xlsxEffectStyleLst", xml_name: None, fields: &[
        Field { go: "EffectStyleLst", mode: M::InnerXml, ns: "", name: "EffectStyleLst", parents: &[], kind: K::Str, many: false },
    ] },
    // 77
    Ty { name: "xlsxBgFillStyleLst", xml_name: None, fields: &[
        Field { go: "BgFillStyleLst", mode: M::InnerXml, ns: "", name: "BgFillStyleLst", parents: &[], kind: K::Str, many: false },
    ] },
    // 78
    Ty { name: "xlsxObjectDefaults", xml_name: None, fields: &[
        Field { go: "ObjectDefaults", mode: M::InnerXml, ns: "", name: "ObjectDefaults", parents: &[], kind: K::Str, many: false },
    ] },
    // 79
    Ty { name: "xlsxExtraClrSchemeLst", xml_name: None, fields: &[
        Field { go: "ExtraClrSchemeLst", mode: M::InnerXml, ns: "", name: "ExtraClrSchemeLst", parents: &[], kind: K::Str, many: false },
    ] },
    // 80
    Ty { name: "xlsxCalcChain", xml_name: Some(("http://schemas.openxmlformats.org/spreadsheetml/2006/main", "calcChain")), fields: &[
        Field { go: "C", mode: M::Elem, ns: "", name: "c", parents: &[], kind: K::Struct(81), many: true },
    ] },
    // 81
    Ty { name: "xlsxCalcChainC", xml_name: None, fields: &[
        Field { go: "R", mode: M::Attr, ns: "", name: "r", parents: &[], kind: K::Str, many: false },
        Field { go: "I", mode: M::Attr, ns: "", name: "i", parents: &[], kind: K::Int(64), many: false },
        Field { go: "L", mode: M::Attr, ns: "", name: "l", parents: &[], kind: K::Bool, many: false },
        Field { go: "S", mode: M::Attr, ns: "", name: "s", parents: &[], kind: K::Bool, many: false },
        Field { go: "T", mode: M::Attr, ns: "", name: "t", parents: &[], kind: K::Bool, many: false },
        Field { go: "A", mode: M::Attr, ns: "", name: "a", parents: &[], kind: K::Bool, many: false },
    ] },
    // 82
    Ty { name: "xlsxTypes", xml_name: Some(("http://schemas.openxmlformats.org/package/2006/content-types", "Types")), fields: &[
        Field { go: "Defaults", mode: M::Elem, ns: "", name: "Default", parents: &[], kind: K::Struct(83), many: true },
        Field { go: "Overrides", mode: M::Elem, ns: "", name: "Override", parents: &[], kind: K::Struct(84), many: true },
    ] },
    // 83
    Ty { name: "xlsxDefault", xml_name: None, fields: &[
        Field { go: "Extension", mode: M::Attr, ns: "", name: "Extension", parents: &[], kind: K::Str, many: false },
        Field { go: "ContentType", mode: M::Attr, ns: "", name: "ContentType", parents: &[], kind: K::Str, many: false },
    ] },
    // 84
    Ty { name: "xlsxOverride", xml_name: None, fields: &[
        Field { go: "PartName", mode: M::Attr, ns: "", name: "PartName", parents: &[], kind: K::Str, many: false },
        Field { go: "ContentType", mode: M::Attr, ns: "", name: "ContentType", parents: &[], kind: K::Str, many: false },
    ] },
    // 85
    Ty { name: "decodeExt", xml_name: None, fields: &[
        Field { go: "URI", mode: M::Attr, ns: "", name: "uri", parents: &[], kind: K::Str, many: false },
        Field { go: "Content", mode: M::InnerXml, ns: "", name: "Content", parents: &[], kind: K::Str, many: false },
    ] },
];
