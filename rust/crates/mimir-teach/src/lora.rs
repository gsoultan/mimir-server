// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Fine-tuning a language model with LoRA: small trainable pairs next to
//! its attention projections learn, and its own weights stay as they are,
//! quantized or not.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use ferrostat::llm::{LoraConfig, Pretrained, Score};
use ferrostat::map::Map;
use ferrostat::nn::optim::{schedule, Optimizer};
use mimir_arch::Watch;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::MIN_ROWS;

use crate::error::{too_big, Error, Result};
use crate::report::{Epoch, TextReport, Written};
use crate::writing::{Example, Message, Writing};

/// The most tokens of one example a fine-tune learns from; the rest of a
/// longer one is left out.
pub const MAX_EXAMPLE_TOKENS: usize = 512;

/// A fresh fine-tune's pairs: rank 8 on the attention projections, scaled
/// by 16/8, PEFT's usual start.
const RANK: usize = 8;
const ALPHA: f64 = 16.0;
const SEED: u64 = 42;

/// Starts the name of a fine-tune's checkpoint, which ends with the epoch
/// it finished.
const CHECKPOINT_PREFIX: &str = "lora-epoch-";

/// The tokens of an example, and which of them the fine-tune learns to
/// write.
pub type Lesson = (Vec<u32>, Vec<bool>);

/// How the language model being fine-tuned spells what it reads, which the
/// crate that runs language models knows.
pub trait Words {
    /// The most tokens it reads and writes at once.
    fn context(&self) -> usize;
    /// A chat in the model's own format; the assistant's answers are
    /// learned.
    fn chat(&self, messages: &[Message]) -> Result<Lesson>;
    /// A prompt, its completion and the end-of-text token; the completion
    /// is learned, or without one the whole prompt.
    fn completion(&self, prompt: &str, completion: &str) -> Result<Lesson>;
}

/// The language model to fine-tune and what earlier runs did.
#[derive(Clone, Copy)]
pub struct Base<'a> {
    /// The model's file.
    pub model: &'a Map,
    /// The fine-tune to go on from, an adapter file.
    pub adapter: Option<&'a [u8]>,
    /// The epochs done before this attempt.
    pub history: &'a [Epoch],
    /// Where the pairs are saved after every epoch and picked up from.
    /// None for no checkpoints.
    pub checkpoints: Option<&'a Path>,
}

/// How to fine-tune.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub epochs: usize,
    pub batch: usize,
    pub learning_rate: f64,
    /// The share of the examples kept aside to score on.
    pub hold_out: f64,
}

/// Is told how far a fine-tune is: this many epochs done and, of the next,
/// this many of its steps, with every epoch so far. It is called after
/// each step.
pub type Told<'a> = &'a mut dyn FnMut(usize, usize, usize, &[Epoch]);

/// Fine-tunes a language model on writing: small trainable pairs next to its
/// attention projections learn, and its own weights stay as they are,
/// quantized or not. The file it makes holds the pairs alone, as an adapter of
/// the base. A run goes on from the base's adapter, when it has one, and from
/// the last checkpoint, when there is one.
pub fn fine_tune(
    base: &Base<'_>,
    words: &dyn Words,
    writing: &Writing,
    settings: &Settings,
    told: Told<'_>,
    watch: &dyn Watch,
) -> Result<Written> {
    let lessons = lessons(words, writing)?;
    // Some examples are kept aside to score on, when there are enough.
    let order = Rand::new(Pcg::new(SEED, 0)).perm(lessons.len());
    let held = if lessons.len() >= MIN_ROWS && settings.hold_out > 0.0 {
        let n = (lessons.len() as f64 * settings.hold_out).round() as usize;
        n.clamp(1, lessons.len() - 1)
    } else {
        0
    };
    let (test, train) = order.split_at(held);
    let mut run = Run {
        model: open(base.model)?,
        lessons: &lessons,
        watch,
    };
    let (adapter, start) = match base.checkpoints.and_then(last_checkpoint) {
        Some((b, epoch)) if epoch <= settings.epochs => (Some(b), epoch),
        _ => (base.adapter.map(<[u8]>::to_vec), 0),
    };
    let mut history = base.history.to_vec();
    history.truncate(start);
    match adapter {
        Some(b) => run.go_on_from(&b)?,
        None => run.model.add_lora(LoraConfig {
            rank: RANK,
            alpha: ALPHA,
            seed: SEED,
            ..LoraConfig::default()
        })?,
    }
    let tokens: usize = lessons.iter().map(|(ids, _)| ids.len()).sum();
    let longest = lessons.iter().map(|(ids, _)| ids.len()).max().unwrap_or(0);
    let most = |(_, learn): &Lesson| learn.iter().skip(1).filter(|l| **l).count();
    let learned = lessons.iter().map(most).max().unwrap_or(0);
    // Each token of the examples is held as its id and whether it is learned.
    let room = watch.budget().map(|b| b.saturating_sub(tokens * 5));
    fit(&mut run.model, (longest, learned), room)?;
    let batch = settings.batch.max(1);
    let steps = train.len().div_ceil(batch);
    told(history.len(), 0, steps, &history);
    // How it does on the examples kept aside before this run, to set
    // against how it does after. A run picked up from a checkpoint has
    // learned some already, so it has no before.
    let before = if start == 0 && !test.is_empty() {
        Some(run.score(test)?)
    } else {
        None
    };
    let mut opt = Optimizer::adamw(settings.learning_rate).weight_decay(0.0);
    let mut train = train.to_vec();
    let mut last = None;
    for epoch in start + 1..=settings.epochs {
        let began = Instant::now();
        let lr = settings.learning_rate;
        opt.set_lr(schedule::cosine(lr, lr / 20.0, settings.epochs, epoch));
        Rand::new(Pcg::new(SEED, epoch as u64)).shuffle(&mut train);
        let mut sum = 0.0;
        for (step, part) in train.chunks(batch).enumerate() {
            sum += run.step(&mut opt, part)?;
            told(epoch - 1, step + 1, steps, &history);
        }
        // Scored on the examples kept aside or, with none, on those it
        // learned from; the report says which.
        let scored = run.score(if test.is_empty() { &train } else { test })?;
        history.push(Epoch {
            epoch,
            loss: sum / steps.max(1) as f64,
            accuracy: share(&scored),
            val_loss: if test.is_empty() { 0.0 } else { scored.loss },
            millis: i64::try_from(began.elapsed().as_millis()).unwrap_or(i64::MAX),
        });
        last = Some(scored);
        if let Some(dir) = base.checkpoints {
            checkpoint(&run.model, dir, epoch)?;
        }
        told(epoch, 0, steps, &history);
    }
    let last = match last {
        Some(s) => s,
        // Every epoch was done before; scored as it stands.
        None => run.score(if test.is_empty() { &train } else { test })?,
    };
    let sha = mim::Sha256::digest(base.model.bytes());
    let file = adapter_file(&run.model, &hex(&sha))?;
    let mut report = text_report(&last, before.as_ref(), test.len(), train.len());
    report.size_bytes = i64::try_from(file.len()).unwrap_or(i64::MAX);
    Ok(Written {
        file,
        history,
        report,
    })
}

/// Has the model keep less of a step when one example of so many tokens, so
/// many of them learned, would need more than room bytes, by working each
/// block out again on the way back; fails with
/// [`TOO_BIG`](crate::error::TOO_BIG) when even that needs more. What a step
/// needs is reckoned from the model's shape: each block keeps about ten
/// numbers of its width, three of its hidden width and one for each head and
/// token of each token, and the logits and their gradients two of the
/// vocabulary's for each token that is learned, as the others have none.
fn fit(
    model: &mut Pretrained,
    (tokens, learned): (usize, usize),
    room: Option<usize>,
) -> Result<()> {
    let Some(room) = room else {
        return Ok(());
    };
    let c = model.config();
    let n = tokens as f64;
    let width = (c.embed as f64).max((c.heads * c.head_dim) as f64);
    let block = 4.0 * n * (10.0 * width + 3.0 * c.hidden as f64 + c.heads as f64 * n);
    let logits = 8.0 * learned as f64 * c.vocab as f64;
    let room = room as f64;
    if c.layers as f64 * block + logits <= room {
        return Ok(());
    }
    // Only the input of each block is kept.
    let kept = c.layers as f64 * 4.0 * n * c.embed as f64;
    if kept + block + logits > room {
        return Err(too_big());
    }
    model.set_recompute(true);
    Ok(())
}

/// The tokens of each example as the model reads them, cut to what it
/// learns from, with which it learns. An example with nothing to learn
/// within the cut is left out.
fn lessons(words: &dyn Words, writing: &Writing) -> Result<Vec<Lesson>> {
    let limit = words.context().min(MAX_EXAMPLE_TOKENS);
    let mut out = Vec::with_capacity(writing.examples.len());
    for e in &writing.examples {
        let (mut ids, mut learn) = match e {
            Example::Chat(messages) => words.chat(messages)?,
            Example::Completion { prompt, completion } => words.completion(prompt, completion)?,
            Example::Passage(text) => words.completion(text, "")?,
        };
        ids.truncate(limit);
        learn.truncate(limit);
        // A long text is cut to its first tokens: only those are held.
        ids.shrink_to_fit();
        learn.shrink_to_fit();
        if ids.len() >= 2 && learn.len() == ids.len() && learn.iter().skip(1).any(|&l| l) {
            out.push((ids, learn));
        }
    }
    if out.is_empty() {
        return Err(Error::Table(format!(
            "no example has anything to learn within its first {limit} word pieces"
        )));
    }
    Ok(out)
}

/// The model of a file, ready to take pairs.
fn open(file: &Map) -> Result<Pretrained> {
    if let Err(e) = mim::File::parse(file.bytes()) {
        return Err(Error::Weights(e.to_string()));
    }
    Pretrained::from_map(file.clone())
        .map_err(|e| Error::Table(format!("this language model can't be fine-tuned: {e}")))
}

/// A fine-tune as it runs: the model and the examples it learns from.
struct Run<'a> {
    model: Pretrained,
    lessons: &'a [Lesson],
    watch: &'a dyn Watch,
}

impl<'a> Run<'a> {
    /// Puts the pairs of an adapter file on the model.
    fn go_on_from(&mut self, adapter: &[u8]) -> Result<()> {
        let bad =
            |e: &dyn std::fmt::Display| Error::Weights(format!("the fine-tune to continue: {e}"));
        if let Err(e) = mim::File::parse(adapter) {
            return Err(bad(&e));
        }
        let file = Scratch::new();
        fs::write(&file.0, adapter)?;
        self.model.load_adapter(&file.0).map_err(|e| bad(&e))
    }

    /// One step on the examples of a batch. Each example's loss is worked
    /// out alone and their gradients add up, so a step needs the memory of
    /// one example, not of the batch: a language model's logits are large.
    /// Returns the mean loss of the examples.
    fn step(&mut self, opt: &mut Optimizer, part: &[usize]) -> Result<f64> {
        let mut sum = 0.0;
        for &i in part {
            mimir_arch::learner::go_on(self.watch)?;
            let (ids, learn) = self.lesson(i)?;
            sum += self.model.backward(&[ids], &[learn])?;
        }
        let n = part.len().max(1) as f64;
        // Each example counts for a share of the step.
        opt.set_grad_scale(n);
        let pairs = self.model.adapters_mut();
        opt.step(pairs)?;
        pairs.zero_grad();
        Ok(sum / n)
    }

    fn lesson(&self, i: usize) -> Result<&'a Lesson> {
        let lessons: &'a [Lesson] = self.lessons;
        lessons
            .get(i)
            .ok_or_else(|| Error::Other("an example is missing".into()))
    }

    /// How well the model writes the learned tokens of the examples: the
    /// mean loss per token, and how many tokens it gets right.
    fn score(&mut self, which: &[usize]) -> Result<Score> {
        let (mut sum, mut right, mut total) = (0.0, 0, 0);
        for &i in which {
            mimir_arch::learner::go_on(self.watch)?;
            let (ids, learn) = self.lesson(i)?;
            let s = self.model.score(&[ids], &[learn])?;
            sum += s.loss * s.total as f64;
            right += s.right;
            total += s.total;
        }
        Ok(Score {
            loss: sum / total.max(1) as f64,
            right,
            total,
        })
    }
}

/// The share of the tokens it got right.
fn share(s: &Score) -> f64 {
    s.right as f64 / s.total.max(1) as f64
}

/// A fine-tune's report from its scores after the run, and before it when
/// known, on the examples kept aside; with none kept aside it was scored
/// on those it learned from.
fn text_report(after: &Score, before: Option<&Score>, held: usize, trained: usize) -> TextReport {
    let mut r = TextReport {
        examples: held,
        log_loss: after.loss,
        tokens: i64::try_from(after.total).unwrap_or(i64::MAX),
        ..TextReport::default()
    };
    if held == 0 {
        (r.examples, r.on_training) = (trained, true);
    }
    if after.total > 0 {
        // No range here: the word pieces of one answer hang together, so
        // they aren't the independent tries a range would need.
        r.accuracy = share(after);
    }
    if let Some(b) = before.filter(|b| b.total > 0) {
        (r.before_loss, r.before_accuracy) = (b.loss, share(b));
    }
    r
}

/// Writes the model's pairs after epoch to dir, in place of the checkpoint
/// of the epoch before.
fn checkpoint(model: &Pretrained, dir: &Path, epoch: usize) -> Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{CHECKPOINT_PREFIX}{epoch}.mim"));
    model.save_adapter(&path, "", "")?;
    if epoch > 1 {
        let before = dir.join(format!("{CHECKPOINT_PREFIX}{}.mim", epoch - 1));
        // Gone already is as good.
        let _ = fs::remove_file(before);
    }
    Ok(())
}

/// The latest checkpoint in dir and the epoch it finished, if there is
/// one.
fn last_checkpoint(dir: &Path) -> Option<(Vec<u8>, usize)> {
    let epoch_of = |name: &str| {
        let n = name.strip_prefix(CHECKPOINT_PREFIX)?.strip_suffix(".mim")?;
        n.parse::<usize>().ok()
    };
    let found = fs::read_dir(dir).ok()?.flatten().filter_map(|e| {
        let epoch = epoch_of(e.file_name().to_str()?)?;
        Some((epoch, e.path()))
    });
    let (epoch, path) = found.max_by_key(|(epoch, _)| *epoch)?;
    Some((fs::read(path).ok()?, epoch))
}

/// The pairs alone, as an adapter file of the base whose SHA-256 is sha.
fn adapter_file(model: &Pretrained, sha: &str) -> Result<Vec<u8>> {
    let file = Scratch::new();
    model
        .save_adapter(&file.0, sha, "")
        .map_err(|e| Error::Other(format!("couldn't save the fine-tune: {e}")))?;
    Ok(fs::read(&file.0)?)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file of this process in the system's temporary folder, removed when
/// it is dropped: ferrostat reads and writes adapters only by path.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("mimir-teach-{}-{n}.mim", std::process::id());
        Scratch(std::env::temp_dir().join(name))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Nothing to do if it was never written.
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::language::{tests::lines, tiny};
    use mim::tokenizer::Encoder;
    use mim::{MetadataView, Tokenizer};

    /// Spells as a language model taught here reads: a completion after
    /// its prompt, with the end of text.
    struct Plain(Vec<u8>);

    impl Words for Plain {
        fn context(&self) -> usize {
            128
        }
        fn chat(&self, _: &[Message]) -> Result<Lesson> {
            Err(Error::Other("no chats here".into()))
        }
        fn completion(&self, prompt: &str, completion: &str) -> Result<Lesson> {
            let file = mim::File::parse(&self.0)?;
            let md: MetadataView<'_> = file.metadata()?;
            let words = Tokenizer::new(&md)?;
            let (mut ids, mut enc) = (Vec::new(), Encoder::new());
            words.encode(prompt, true, &mut enc, &mut ids)?;
            let asked = if completion.is_empty() { 0 } else { ids.len() };
            words.encode(completion, false, &mut enc, &mut ids)?;
            ids.push(words.eos());
            let learn = (0..ids.len()).map(|i| i >= asked).collect();
            Ok((ids, learn))
        }
    }

    fn writing(lines: &[String]) -> Writing {
        let examples = lines.iter().map(|l| {
            let (prompt, completion) = l.split_at(l.floor_char_boundary(l.len() / 2));
            Example::Completion {
                prompt: prompt.into(),
                completion: completion.into(),
            }
        });
        Writing {
            examples: examples.take(24).collect(),
            ..Writing::default()
        }
    }

    #[test]
    fn a_fine_tune_learns_saves_and_goes_on_from_its_checkpoint() {
        let lines = lines();
        let model = tiny(&lines).unwrap();
        let map = Map::from_bytes(&model).unwrap();
        let words = Plain(model.clone());
        let writing = writing(&lines);
        let dir = std::env::temp_dir().join(format!("mimir-teach-lora-{}", std::process::id()));
        let base = Base {
            model: &map,
            adapter: None,
            history: &[],
            checkpoints: Some(&dir),
        };
        let mut settings = Settings {
            epochs: 1,
            batch: 4,
            learning_rate: 1e-2,
            hold_out: 0.25,
        };
        let mut calls = 0;
        let first = fine_tune(
            &base,
            &words,
            &writing,
            &settings,
            &mut |_, _, _, _| calls += 1,
            &mimir_arch::Unwatched,
        )
        .unwrap();
        assert_eq!(first.history.len(), 1);
        assert_eq!(first.report.examples, 6);
        assert!(
            first.report.before_loss > first.report.log_loss,
            "{:?}",
            first.report
        );
        assert_eq!(calls, 1 + 5 + 1);

        // The adapter is of this base.
        let file = mim::File::parse(&first.file).unwrap();
        let md = file.metadata().unwrap();
        assert_eq!(md.get_str("general.type"), Some("adapter"));
        let sha = hex(&mim::Sha256::digest(&model));
        assert_eq!(md.get_str("adapter.base.sha256"), Some(sha.as_str()));

        // A second epoch goes on from the first one's checkpoint.
        settings.epochs = 2;
        let base = Base {
            history: &first.history,
            ..base
        };
        let second = fine_tune(
            &base,
            &words,
            &writing,
            &settings,
            &mut |_, _, _, _| {},
            &mimir_arch::Unwatched,
        )
        .unwrap();
        assert_eq!(second.history.len(), 2);
        assert_eq!(second.history[0], first.history[0]);
        assert_eq!(second.report.before_loss, 0.0);
        assert!(dir.join("lora-epoch-2.mim").exists());
        assert!(!dir.join("lora-epoch-1.mim").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fine_tune_too_big_for_its_memory_says_so() {
        let model = tiny(&lines()).unwrap();
        let mut model = open(&Map::from_bytes(&model).unwrap()).unwrap();
        // The small model: 128 wide, 2 layers of 344 hidden, 4 heads, a
        // vocabulary of 2,000. Whole, a step of 512 tokens that are all
        // learned needs about 25 MB; working its blocks out again, about
        // 17 MB. An answer of 60 in as many has logits for those alone, and
        // needs 7 MB less.
        let mut fit = |learned, mb: Option<usize>| {
            let room = mb.map(|mb| mb << 20);
            super::fit(&mut model, (512, learned), room)
        };
        assert!(fit(511, None).is_ok());
        assert!(fit(511, Some(64)).is_ok());
        assert!(fit(511, Some(20)).is_ok());
        assert!(fit(60, Some(12)).is_ok());
        assert!(fit(511, Some(12)).is_err());
        let e = fit(60, Some(8)).unwrap_err();
        assert_eq!(e, crate::error::too_big());
        assert!(
            e.to_string().contains("use fewer or shorter examples"),
            "{e}"
        );
    }

    #[test]
    fn examples_with_nothing_to_learn_are_refused() {
        struct Short;
        impl Words for Short {
            fn context(&self) -> usize {
                1
            }
            fn chat(&self, _: &[Message]) -> Result<Lesson> {
                Ok((vec![1, 2], vec![false, true]))
            }
            fn completion(&self, _: &str, _: &str) -> Result<Lesson> {
                Ok((vec![1, 2], vec![false, true]))
            }
        }
        let writing = Writing {
            examples: vec![Example::Passage("x".into())],
            ..Writing::default()
        };
        let e = lessons(&Short, &writing).unwrap_err();
        assert_eq!(
            e.to_string(),
            "training: bad table: no example has anything to learn within its first 1 word pieces"
        );
    }
}
