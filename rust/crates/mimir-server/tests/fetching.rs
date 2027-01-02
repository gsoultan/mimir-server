// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos and sounds read from storage in the background: a folder or a ZIP of
//! any size becomes a dataset, smaller where it has to be, and whoever asked can
//! follow it and stop it.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod stub;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::Instant;

use common::*;
use mimir_server::datasets::archs;
use mimir_server::datasets::fetching::gather::{gather, Told, Want};
use mimir_server::downloads::fetches::Note;
use mimir_server::storage;
use mimir_server::templates::zip::Writer;
use mimir_training::archive::Archive;
use serde_json::{json, Value};
use stub::s3::{answer, bucket, conn, shelf};
use stub::{serve, Say};

/// A photo nobody can guess the dots of, so that it takes its room.
fn photo(seed: u32, side: u32) -> Vec<u8> {
    let mut n = seed.wrapping_mul(2_654_435_761).max(1);
    let dots = image::RgbImage::from_fn(side, side, |_, _| {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        image::Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
    });
    let mut out = Vec::new();
    let to = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    dots.write_with_encoder(to).unwrap();
    out
}

/// `n` seconds of a tone.
fn sound(n: u32) -> Vec<u8> {
    let samples = 16_000 * n;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + samples * 2).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(16_000u32.to_le_bytes());
    out.extend(32_000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend((samples * 2).to_le_bytes());
    for i in 0..samples {
        let v = (f64::from(i) * 0.1).sin() * 9000.0;
        out.extend((v as i16).to_le_bytes());
    }
    out
}

fn zipped(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut zip = Writer::new();
    for (name, body) in files {
        zip.add(name, 0, body, body);
    }
    zip.finish()
}

/// Cats and dogs, `n` of each.
fn pets(n: u32, side: u32) -> Vec<(String, Vec<u8>)> {
    let of = |folder: &'static str, from: u32| {
        (0..n).map(move |i| (format!("{folder}/{i}.jpg"), photo(from + i, side)))
    };
    of("cat", 1).chain(of("dog", 1000)).collect()
}

fn keyed(at: &str, files: &[(String, Vec<u8>)]) -> stub::s3::Shelf {
    let files = files.iter();
    let all: BTreeMap<String, Vec<u8>> = files
        .map(|(name, body)| (format!("{at}{name}"), body.clone()))
        .collect();
    Arc::new(Mutex::new(all))
}

/// What came of reading `path` from a bucket into a ZIP of up to `most` bytes:
/// the files in it and how it went.
type Read = Result<(BTreeMap<String, Vec<u8>>, Note), String>;

fn read(at: SocketAddr, path: &'static str, kind: i32, most: usize) -> Read {
    let to = place();
    let into = to.clone();
    let done: Result<Note, String> = kinetio::block_on(async move {
        let from = storage::Client::new(&conn(at, "pics")).unwrap();
        let told = Told::default();
        let whole = true;
        let want = Want { path, kind, whole };
        gather(&from, want, (&into, most), 1 << 30, &told).await?;
        Ok(told.take())
    });
    let zip = std::fs::read(&to);
    let _ = std::fs::remove_file(&to);
    let note = done?;
    let zip = zip.unwrap();
    assert!(zip.len() <= most, "{} of {most}", zip.len());
    let zip = Archive::open(&zip).unwrap();
    let files = zip.names().map(|name| {
        let body = zip.read(name, most).unwrap();
        (name.to_owned(), body)
    });
    Ok((files.collect(), note))
}

/// A file that isn't there yet.
fn place() -> PathBuf {
    test_data().join(format!("fetched-{}", id()))
}

#[test]
fn a_folder_of_photos_is_read_as_it_is_when_it_fits() {
    let pets = pets(6, 40);
    let files = keyed("all/", &pets);
    {
        let mut files = files.lock().unwrap();
        files.insert("all/cat/.hidden.jpg".into(), vec![1]);
        files.insert("all/readme.txt".into(), vec![2]);
        files.insert("all/cat/huge.jpg".into(), vec![3; (20 << 20) + 1]);
        files.insert("other/1.jpg".into(), vec![4]);
    }
    let at = bucket("pics", files, 5);
    let (read, note) = read(at, "/all", archs::PHOTOS, 64 << 20).unwrap();
    assert_eq!(read, pets.iter().cloned().collect());
    let bytes: usize = pets.iter().map(|(_, b)| b.len()).sum();
    let left = (note.skipped, note.left_out, note.side);
    assert_eq!(left, (1, 0, 0), "{note:?}");
    assert_eq!((note.files, note.files_read), (12, 12));
    assert_eq!((note.bytes, note.bytes_read), (bytes as u64, bytes as u64));
}

#[test]
fn a_zip_is_read_in_parts() {
    let pets = pets(40, 200);
    let mut inside = pets.clone();
    // Nobody wants what is between them.
    for (i, at) in [20, 50].into_iter().enumerate() {
        inside.insert(at, (format!("film-{i}.mov"), vec![7; 3 << 20]));
    }
    let zip = zipped(&inside);
    let files = shelf(&[("big.zip", &zip), ("odd.zip", &b"not a zip".to_vec())]);
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    let at = serve(move |got| {
        let said = answer("pics", &files, 100, &got);
        if got.path.contains(".zip") && !got.path.contains('?') {
            assert!(got.headers.contains_key("range"), "{got:?}");
            count.fetch_add(said.body.len() as u64, Ordering::Relaxed);
        }
        said
    });
    let (files, note) = read(at, "big.zip", archs::PHOTOS, 64 << 20).unwrap();
    assert_eq!(files, pets.iter().cloned().collect());
    assert_eq!((note.files, note.files_read), (80, 80));
    let asked = asked.load(Ordering::Relaxed) as usize;
    assert!(asked < zip.len() - (4 << 20), "{asked} of {}", zip.len());
    let why = read(at, "odd.zip", archs::PHOTOS, 64 << 20).unwrap_err();
    assert_eq!(why, "that isn't a ZIP file");
}

#[test]
fn photos_that_are_too_large_together_are_made_smaller() {
    let pets = pets(20, 900);
    let all: usize = pets.iter().map(|(_, b)| b.len()).sum();
    let at = bucket("pics", keyed("", &pets), 1000);
    let side = |b: &[u8]| mimir_arch::media::size(b).unwrap();

    // All of them, with fewer dots.
    let most = all * 6 / 10;
    let (files, note) = read(at, "", archs::PHOTOS, most).unwrap();
    assert_eq!((files.len(), note.left_out), (40, 0), "{note:?}");
    assert_eq!(note.side, 640);
    assert!(files.values().all(|b| side(b) == (640, 640)));

    // No room for all: each folder keeps its share.
    let most = all / 12;
    let (files, note) = read(at, "", archs::PHOTOS, most).unwrap();
    assert_eq!(note.side, 448);
    assert_eq!(files.len() as u64 + note.left_out, 40, "{note:?}");
    assert!(files.values().all(|b| side(b) == (448, 448)));
    let cats = files.keys().filter(|n| n.starts_with("cat/")).count();
    let dogs = files.len() - cats;
    assert!(cats.abs_diff(dogs) <= 1 && cats > 5, "{cats} and {dogs}");
}

#[test]
fn only_the_second_of_a_sound_that_models_hear_is_kept() {
    let mut files = Vec::new();
    for i in 0..6 {
        files.push((format!("yes/{i}.wav"), sound(4)));
        files.push((format!("no/{i}.wav"), sound(4)));
    }
    let at = bucket("pics", keyed("heard/", &files), 1000);
    let (read, note) = read(at, "heard/", archs::SOUNDS, 600_000).unwrap();
    assert_eq!((read.len(), note.left_out), (12, 0), "{note:?}");
    assert!(read.values().all(|b| b.len() == 44 + 32_000));
}

#[test]
fn what_is_wrong_is_said_before_everything_is_read() {
    let small = photo(1, 20);
    let files = shelf(&[
        ("words/a.txt", &small),
        ("one/yes/1.wav", &small),
        ("one/yes/2.wav", &small),
        ("loud/1.wav", &small),
        ("bare/1.jpg", &small),
        ("bare/2.jpg", &small),
        ("gone/a/1.jpg", &small),
    ]);
    let at = serve(move |got| match got.path.contains("/gone/a/") {
        true => Say::status("404 Not Found", "<Error><Code>NoSuchKey</Code></Error>"),
        false => answer("pics", &files, 100, &got),
    });
    let no = |path, kind| read(at, path, kind, 1 << 20).unwrap_err();
    assert_eq!(
        no("words/", archs::PHOTOS),
        "no photos are there; JPG, PNG and GIF files work"
    );
    assert_eq!(no("one/", archs::PHOTOS), no("words/", archs::PHOTOS));
    assert_eq!(
        no("one/", archs::SOUNDS),
        "all sounds are in one folder, \"yes\", so there is nothing to tell apart. Add a folder for each other answer"
    );
    assert_eq!(
        no("loud/", archs::SOUNDS),
        "the folder has no sounds in folders. Put the sounds of each answer in a folder named after it"
    );
    assert_eq!(
        no("bare/", archs::BOXES),
        "there is no .csv file beside the photos"
    );
    assert_eq!(
        no("nowhere/", archs::PHOTOS),
        "nothing is in nowhere/ in the bucket"
    );
    assert_eq!(
        no("gone/", archs::PHOTOS),
        "none of the files could be read"
    );
    // A heap in no folder can be sorted here.
    let (files, _) = read(at, "bare/", archs::PHOTOS, 1 << 20).unwrap();
    assert_eq!(files.len(), 2);
}

#[test]
fn a_storage_that_is_away_for_a_moment_is_asked_again() {
    let pets = pets(3, 40);
    let files = keyed("", &pets);
    let busy = AtomicBool::new(true);
    let at = serve(move |got| {
        if got.path.contains("dog") && busy.swap(false, Ordering::Relaxed) {
            return Say::status("503 Slow Down", "<Error><Code>SlowDown</Code></Error>");
        }
        answer("pics", &files, 100, &got)
    });
    let (read, note) = read(at, "", archs::PHOTOS, 1 << 20).unwrap();
    assert_eq!((read.len(), note.skipped), (6, 0));
}

/// A server and an admin of a team there, who has a bucket connected.
struct Home {
    server: Running,
    db: PgDb,
    team: tables::Team,
    admin: String,
    bucket: Value,
}

impl Home {
    fn new(name: &str, at: SocketAddr) -> Option<Home> {
        let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
            eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
            return None;
        };
        let db = PgDb::connect(&url).unwrap();
        let team = team(&db, name);
        let admin = user(&db, &team.id, &format!("{}@example.com", id()), 3, "");
        let bucket = json!({
            "provider": "other",
            "endpoint": format!("http://{at}"),
            "bucket": "pics",
            "accessKeyId": "key",
            "secretAccessKey": "secret",
        });
        Some(Home {
            server: server(url),
            admin: session(&db, &admin).1,
            db,
            team,
            bucket,
        })
    }

    fn call(&self, who: &str, method: &str, body: &Value) -> (StatusCode, Value) {
        let headers = [("cookie", who), ("user-agent", CHROME)];
        let method = format!("DatasetService/{method}");
        let (status, body) = call(self.server.addr, &method, &body.to_string(), &headers);
        let body = serde_json::from_str(&body).unwrap_or(Value::String(body));
        (status, body)
    }

    fn ok(&self, method: &str, body: Value) -> Value {
        let (status, body) = self.call(&self.admin, method, &body);
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        body
    }

    fn no(&self, who: &str, method: &str, body: Value) -> String {
        let (status, body) = self.call(who, method, &body);
        assert_ne!(status, StatusCode::OK, "{method}: {body}");
        body["message"].as_str().unwrap_or_default().to_owned()
    }

    /// Someone else of the team.
    fn other(&self, role: i32) -> String {
        let email = format!("{}@example.com", id());
        let other = user(&self.db, &self.team.id, &email, role, "");
        session(&self.db, &other).1
    }

    fn fetch(&self, name: &str, path: &str) -> Value {
        json!({"dataset": {
            "name": name, "kind": "DATASET_KIND_PHOTOS", "bucket": self.bucket, "path": path,
        }})
    }

    fn start(&self, name: &str, path: &str) -> String {
        let made = self.ok("FetchExamples", self.fetch(name, path));
        made["fetch"]["id"].as_str().unwrap().to_owned()
    }

    /// How the fetch ended.
    fn ended(&self, id: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let mut got = self.ok("GetFetch", json!({ "id": id }));
            let fetch = got["fetch"].take();
            match fetch["state"].as_str().unwrap() {
                "FETCH_STATE_DONE" | "FETCH_STATE_FAILED" => return fetch,
                _ => assert!(Instant::now() < until, "{fetch}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What a fetch has on the disk, beside its note.
fn fetched(id: &str) -> Vec<String> {
    let dir = Path::new(&test_data()).join("models");
    let names = std::fs::read_dir(dir).unwrap().flatten();
    names
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(id) && n.contains("-fetched-"))
        .collect()
}

#[test]
fn photos_from_storage_become_a_dataset_while_nobody_waits() {
    let files = keyed("pets/", &pets(12, 48));
    for i in 0..5 {
        let (name, body) = (format!("more/bird/{i}.jpg"), photo(5000 + i, 48));
        files.lock().unwrap().insert(name, body);
    }
    let _one = serial();
    let Some(home) = Home::new("Fetch", bucket("pics", files, 7)) else {
        return;
    };
    let id = home.start("  From storage ", "pets");
    let done = home.ended(&id);
    assert_eq!(done["state"], "FETCH_STATE_DONE", "{done}");
    assert_eq!(
        (&done["files"], &done["filesRead"]),
        (&json!("24"), &json!("24"))
    );
    assert_eq!(done["sizeBytes"], done["bytesRead"]);
    assert_eq!(done["upload"], Value::Null, "{done}");
    let made = home.ok("GetDataset", json!({ "id": done["datasetId"] }));
    let made = &made["dataset"];
    assert_eq!(
        (&made["name"], &made["rows"]),
        (&json!("From storage"), &json!("24"))
    );
    assert_eq!(made["labels"], json!(["cat", "dog"]));
    assert!(fetched(&id).is_empty());

    // The last one is found without its name, by whoever started it alone.
    let last = home.ok("GetFetch", json!({}));
    assert_eq!(last["fetch"], done);
    let other = home.other(3);
    let (_, none) = home.call(&other, "GetFetch", &json!({}));
    assert_eq!(none, json!({}));
    let gone = "That isn't being read from storage any more. Start it again.";
    assert_eq!(home.no(&other, "GetFetch", json!({ "id": id })), gone);
    assert_eq!(home.no(&other, "StopFetch", json!({ "id": id })), gone);
    assert_eq!(
        home.no(&home.admin, "GetFetch", json!({"id": "../x"})),
        gone
    );

    // Without a name it is an upload, which goes into a dataset that is there.
    let more = home.ended(&home.start("", "more/"));
    assert_eq!(more["datasetId"], Value::Null, "{more}");
    let add = json!({"id": made["id"], "upload": more["upload"], "newFolders": true});
    let added = home.ok("AddMedia", add.clone());
    assert_eq!(added["dataset"]["rows"], "29", "{added}");
    assert!(!home.no(&home.admin, "AddMedia", add).is_empty());

    // What is wrong is said at once, or by the fetch.
    let no = |req: Value| home.no(&home.admin, "FetchExamples", req);
    let mut table = home.fetch("a table", "pets");
    table["dataset"]["kind"] = json!("DATASET_KIND_TABLE");
    assert!(no(table).starts_with("Photos and sounds are read in the background."));
    let mut nowhere = home.fetch("none", "pets");
    nowhere["dataset"]["bucket"] = Value::Null;
    assert_eq!(no(nowhere), "Say which storage to read from.");
    let empty = home.ended(&home.start("none", "nothing/"));
    assert_eq!(empty["state"], "FETCH_STATE_FAILED");
    assert_eq!(empty["error"], "Nothing is in nothing/ in the bucket.");
    let editor = home.other(2);
    assert_eq!(
        home.no(&editor, "FetchExamples", home.fetch("mine", "pets")),
        "Only admins can connect storage."
    );
}

#[test]
fn a_fetch_can_be_stopped() {
    let files = keyed("", &pets(40, 64));
    let slow = serve(move |got| {
        if got.path.ends_with(".jpg") {
            std::thread::sleep(Duration::from_millis(300));
        }
        answer("pics", &files, 1000, &got)
    });
    let _one = serial();
    let Some(home) = Home::new("Stop a fetch", slow) else {
        return;
    };
    let id = home.start("slow", "");
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let got = home.ok("GetFetch", json!({ "id": id }));
        if got["fetch"]["filesRead"].is_string() {
            break;
        }
        assert!(Instant::now() < until, "{got}");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fetched(&id).len(), 1);
    // One at a time for each person.
    assert_eq!(
        home.no(&home.admin, "FetchExamples", home.fetch("two", "")),
        "You are reading files from storage already. Wait for them, or stop that first."
    );
    home.ok("StopFetch", json!({ "id": id }));
    home.no(&home.admin, "GetFetch", json!({ "id": id }));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(fetched(&id).is_empty());
    let all = home.ok("ListDatasets", json!({}));
    assert!(!all.to_string().contains("slow"), "{all}");
}
