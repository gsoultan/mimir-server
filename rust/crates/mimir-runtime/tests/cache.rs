// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The cache with real models: many threads asking for more of them than
//! fit, answers given up midway, and what is refused.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};

use common::{close, converted, map, taught, test_file, tiny_llama, Taught};
use mimir_arch::kinds::auto::softmax;
use mimir_arch::{registry, Spec};
use mimir_runtime::{
    build, in_memory, Batching, Cache, Cancel, Error, Hearing, Helper, LanguageFiles, Message,
    ModelFile, Observer, Purpose, Sampling, ROLE_USER,
};

/// Whether got is what the Go server answered with m. Scores of classes may
/// differ by a constant, which says the same chances.
fn right(m: &Taught, got: &[f32], want: &[f32]) -> bool {
    let (mut got, mut want) = (got.to_vec(), want.to_vec());
    if m.arch.answers == registry::output::CLASS {
        softmax(&mut got);
        softmax(&mut want);
    }
    let near = |(g, w): (&f32, &f32)| (g - w).abs() <= 2e-4 * w.abs().max(1.0);
    got.len() == want.len() && got.iter().zip(&want).all(near)
}

fn upto<'a>(max_tokens: usize) -> Sampling<'a> {
    Sampling {
        max_tokens,
        ..Sampling::default()
    }
}

/// What a cache tells of its work.
#[derive(Default)]
struct Told {
    questions: AtomicUsize,
    batches: AtomicUsize,
    loads: Mutex<Vec<(String, bool)>>,
}

impl Observer for Told {
    fn observe_batch(&self, _: &str, size: usize, waited: &[Duration], _: Duration, failed: bool) {
        assert_eq!((size, failed), (waited.len(), false));
        self.questions.fetch_add(size, Ordering::Relaxed);
        self.batches.fetch_add(1, Ordering::Relaxed);
    }

    fn observe_load(&self, kind: &str, _: Duration, failed: bool) {
        self.loads.lock().unwrap().push((kind.to_owned(), failed));
    }
}

/// Models of every sort, trees and networks and tables, answer as in Go
/// while half of them must always make room for the others.
#[test]
fn models_answer_as_in_go_while_others_push_them_out() {
    let names = [
        "table-boost",
        "number-mlp",
        "number-forest",
        "table-xgboost",
        "table-linear",
        "number-svm",
        "odd-one",
        "table-bayes",
    ];
    let models: Vec<Taught> = names.iter().map(|n| taught(n)).collect();
    let total: usize = models.iter().map(|m| m.file.len()).sum();
    let cache = Cache::new(total as u64 / 2);
    let told = Arc::new(Told::default());
    cache.set_observer(told.clone());
    let asked = AtomicUsize::new(0);
    thread::scope(|t| {
        for n in 0..8 {
            let (cache, models, asked) = (&cache, &models, &asked);
            t.spawn(move || {
                for i in 0..60 {
                    let m = &models[(n + i / 4) % models.len()];
                    let (input, want) = &m.asked[i % m.asked.len()];
                    let name = &m.arch.name;
                    let got = cache.predict(
                        &Cancel::new(),
                        name,
                        "1",
                        m.arch,
                        &m.spec,
                        &|| in_memory(&m.file),
                        input.clone(),
                    );
                    let got = got.unwrap();
                    assert!(
                        right(m, &got.output, want),
                        "{name}: {:?}, not {want:?}",
                        got.output
                    );
                    asked.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    assert_eq!(asked.load(Ordering::Relaxed), 480);
    assert_eq!(told.questions.load(Ordering::Relaxed), 480);
    assert!(cache.used().0 <= total as u64 / 2);
    let loads = told.loads.lock().unwrap();
    assert!(loads.len() > names.len(), "nothing was pushed out");
    assert!(loads.iter().all(|l| *l == ("built".to_owned(), false)));
}

/// Wakes the thread that waits for a future.
struct Unpark(thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(f: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let (mut f, start) = (pin!(f), Instant::now());
    loop {
        if let Poll::Ready(out) = f.as_mut().poll(&mut Context::from_waker(&waker)) {
            return out;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no answer");
        thread::park_timeout(Duration::from_secs(1));
    }
}

/// A question to a model in memory needs no thread of the asker's: it is
/// awaited, and those that come together are answered together.
#[test]
fn a_loaded_model_is_asked_without_blocking() {
    let m = taught("table-boost");
    let (cache, none) = (Cache::new(0), Cancel::new());
    let told = Arc::new(Told::default());
    cache.set_observer(told.clone());
    cache.set_batching(Batching {
        max: 64,
        wait: Duration::from_millis(20),
    });
    let ask = |x: &[f32]| cache.ask(&none, "m", "1", &m.spec, x);
    assert!(ask(&m.asked[0].0).is_none(), "it isn't loaded yet");
    cache
        .load(&none, "m", "1", m.arch, &m.spec, &|| in_memory(&m.file))
        .unwrap();
    let many: Vec<_> = (0..40)
        .map(|i| &m.asked[i % m.asked.len()])
        .map(|(x, want)| (ask(x).unwrap().unwrap(), want))
        .collect();
    for (reply, want) in many {
        let got = block_on(reply).unwrap();
        assert!(right(&m, &got, want), "{got:?}, not {want:?}");
    }
    assert!(told.batches.load(Ordering::Relaxed) < 40);
    let e = ask(&[1.0]).unwrap().err().unwrap();
    assert_eq!(e.reason(), "got 1 values, want 13 (shape [13])");
    assert!(cache.ask(&none, "m", "2", &m.spec, &m.asked[0].0).is_none());
}

/// What a model can't do is said, and a file that isn't the model it
/// should be is refused.
#[test]
fn a_model_does_what_its_kind_does() {
    let (cache, none) = (Cache::new(0), Cancel::new());
    let hi = [Message::new(ROLE_USER, "Hi")];
    let table = taught("table-boost");
    let (llama, embed) = (tiny_llama(1), test_file("tiny-embed.mim"));
    let (whisper, clip) = (converted("tiny-whisper.zip"), converted("tiny-clip.zip"));

    let files =
        |b: &'static [u8]| -> &'static dyn Fn() -> mimir_runtime::Result<mimir_runtime::Map> {
            Box::leak(Box::new(move || in_memory(b)))
        };
    let keep = |b: Vec<u8>| -> &'static [u8] { Box::leak(b.into_boxed_slice()) };
    let llama = files(keep(llama));
    let words = LanguageFiles {
        model: llama,
        adapter: None,
        base_sha256: "",
    };
    cache
        .chat(&none, "llama", "1", words, &hi, upto(4))
        .unwrap();
    let spec = Spec {
        input_shape: vec![1],
        ..Spec::default()
    };
    let writes = registry::all()
        .iter()
        .find(|a| a.answers == registry::output::WRITTEN)
        .unwrap();
    let e = cache.predict(&none, "llama", "1", writes, &spec, llama, vec![1.0]);
    let e = e.err().unwrap();
    assert_eq!(e.reason(), "a language model writes text; send it a prompt");

    let whisper = files(keep(whisper));
    let photo = cache.match_photos(&none, "whisper", "1", whisper, &[], &["a"]);
    assert_eq!(
        photo.unwrap_err().reason(),
        "only a photo search model matches photos and words"
    );
    let clip = files(keep(clip));
    let heard = cache.transcribe(&none, "clip", "1", clip, b"", Hearing::default());
    assert_eq!(
        heard.unwrap_err().reason(),
        "only a speech-to-text model writes down recordings"
    );
    let embed = files(keep(embed));
    let (rows, tokens) = cache
        .embed_texts(&none, "embed", "1", embed, &["Hi"], Purpose::AsIs)
        .unwrap();
    assert!((rows.len(), tokens) > (0, 0));
    let e = cache.rank(&none, "embed", "1", embed, "?", &["Hi"]);
    assert_eq!(e.unwrap_err().reason(), "only a re-ranker scores passages");

    // Files that aren't what they are loaded as.
    let bad = [
        cache
            .transcribe(&none, "a", "1", embed, b"", Hearing::default())
            .err(),
        cache
            .embed_texts(&none, "b", "1", clip, &["Hi"], Purpose::AsIs)
            .err(),
        cache
            .generate(
                &none,
                "c",
                "1",
                LanguageFiles {
                    model: clip,
                    ..words
                },
                "Hi",
                Sampling::default(),
            )
            .err(),
        cache
            .load(&none, "d", "1", table.arch, &table.spec, clip)
            .err(),
        cache
            .load(&none, "e", "1", table.arch, &table.spec, &|| {
                in_memory(b"junk")
            })
            .err(),
    ];
    for e in bad {
        let e = e.unwrap();
        assert!(matches!(e, Error::BadWeights(_)), "{e}");
    }
    assert_eq!(cache.used().1, 4);
}

/// Weights are built by the shape the server knows; a file of another
/// shape is refused.
#[test]
fn weights_of_another_shape_are_refused() {
    let m = taught("table-mlp");
    let ask = &m.asked[0];
    let built = build(m.arch, &m.spec, &m.file).unwrap();
    assert!(right(&m, &built.ask(&ask.0).unwrap(), &ask.1));
    let mut other = m.spec.clone();
    other.input_shape = vec![3];
    for (spec, file) in [(&other, &m.file[..]), (&m.spec, b"MIMF"), (&m.spec, b"")] {
        let e = build(m.arch, spec, file).err().unwrap();
        assert!(matches!(e, Error::BadWeights(_)), "{e}");
    }
}

/// A chat in one thread is given up midway, in another its model is pushed
/// out of memory, and the others get the words they get alone.
#[test]
fn chats_go_on_while_models_come_and_go() {
    let (one, four) = (tiny_llama(1), tiny_llama(4));
    let cache = Cache::new(one.len() as u64 + 1);
    let prompts = ["Once upon a time", "The cat", "Hello there, how are"];
    let models = [("one", &one), ("four", &four)];
    let write = |cancel: &Cancel, (id, file): (&str, &Vec<u8>), prompt: &str, how: Sampling<'_>| {
        let files = LanguageFiles {
            model: &|| in_memory(file),
            adapter: None,
            base_sha256: "",
        };
        cache.generate(cancel, id, "1", files, prompt, how)
    };
    let none = Cancel::new();
    let alone: Vec<String> = prompts
        .iter()
        .map(|p| write(&none, models[0], p, upto(24)).unwrap().text)
        .collect();
    let given_up = AtomicUsize::new(0);
    thread::scope(|t| {
        for n in 0..6 {
            let (write, alone, given_up) = (&write, &alone, &given_up);
            t.spawn(move || {
                for i in 0..10 {
                    let model = models[(n + i) % 2];
                    let p = (n + i) % prompts.len();
                    let cancel = Cancel::new();
                    let gives_up = (n + i) % 5 == 0;
                    let mut pieces = 0;
                    let mut on_text = |_: &str| {
                        pieces += 1;
                        if gives_up && pieces == 3 {
                            cancel.cancel();
                        }
                        Ok(())
                    };
                    let mut how = upto(24);
                    how.on_text = Some(&mut on_text);
                    match write(&cancel, model, prompts[p], how) {
                        Ok(g) => assert_eq!(g.text, alone[p], "{}", model.0),
                        Err(e) => {
                            assert!(gives_up && *e.root() == Error::Cancelled, "{e}");
                            given_up.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    assert!(given_up.load(Ordering::Relaxed) > 0);
    assert_eq!(cache.used().1, 1);
}

/// The cache loads a helper that writes with the model's tokens, and skips
/// one that is the model itself or can't be loaded.
#[test]
fn a_helper_is_loaded_and_used() {
    let (one, four) = (tiny_llama(1), tiny_llama(4));
    let (cache, none) = (Cache::new(0), Cancel::new());
    let (big, small) = (|| in_memory(&four), || in_memory(&one));
    let of = |model| LanguageFiles {
        model,
        adapter: None,
        base_sha256: "",
    };
    let helper = |id, model| Helper {
        id,
        version: "1",
        files: of(model),
        guesses: 0,
    };
    let chat = |helper_model| {
        let s = Sampling {
            max_tokens: 12,
            helper_model,
            ..Sampling::default()
        };
        let hi = [Message::new(ROLE_USER, "Hi")];
        cache.chat(&none, "big", "1", of(&big), &hi, s).unwrap()
    };
    let alone = chat(None);
    let helped = chat(Some(helper("small", &small)));
    assert_eq!(helped.text, alone.text);
    assert!(helped.guessed_tokens > 0);
    for (id, model) in [
        ("big", &big as &dyn Fn() -> mimir_runtime::Result<_>),
        ("gone", &|| Err(Error::Other("no such file".into()))),
    ] {
        let g = chat(Some(helper(id, model)));
        assert_eq!((g.text, g.guessed_tokens), (alone.text.clone(), 0), "{id}");
    }
}

/// A whole file answers many threads at once, each with its own numbers.
#[test]
fn a_file_answers_many_at_once() {
    let f = ModelFile::open(map(&converted("tiny-cnn.onnx"))).unwrap();
    assert_eq!(f.engine(), "mimir");
    let size = f.spec().size();
    let input = |n: usize| -> Vec<f32> { (0..size).map(|i| ((i * n) as f32).sin()).collect() };
    let alone: Vec<Vec<f32>> = (0..8).map(|n| f.run(&input(n), 1).unwrap()).collect();
    thread::scope(|t| {
        for n in 0..8 {
            let (f, alone, input) = (&f, &alone, &input);
            t.spawn(move || {
                for i in 0..20 {
                    let (a, b) = ((n + i) % 8, (n * i) % 8);
                    let two = [input(a), input(b)].concat();
                    let want = [alone[a].clone(), alone[b].clone()].concat();
                    close("two rows", &f.run(&two, 2).unwrap(), &want, 1e-5);
                }
            });
        }
    });
    let e = f.run(&[1.0; 5], 1).unwrap_err();
    assert_eq!(e.reason(), "got 5 values, want 768");
    let e = ModelFile::open(map(&taught("table-mlp").file))
        .err()
        .unwrap();
    assert!(matches!(e, Error::BadWeights(_)), "{e}");
}
