// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding rows of a result by id: through the keys file a run wrote
//! (`<offset>\t<quoted key>` lines, sorted by key), or else by reading the
//! columns that look like ids.
//!
//! What it reads stays in memory for the next call, as in Go: the keys of the
//! [`MOST`] results looked up last, and of fewer when they come to more than
//! [`MOST_BYTES`]. They never go out of date, for a run writes its files once
//! and each run has its own; which run is the newest is asked of the database
//! each time. All cores share them, and one is read at a time, so that those
//! who want the same one don't each hold it. They go when memory runs short
//! ([`let_go`]). An answer comes to at most [`MOST_ANSWER`] bytes.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_store::SolutionRun;

use super::service::run_proto;
use super::store;
use crate::csv::{self, Record, Step};
use crate::files;
use crate::predict::places::Places;

/// How many results' keys stay in memory.
const MOST: usize = 8;
/// How many bytes they may come to: a million rows whose ids are UUIDs take
/// 50 MB. More than this of one result are read for each call.
const MOST_BYTES: usize = 128 << 20;
/// How long a call waits while others read the keys they want, before its
/// caller is told to try again.
const PATIENCE: Duration = Duration::from_secs(120);
/// The most rows a call gives of one key.
const MOST_ROWS: usize = 1000;
/// How many bytes of memory the rows of an answer may take: a thousand ids'
/// with 16 rows of 20 columns each. Several calls make theirs at once.
const MOST_ANSWER: usize = 64 << 20;
/// About what a cell of them takes besides its text and its column's name.
const CELL: usize = 160;
/// How much of a file is read at once.
const PIECE: usize = 1 << 20;

/// Why rows can't be looked up.
#[derive(Debug)]
pub enum Failure {
    /// The files don't read; one that isn't there is of a result without ids.
    Io(io::Error),
    /// Others were reading theirs all the time that a call waits.
    Busy,
    /// They come to more than [`MOST_ANSWER`].
    TooMuch,
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Failure {
        Failure::Io(e)
    }
}

/// Where the rows of a result start, by their key.
#[derive(Debug, Default)]
pub struct Keys {
    /// The keys, one after another.
    text: Vec<u8>,
    /// Where each key begins in it and its row in the file, sorted by key.
    rows: Vec<(usize, i64)>,
}

impl Keys {
    fn push(&mut self, key: &[u8], at: i64) {
        self.rows.push((self.text.len(), at));
        self.text.extend_from_slice(key);
    }

    fn key(&self, i: usize) -> &[u8] {
        let begins = |i: usize| self.rows.get(i).map(|r| r.0);
        let end = begins(i + 1).unwrap_or(self.text.len());
        let key = begins(i).and_then(|from| self.text.get(from..end));
        key.unwrap_or_default()
    }

    /// Where the rows with `key` start.
    fn of<'a>(&'a self, key: &'a [u8]) -> impl Iterator<Item = i64> + 'a {
        let (mut first, mut end) = (0, self.rows.len());
        while first < end {
            let middle = first + (end - first) / 2;
            if self.key(middle) < key {
                first = middle + 1;
            } else {
                end = middle;
            }
        }
        let rows = self.rows.iter().enumerate().skip(first);
        rows.take_while(move |(i, _)| self.key(*i) == key)
            .map(|(_, r)| r.1)
    }

    /// The same, sorted by key; those with the same one stay in their order.
    fn sorted(&self) -> Keys {
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by_key(|i| self.key(*i));
        let mut out = Keys {
            text: Vec::with_capacity(self.text.len()),
            rows: Vec::with_capacity(self.rows.len()),
        };
        for i in order {
            if let Some(r) = self.rows.get(i) {
                out.push(self.key(i), r.1);
            }
        }
        out
    }

    /// How many bytes it takes.
    fn bytes(&self) -> usize {
        self.text.capacity() + self.rows.capacity() * size_of::<(usize, i64)>()
    }
}

/// The keys of a result: those in the file at a path, or in a column of the
/// table at a path.
type Name = (PathBuf, Option<usize>);

/// The keys looked up last. See the top of this file.
#[derive(Clone)]
struct Kept(Arc<Together>);

struct Together {
    /// Those looked up last at the end.
    keys: Mutex<Vec<(Name, Arc<Keys>)>>,
    most_bytes: usize,
    /// Whose turn it is to read, and how long the others wait for theirs.
    turn: Places,
    patience: Duration,
}

static KEPT: LazyLock<Kept> = LazyLock::new(|| Kept::new(MOST_BYTES, PATIENCE));

impl Kept {
    fn new(most_bytes: usize, patience: Duration) -> Kept {
        Kept(Arc::new(Together {
            keys: Mutex::default(),
            most_bytes,
            turn: Places::new(1),
            patience,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(Name, Arc<Keys>)>> {
        // Every change under the lock is complete in itself.
        self.0.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many bytes they take.
    fn bytes(&self) -> usize {
        self.lock().iter().map(|(_, keys)| keys.bytes()).sum()
    }

    /// Lets go of them all, and says how many bytes they took.
    fn let_go(&self) -> usize {
        let kept = std::mem::take(&mut *self.lock());
        kept.iter().map(|(_, keys)| keys.bytes()).sum()
    }

    fn find(&self, name: &Name) -> Option<Arc<Keys>> {
        let mut kept = self.lock();
        let at = kept.iter().position(|(n, _)| n == name)?;
        let found = kept.remove(at);
        let keys = found.1.clone();
        kept.push(found);
        Some(keys)
    }

    fn keep(&self, name: Name, keys: &Arc<Keys>) {
        if keys.bytes() > self.0.most_bytes {
            return;
        }
        let mut kept = self.lock();
        kept.push((name, keys.clone()));
        let bytes = |kept: &[(Name, Arc<Keys>)]| kept.iter().map(|k| k.1.bytes()).sum::<usize>();
        while kept.len() > MOST || bytes(&kept) > self.0.most_bytes {
            kept.remove(0);
        }
    }

    /// A result's keys, read when they aren't in memory.
    async fn get(&self, name: Name) -> Result<Arc<Keys>, Failure> {
        if let Some(keys) = self.find(&name) {
            return Ok(keys);
        }
        // A file that isn't there is not worth waiting for.
        kinetio::fs::metadata(&name.0).await?;
        let turn = timeout(self.0.patience, self.0.turn.take()).await;
        let turn = turn.map_err(|_| Failure::Busy)?;
        if let Some(keys) = self.find(&name) {
            return Ok(keys); // read meanwhile
        }
        let all = self.clone();
        files::aside(move || {
            // It keeps its turn to the end, even when its caller has left.
            let _turn = turn;
            let keys = Arc::new(match name.1 {
                None => read_keys(&name.0)?,
                Some(column) => scan_keys(&name.0, column, PIECE)?,
            });
            all.keep(name, &keys);
            Ok(keys)
        })
        .await
        .map_err(Failure::Io)
    }

    /// See [`find`].
    async fn look_up(
        &self,
        data: &str,
        run: &SolutionRun,
        picked: &str,
        keys: &[String],
    ) -> Result<pb::LookupSolutionResponse, Failure> {
        let mut asked = Asked {
            keys: keys.iter().map(|k| k.trim().to_owned()).collect(),
            rows: keys.iter().map(|_| Vec::new()).collect(),
            bytes: 0,
        };
        let result = Arc::new(Table {
            path: store::result_path(data, run),
            columns: run.columns.clone(),
        });
        let none = match self.get((store::keys_path(data, run), None)).await {
            Ok(keys) => return Ok(asked.look(&result, keys).await?.answer(run)),
            Err(Failure::Io(e)) if e.kind() == io::ErrorKind::NotFound => e,
            Err(e) => return Err(e),
        };
        let columns = id_columns(&run.columns, picked);
        if columns.is_empty() {
            return Err(none.into());
        }
        for column in columns {
            let keys = self.get((result.path.clone(), Some(column))).await?;
            asked = asked.look(&result, keys).await?;
            if asked.is_done() {
                break;
            }
        }
        Ok(asked.answer(run))
    }
}

/// Keys asked for, and what was found of them so far.
struct Asked {
    keys: Vec<String>,
    /// The rows of each.
    rows: Vec<Vec<pb::SolutionInput>>,
    /// How many bytes they take.
    bytes: usize,
}

impl Asked {
    /// Whether each has rows.
    fn is_done(&self) -> bool {
        self.rows.iter().all(|rows| !rows.is_empty())
    }

    /// Reads the rows of those without that `keys` has, from the result at
    /// `path`.
    fn read(&mut self, path: &Path, columns: &[String], keys: &Keys) -> Result<(), Failure> {
        let mut open = None;
        for (key, rows) in self.keys.iter().zip(&mut self.rows) {
            if !rows.is_empty() {
                continue;
            }
            for at in keys.of(key.as_bytes()).take(MOST_ROWS) {
                let file = match &mut open {
                    Some(file) => file,
                    None => open.insert(std::fs::File::open(path)?),
                };
                let row = record_at(file, at)?;
                let mut fields = HashMap::with_capacity(columns.len());
                for (i, column) in columns.iter().enumerate() {
                    let cell = cell(&row, i);
                    self.bytes += CELL + column.len() + cell.len();
                    fields.insert(column.clone(), cell);
                }
                if self.bytes > MOST_ANSWER {
                    return Err(Failure::TooMuch);
                }
                rows.push(pb::SolutionInput { fields });
            }
        }
        Ok(())
    }

    /// The same, on another thread.
    async fn look(mut self, from: &Arc<Table>, keys: Arc<Keys>) -> Result<Asked, Failure> {
        let from = from.clone();
        files::aside(move || {
            self.read(&from.path, &from.columns, &keys)?;
            Ok(self)
        })
        .await
    }

    fn answer(self, run: &SolutionRun) -> pb::LookupSolutionResponse {
        let mut res = pb::LookupSolutionResponse {
            columns: run.columns.clone(),
            run: Some(run_proto(run)),
            ..pb::LookupSolutionResponse::default()
        };
        for (key, rows) in self.keys.into_iter().zip(self.rows) {
            if rows.is_empty() {
                res.missing.push(key);
            } else {
                res.found.push(pb::SolutionLookup { key, rows });
            }
        }
        res
    }
}

/// The result that rows are read from.
struct Table {
    path: PathBuf,
    columns: Vec<String>,
}

/// The rows of `run`'s result with each of `keys`, up to [`MOST_ROWS`] of
/// one: found by the keys file of the run, or else by the first of the
/// columns that look like ids that has it, `picked` before the others.
pub async fn find(
    data: &str,
    run: &SolutionRun,
    picked: &str,
    keys: &[String],
) -> Result<pb::LookupSolutionResponse, Failure> {
    KEPT.look_up(data, run, picked, keys).await
}

/// Lets go of the keys in memory, as it runs short: they are read again when
/// they are asked for. Says how many bytes they took.
pub fn let_go() -> usize {
    KEPT.let_go()
}

/// How many bytes [`let_go`] would free now.
pub fn held() -> usize {
    KEPT.bytes()
}

/// The keys file read, lines that don't read skipped.
fn read_keys(path: &Path) -> io::Result<Keys> {
    let mut file = BufReader::with_capacity(PIECE, std::fs::File::open(path)?);
    let mut out = Keys::default();
    let mut line = Vec::new();
    while file.read_until(b'\n', &mut line)? > 0 {
        if let Some((key, at)) = key_of(line.strip_suffix(b"\n").unwrap_or(&line)) {
            out.push(&key, at);
        }
        line.clear();
    }
    out.text.shrink_to_fit();
    out.rows.shrink_to_fit();
    Ok(out)
}

/// The key a line of the keys file holds, and where its row starts.
fn key_of(line: &[u8]) -> Option<(Vec<u8>, i64)> {
    let tab = line.iter().position(|&c| c == b'\t')?;
    let at = std::str::from_utf8(line.get(..tab)?).ok()?;
    Some((unquote(line.get(tab + 1..)?)?, at.parse().ok()?))
}

/// Go's `strconv.Unquote` of a double-quoted string, as bytes.
fn unquote(q: &[u8]) -> Option<Vec<u8>> {
    let inner = q.strip_prefix(b"\"")?;
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    loop {
        let c = *inner.get(i)?;
        match c {
            b'"' => return (i + 1 == inner.len()).then_some(out),
            b'\n' => return None,
            b'\\' => {
                let e = *inner.get(i + 1)?;
                i += 2;
                match e {
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(11),
                    b'\\' => out.push(b'\\'),
                    b'"' => out.push(b'"'),
                    b'x' => {
                        let h = std::str::from_utf8(inner.get(i..i + 2)?).ok()?;
                        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return None;
                        }
                        out.push(u8::from_str_radix(h, 16).ok()?);
                        i += 2;
                    }
                    b'u' | b'U' => {
                        let n = if e == b'u' { 4 } else { 8 };
                        let h = std::str::from_utf8(inner.get(i..i + n)?).ok()?;
                        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return None;
                        }
                        let r = char::from_u32(u32::from_str_radix(h, 16).ok()?)?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(r.encode_utf8(&mut buf).as_bytes());
                        i += n;
                    }
                    b'0'..=b'7' => {
                        let o = inner.get(i - 1..i + 2)?;
                        if !o.iter().all(|c| (b'0'..=b'7').contains(c)) {
                            return None;
                        }
                        let v = o.iter().fold(0u32, |v, c| v * 8 + u32::from(c - b'0'));
                        out.push(u8::try_from(v).ok()?);
                        i += 2;
                    }
                    _ => return None,
                }
            }
            c if c < 0x80 => {
                out.push(c);
                i += 1;
            }
            _ => {
                // A rune; a byte that isn't one reads as U+FFFD.
                let rest = &inner[i..];
                let n = utf8_len(rest);
                match std::str::from_utf8(rest.get(..n).unwrap_or(&[])) {
                    Ok(s) if n > 0 => {
                        out.extend_from_slice(s.as_bytes());
                        i += n;
                    }
                    _ => {
                        out.extend_from_slice("\u{fffd}".as_bytes());
                        i += 1;
                    }
                }
            }
        }
    }
}

fn utf8_len(b: &[u8]) -> usize {
    match b.first() {
        Some(c) if *c >= 0xf0 => 4,
        Some(c) if *c >= 0xe0 => 3,
        Some(c) if *c >= 0xc0 => 2,
        _ => 0,
    }
    .min(b.len())
}

/// The column picked first, then those named like ids.
fn id_columns(columns: &[String], picked: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let fold = |s: &str| -> Vec<char> { s.chars().flat_map(char::to_lowercase).collect() };
    for (i, c) in columns.iter().enumerate() {
        if !picked.is_empty() && fold(c) == fold(picked) {
            out.insert(0, i);
            continue;
        }
        let l = c.trim().to_lowercase();
        if l == "id" || l.ends_with("_id") || l.ends_with(" id") || l.ends_with("-id") {
            out.push(i);
        }
    }
    out
}

/// A field trimmed, "" past the end.
pub fn cell(row: &[String], i: usize) -> String {
    row.get(i).map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// Where each row of the result starts, by its value in column `col`. The
/// file is read `piece` bytes at a time, and only the keys are held.
fn scan_keys(path: &Path, col: usize, piece: usize) -> io::Result<Keys> {
    let mut file = std::fs::File::open(path)?;
    let mut out = Keys::default();
    let mut header = true;
    let mut row = Record::default();
    // What was read and not used yet, and where it starts in the file.
    let (mut buf, mut start) = (Vec::new(), 0);
    let (mut want, mut whole) = (piece, false);
    while !whole {
        whole = fill(&mut file, &mut buf, want)?;
        let mut r = csv::Reader::within(&buf);
        r.lazy_quotes = true;
        let mut used = 0;
        loop {
            let step = r.read_into(&mut row);
            // One that ends with the piece may go on in the next.
            if step == Step::End || (r.remaining() == 0 && !whole) {
                break;
            }
            let key = cell(row.fields(), col);
            if step == Step::Record && !std::mem::take(&mut header) && !key.is_empty() {
                out.push(key.as_bytes(), start + place(used));
            }
            used = buf.len() - r.remaining();
        }
        // A row longer than the piece takes a larger one.
        want = if used == 0 { want * 4 } else { piece };
        buf.drain(..used);
        start += place(used);
    }
    Ok(out.sorted())
}

fn place(bytes: usize) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// Reads on until `buf` holds `want` bytes; true at the end of the file.
fn fill(file: &mut std::fs::File, buf: &mut Vec<u8>, want: usize) -> io::Result<bool> {
    let asked = want.saturating_sub(buf.len());
    let mut more = file.take(u64::try_from(asked).unwrap_or(u64::MAX));
    Ok(more.read_to_end(buf)? < asked)
}

/// The record that starts at `at`, read as a fresh Go csv.Reader with
/// LazyQuotes reads it; the end of the file is an error.
fn record_at(f: &mut std::fs::File, at: i64) -> io::Result<Vec<String>> {
    let at = u64::try_from(at)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative offset"))?;
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::new();
    let mut want = 1usize << 12;
    loop {
        let whole = fill(f, &mut buf, want)?;
        let mut r = csv::Reader::within(&buf);
        r.lazy_quotes = true;
        match r.read() {
            csv::Read::Record(row) if whole || r.remaining() > 0 => return Ok(row),
            _ if !whole => want *= 4,
            _ => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "no record")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;

    use crate::accounts::store::new_id;
    use crate::benchmarks::store::now;
    use crate::scorings::models::JOB_SUCCEEDED;

    /// A folder of its own for a test, gone with it.
    pub(crate) struct Folder(PathBuf);

    impl Folder {
        pub(crate) fn new() -> Folder {
            let at = std::env::temp_dir().join(format!("mimir-lookup-{}", new_id()));
            std::fs::create_dir_all(at.join("solutions/s")).unwrap();
            Folder(at)
        }

        pub(crate) fn data(&self) -> &str {
            self.0.to_str().unwrap()
        }

        /// A run whose result has these rows of an id and a name, and with
        /// `keyed` its keys file.
        pub(crate) fn run(&self, rows: &[(&str, &str)], keyed: bool) -> SolutionRun {
            let run = SolutionRun {
                id: new_id(),
                create_time: now(),
                solution_id: "s".to_owned(),
                source: String::new(),
                status: JOB_SUCCEEDED,
                error: String::new(),
                rows: 0,
                done: 0,
                failed: 0,
                columns: vec!["shop_id".to_owned(), "name".to_owned()],
                results: 0,
                keys: 0,
                result_bytes: 0,
                notes: serde_json::Value::Null,
                created_by: String::new(),
                start_time: None,
                end_time: None,
            };
            let (mut table, mut keys) = ("shop_id,name\n".to_owned(), Vec::new());
            for (id, name) in rows {
                keys.push(format!("{}\t\"{id}\"", table.len()));
                table += &format!("{id},{name}\n");
            }
            std::fs::write(store::result_path(self.data(), &run), table).unwrap();
            if keyed {
                keys.sort_by(|a, b| a.split('\t').nth(1).cmp(&b.split('\t').nth(1)));
                let at = store::keys_path(self.data(), &run);
                std::fs::write(at, keys.join("\n") + "\n").unwrap();
            }
            run
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The names of the rows with each key, and the keys nobody has.
    fn names(found: &pb::LookupSolutionResponse) -> (Vec<Vec<&str>>, Vec<&str>) {
        let of = found.found.iter().map(|l| {
            let names = l.rows.iter().map(|row| row.fields.get("name").unwrap());
            names.map(String::as_str).collect()
        });
        let missing = found.missing.iter().map(String::as_str);
        (of.collect(), missing.collect())
    }

    fn asked(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|k| (*k).to_owned()).collect()
    }

    /// Rows found through `ks`, as a call finds them.
    fn rows_at(path: &Path, ks: &Keys, key: &str) -> io::Result<Vec<Vec<String>>> {
        let mut file = std::fs::File::open(path)?;
        ks.of(key.as_bytes())
            .map(|at| record_at(&mut file, at))
            .collect()
    }

    fn listed(ks: &Keys) -> Vec<(&[u8], i64)> {
        let all = ks.rows.iter().enumerate();
        all.map(|(i, r)| (ks.key(i), r.1)).collect()
    }

    #[test]
    fn unquotes() {
        // strconv.Quote's own escapes, and what Unquote refuses.
        assert_eq!(unquote(br#""a\tb\"c\\""#).unwrap(), b"a\tb\"c\\");
        assert_eq!(
            unquote(br#""\xff\u00e9\U0001F600\101""#).unwrap(),
            b"\xff\xc3\xa9\xf0\x9f\x98\x80A"
        );
        assert_eq!(unquote("\"é\"".as_bytes()).unwrap(), "é".as_bytes());
        assert_eq!(unquote(b"\"\xff\"").unwrap(), "\u{fffd}".as_bytes());
        for bad in [
            &br#""a"b""#[..],
            br#""a"#,
            br#"a""#,
            br#""\'""#,
            br#""\q""#,
            b"\"a\nb\"",
            br#""\400""#,
            br#""\ud800""#,
        ] {
            assert!(unquote(bad).is_none(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn picks_id_columns() {
        let cols: Vec<String> = ["name", "Customer ID", "id", "shop_id", "Code", "idea"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(id_columns(&cols, ""), [1, 2, 3]);
        assert_eq!(id_columns(&cols, "code"), [4, 1, 2, 3]);
    }

    #[test]
    fn finds_rows_by_key() {
        let dir = std::env::temp_dir().join(format!("mimir-lookup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("r.csv");
        std::fs::write(&p, "id,name\n b ,\"two\nlines\"\n\na,one\nb,three\n").unwrap();
        let ks = scan_keys(&p, 0, PIECE).unwrap();
        let keys = listed(&ks);
        assert_eq!(keys, [(&b"a"[..], 24), (&b"b"[..], 8), (&b"b"[..], 31)]);
        assert_eq!(
            rows_at(&p, &ks, "b").unwrap(),
            [
                vec![" b ".to_owned(), "two\nlines".to_owned()],
                vec!["b".to_owned(), "three".to_owned()]
            ]
        );
        assert!(rows_at(&p, &ks, "c").unwrap().is_empty());
        std::fs::write(dir.join("r.keys"), "24\t\"a\"\nbad line\n8\t\"b\"\n").unwrap();
        assert_eq!(read_keys(&dir.join("r.keys")).unwrap().rows.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_result_is_read_the_same_however_the_pieces_fall() {
        let folder = Folder::new();
        let path = folder.0.join("r.csv");
        let long = "x".repeat(300);
        let table = format!(
            "\u{feff}id,name\r\nb,\"two\n\nlines, and \"\"more\"\"\"\n\n\r\na,{long}\né ,\"\"\n,none\nb,\"open"
        );
        std::fs::write(&path, &table).unwrap();
        let whole = scan_keys(&path, 0, 1 << 20).unwrap();
        let keys: Vec<&[u8]> = listed(&whole).iter().map(|(key, _)| *key).collect();
        assert_eq!(keys, [&b"a"[..], b"b", b"b", "é".as_bytes()]);
        for piece in 1..table.len() + 2 {
            let pieces = scan_keys(&path, 0, piece).unwrap();
            assert_eq!(listed(&pieces), listed(&whole), "{piece} at a time");
        }
    }

    #[test]
    fn a_result_looked_up_again_is_not_read_again() {
        kinetio::block_on(async {
            let (folder, kept) = (Folder::new(), Kept::new(MOST_BYTES, PATIENCE));
            let rows = [("b", "one"), ("a", "two"), ("b", "three")];
            let keys = asked(&[" b ", "zz", "a"]);
            let ask = async |run: &SolutionRun| {
                let found = kept.look_up(folder.data(), run, "", &keys).await;
                found.unwrap()
            };
            for keyed in [true, false] {
                let run = folder.run(&rows, keyed);
                let first = ask(&run).await;
                let found = (vec![vec!["one", "three"], vec!["two"]], vec!["zz"]);
                assert_eq!(names(&first), found);
                // Were it read again, its rows would have no ids any more.
                let _ = std::fs::remove_file(store::keys_path(folder.data(), &run));
                let at = store::result_path(folder.data(), &run);
                let table = std::fs::read_to_string(&at).unwrap();
                let other = table.replace("\nb,", "\nB,").replace("\na,", "\nA,");
                std::fs::write(&at, other).unwrap();
                let again = ask(&run).await;
                assert_eq!(names(&again), found);
                // A newer run has files, and so keys, of its own.
                let newer = folder.run(&[("a", "four"), ("zz", "five")], keyed);
                let now = ask(&newer).await;
                assert_eq!(names(&now), (vec![vec!["five"], vec!["four"]], vec!["b"]));
            }
        });
    }

    #[test]
    fn an_answer_too_large_to_hold_is_refused() {
        let folder = Folder::new();
        let run = folder.run(&[("a", "one")], true);
        let path = store::result_path(folder.data(), &run);
        let keys = read_keys(&store::keys_path(folder.data(), &run)).unwrap();
        let mut one = Asked {
            keys: asked(&["a"]),
            rows: vec![Vec::new()],
            bytes: MOST_ANSWER - 1000,
        };
        one.read(&path, &run.columns, &keys).unwrap();
        let mut more = Asked {
            rows: vec![Vec::new()],
            ..one
        };
        more.bytes = MOST_ANSWER - 10;
        let failed = more.read(&path, &run.columns, &keys);
        assert!(matches!(failed, Err(Failure::TooMuch)));
    }

    /// The keys of a result with one row for each of `n` ids.
    fn some(folder: &Folder, n: usize) -> Name {
        let path = folder.0.join(format!("{}.keys", new_id()));
        let lines = (0..n).map(|i| format!("{i}\t\"{i:06}\"\n"));
        std::fs::write(&path, lines.collect::<String>()).unwrap();
        (path, None)
    }

    #[test]
    fn the_keys_looked_up_last_stay_while_they_fit() {
        kinetio::block_on(async {
            let folder = Folder::new();
            let one = read_keys(&some(&folder, 100).0).unwrap().bytes();
            // Room for as many as may stay, or for three.
            for (room, stay) in [(one * 100, MOST), (one * 3 + one / 2, 3)] {
                let kept = Kept::new(room, PATIENCE);
                let all: Vec<Name> = (0..=stay).map(|_| some(&folder, 100)).collect();
                for name in &all[..stay] {
                    kept.get(name.clone()).await.unwrap();
                }
                // The first is looked up again, so the second goes first.
                kept.get(all[0].clone()).await.unwrap();
                kept.get(all[stay].clone()).await.unwrap();
                let there: Vec<bool> = all.iter().map(|name| kept.find(name).is_some()).collect();
                let wanted: Vec<bool> = (0..=stay).map(|i| i != 1).collect();
                assert_eq!(there, wanted);
                // One that doesn't fit by itself is read, and nothing goes
                // for it.
                let large = some(&folder, 100 * 101);
                assert_eq!(kept.get(large.clone()).await.unwrap().rows.len(), 10_100);
                assert!(kept.find(&large).is_none());
                assert_eq!(kept.lock().len(), stay);
                // All of them go when memory runs short.
                assert_eq!(kept.let_go(), one * stay);
                assert!(all.iter().all(|name| kept.find(name).is_none()));
            }
        });
    }

    #[test]
    fn those_who_want_the_same_keys_at_once_share_one_reading() {
        kinetio::block_on(async {
            let folder = Folder::new();
            let (kept, name) = (Kept::new(MOST_BYTES, PATIENCE), some(&folder, 1000));
            let turn = kept.0.turn.take().await;
            let ask = |kept: &Kept| {
                let (kept, name) = (kept.clone(), name.clone());
                async move { kept.get(name).await.unwrap() }
            };
            let waiting: Vec<_> = (0..5).map(|_| kinetio::spawn(ask(&kept))).collect();
            // One who leaves while waiting is not waited for.
            let left = timeout(Duration::from_millis(20), ask(&kept)).await;
            assert!(left.is_err());
            drop(turn);
            let mut got = Vec::new();
            for asked in waiting {
                got.push(asked.await.unwrap());
            }
            assert!(got.iter().all(|keys| Arc::ptr_eq(keys, &got[0])));
            // The other cores have it too.
            let (theirs, name) = (kept.clone(), name.clone());
            let there = std::thread::spawn(move || kinetio::block_on(theirs.get(name)));
            assert!(Arc::ptr_eq(&there.join().unwrap().unwrap(), &got[0]));
        });
    }

    #[test]
    fn nobody_waits_for_their_turn_for_good() {
        kinetio::block_on(async {
            let folder = Folder::new();
            let kept = Kept::new(MOST_BYTES, Duration::from_millis(20));
            let name = some(&folder, 10);
            let turn = kept.0.turn.take().await;
            let asked = timeout(Duration::from_secs(8), kept.get(name.clone())).await;
            let told = asked.map_err(|_| "waited for good").unwrap();
            assert!(matches!(told, Err(Failure::Busy)));
            drop(turn);
            assert_eq!(kept.get(name).await.unwrap().rows.len(), 10);
        });
    }
}
