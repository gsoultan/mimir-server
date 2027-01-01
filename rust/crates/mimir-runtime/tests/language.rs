// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A tiny language model, asked what the Go server was asked.
#![allow(clippy::unwrap_used)]

mod common;

use common::{answers, close, converted, map, tiny_llama};
use mimir_runtime::{Cancel, Error, Generation, JsonShape, LanguageModel, Map, Message, Sampling};
use serde::Deserialize;

#[derive(Deserialize)]
struct Go {
    context: usize,
    format: String,
    tokens: Vec<Tokens>,
    generations: Vec<Asked>,
    schema: String,
    json: Vec<Json>,
    chat: Gen,
    chat_tokens: Learned,
    completion: Learned,
    embed: Embedded,
    tuned: Tuned,
    errors: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
struct Tokens {
    text: String,
    count: usize,
    ids: Vec<u32>,
}

#[derive(Deserialize)]
struct Asked {
    prompt: String,
    max: usize,
    temperature: f64,
    top_k: usize,
    seed: u64,
    stop: String,
    one: Gen,
    four: Gen,
}

#[derive(Deserialize)]
struct Json {
    temperature: f64,
    any: bool,
    gen: Gen,
}

#[derive(Deserialize, Debug, PartialEq)]
struct Gen {
    text: String,
    prompt: usize,
    cached: usize,
    generated: usize,
    finished: bool,
    context: usize,
}

impl From<Generation> for Gen {
    fn from(g: Generation) -> Gen {
        Gen {
            text: g.text,
            prompt: g.prompt_tokens,
            cached: g.cached_tokens,
            generated: g.generated_tokens,
            finished: g.finished,
            context: g.context,
        }
    }
}

#[derive(Deserialize)]
struct Learned {
    ids: Vec<u32>,
    learn: Vec<bool>,
}

#[derive(Deserialize)]
struct Embedded {
    vectors: Vec<Vec<f32>>,
    tokens: usize,
}

#[derive(Deserialize)]
struct Tuned {
    base: String,
    embed: Vec<f32>,
    gen: Gen,
    wrong: String,
    not: String,
}

fn open(b: &[u8]) -> LanguageModel {
    LanguageModel::open(map(b)).unwrap()
}

/// Checks that got is the Go server's answer, or was for a good while, and
/// says whether it is all the way.
///
/// The tiny model was hardly taught, so many tokens are about as likely as
/// one another, and what its quantized weights are multiplied with is
/// rounded to 8 bits: where a number lies halfway between two of those, the
/// last bit of a float decides, and moves the logits by up to 0.3. Now and
/// then that changes which token is drawn, and with it all that follow.
fn near(got: Generation, want: &Gen) -> bool {
    let got = Gen::from(got);
    let same = got.text.chars().zip(want.text.chars());
    let same = same.take_while(|(g, w)| g == w).count();
    let whole = got == *want;
    assert!(whole || same >= 12, "{got:?}, not {want:?}");
    whole
}

fn tuned(b: &[u8], adapter: &Map, sha: &str) -> Result<LanguageModel, Error> {
    LanguageModel::open_fine_tune(map(b), adapter, sha)
}

fn chat() -> Vec<Message> {
    [
        ("system", "Be brief."),
        ("user", "Hi"),
        ("assistant", "Hello!"),
        ("user", "Bye"),
    ]
    .map(|(r, c)| Message::new(r, c))
    .into()
}

#[test]
fn texts_have_the_tokens_they_have_in_go() {
    let go: Go = answers("language.json");
    let lm = open(&converted("tiny-llama.gguf"));
    assert_eq!(
        (lm.context(), lm.chat_format()),
        (go.context, &go.format[..])
    );
    for t in &go.tokens {
        assert_eq!(lm.count(&t.text).unwrap(), t.count, "{:?}", t.text);
        // A passage is learned whole, with the end of the text after it.
        let (mut ids, learn) = lm.completion_tokens(&t.text, "").unwrap();
        ids.pop();
        assert_eq!(ids, t.ids, "{:?}", t.text);
        assert!(learn.iter().all(|l| *l));
    }
    let (ids, learn) = lm.chat_tokens(&chat()).unwrap();
    assert_eq!((ids, learn), (go.chat_tokens.ids, go.chat_tokens.learn));
    let (ids, learn) = lm.completion_tokens("Question?", "Answer.").unwrap();
    assert_eq!((ids, learn), (go.completion.ids, go.completion.learn));
}

#[test]
fn it_writes() {
    let go: Go = answers("language.json");
    let (one, four) = (converted("tiny-llama.gguf"), open(&tiny_llama(4)));
    assert!(four.batched() && four.slots() == 4);
    let (mut asked, mut same) = (0, 0);
    for a in go.generations {
        let sampling = || Sampling {
            max_tokens: a.max,
            temperature: a.temperature,
            top_k: a.top_k,
            seed: a.seed,
            stop: Some(a.stop.clone())
                .filter(|s| !s.is_empty())
                .into_iter()
                .collect(),
            ..Sampling::default()
        };
        let cancel = Cancel::new();
        let g = open(&one).generate(&cancel, &a.prompt, sampling()).unwrap();
        let first = near(g, &a.one);
        // The pieces of a text add up to it.
        let mut told = String::new();
        let mut tell = |s: &str| {
            told += s;
            Ok(())
        };
        let s = Sampling {
            on_text: Some(&mut tell),
            ..sampling()
        };
        let g = four.generate(&cancel, &a.prompt, s).unwrap();
        assert_eq!(told, g.text);
        let second = near(g, &a.four);
        // The likeliest token is another only where two are as likely.
        assert!(a.temperature > 0.0 || first && second, "{:?}", a.prompt);
        asked += 2;
        same += usize::from(first) + usize::from(second);
    }
    assert!(same * 5 >= asked * 4, "{same} of {asked} answers are Go's");
    let last = &chat()[3..];
    let s = Sampling {
        max_tokens: 8,
        ..Sampling::default()
    };
    let g = open(&one).chat(&Cancel::new(), last, s).unwrap();
    assert_eq!(Gen::from(g), go.chat);
}

#[test]
fn it_writes_the_json_go_writes() {
    let go: Go = answers("language.json");
    let one = converted("tiny-llama.gguf");
    let shape = JsonShape::new(go.schema.as_bytes()).unwrap();
    for j in go.json {
        let s = Sampling {
            max_tokens: 50,
            temperature: j.temperature,
            seed: 7,
            json: Some(if j.any {
                JsonShape::any_object()
            } else {
                shape.clone()
            }),
            ..Sampling::default()
        };
        let g = open(&one).generate(&Cancel::new(), "Once upon a time", s);
        let same = near(g.unwrap(), &j.gen);
        assert!(j.temperature > 0.0 || same);
    }
}

#[test]
fn it_embeds() {
    let go: Go = answers("language.json");
    let lm = open(&converted("tiny-llama.gguf"));
    let cancel = Cancel::new();
    let (got, tokens) = lm.embed(&cancel, &["Once upon a time", "The cat"]).unwrap();
    assert_eq!(tokens, go.embed.tokens);
    for (g, w) in got.iter().zip(&go.embed.vectors) {
        close("an embedding", g, w, 2e-3);
    }
    let long = "long ".repeat(2000);
    let (_, tokens) = lm.embed(&cancel, &[&long]).unwrap();
    assert_eq!(tokens, mimir_runtime::MAX_EMBED_TOKENS);
    let empty = lm.embed(&cancel, &[" "]).unwrap_err();
    assert!(empty.is_bad_input() && empty.reason() == "an empty text has no embedding");
}

#[test]
fn a_fine_tune_writes_what_it_writes_in_go() {
    let go: Go = answers("language.json");
    let base = converted("tiny-llama.gguf");
    let adapter = map(include_bytes!("../testdata/tuned.mim"));
    let lm = tuned(&base, &adapter, &go.tuned.base).unwrap();
    let cancel = Cancel::new();
    let s = Sampling {
        max_tokens: 24,
        ..Sampling::default()
    };
    near(lm.generate(&cancel, "The cat", s).unwrap(), &go.tuned.gen);
    let (got, _) = lm.embed(&cancel, &["The cat"]).unwrap();
    close("a fine-tune's embedding", &got[0], &go.tuned.embed, 2e-3);
    // The mim crate's own words follow those Go puts in front.
    let front = "runtime: weights do not fit the architecture: the fine-tune: ";
    let zeros = "0".repeat(64);
    for (e, want) in [
        (
            tuned(&base, &adapter, &zeros).err().unwrap(),
            &go.tuned.wrong,
        ),
        (
            tuned(&base, &map(&base), &go.tuned.base).err().unwrap(),
            &go.tuned.not,
        ),
    ] {
        assert!(e.to_string().starts_with(front), "{e}");
        assert!(
            want.starts_with(front) && e.to_string().contains("bad-adapter"),
            "{e}"
        );
    }
    let trained_on = format!("trained on the file {}, not {zeros}", go.tuned.base);
    let e = tuned(&base, &adapter, &zeros).err().unwrap();
    assert!(e.to_string().ends_with(&trained_on), "{e}");
}

#[test]
fn other_files_are_no_language_models() {
    let go: Go = answers("language.json");
    let files = [
        ("junk", b"junk".to_vec()),
        ("cnn", converted("tiny-cnn.onnx")),
        ("embed", common::test_file("tiny-embed.mim")),
    ];
    for (name, b) in files {
        assert!(!mimir_runtime::is_language_model(&b));
        let e = LanguageModel::open(map(&b)).err().unwrap();
        assert!(matches!(e, Error::BadWeights(_)), "{name}: {e:?}");
        if name != "junk" {
            assert_eq!(e.to_string(), go.errors[name]);
        }
    }
}

/// A file says how many answers it writes at once, for each of which some
/// memory is taken when it is opened, so there is a most.
#[test]
fn a_file_with_countless_slots_is_refused() {
    let b = common::test_file("tiny-llama.gguf");
    let mut source = mim::import::parse_gguf(&b).unwrap();
    let options = mim::import::LlamaOptions {
        slots: 1024,
        ..Default::default()
    };
    mim::import::build_llama(&mut source, &options).unwrap();
    // Its cache splits into any power of two up to 1024 times 64.
    let mut open = |slots| {
        source.metadata.insert("mim.slots", mim::Value::Int(slots));
        LanguageModel::open(map(&source.to_vec(true).unwrap()))
    };
    let most = open(1024).unwrap();
    assert_eq!((most.slots(), most.context()), (1024, 64));
    for more in [2048, 65_536] {
        let e = open(more).err().unwrap();
        assert!(matches!(e, Error::BadWeights(_)), "{more}: {e:?}");
    }
}

#[test]
fn prompts_that_do_not_fit_are_refused() {
    let lm = open(&converted("tiny-llama.gguf"));
    let ask = |p: &str| lm.generate(&Cancel::new(), p, Sampling::default());
    assert_eq!(ask("").unwrap_err().reason(), "the prompt is empty");
    let long = ask(&"a b c d ".repeat(100)).unwrap_err();
    assert!(matches!(long, Error::TooLong { max: 63, .. }) && long.is_bad_input());
    let ask = |m: &[Message]| lm.chat(&Cancel::new(), m, Sampling::default());
    let reason = |m: &[Message]| ask(m).unwrap_err().reason();
    let m = chat();
    let ends = "a chat must end with a user message";
    assert_eq!((reason(&[]), reason(&m[..3])), (ends.into(), ends.into()));
    let first = [m[1].clone(), m[0].clone(), m[1].clone()];
    let only = "only the first message can be the instructions";
    assert_eq!(reason(&first), only);
    let odd = [Message::new("tool", "x"), m[1].clone()];
    let role = "a message's role is system, user or assistant, not \"tool\"";
    assert_eq!(reason(&odd), role);
    // No tokens asked for is an answer without any.
    let none = lm.generate(&Cancel::new(), "The cat", Sampling::default());
    assert_eq!(none.unwrap().text, "");
}
