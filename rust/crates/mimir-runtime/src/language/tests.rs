// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;

/// The tiny language model of the Go converter's tests, with a cache of
/// the given slots.
fn tiny(slots: u64) -> LanguageModel {
    let path = "../../testdata/models/tiny-llama.gguf";
    let b = std::fs::read(path).unwrap();
    let mut source = mim::import::parse_gguf(&b).unwrap();
    let options = mim::import::LlamaOptions {
        a8: true,
        f16_cache: true,
        slots,
        ..Default::default()
    };
    mim::import::build_llama(&mut source, &options).unwrap();
    let file = source.to_vec(false).unwrap();
    LanguageModel::open(Map::from_bytes(&file).unwrap()).unwrap()
}

fn upto<'a>(max_tokens: usize) -> Sampling<'a> {
    Sampling {
        max_tokens,
        ..Sampling::default()
    }
}

const PROMPTS: [&str; 8] = [
    "Once upon a time",
    "Once upon a time there",
    "The cat",
    "Once upon",
    "A dog ran",
    "The cat sat on",
    "Hello",
    "Once upon a time there was",
];

/// Answers written together, with a batched cache or in turns, and answers
/// whose prompt the cache already holds part of, are the answers each
/// prompt gets alone.
#[test]
fn many_answers_at_once_are_those_written_alone() {
    let cancel = Cancel::new();
    let alone = PROMPTS.map(|p| tiny(1).generate(&cancel, p, upto(12)).unwrap());
    assert!(alone.iter().all(|g| g.cached_tokens == 0));
    for slots in [1, 4] {
        let lm = tiny(slots);
        assert_eq!(lm.batched(), slots > 1);
        for round in 0..3 {
            let got = std::thread::scope(|s| {
                let ask = |p| {
                    let (lm, cancel) = (&lm, &cancel);
                    s.spawn(move || lm.generate(cancel, p, upto(12)).unwrap())
                };
                PROMPTS.map(ask).map(|t| t.join().unwrap())
            });
            let cached: usize = got.iter().map(|g| g.cached_tokens).sum();
            assert!(round == 0 || cached > 0, "every prompt was read afresh");
            for (mut g, want) in got.into_iter().zip(&alone) {
                g.cached_tokens = 0;
                assert_eq!(&g, want, "round {round}, {slots} slots");
            }
        }
        assert!(
            slots == 1 || lm.sequences.widest() > 1,
            "none went together"
        );
    }
}

#[test]
fn the_next_turn_of_a_chat_reads_only_what_is_new() {
    for slots in [1, 4] {
        let (lm, cancel) = (tiny(slots), Cancel::new());
        let mut chat = vec![Message::new(ROLE_USER, "Hi")];
        let g = lm.chat(&cancel, &chat, upto(3)).unwrap();
        chat.push(Message::new(ROLE_ASSISTANT, g.text.clone()));
        chat.push(Message::new(ROLE_USER, "Go on"));
        let next = lm.chat(&cancel, &chat, upto(3)).unwrap();
        assert!(
            next.cached_tokens >= g.prompt_tokens,
            "{next:?} after {g:?}"
        );
    }
}

/// An answer given up while it waits for a slot, or while it is written,
/// leaves the others be and its slot free.
#[test]
fn an_answer_can_be_given_up() {
    for slots in [1, 2] {
        let lm = tiny(slots);
        let cancel = Cancel::new();
        cancel.cancel();
        let got = lm.generate(&cancel, "The cat", upto(4));
        assert_eq!(got, Err(Error::Cancelled));
        // Every slot is held by an answer that waits for its listener.
        let (stop, late) = (Cancel::new(), Duration::from_millis(50));
        std::thread::scope(|s| {
            let mut held = Vec::new();
            for _ in 0..lm.slots() {
                let (lm, stop) = (&lm, &stop);
                held.push(s.spawn(move || {
                    let mut listen = |_: &str| {
                        while !stop.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Ok(())
                    };
                    let mut asked = upto(50);
                    asked.on_text = Some(&mut listen);
                    lm.generate(stop, "Once upon a time", asked)
                }));
            }
            while lm.sequences.try_acquire(&[1], 1).is_some() {
                std::thread::sleep(Duration::from_millis(1));
            }
            let begun = Instant::now();
            let got = lm.generate(&Cancel::until(begun + late), "Hello", upto(4));
            assert_eq!(got, Err(Error::DeadlineExceeded));
            assert!(begun.elapsed() >= late);
            stop.cancel();
            for h in held {
                assert_eq!(h.join().unwrap(), Err(Error::Cancelled));
            }
        });
        let again = lm.generate(&Cancel::new(), "Hello", upto(4)).unwrap();
        let fresh = tiny(slots).generate(&Cancel::new(), "Hello", upto(4));
        assert_eq!(again.text, fresh.unwrap().text);
    }
}

/// A text that doesn't fit however it is spelled is refused before it is
/// spelled, and one that may fit after.
#[test]
fn a_text_far_too_long_is_refused_before_the_work() {
    let (lm, cancel) = (tiny(1), Cancel::new());
    let max = lm.context() - 1;
    let mut most = "x".repeat(10_000);
    while lm.vocab.is_past(&most, lm.context()) {
        most.pop();
    }
    assert!(most.len() > lm.context());
    let got = lm.generate(&cancel, &most, upto(2));
    let tokens = lm.encode(&most, false, true).unwrap().len();
    assert_eq!(got, Err(Error::TooLong { tokens, max }));
    most.push('x');
    let far = Err(Error::FarTooLong { max });
    assert_eq!(lm.generate(&cancel, &most, upto(2)), far);
    let chat = [Message::new(ROLE_USER, most)];
    assert_eq!(lm.chat(&cancel, &chat, upto(2)), far);
    // Nor is anything spelled for one who has left.
    cancel.cancel();
    let got = lm.encode_until(&cancel, "Once", false, true);
    assert_eq!(got, Err(Error::Cancelled));
}

#[test]
fn a_listener_that_fails_ends_the_answer() {
    let lm = tiny(1);
    let mut listen = |_: &str| Err(Error::Other("gone".into()));
    let mut s = upto(8);
    s.on_text = Some(&mut listen);
    let got = lm.generate(&Cancel::new(), "Once upon a time", s);
    assert_eq!(got, Err(Error::Other("gone".into())));
}

/// Answers in a JSON shape are JSON of that shape, however the model would
/// write otherwise.
#[test]
fn json_answers_are_of_their_shape() {
    let lm = tiny(1);
    let shape = JsonShape::new(
        br#"{"type":"object","properties":{"ok":{"type":"boolean"},"n":{"type":"integer"}},"required":["ok","n"],"additionalProperties":false}"#,
    )
    .unwrap();
    for (shape, temperature) in [
        (shape.clone(), 0.0),
        (shape, 0.9),
        (JsonShape::any_object(), 0.0),
        (JsonShape::any_object(), 1.2),
    ] {
        let s = Sampling {
            json: Some(shape.clone()),
            temperature,
            seed: 7,
            ..upto(60)
        };
        let g = lm.generate(&Cancel::new(), "Once upon a time", s).unwrap();
        let mut state = shape.start();
        assert!(state.feed(g.text.as_bytes()), "{:?}", g.text);
        assert_eq!(g.finished, state.complete(), "{:?}", g.text);
    }
}

/// A helper's guesses change nothing in an answer but how it is computed.
#[test]
fn a_helper_changes_nothing_but_the_work() {
    let helper = Arc::new(tiny(1));
    let cancel = Cancel::new();
    for slots in [1, 4] {
        let lm = tiny(slots);
        for (temperature, prompt) in [(0.0, "The cat"), (0.8, "The cat"), (0.0, "Hello")] {
            let s = || Sampling {
                temperature,
                seed: 11,
                ..upto(20)
            };
            let want = tiny(slots).generate(&cancel, prompt, s()).unwrap();
            let helped = Sampling {
                helper: Some(Arc::clone(&helper)),
                guesses: 4,
                ..s()
            };
            let got = lm.generate(&cancel, prompt, helped).unwrap();
            assert_eq!(
                (&got.text, got.generated_tokens, got.finished),
                (&want.text, want.generated_tokens, want.finished)
            );
            assert!(got.guessed_tokens > 0);
            if temperature == 0.0 {
                assert_eq!(got.accepted_tokens, got.guessed_tokens);
            }
        }
    }
}

#[test]
fn chats_are_written_as_each_family_expects() {
    let chat = [
        Message::new(ROLE_SYSTEM, "Be brief."),
        Message::new(ROLE_USER, "Hi"),
        Message::new(ROLE_ASSISTANT, "Hello!"),
        Message::new(ROLE_USER, "Bye"),
    ];
    let no: &[&str] = &[];
    for (template, vocab, name, text) in [
        ("{% for m in messages %}<|im_start|>{{ m.role }}", no, "chatml",
         "<|im_start|>system\nBe brief.<|im_end|>\n<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\nHello!<|im_end|>\n<|im_start|>user\nBye<|im_end|>\n<|im_start|>assistant\n"),
        ("{%- if enable_thinking is defined and enable_thinking is false %}<|im_start|>", no, "qwen3",
         "<|im_start|>system\nBe brief.<|im_end|>\n<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\nHello!<|im_end|>\n<|im_start|>user\nBye<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"),
        ("{{'<|im_start|>' + message['role'] + '<|im_sep|>' + message['content'] + '<|im_end|>'}}", no, "phi4",
         "<|im_start|>system<|im_sep|>Be brief.<|im_end|><|im_start|>user<|im_sep|>Hi<|im_end|><|im_start|>assistant<|im_sep|>Hello!<|im_end|><|im_start|>user<|im_sep|>Bye<|im_end|><|im_start|>assistant<|im_sep|>"),
        ("{{'<|user|>' + '\n' + message['content'] + '<|end|>' + '\n'}}", no, "phi3",
         "<|system|>\nBe brief.<|end|>\n<|user|>\nHi<|end|>\n<|assistant|>\nHello!<|end|>\n<|user|>\nBye<|end|>\n<|assistant|>\n"),
        ("", &["a", "<|start_header_id|>"], "llama3",
         "<|start_header_id|>system<|end_header_id|>\n\nBe brief.<|eot_id|><|start_header_id|>user<|end_header_id|>\n\nHi<|eot_id|><|start_header_id|>assistant<|end_header_id|>\n\nHello!<|eot_id|><|start_header_id|>user<|end_header_id|>\n\nBye<|eot_id|><|start_header_id|>assistant<|end_header_id|>\n\n"),
        ("{{ '<|user|>\\n' + message['content'] + eos_token }}", no, "zephyr",
         "<|system|>\nBe brief.</s>\n<|user|>\nHi</s>\n<|assistant|>\nHello!</s>\n<|user|>\nBye</s>\n<|assistant|>\n"),
        ("{{ '[INST] ' + message['content'] + ' [/INST]' }}", no, "inst",
         "[INST] Be brief.\n\nHi [/INST] Hello!</s>[INST] Bye [/INST]"),
        ("<start_of_turn>", no, "gemma",
         "<start_of_turn>user\nBe brief.\n\nHi<end_of_turn>\n<start_of_turn>model\nHello!<end_of_turn>\n<start_of_turn>user\nBye<end_of_turn>\n<start_of_turn>model\n"),
        ("", &["a", "b"], "plain", "Be brief.\n\nUser: Hi\nAssistant: Hello!\nUser: Bye\nAssistant:"),
    ] {
        let format = Format::of(template, |marker| vocab.contains(&marker));
        assert_eq!(format.name(), name, "{template}");
        assert_eq!(format.render(&chat), text, "{name}");
    }
    let plain = "Be brief.\n\nUser: Hi\nAssistant: Hello!\nUser: Bye\n";
    assert_eq!(plain_chat(&chat), plain);
}

/// The answers of the Go server.
fn go() -> serde_json::Value {
    let file = std::fs::read("testdata/language.json").unwrap();
    serde_json::from_slice(&file).unwrap()
}

/// The logits after a prompt, and how far they are from want.
fn logits(lm: &LanguageModel, prompt: &str, want: &serde_json::Value) -> (Vec<f32>, f32) {
    let ids = lm.encode(prompt, false, true).unwrap();
    let cancel = Cancel::new();
    let mut s = lm.sequences.acquire(&cancel, &ids, 64).unwrap();
    let new = ids[s.tokens().len()..].to_vec();
    let mut got = Vec::new();
    s.feed(&cancel, &new, false, &mut got).unwrap();
    assert_eq!(got.len(), lm.vocab.len());
    let want = want.as_array().unwrap().iter().map(|x| x.as_f64());
    let far = got
        .iter()
        .zip(want)
        .map(|(g, w)| (g - w.unwrap() as f32).abs());
    let far = far.fold(0f32, f32::max);
    (got, far)
}

/// The logits after a prompt are the Go server's.
#[test]
fn logits_are_those_of_the_go_server() {
    let go = go();
    for lm in [tiny(1), tiny(4)] {
        for l in go["logits"].as_array().unwrap() {
            let prompt = l["prompt"].as_str().unwrap();
            let (got, far) = logits(&lm, prompt, &l["logits"]);
            assert!(far < 1e-4, "{prompt}: {far} from the Go server's");
            assert_eq!(u64::from(likeliest(&got)), l["best"].as_u64().unwrap());
        }
    }
    // A fine-tune runs without the rounding to 8 bits that the graph has,
    // which moves the logits of the base by as much.
    let base = tiny(1).files.0;
    let adapter = Map::from_bytes(include_bytes!("../../testdata/tuned.mim")).unwrap();
    let tuned = LanguageModel::load(base.clone(), Some(adapter)).unwrap();
    let (_, far) = logits(&tuned, "The cat", &go["tuned"]["logits"]);
    let prompts = go["logits"].as_array().unwrap();
    let cat = prompts.iter().find(|l| l["prompt"] == "The cat").unwrap();
    let engine = Engine::Own(Box::new(engine::own(base, None).unwrap()));
    let mut own = tiny(1);
    own.sequences = Sequences::apart(engine, 64, 1);
    let (_, alike) = logits(&own, "The cat", &cat["logits"]);
    assert!(far < 0.2 && alike < 0.2, "{far} and {alike}");
    // Without its pairs it is nowhere near.
    let (_, base) = logits(&tiny(1), "The cat", &go["tuned"]["logits"]);
    assert!(base > 1.0, "{base}");
}
