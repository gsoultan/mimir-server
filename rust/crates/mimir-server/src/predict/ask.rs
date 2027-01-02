// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `Predict`: one question to one model. A table model that is loaded answers
//! without a word to the database, on the caller's core but for the model
//! itself.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use kakarot::{Code, Ctx, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_arch::answer::{of_pieces, Found};
use mimir_arch::ask::{encode, Files};
use mimir_arch::media::{floats, pieces};
use mimir_arch::registry::output;
use mimir_data::gofmt::duration;
use mimir_os::cpus;
use mimir_runtime::{Answer, Cancel};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::media::unpacked;
use super::places::Places;
use super::Asks;
use crate::asking::{reason, Fault, Ready, Shelved, Stopping, MAX_TOP_K};
use crate::auth::{internal, rate_limited, Principal};
use crate::log;
use crate::models::service::{caller, invalid, precondition};
use crate::quality::answers::{self, kept_fields};
use crate::quality::looks;
use crate::workers;

/// What kinds answer that `Predict` leaves to other calls.
pub(super) const TRANSCRIPT: &str = "transcript";
pub(super) const MATCHES: &str = "matches";
pub(super) const EMBEDDINGS: &str = "embeddings";
pub(super) const RELEVANCE: &str = "relevance";

/// How many guesses are listed when nobody says.
const USUAL_TOP_K: usize = 3;

/// The photo and the sound sent with a question.
#[derive(Debug)]
struct Media {
    photo: Vec<u8>,
    sound: Vec<u8>,
}

/// What was asked, but for the numbers of one sent as numbers.
#[derive(Clone, Debug, Default)]
pub(super) struct Question {
    pub fields: HashMap<String, String>,
    media: Option<Arc<Media>>,
    /// Whether it was sent as the numbers themselves.
    pub numbers: bool,
}

/// What is told of a photo or sound that was asked about.
pub(super) type Looks = Vec<(&'static str, f64)>;

impl Question {
    /// The question of `fields` alone.
    pub fn of_fields(fields: HashMap<String, String>) -> Question {
        Question {
            fields,
            ..Question::default()
        }
    }

    /// The question of a request, whose parts it takes, and its numbers.
    fn taken(req: &mut pb::PredictRequest) -> (Question, Vec<f32>) {
        let input = req.input.take().unwrap_or_default().values;
        let (photo, sound) = (
            std::mem::take(&mut req.photo),
            std::mem::take(&mut req.sound),
        );
        let media = !photo.is_empty() || !sound.is_empty();
        let q = Question {
            fields: std::mem::take(&mut req.fields),
            media: media.then(|| Arc::new(Media { photo, sound })),
            numbers: !input.is_empty(),
        };
        (q, input)
    }

    /// The numbers model m reads this question as, the same way its
    /// examples were; or why it can't. Photos and sounds are read aside,
    /// for they are work.
    pub async fn read(&self, m: &Ready) -> Result<Vec<f32>, String> {
        let done = match &self.media {
            None => {
                let none = Files::default();
                encode(&m.kind, &m.columns, &m.features, &self.fields, none)
            }
            Some(media) => {
                let (media, fields) = (media.clone(), self.fields.clone());
                let (kind, columns) = (m.kind.clone(), m.columns.clone());
                let (features, shown) = (m.features.clone(), m.shown);
                let side = m.spec.input_shape.last().copied();
                unpacked(
                    media,
                    |m| &m.photo,
                    move |media| {
                        let sent = Files {
                            photo: &media.photo,
                            sound: &media.sound,
                            shown,
                            side,
                        };
                        encode(&kind, &columns, &features, &fields, sent)
                    },
                )
                .await
            }
        };
        done.map_err(|e| reason(&e))
    }
}

/// The model of a row; its type may be gone from this server.
pub(super) fn ready(s: &Shelved) -> Result<&Rc<Ready>> {
    s.ready.as_ref().ok_or_else(|| {
        precondition(&format!(
            "This model's type ({}) isn't available on this server anymore.",
            s.row.architecture
        ))
    })
}

/// Which call to use for a kind of model `Predict` doesn't ask.
fn elsewhere(m: &Ready) -> Option<String> {
    let how = match m.kind.answers.as_str() {
        output::WRITTEN => "is a language model: send it a prompt to continue with Generate.",
        TRANSCRIPT => "writes down speech: send it a recording with Transcribe.",
        MATCHES => "matches photos and words: send them with MatchPhotos.",
        EMBEDDINGS => {
            "finds passages in documents: choose it for a collection, or send texts to /v1/embeddings."
        }
        RELEVANCE => {
            "puts passages in order: choose it for a collection, or send them to /v1/rerank."
        }
        _ => return None,
    };
    Some(format!("{} {how}", m.name))
}

/// How many guesses to list, of the number asked for.
fn top_k(m: &Ready, asked: i32) -> Result<usize> {
    let items = usize::try_from(m.kind.items).unwrap_or(0);
    match usize::try_from(asked) {
        Ok(0) if m.kind.answers == output::RANKED && items > 0 => Ok(items.min(MAX_TOP_K)),
        Ok(0) => Ok(USUAL_TOP_K),
        Ok(k) if k <= MAX_TOP_K => Ok(k),
        _ => Err(invalid(&format!(
            "top_k must be between 1 and {MAX_TOP_K}."
        ))),
    }
}

/// How many numbers a shape holds.
pub(super) fn size(shape: &[usize]) -> usize {
    shape.iter().fold(1, |n, d| n.saturating_mul(*d))
}

/// A shape as Go prints a list.
fn shape_text(shape: &[usize]) -> String {
    let dims: Vec<String> = shape.iter().map(ToString::to_string).collect();
    format!("[{}]", dims.join(" "))
}

/// A list of numbers as the API sends one.
fn tensor(values: Vec<f32>) -> pb::Tensor {
    pb::Tensor {
        shape: vec![i64::try_from(values.len()).unwrap_or(i64::MAX)],
        values,
    }
}

/// How long ago that was, for `duration_micros`.
pub(super) fn micros(start: Instant) -> i64 {
    i64::try_from(start.elapsed().as_micros()).unwrap_or(i64::MAX)
}

fn too_late(most: Duration) -> Error {
    let msg = format!(
        "The prediction took longer than {} and was stopped.",
        duration(most)
    );
    Error::new(Code::TIMEOUT, msg)
}

fn unavailable(msg: String) -> Error {
    Error::new(Code::UNAVAILABLE, msg)
}

pub(super) fn low_memory() -> Error {
    unavailable("The server is low on memory right now and isn't loading more models. Models already loaded keep answering; try this one again in a minute.".to_owned())
}

/// How the answer for a model begins that doesn't fit in the memory the
/// server may give it.
pub(crate) const TOO_BIG: &str = "This model needs more memory than the server may give it";

pub(super) fn too_big(e: &mimir_runtime::Error) -> Error {
    Error::new(rate_limited(), format!("{TOO_BIG}: {e}"))
}

/// Whether the answer didn't come in time.
pub(super) fn late(f: &Fault) -> bool {
    match f {
        Fault::TimedOut => true,
        Fault::Model(e) => e.is_cancelled(),
        _ => false,
    }
}

/// What a live answer says, to compare with a shadow one.
#[derive(Clone, Debug, Default)]
pub(super) struct Said {
    pub label: String,
    pub value: f64,
    pub confidence: f64,
}

impl Said {
    /// What an answer says first; `None` for an empty one.
    pub fn of(m: &Ready, a: &Answer) -> Option<Said> {
        if number(m) {
            let value = f64::from(*a.output.first()?);
            return Some(Said {
                value,
                ..Said::default()
            });
        }
        let g = a
            .top_with(&m.spec.labels, 1, &m.cutoff)
            .into_iter()
            .next()?;
        Some(Said {
            label: g.label,
            confidence: f64::from(g.probability),
            ..Said::default()
        })
    }
}

/// Whether the model answers with one number or several.
pub(super) fn number(m: &Ready) -> bool {
    matches!(m.kind.answers.as_str(), output::NUMBER | output::SEVERAL)
}

impl Asks {
    pub(crate) async fn predict(
        self: &Rc<Self>,
        ctx: Ctx,
        mut req: pb::PredictRequest,
    ) -> Result<pb::PredictResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let shelved = self.model(&db, p, &req.model_id).await?;
        let m = ready(&shelved)?;
        if let Some(how) = elsewhere(m) {
            return Err(invalid(&how));
        }
        if m.kind.answers == output::DETAILS {
            return Box::pin(self.pull_details(&ctx, &db, p, m, req.fields)).await;
        }
        let top_k = top_k(m, req.top_k)?;
        let start = Instant::now();
        let (q, input) = Question::taken(&mut req);
        if m.piece > 0 && q.media.as_ref().is_some_and(|s| !s.photo.is_empty()) {
            self.admit(&ctx, &db, p).await?;
            return Box::pin(self.closely(&db, m, q, top_k, start)).await;
        }
        // Unpacking a photo or a sound is work, so whoever is over a limit
        // is told before it.
        let media = q.media.is_some();
        if media {
            self.admit(&ctx, &db, p).await?;
        }
        let input = self.read_live(m, &q, input).await?;
        if !media {
            self.admit(&ctx, &db, p).await?;
        }
        // A question a known answer matches gets it, and the model isn't
        // asked: not the live version, nor one on trial.
        if !q.numbers {
            if let Some(res) = self.known_answer(&db, m, &q.fields, start).await {
                return Ok(res);
            }
        }
        // A version on trial answers its share of the questions; the rest,
        // and every question of a shadow trial, get the live version's
        // answer.
        let row = &shelved.row;
        let sent = q.numbers.then_some(input.as_slice());
        let (asked, input) = match self.trial_ask(&db, row, m, &q, sent).await {
            Some(theirs) => theirs,
            None => (m.clone(), input),
        };
        let copy = self.shadow_copy(row, &q, &input);
        let looks = match q.media {
            Some(_) => looks::kept(&asked.kind, &input),
            None => Vec::new(),
        };
        let a = self.answer(&db, &asked, input).await?;
        let q = (q, looks);
        Ok(self.reply(m, &asked, a, top_k, q, start, |id, said| {
            if let Some(copy) = copy {
                self.shadow(&shelved, copy, said, id);
            }
        }))
    }

    /// Answers a photo the way a model that looks closely does: cut into
    /// pieces, each answered, the photo's answer theirs together, with the
    /// pieces that show a thing as boxes. The live version answers all of
    /// it, as a trial compares answers to whole questions.
    async fn closely(
        &self,
        db: &AsyncPgDb,
        m: &Ready,
        q: Question,
        top_k: usize,
        start: Instant,
    ) -> Result<pb::PredictResponse> {
        let Some(media) = q.media.clone() else {
            return Err(invalid("This model looks at a photo. Send one."));
        };
        let piece = m.piece;
        // Held until the last piece is answered, as the photo is.
        let Ok(_place) = timeout(self.engine().timeout(), CLOSELY.take()).await else {
            return Err(unavailable(LOOKING.to_owned()));
        };
        let cut = unpacked(media, |s| &s.photo, move |s| pieces(&s.photo, piece)).await;
        let cut =
            cut.map_err(|e| invalid(&format!("That photo can't be looked at closely: {}.", e.0)))?;
        // Each becomes numbers, four times its bytes, when its turn comes.
        let inputs = (0..cut.len()).map(|i| floats(&cut.piece(i)));
        let most = self.engine().timeout()
            * u32::try_from(cut.len().div_ceil(CLOSELY_AT_ONCE)).unwrap_or(u32::MAX);
        let most = most.min(CLOSELY_MOST);
        let stop = Stopping(Cancel::until(Instant::now() + most));
        let answers = match self.engine().answer_parts(m, inputs, &stop.0).await {
            Ok(answers) => answers,
            Err(f) if late(&f) => return Err(too_late(most)),
            Err(f) => return Err(Box::pin(self.refusal(db, m, f)).await),
        };
        let chances: Vec<Vec<f32>> = answers.into_iter().map(|a| a.probability).collect();
        let labels = &m.spec.labels;
        let (photo, found) = of_pieces(&chances, &cut.places, (cut.width, cut.height), labels);
        let a = Answer {
            output: photo.clone(),
            probability: photo,
        };
        let q = (q, Vec::new());
        let mut res = self.reply(m, m, a, top_k, q, start, |_, _| {});
        res.boxes = found.into_iter().map(boxed).collect();
        res.duration_micros = micros(start);
        Ok(res)
    }

    /// The numbers the live version reads.
    async fn read_live(&self, m: &Ready, q: &Question, sent: Vec<f32>) -> Result<Vec<f32>> {
        // A model with columns reads a question with none filled in as
        // every column empty, as a forecast of a single series is asked.
        let asked = !q.fields.is_empty() || !m.columns.is_empty() || q.media.is_some();
        let input = if !q.numbers && asked {
            q.read(m).await.map_err(|why| invalid(&why))?
        } else {
            sent
        };
        let want = size(&m.spec.input_shape);
        if input.len() != want {
            let shape = shape_text(&m.spec.input_shape);
            let got = input.len();
            return Err(invalid(&format!(
                "Send {want} numbers (shape {shape}); got {got}."
            )));
        }
        Ok(input)
    }

    /// Counts one more prediction of the caller, unless they are over a limit.
    pub(super) async fn admit(&self, ctx: &Ctx, db: &AsyncPgDb, p: &Principal) -> Result<()> {
        let done = self.meter.admit(db, p).await;
        done.map_err(|denied| denied.answer(ctx))
    }

    /// Asks a model once, within the server's time.
    async fn answer(&self, db: &AsyncPgDb, m: &Ready, input: Vec<f32>) -> Result<Answer> {
        let timeout = self.engine().timeout();
        match self
            .engine()
            .answer(m, input, Instant::now() + timeout)
            .await
        {
            Ok(a) => Ok(a),
            Err(f) if late(&f) => Err(too_late(timeout)),
            Err(f) => Err(Box::pin(self.refusal(db, m, f)).await),
        }
    }

    /// Why a model gave no answer, as the caller reads it: the errors of
    /// Go's `run`.
    pub(super) async fn refusal(&self, db: &AsyncPgDb, m: &Ready, f: Fault) -> Error {
        match f {
            Fault::Nobody => self.nobody(db, m).await,
            Fault::TimedOut => Error::new(Code::TIMEOUT, "context deadline exceeded"),
            Fault::Worker { name, error } => {
                log::warn(
                    "predict: worker failed",
                    &[
                        ("worker", name.into()),
                        ("model_id", (&m.id).into()),
                        ("error", error.to_string().into()),
                    ],
                );
                use mimir_cluster::Error as E;
                match error {
                    E::Failed(_) | E::LinkLost | E::LowMemory(_) => {
                        unavailable(format!("The worker couldn't answer: {error}"))
                    }
                    e => internal("predict", e),
                }
            }
            Fault::Model(e) if e.is_bad_input() => invalid(&e.to_string()),
            Fault::Model(e) if e.is_too_big() => too_big(&e),
            Fault::Model(e) => match e.root() {
                mimir_runtime::Error::LowMemory(_) => low_memory(),
                _ => internal("predict", e),
            },
        }
    }

    /// Why nothing runs this model now.
    async fn nobody(&self, db: &AsyncPgDb, m: &Ready) -> Error {
        if !m.pinned() {
            return unavailable(if m.kind.custom {
                format!("No worker that runs {} is connected right now. Start one with its code, or check Settings → Workers.", m.kind.name)
            } else {
                "No worker is connected that can run this model. Check Settings → Workers."
                    .to_owned()
            });
        }
        let name = match workers::store::get(db, &m.worker_id).await {
            Ok(Some(w)) => w.name,
            _ => "a worker that was removed".to_owned(),
        };
        let pool = self.engine().pool();
        if pool.is_some_and(|p| p.training_only(&m.worker_id)) {
            return precondition(&format!("This model is set to run on {name}, which only teaches models. Change where the model runs on its page."));
        }
        unavailable(format!("This model runs on {name}, which is offline or full right now. Wait for it, or change where the model runs on its page."))
    }

    /// The answer as the API sends it, kept for feedback when it is of a
    /// kind that can be right or wrong; `kept` hears its id and what it
    /// says.
    #[allow(clippy::too_many_arguments)]
    fn reply(
        &self,
        live: &Ready,
        asked: &Ready,
        a: Answer,
        top_k: usize,
        (q, looks): (Question, Looks),
        start: Instant,
        kept: impl FnOnce(String, Said),
    ) -> pb::PredictResponse {
        let labels = &asked.spec.labels;
        let mut res = pb::PredictResponse {
            duration_micros: micros(start),
            ..pb::PredictResponse::default()
        };
        let said = match live.kind.answers.as_str() {
            output::OUTLINE => {
                res.outline = Some(outline(&a.output, labels));
                return res;
            }
            output::BOXES => {
                res.boxes = boxes(&a.output, labels);
                res.output = Some(tensor(a.output));
                return res;
            }
            output::NUMBER | output::SEVERAL => {
                res.number = true;
                res.value = a.output.first().map_or(0.0, |v| f64::from(*v));
                if live.kind.answers == output::SEVERAL {
                    res.values = named(&a.output, labels);
                }
                Some(Said {
                    value: res.value,
                    ..Said::default()
                })
            }
            _ => {
                let top = a.top_with(labels, top_k, &asked.cutoff);
                res.guesses = top
                    .into_iter()
                    .map(|g| pb::Guess {
                        label: g.label,
                        probability: g.probability,
                    })
                    .collect();
                res.guesses.first().map(|g| Said {
                    label: g.label.clone(),
                    confidence: f64::from(g.probability),
                    ..Said::default()
                })
            }
        };
        res.output = Some(tensor(a.output));
        res.probabilities = Some(tensor(a.probability));
        if let Some(said) = said {
            let fields = kept_fields(q.fields);
            if let Some(id) = self.keep(live, asked, &said, fields, looks) {
                res.prediction_id.clone_from(&id);
                kept(id, said);
            }
        }
        res
    }

    /// Keeps an answer for feedback; `None` when too many wait already.
    pub(super) fn keep(
        &self,
        live: &Ready,
        asked: &Ready,
        said: &Said,
        fields: BTreeMap<String, String>,
        looks: Looks,
    ) -> Option<String> {
        self.answers.keep(answers::Answer {
            model_id: live.id.clone(),
            version_id: asked.version_id.clone(),
            time: Utc::now(),
            label: said.label.clone(),
            value: said.value,
            confidence: said.confidence,
            fields,
            looks,
            ..answers::Answer::default()
        })
    }
}

/// Several numbers, each with the label it answers.
fn named(values: &[f32], labels: &[String]) -> Vec<pb::NamedValue> {
    let pairs = labels.iter().zip(values);
    pairs
        .map(|(l, v)| pb::NamedValue {
            label: l.clone(),
            value: f64::from(*v),
        })
        .collect()
}

/// How many pieces of a photo looked at closely count as one question when
/// the time it may take is counted, and the most it may take.
const CLOSELY_AT_ONCE: usize = 256;
const CLOSELY_MOST: Duration = Duration::from_secs(10 * 60);

/// How many photos are looked at closely at once: one for each CPU. Up to 35 MB
/// of each stay in memory for as long as its pieces are asked about.
static CLOSELY: LazyLock<Places> = LazyLock::new(|| Places::new(cpus::count()));

/// For whoever waited for one of these places as long as an answer may take.
const LOOKING: &str = "The server is busy looking at other photos closely. Try again in a minute.";

/// A thing found, as the answer says it.
fn boxed(f: Found) -> pb::Box {
    pb::Box {
        label: f.label,
        score: f.score,
        left: f.left,
        top: f.top,
        width: f.width,
        height: f.height,
    }
}

/// The things found in a photo, surest first.
fn boxes(out: &[f32], labels: &[String]) -> Vec<pb::Box> {
    mimir_runtime::found(out, labels)
        .into_iter()
        .map(boxed)
        .collect()
}

/// What outlining a photo found: a label's number for each dot, and how much
/// of the photo each covers.
fn outline(out: &[f32], labels: &[String]) -> pb::Outline {
    let side = i32::try_from(out.len().isqrt()).unwrap_or(0);
    // Label numbers are small whole numbers, 0 for none.
    let classes: Vec<u8> = out.iter().map(|v| *v as u8).collect();
    let mut counts = vec![0u32; labels.len()];
    for c in &classes {
        let at = usize::from(*c).checked_sub(1);
        if let Some(n) = at.and_then(|i| counts.get_mut(i)) {
            *n = n.saturating_add(1);
        }
    }
    let all = classes.len().max(1) as f64;
    let shares = labels.iter().zip(counts);
    pb::Outline {
        width: side,
        height: side,
        shares: shares
            .map(|(l, n)| pb::NamedValue {
                label: l.clone(),
                value: f64::from(n) / all,
            })
            .collect(),
        classes,
    }
}
