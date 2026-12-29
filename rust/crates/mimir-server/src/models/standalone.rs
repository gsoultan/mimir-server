// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One model packed to run on its own, without the server: a ZIP of the
//! model, the mimir-one program that answers with it, and how to start it.
//! Go's internal/standalone and the api's standalone.go.
//!
//! The program is looked for beside the server's own, where a release puts
//! one for each system (see [`program_file`]), or in the folder
//! `MIMIR_ONE_DIR` names. A pack without one says how to get it.

use std::fmt::Write as _;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use kakarot::{Error, Result};
use kinetio_http::Request;
use mimir_arch::registry::output;
use mimir_arch::Architecture;
use mimir_data::plain::{number_mark, Mark};
use mimir_data::schema::Column;
use mimir_data::text::go_quote;
use mimir_one::{INFO_FILE, WEIGHTS_FILE};
use mimir_store as tables;
use serde_json::{json, Value};

use super::service::{invalid, precondition, Models};
use super::store::weights_path;
use crate::asking::{self, Ready};
use crate::auth::{internal, Principal};
use crate::downloads::reply::{Body, Reply};
use crate::downloads::zip::{self, Archive, Bytes, Item};
use crate::files::aside;
use crate::solutions::excel::gostr::format_g;

/// Names a folder holding builds of mimir-one to pack, besides the server
/// program's own folder.
const ONE_DIR: &str = "MIMIR_ONE_DIR";

/// The program's name, without ".exe" on Windows.
const PROGRAM: &str = "mimir-one";

/// Where the program is built from, when a pack has none.
const SOURCE: &str = "https://github.com/gsoultan/mimir-server";

/// How many columns the question in the README shows.
const SHOWN: usize = 4;

/// Where a pack is to run: an operating system and processor, or a Docker
/// image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub docker: bool,
}

const fn target(id: &'static str, os: &'static str, arch: &'static str) -> Target {
    Target {
        id,
        os,
        arch,
        docker: false,
    }
}

/// Those a pack can be made for. A Docker image runs the Linux program.
pub const TARGETS: [Target; 6] = [
    Target {
        docker: true,
        ..target("docker", "linux", "amd64")
    },
    target("linux-amd64", "linux", "amd64"),
    target("linux-arm64", "linux", "arm64"),
    target("windows-amd64", "windows", "amd64"),
    target("darwin-arm64", "darwin", "arm64"),
    target("darwin-amd64", "darwin", "amd64"),
];

impl Target {
    /// The program's file name in a pack.
    fn exe(&self) -> String {
        exe(PROGRAM.to_owned(), self.os)
    }

    /// Whether it is the system this server runs on.
    fn is_here(&self) -> bool {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            arch => arch,
        };
        (self.os, self.arch) == (os, arch)
    }
}

fn exe(name: String, os: &str) -> String {
    if os == "windows" {
        return name + ".exe";
    }
    name
}

/// The name a build of mimir-one for a system has beside the server's own
/// program, as the release and the container image place it.
pub fn program_file(os: &str, arch: &str) -> String {
    exe(format!("{PROGRAM}_{os}_{arch}"), os)
}

/// The build of mimir-one for `t` in the first of `folders` that has one.
fn find_program(t: &Target, folders: &[PathBuf]) -> Option<PathBuf> {
    let mut names = vec![program_file(t.os, t.arch)];
    if t.is_here() {
        // One built for this machine alone, as cargo names it.
        names.push(t.exe());
    }
    let all = folders
        .iter()
        .flat_map(|f| names.iter().map(move |n| f.join(n)));
    all.into_iter().find(|p| p.is_file())
}

/// Where builds of mimir-one are looked for.
fn folders() -> Vec<PathBuf> {
    let named = std::env::var_os(ONE_DIR).filter(|d| !d.is_empty());
    let beside = std::env::current_exe()
        .and_then(|exe| exe.canonicalize().or(Ok::<_, io::Error>(exe)))
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    named.map(PathBuf::from).into_iter().chain(beside).collect()
}

/// Go's `standaloneRefusal`: why a model of this kind can't run on its own.
/// mimir-one answers as a browser does, without the size limit.
fn refusal(name: &str, kind: Option<&Architecture>) -> Option<String> {
    let Some(a) = kind else {
        return Some(format!(
            "This model's type ({name}) isn't available on this server anymore."
        ));
    };
    let why = match a.answers.as_str() {
        output::WRITTEN | "transcript" | "matches" => {
            "Language, speech and photo-search models run on the server only for now."
        }
        output::OUTLINE => "Models that outline things in photos run on the server only for now.",
        output::DETAILS => "Models that pull details out of text run on the server only for now.",
        _ if a.on_console => {
            return Some(format!(
                "{} models run on the server only for now.",
                a.title
            ));
        }
        _ if a.custom => {
            "Models in your own code run on the workers that have it, not on their own."
        }
        _ => return None,
    };
    Some(why.to_owned())
}

/// What a pack says of itself.
struct Pack<'a> {
    name: &'a str,
    description: &'a str,
    model: mimir_device::Model,
    target: Target,
    /// The mimir-one program is in it.
    program: bool,
    /// The server's release, to build mimir-one from when it isn't.
    version: &'a str,
}

/// Go's `deviceModel`: what mimir-one is told of the model.
fn told(m: &tables::MlModel, ready: Ready) -> mimir_device::Model {
    mimir_device::Model {
        id: ready.id,
        version: ready.weights,
        architecture: m.architecture.clone(),
        input_shape: ready.spec.input_shape,
        labels: ready.spec.labels,
        features: ready.features,
        columns: ready.columns,
        cutoff: Some(ready.cutoff).filter(|c| c.on()),
    }
}

impl Pack<'_> {
    /// The pack's folder: the model's name, made safe for a file name.
    fn folder(&self) -> String {
        let safe: String = self
            .name
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                'a'..='z' | '0'..='9' | '-' | '_' => Some(c),
                ' ' | '.' => Some('-'),
                _ => None,
            })
            .collect();
        if safe.is_empty() {
            return "model".into();
        }
        safe
    }

    /// What mimir-one reads first.
    fn info(&self) -> Result<Vec<u8>> {
        let mut info = json!({"name": self.name, "model": self.model.to_json()});
        if !self.description.is_empty() {
            info["description"] = Value::from(self.description);
        }
        serde_json::to_vec_pretty(&info).map_err(|e| internal("write a pack", e))
    }

    /// The command that builds mimir-one as this server's release has it.
    fn build(&self, root: &str) -> String {
        let v = self.version.trim();
        let tag = match v.chars().next() {
            None => String::new(),
            Some(_) if v == "dev" => String::new(),
            Some('0'..='9') => format!(" --tag v{v}"),
            Some(_) => format!(" --tag {v}"),
        };
        format!("cargo install --locked --root {root} --git {SOURCE}{tag} {PROGRAM}")
    }

    /// Builds an image that answers with the pack's model. With the Linux
    /// program in the pack it copies it; without, it builds it first.
    fn dockerfile(&self) -> String {
        let mut b = String::from(
            "# An image that answers with this model over HTTP on port 8080.\n# Build it here with: docker build -t my-model .\n\n",
        );
        let copy = if self.program {
            "COPY --chmod=755 mimir-one /app/mimir-one\n"
        } else {
            // Alpine's builds need nothing of the system they run on.
            let _ = write!(
                b,
                "FROM rust:1-alpine AS build\nRUN {}\n\n",
                self.build("/out")
            );
            "COPY --from=build /out/bin/mimir-one /app/mimir-one\n"
        };
        b.push_str("FROM gcr.io/distroless/static-debian12:nonroot\n");
        b.push_str(copy);
        b.push_str("COPY model.json model.mim /app/\n");
        b.push_str("USER 65532:65532\nEXPOSE 8080\nENTRYPOINT [\"/app/mimir-one\", \"-dir\", \"/app\", \"-addr\", \":8080\"]\n");
        b
    }

    /// How to run the pack and ask the model.
    fn readme(&self) -> String {
        let mut b = format!("{}, on its own\n\n", self.name);
        b.push_str(
            "This folder holds one model and what runs it without the rest of the server.\n",
        );
        b.push_str(
            "It answers over HTTP. It needs no database and no internet connection, and its\n",
        );
        b.push_str("questions don't reach the server or count in its usage.\n\n");
        b.push_str(&self.start());
        b.push_str("To ask only from apps that know a secret, start it with -token and a secret\n(or set MIMIR_ONE_TOKEN), and send Authorization: Bearer <secret>.\n\n");
        b.push_str("Ask it\n\n");
        b.push_str(&self.ask());
        b.push_str("You get back JSON: \"guesses\" with each label and its chance, or \"value\" for a\nnumber. GET http://localhost:8080/ says what the model reads and answers.\n");
        b
    }

    fn start(&self) -> String {
        let t = &self.target;
        let run = if t.os == "windows" {
            "mimir-one.exe"
        } else {
            "./mimir-one"
        };
        if t.docker {
            let mut b = String::from(
                "Start it\n\n  docker build -t my-model .\n  docker run -p 8080:8080 my-model\n\n",
            );
            if !self.program {
                b.push_str("The first build downloads and builds the program, which takes a few minutes.\n\n");
            }
            return b;
        }
        if !self.program {
            return format!(
                "Get the program first\n\nThis server didn't have the program for {}/{} to put in here. Build it with Rust\n(https://rustup.rs) on a computer of that kind, in this folder:\n\n  {}\n\nand move {} here from the bin folder, or take mimir-one for your system from\n{SOURCE}/releases.\nThen start it:\n\n  {run}\n\n",
                t.os,
                t.arch,
                self.build("."),
                t.exe(),
            );
        }
        let mut b = format!(
            "Start it\n\n  {run}\n\nIt listens on port 8080; add -addr :9000 for another port.\n"
        );
        if t.os == "darwin" {
            b.push_str("On a Mac, if it is blocked as from an unknown developer, run first:\n  xattr -d com.apple.quarantine mimir-one\n");
        }
        b.push('\n');
        b
    }

    fn ask(&self) -> String {
        let columns = &self.model.columns;
        if columns.is_empty() {
            return "  curl -X POST http://localhost:8080/predict -d '{\"input\": [0.1, 0.2, ...]}'\n\nSend the numbers it reads in input, or a photo in \"photo\" or a WAV sound in\n\"sound\", as base64.\n".into();
        }
        let field = |c: &Column| format!("{}: {}", go_quote(&c.name), go_quote(&example(c)));
        let fields: Vec<String> = columns.iter().take(SHOWN).map(field).collect();
        format!(
            "  curl -X POST http://localhost:8080/predict -d '{{\"fields\": {{{}}}}}'\n\nSend each column by name in fields. A photo goes in \"photo\" as base64.\n",
            fields.join(", ")
        )
    }
}

/// A cell to show for a column.
fn example(c: &Column) -> String {
    let first = match c.kind.as_str() {
        "category" | "key" => c.values.first().cloned(),
        "yesno" => Some("yes".into()),
        "number" => {
            let v = format_g(c.fill, 4).to_lowercase();
            // A column written 1.234,5 reads 1.250 as over a thousand.
            let mark = number_mark(&v, false).filter(|_| c.reads == "comma");
            Some(match mark {
                Some((_, Mark::EitherDot)) => v + "0",
                _ => v,
            })
        }
        _ => None,
    };
    first.unwrap_or_else(|| "...".into())
}

/// The model's weights and the program that answers with them, opened.
fn open(weights: &Path, t: &Target) -> io::Result<(File, Option<File>)> {
    let of = |path: &Path| {
        let file = File::open(path)?;
        if file.metadata()?.len() > zip::MOST {
            return Err(io::Error::other(format!("{} is over 4 GB", path.display())));
        }
        Ok(file)
    };
    let program = find_program(t, &folders());
    Ok((of(weights)?, program.map(|p| of(&p)).transpose()?))
}

/// `GET /api/models/{id}/standalone?for=`: the model `id`, packed to run
/// where `for` names. Go's `StandaloneHandler`.
pub async fn download(
    models: &Models,
    req: &Request<'_>,
    p: &Principal,
    id: &str,
) -> Result<Reply> {
    let asked = req.query_param("for").unwrap_or_default();
    let Some(target) = TARGETS.into_iter().find(|t| t.id == asked) else {
        return Err(invalid("Pick where it will run: docker, linux-amd64, linux-arm64, windows-amd64, darwin-arm64 or darwin-amd64."));
    };
    let db = models.db().await?;
    let m = models.get(&db, p, id).await?;
    let kind = asking::kind(&db, &m.architecture).await?;
    if let Some(why) = refusal(&m.architecture, kind.as_ref()) {
        return Err(precondition(&why));
    }
    let Some(kind) = kind else {
        return Err(precondition("This model can't run on its own."));
    };
    let weights = weights_path(&models.data, &m.id);
    let (weights, program) = aside(move || open(&weights, &target))
        .await
        .map_err(|e| internal("pack a model to run on its own", e))?;
    let pack = Pack {
        name: &m.name,
        description: &m.description,
        model: told(&m, Ready::live(&models.data, &m, &kind)),
        target,
        program: program.is_some(),
        version: crate::VERSION,
    };
    let name = format!("{}-{}.zip", pack.folder(), target.id);
    let made = Archive::new(items(&pack, weights, program)?, chrono::Utc::now());
    Ok(Reply::download(
        "application/zip",
        &name,
        Body::Made(Box::new(made)),
    ))
}

/// What goes into the archive, in Go's order.
fn items(pack: &Pack<'_>, weights: File, program: Option<File>) -> Result<Vec<Item>, Error> {
    let folder = pack.folder();
    let plain = |name: &str, bytes: Bytes| Item {
        name: format!("{folder}/{name}"),
        bytes,
        program: false,
    };
    let mut all = vec![
        plain(INFO_FILE, Bytes::Here(pack.info()?)),
        plain(WEIGHTS_FILE, Bytes::File(weights)),
    ];
    if let Some(program) = program {
        all.push(Item {
            program: true,
            ..plain(&pack.target.exe(), Bytes::File(program))
        });
    }
    if pack.target.docker {
        let text = pack.dockerfile().into_bytes();
        all.push(plain("Dockerfile", Bytes::Here(text)));
    }
    all.push(plain("README.txt", Bytes::Here(pack.readme().into_bytes())));
    Ok(all)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn column(name: &str, kind: &str) -> Column {
        Column {
            name: name.into(),
            kind: kind.into(),
            ..Column::default()
        }
    }

    fn pack(target: Target, program: bool) -> Pack<'static> {
        Pack {
            name: "Häuser v1.2 (test)",
            description: "",
            model: mimir_device::Model {
                columns: vec![
                    Column {
                        values: vec!["north \"1\"".into(), "south".into()],
                        ..column("area", "category")
                    },
                    Column {
                        fill: 1.25,
                        reads: "comma".into(),
                        ..column("price", "number")
                    },
                    column("garden", "yesno"),
                    column("notes", "text"),
                    column("more", "text"),
                ],
                ..mimir_device::Model::default()
            },
            target,
            program,
            version: "0.9.0",
        }
    }

    #[test]
    fn a_readme_says_what_go_s_does() {
        let go: Value =
            serde_json::from_str(include_str!("../../testdata/standalone.json")).unwrap();
        for t in TARGETS {
            let mut p = pack(t, true);
            assert_eq!(p.folder(), go["folder"]);
            assert_eq!(p.readme(), go[t.id], "{}", t.id);
            p.model.columns.clear();
            assert_eq!(p.readme(), go[&format!("{} numbers", t.id)], "{}", t.id);
        }
        assert_eq!(pack(TARGETS[0], true).dockerfile(), go["Dockerfile"]);
        let mut c = column("n", "number");
        for (fill, reads, want) in go["numbers"].as_array().unwrap().iter().map(|n| {
            (
                n["fill"].as_f64().unwrap(),
                n["reads"].as_str().unwrap(),
                n["shown"].as_str().unwrap(),
            )
        }) {
            (c.fill, c.reads) = (fill, reads.into());
            assert_eq!(example(&c), want, "{fill} {reads}");
        }
    }

    #[test]
    fn a_pack_without_the_program_says_how_to_get_it() {
        let d = pack(TARGETS[0], false);
        assert!(d.dockerfile().contains(
            "FROM rust:1-alpine AS build\nRUN cargo install --locked --root /out --git https://github.com/gsoultan/mimir-server --tag v0.9.0 mimir-one\n\nFROM gcr.io"
        ));
        assert!(d
            .dockerfile()
            .contains("COPY --from=build /out/bin/mimir-one"));
        assert!(d.readme().contains("which takes a few minutes"));
        let mut w = pack(TARGETS[3], false);
        w.version = "dev";
        let text = w.readme();
        assert!(text.contains("the program for windows/amd64"));
        assert!(text.contains("--git https://github.com/gsoultan/mimir-server mimir-one\n"));
        assert!(text.contains("move mimir-one.exe here"));
        assert!(text.contains("\n  mimir-one.exe\n"));
    }

    #[test]
    fn programs_are_found_by_system() {
        let at = std::env::temp_dir().join(format!("mimir-one-{}", uuid::Uuid::new_v4()));
        let (first, second) = (at.join("first"), at.join("second"));
        std::fs::create_dir_all(first.join("mimir-one_linux_arm64")).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let folders = [first.clone(), second.clone()];
        let of = |id: &str| {
            let t = TARGETS.iter().find(|t| t.id == id).unwrap();
            find_program(t, &folders)
        };
        assert_eq!(of("windows-amd64"), None);
        for name in ["mimir-one_windows_amd64.exe", "mimir-one_linux_arm64"] {
            std::fs::write(second.join(name), "x").unwrap();
        }
        assert_eq!(
            of("windows-amd64"),
            Some(second.join("mimir-one_windows_amd64.exe"))
        );
        // A folder by that name isn't a program.
        assert_eq!(
            of("linux-arm64"),
            Some(second.join("mimir-one_linux_arm64"))
        );
        let here = TARGETS.iter().rev().find(|t| t.is_here());
        if let Some(t) = here {
            let own = first.join(t.exe());
            std::fs::write(&own, "x").unwrap();
            assert_eq!(find_program(t, &folders[..1]), Some(own));
        }
        std::fs::remove_dir_all(at).unwrap();
    }

    #[test]
    fn some_kinds_stay_on_the_server() {
        let why = |name: &str| refusal(name, mimir_arch::lookup(name));
        assert_eq!(why("mnist-cnn"), None);
        assert_eq!(why("table-forest"), None);
        assert_eq!(why("mim"), None);
        for name in ["language-model", "speech-to-text", "photo-search"] {
            assert!(why(name).unwrap().starts_with("Language, speech and photo"));
        }
        assert_eq!(
            why("gone").unwrap(),
            "This model's type (gone) isn't available on this server anymore."
        );
    }
}
