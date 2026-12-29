// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A file's media type by its name, as internal/api's `contentType` gives
//! it: a few of its own, then Go's `mime.TypeByExtension`, which is Go's
//! built-in table and then the machine's own list (the freedesktop
//! database's globs2, or else mime.types), read the way Go reads them.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Go's `builtinTypesLower`.
const BUILT_IN: &[(&str, &str)] = &[
    (".ai", "application/postscript"),
    (".apk", "application/vnd.android.package-archive"),
    (".apng", "image/apng"),
    (".avif", "image/avif"),
    (".bin", "application/octet-stream"),
    (".bmp", "image/bmp"),
    (".com", "application/octet-stream"),
    (".css", "text/css; charset=utf-8"),
    (".csv", "text/csv; charset=utf-8"),
    (".doc", "application/msword"),
    (
        ".docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    (".ehtml", "text/html; charset=utf-8"),
    (".eml", "message/rfc822"),
    (".eps", "application/postscript"),
    (".exe", "application/octet-stream"),
    (".flac", "audio/flac"),
    (".gif", "image/gif"),
    (".gz", "application/gzip"),
    (".htm", "text/html; charset=utf-8"),
    (".html", "text/html; charset=utf-8"),
    (".ico", "image/vnd.microsoft.icon"),
    (".ics", "text/calendar; charset=utf-8"),
    (".jfif", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".js", "text/javascript; charset=utf-8"),
    (".json", "application/json"),
    (".m4a", "audio/mp4"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".mp3", "audio/mpeg"),
    (".mp4", "video/mp4"),
    (".oga", "audio/ogg"),
    (".ogg", "audio/ogg"),
    (".ogv", "video/ogg"),
    (".opus", "audio/ogg"),
    (".pdf", "application/pdf"),
    (".pjp", "image/jpeg"),
    (".pjpeg", "image/jpeg"),
    (".png", "image/png"),
    (".ppt", "application/vnd.ms-powerpoint"),
    (
        ".pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    (".ps", "application/postscript"),
    (".rdf", "application/rdf+xml"),
    (".rtf", "application/rtf"),
    (".shtml", "text/html; charset=utf-8"),
    (".svg", "image/svg+xml"),
    (".text", "text/plain; charset=utf-8"),
    (".tif", "image/tiff"),
    (".tiff", "image/tiff"),
    (".txt", "text/plain; charset=utf-8"),
    (".vtt", "text/vtt; charset=utf-8"),
    (".wasm", "application/wasm"),
    (".wav", "audio/wav"),
    (".weba", "audio/webm"),
    (".webm", "video/webm"),
    (".webp", "image/webp"),
    (".xbl", "text/xml; charset=utf-8"),
    (".xbm", "image/x-xbitmap"),
    (".xht", "application/xhtml+xml"),
    (".xhtml", "application/xhtml+xml"),
    (".xls", "application/vnd.ms-excel"),
    (
        ".xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    (".xml", "text/xml; charset=utf-8"),
    (".xsl", "text/xml; charset=utf-8"),
    (".zip", "application/zip"),
];

/// Where Go looks first: the freedesktop database, the first found only.
const GLOBS: &[&str] = &["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"];

/// Where Go looks when there is no freedesktop database.
const TYPE_FILES: &[&str] = &[
    "/etc/mime.types",
    "/etc/apache2/mime.types",
    "/etc/apache/mime.types",
    "/etc/httpd/conf/mime.types",
];

/// Go's two maps: by the extension as written, and in lower case.
#[derive(Default)]
struct Types {
    exact: HashMap<String, String>,
    lower: HashMap<String, String>,
}

impl Types {
    /// Go's `setExtensionType`: a text type gets `charset=utf-8`.
    fn set(&mut self, ext: &str, mime: &str) {
        let Some(just) = media_type(mime) else {
            return;
        };
        let value = if mime.starts_with("text/") {
            format!("{just}; charset=utf-8")
        } else {
            mime.to_owned()
        };
        self.exact.insert(ext.to_owned(), value.clone());
        self.lower.insert(ext.to_ascii_lowercase(), value);
    }

    /// Go's `loadMimeGlobsFile`; false when the file can't be read.
    fn load_globs(&mut self, text: &str) {
        for line in text.lines() {
            let fields: Vec<&str> = line.split(':').collect();
            let (Some(weight), Some(mime), Some(glob)) =
                (fields.first(), fields.get(1), fields.get(2))
            else {
                continue;
            };
            if weight.is_empty() || glob.len() < 3 {
                continue;
            }
            if weight.starts_with('#') || !glob.starts_with("*.") {
                continue;
            }
            let ext = &glob[1..];
            if ext.contains(['?', '*', '[']) || self.exact.contains_key(ext) {
                continue;
            }
            self.set(ext, mime);
        }
    }

    /// Go's `loadMimeFile`.
    fn load_types(&mut self, text: &str) {
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let Some((mime, exts)) = fields.split_first() else {
                continue;
            };
            if exts.is_empty() || mime.starts_with('#') {
                continue;
            }
            for ext in exts {
                if ext.starts_with('#') {
                    break;
                }
                self.set(&format!(".{ext}"), mime);
            }
        }
    }
}

/// The type alone, in lower case, when `mime` reads as one (Go's
/// `ParseMediaType` for the lists' plain entries; one with parameters is
/// left out).
fn media_type(mime: &str) -> Option<String> {
    let t = mime.trim().to_ascii_lowercase();
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b > 0x20 && b < 0x7f && !br#"()<>@,;:\"/[]?="#.contains(&b))
    };
    match t.split_once('/') {
        Some((major, minor)) if token(major) && token(minor) => Some(t),
        None if token(&t) => Some(t),
        _ => None,
    }
}

fn types() -> &'static Types {
    static TYPES: OnceLock<Types> = OnceLock::new();
    TYPES.get_or_init(|| {
        let mut t = Types::default();
        for (ext, mime) in BUILT_IN {
            t.exact.insert((*ext).to_owned(), (*mime).to_owned());
            t.lower.insert((*ext).to_owned(), (*mime).to_owned());
        }
        for path in GLOBS {
            if let Ok(text) = std::fs::read(path) {
                t.load_globs(&String::from_utf8_lossy(&text));
                return t;
            }
        }
        for path in TYPE_FILES {
            if let Ok(text) = std::fs::read(path) {
                t.load_types(&String::from_utf8_lossy(&text));
            }
        }
        t
    })
}

/// Go's `mime.TypeByExtension`: as written, then in lower case.
pub fn type_by_extension(ext: &str) -> String {
    let t = types();
    t.exact
        .get(ext)
        .or_else(|| t.lower.get(&ext.to_lowercase()))
        .cloned()
        .unwrap_or_default()
}

/// A file's media type by its name. Go's `contentType`.
pub fn content_type(name: &str) -> String {
    let ext = extension(name).to_lowercase();
    match ext.as_str() {
        ".mp3" => return "audio/mpeg".to_owned(),
        ".wav" => return "audio/wav".to_owned(),
        ".md" | ".markdown" => return "text/markdown; charset=utf-8".to_owned(),
        _ => {}
    }
    let t = type_by_extension(&ext);
    if t.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        t
    }
}

/// Go's `filepath.Ext`: from the last dot of the last element.
pub fn extension(name: &str) -> &str {
    for (i, c) in name.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return &name[i..];
        }
    }
    ""
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn types_as_go_gives_them() {
        assert_eq!(content_type("notes.MD"), "text/markdown; charset=utf-8");
        assert_eq!(content_type("a.txt"), "text/plain; charset=utf-8");
        assert_eq!(content_type("Photo.JPG"), "image/jpeg");
        assert_eq!(content_type("talk.wav"), "audio/wav");
        assert_eq!(
            content_type("x.docx"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(content_type("noext"), "application/octet-stream");
        assert_eq!(extension("a/b.c/d"), "");
        assert_eq!(extension("a.tar.gz"), ".gz");
    }

    #[test]
    fn lists_read_as_go_reads_them() {
        let mut t = Types::default();
        t.exact
            .insert(".txt".into(), "text/plain; charset=utf-8".into());
        t.load_globs(
            "# comment\n50:text/x-log:*.log\n50:text/plain:*.txt\n50:application/yaml:*.yml\n40:text/other:*.log\n10:a/b:*.[ch]\n",
        );
        assert_eq!(t.exact[".log"], "text/x-log; charset=utf-8");
        assert_eq!(t.exact[".txt"], "text/plain; charset=utf-8");
        assert_eq!(t.exact[".yml"], "application/yaml");
        assert!(!t.exact.contains_key(".[ch]"));
        let mut t = Types::default();
        t.load_types(
            "# x\ntext/tab-separated-values tsv # tabs\napplication/yaml yaml yml\nlonely\n",
        );
        assert_eq!(t.exact[".tsv"], "text/tab-separated-values; charset=utf-8");
        assert_eq!(t.exact[".yml"], "application/yaml");
        assert!(!t.exact.contains_key(".#"));
    }
}
