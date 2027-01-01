// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The compute budget holds whatever runs, and what is kept for the next
//! chat or run. It is one for the process, so these tests have a process of
//! their own, and go one after the other.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use common::{answers, converted, map, tiny_llama, tiny_llama_of};
use mimir_runtime::{
    compute_budget, compute_in_use, kept_for_later, let_go_of_kept, memory_short,
    set_compute_budget, set_compute_budget_at, set_memory_short, Cache, Cancel, Error, Generation,
    LanguageModel, ModelFile, Sampling,
};

/// Longer than anything here takes, for what would otherwise wait for ever.
const LONG: Duration = Duration::from_secs(20);

const PROMPT: &str = "Once upon a time";

/// Has the test go on once no other does, with no budget set.
fn alone() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    set_compute_budget(0);
    set_memory_short(false);
    turn
}

/// Sets the budget, with nothing kept from before.
fn start_with(budget: u64) {
    set_compute_budget(1);
    Cache::new(0).shed(0);
    assert_eq!(compute_in_use(), 0);
    set_compute_budget(budget);
}

/// The tiny language model with a context of so many tokens, or 0 for its
/// own 64.
fn llama(context: u64) -> LanguageModel {
    LanguageModel::open(map(&tiny_llama_of(context, 1))).unwrap()
}

fn upto<'a>(max_tokens: usize) -> Sampling<'a> {
    Sampling {
        max_tokens,
        ..Sampling::default()
    }
}

fn write(lm: &LanguageModel, prompt: &str) -> Generation {
    lm.generate(&Cancel::new(), prompt, upto(4)).unwrap()
}

/// How many tokens of the prompt the model still had from the last time.
fn cached(lm: &LanguageModel) -> usize {
    write(lm, PROMPT).cached_tokens
}

/// Writes, and does `meanwhile` while the answer waits after its first word.
fn during(lm: &LanguageModel, prompt: &str, meanwhile: impl FnOnce()) -> Result<(), Error> {
    let mut meanwhile = Some(meanwhile);
    let mut listen = |_: &str| {
        if let Some(meanwhile) = meanwhile.take() {
            meanwhile();
        }
        Ok(())
    };
    let mut s = upto(4);
    s.on_text = Some(&mut listen);
    lm.generate(&Cancel::new(), prompt, s)?;
    assert!(meanwhile.is_none(), "it wrote nothing");
    Ok(())
}

/// What a chat with the model takes. The model keeps it for the next.
fn takes(lm: &LanguageModel) -> u64 {
    let before = compute_in_use();
    write(lm, PROMPT);
    compute_in_use() - before
}

#[test]
fn work_past_the_budget_is_refused_and_later_goes_on() {
    let _turn = alone();
    let f = ModelFile::open(map(&converted("tiny-cnn.onnx"))).unwrap();
    let lm = LanguageModel::open(map(&tiny_llama(1))).unwrap();
    let x = vec![0.5; f.spec().size()];
    let write = |prompt: &str| {
        let s = Sampling {
            max_tokens: 8,
            ..Sampling::default()
        };
        lm.generate(&Cancel::new(), prompt, s)
    };
    let (before, text) = (f.run(&x, 1).unwrap(), write("The cat").unwrap().text);
    for bytes in [1, 1000] {
        set_compute_budget(bytes);
        assert_eq!(compute_budget(), bytes);
        // A bigger batch and a longer prompt need memory that what ran
        // before didn't.
        let e = f.run(&[&x[..]; 7].concat(), 7).unwrap_err();
        assert!(matches!(e.root(), Error::MemoryBudget(_)), "{e}");
        let e = write(&"The cat ".repeat(12)).unwrap_err();
        assert!(matches!(e.root(), Error::MemoryBudget(_)), "{e}");
    }
    set_compute_budget(0);
    assert_eq!(f.run(&x, 1).unwrap(), before);
    assert_eq!(write("The cat").unwrap().text, text);
    write(&"The cat ".repeat(12)).unwrap();
}

/// Where chats wait for one another, two and two.
#[derive(Default)]
struct Pairs {
    came: Mutex<usize>,
    bell: Condvar,
}

impl Pairs {
    /// Waits for another chat to be under way too. Says whether one was.
    fn meet(&self) -> bool {
        let mut came = self.came.lock().unwrap();
        *came += 1;
        let both = came.next_multiple_of(2);
        self.bell.notify_all();
        let waited = self.bell.wait_timeout_while(came, LONG, |n| *n < both);
        !waited.unwrap().1.timed_out()
    }
}

/// Four chats at once, with two models, where there is room for two: they
/// are written two and two, whichever start first, and hold no more than
/// there is.
#[test]
fn chats_wait_for_room_and_two_that_fit_go_together() {
    let _turn = alone();
    let models = [llama(0), llama(0)];
    let each = takes(&models[0]);
    let budget = 2 * each + each / 2;
    start_with(budget);
    let prompts = ["Once upon a time", "The cat", "Hello", "A dog ran"];
    let want = prompts.map(|p| write(&llama(0), p).text);
    let (pairs, most) = (Pairs::default(), AtomicU64::new(0));
    thread::scope(|s| {
        let chats = [0, 1, 2, 3].map(|i| {
            let (lm, prompt) = (&models[i % 2], prompts[i]);
            let (pairs, most) = (&pairs, &most);
            s.spawn(move || {
                let mut met = false;
                let mut listen = |_: &str| {
                    if !met && !pairs.meet() {
                        return Err(Error::Other("no other chat was written".into()));
                    }
                    met = true;
                    most.fetch_max(compute_in_use(), Ordering::Relaxed);
                    Ok(())
                };
                let mut asked = upto(4);
                asked.on_text = Some(&mut listen);
                lm.generate(&Cancel::new(), prompt, asked)
            })
        });
        let got = chats.map(|c| c.join().unwrap().unwrap().text);
        assert_eq!(got, want);
    });
    let most = most.into_inner();
    assert!((2 * each..=budget).contains(&most), "{most} of {budget}");
    drop(models);
    assert_eq!(compute_in_use(), 0, "models that are gone hold memory");
}

/// The caches of chats that have ended make room for another model's, the
/// one used longest ago first. Whoever goes on before finds theirs.
#[test]
fn caches_of_ended_chats_go_for_others_the_least_used_first() {
    let _turn = alone();
    let each = takes(&llama(0));
    start_with(2 * each + each / 2);
    let [a, b, c] = [0; 3].map(llama);
    assert_eq!([cached(&a), cached(&b)], [0, 0]);
    // The second turn of a chat, which makes a the last one used.
    assert!(cached(&a) > 0);
    assert_eq!(cached(&c), 0);
    assert_eq!(compute_in_use(), 2 * each);
    assert!(cached(&a) > 0, "a's went, not b's");
    assert_eq!(cached(&b), 0);
    assert!(cached(&a) > 0, "a's went, not c's");
    assert_eq!(compute_in_use(), 2 * each);
}

/// They go for memory that something else than a model needs, too, though
/// the budget has room for all of them. A chat under way keeps its own.
#[test]
fn caches_of_ended_chats_go_for_what_isnt_a_model() {
    let _turn = alone();
    start_with(0);
    let [a, b, c] = [0; 3].map(llama);
    let each = takes(&a);
    assert_eq!([&b, &c].map(cached), [0; 2]);
    assert_eq!(kept_for_later(), 3 * each);
    during(&a, PROMPT, || {
        assert_eq!(kept_for_later(), 2 * each);
        assert_eq!(let_go_of_kept(0), 0);
        assert_eq!(let_go_of_kept(1), each, "b's");
        assert_eq!(kept_for_later(), each);
        assert_eq!(let_go_of_kept(u64::MAX), each, "c's");
        assert_eq!((kept_for_later(), compute_in_use()), (0, each));
    })
    .unwrap();
    assert!(cached(&a) > 0);
    assert_eq!([&b, &c].map(cached), [0; 2]);
}

/// What a chat takes is worked out before it starts, and it takes no more:
/// however long its prompt is, and with another model's guesses to check.
#[test]
fn a_chat_takes_no_more_than_it_was_given() {
    let _turn = alone();
    let helper = Arc::new(llama(0));
    for (context, lengths) in [(0, &[1, 3, 6, 12][..]), (4096, &[1, 5, 40])] {
        let lm = llama(context);
        write(&helper, PROMPT);
        takes(&lm);
        let given = compute_in_use();
        for n in lengths {
            write(&lm, &"The cat ".repeat(*n));
            assert_eq!(compute_in_use(), given, "{n} times two words");
        }
        for guesses in [3, 9] {
            let helped = Sampling {
                helper: Some(Arc::clone(&helper)),
                guesses,
                ..upto(20)
            };
            let g = lm.generate(&Cancel::new(), PROMPT, helped).unwrap();
            assert!(g.guessed_tokens > 0);
            assert_eq!(compute_in_use(), given, "{guesses} guesses at once");
        }
    }
}

/// A chat that takes more than there is says so at once, in words that help,
/// though others are under way.
#[test]
fn a_chat_that_never_fits_is_refused_at_once() {
    let _turn = alone();
    let (small, long) = (llama(0), llama(40_960));
    set_compute_budget(100 << 20);
    let mut refused = None;
    during(&small, PROMPT, || {
        let soon = Cancel::until(Instant::now() + LONG);
        refused = Some(long.generate(&soon, PROMPT, upto(4)));
    })
    .unwrap();
    let why = |mb: u64, what: &str| {
        Error::MemoryBudget(format!(
            "a chat with it takes 121 MB of memory and this server can give it {mb} MB. {what}, or give the server more memory"
        ))
    };
    let shorter = "Convert it again with a shorter context (mim-import -graph -ctx 4096)";
    assert_eq!(refused, Some(Err(why(100, shorter))));
    // With less, even that wouldn't be enough.
    set_compute_budget(0);
    let short = takes(&llama(4096));
    let ask = || long.generate(&Cancel::new(), PROMPT, upto(4));
    set_compute_budget(short);
    assert_eq!(ask(), Err(why(short >> 20, shorter)));
    set_compute_budget(short - 1);
    let mb = (short - 1) >> 20;
    assert_eq!(ask(), Err(why(mb, "Use a smaller model")));

    // A file made for four at once would do if it were for one.
    set_compute_budget(0);
    let open = |slots| LanguageModel::open(map(&tiny_llama_of(4096, slots))).unwrap();
    let (one, four) = (takes(&open(1)), open(4));
    set_compute_budget((one + takes(&four)) / 2);
    let why = four.generate(&Cancel::new(), PROMPT, upto(4)).unwrap_err();
    let what = "Convert it again for one chat at a time (mim-import -graph -ctx 4096 -slots 1), or";
    assert!(why.to_string().contains(what), "{why}");
    write(&open(1), PROMPT);

    // One made for four at once and with a long memory would do with a
    // shorter one, which mim-import makes for one chat at a time.
    set_compute_budget(0);
    let open = |context, slots| LanguageModel::open(map(&tiny_llama_of(context, slots))).unwrap();
    let (short, long) = (takes(&open(4096, 1)), takes(&open(40_960, 1)));
    let four = open(40_960, 4);
    set_compute_budget((short + long) / 2);
    let why = four.generate(&Cancel::new(), PROMPT, upto(4)).unwrap_err();
    assert!(why.to_string().contains(shorter), "{why}");
}

/// The most this process had mapped at once.
#[cfg(target_os = "linux")]
fn peak() -> u64 {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix("VmPeak:")).unwrap();
    let kb = line.trim().trim_end_matches(" kB");
    kb.parse::<u64>().unwrap() << 10
}

/// Opening a file, as is done to check one that is sent, takes no cache: this
/// one's is a gigabyte.
#[test]
#[cfg(target_os = "linux")]
fn a_file_is_checked_without_making_its_cache() {
    let _turn = alone();
    let file = map(&tiny_llama_of(1 << 20, 1));
    let before = peak();
    let lm = LanguageModel::open(file).unwrap();
    assert_eq!(lm.context(), 1 << 20);
    let took = peak() - before;
    assert!(took < 1 << 29, "it took {} MB", took >> 20);
    assert_eq!(compute_in_use(), 0);
}

/// A chat that waits for room stops when its caller leaves or its time is
/// up, and otherwise gets it once the chat under way ends.
#[test]
fn a_wait_for_room_ends() {
    let _turn = alone();
    let (one, other) = (llama(0), llama(0));
    let each = takes(&one);
    start_with(each + each / 2);
    let (cancel, short) = (Cancel::new(), Duration::from_millis(50));
    let ask = |cancel: &Cancel| other.generate(cancel, PROMPT, upto(4));
    thread::scope(|s| {
        let mut next = None;
        during(&one, PROMPT, || {
            let begun = Instant::now();
            let late = ask(&Cancel::until(begun + short));
            assert_eq!(late, Err(Error::DeadlineExceeded));
            assert!(begun.elapsed() >= short);
            let waiting = s.spawn(|| ask(&cancel));
            thread::sleep(short);
            cancel.cancel();
            assert_eq!(waiting.join().unwrap(), Err(Error::Cancelled));
            next = Some(s.spawn(|| ask(&Cancel::new())));
            thread::sleep(short);
            assert_eq!(compute_in_use(), each);
        })
        .unwrap();
        let got = next.unwrap().join().unwrap().unwrap();
        assert_eq!(compute_in_use(), each);
        assert_eq!(got.text, write(&one, PROMPT).text);
    });
}

/// One who needs much waits for what is under way to end. Meanwhile those
/// who need less go on, and so does whoever finds their cache.
#[test]
fn those_who_fit_pass_one_who_waits() {
    let _turn = alone();
    let [busy, other, ready] = [0; 3].map(llama);
    let large = llama(4096);
    let (each, much) = (takes(&busy), takes(&large));
    start_with(much + each / 2);
    assert_eq!(cached(&ready), 0);
    thread::scope(|s| {
        let mut waiting = None;
        during(&busy, PROMPT, || {
            waiting = Some(s.spawn(|| write(&large, PROMPT)));
            thread::sleep(Duration::from_millis(100));
            let soon = Cancel::until(Instant::now() + LONG);
            let again = ready.generate(&soon, PROMPT, upto(4)).unwrap();
            assert!(again.cached_tokens > 0, "its cache went");
            other.generate(&soon, PROMPT, upto(4)).unwrap();
        })
        .unwrap();
        waiting.unwrap().join().unwrap();
    });
    assert_eq!(compute_in_use(), much);
}

/// Chats of one model that wait for memory go in the order they came, also
/// when a later one gets the slot of the one that ends, with the cache in it.
#[test]
fn chats_that_wait_for_room_keep_their_order() {
    let _turn = alone();
    let lm = llama(0);
    let each = takes(&lm);
    start_with(each + each / 2);
    let order = Mutex::new(Vec::new());
    thread::scope(|s| {
        during(&lm, PROMPT, || {
            // Three take the other slots and wait for room, and the last
            // waits for a slot.
            for i in 0..4 {
                let (lm, order) = (&lm, &order);
                s.spawn(move || {
                    let mut told = false;
                    let mut listen = |_: &str| {
                        if !std::mem::replace(&mut told, true) {
                            order.lock().unwrap().push(i);
                        }
                        Ok(())
                    };
                    let mut asked = upto(4);
                    asked.on_text = Some(&mut listen);
                    lm.generate(&Cancel::new(), PROMPT, asked).unwrap();
                });
                thread::sleep(Duration::from_millis(50));
            }
        })
        .unwrap();
    });
    assert_eq!(order.into_inner().unwrap(), [0, 1, 2, 3]);
}

/// A model that answers rows and one that chats leave room to each other
/// between two questions.
#[test]
fn predictions_and_chats_make_room_for_each_other() {
    let _turn = alone();
    let f = ModelFile::open(map(&converted("tiny-cnn.onnx"))).unwrap();
    let x = vec![0.5; f.spec().size()];
    let want = f.run(&x, 1).unwrap();
    let (row, lm) = (compute_in_use(), llama(0));
    let chat = takes(&lm);
    // Enough for either, not for both.
    let budget = row.max(chat) + row.min(chat) / 2;
    start_with(budget);
    for _ in 0..2 {
        assert_eq!(cached(&lm), 0);
        assert!((chat..=budget).contains(&compute_in_use()));
        assert_eq!(f.run(&x, 1).unwrap(), want);
        assert!((row..=budget).contains(&compute_in_use()));
    }
}

/// A fine-tune's cache is as long as its conversation, so how long that may
/// be follows from the memory there is. It counts as others do.
#[test]
fn a_fine_tune_remembers_as_much_as_fits() {
    let _turn = alone();
    let go: serde_json::Value = answers("language.json");
    let sha = go["tuned"]["base"].as_str().unwrap();
    let adapter = map(include_bytes!("../testdata/tuned.mim"));
    let base = map(&tiny_llama_of(40_960, 1));
    let open = || LanguageModel::open_fine_tune(base.clone(), &adapter, sha).unwrap();
    assert_eq!(open().context(), 40_960);
    let (budget, other) = (64 << 20, llama(4096));
    set_compute_budget(budget);
    let tuned = open();
    let context = tuned.context();
    assert!((4096..40_960).contains(&context), "{context}");
    // The longest conversation it holds. What another model keeps goes.
    write(&other, PROMPT);
    let mut held = 0;
    let mut listen = |_: &str| {
        held = compute_in_use();
        Err(Error::Other("enough".into()))
    };
    let mut asked = upto(context);
    asked.on_text = Some(&mut listen);
    let got = tuned.generate(&Cancel::new(), PROMPT, asked);
    assert_eq!(got, Err(Error::Other("enough".into())));
    assert!((budget * 3 / 4..=budget).contains(&held), "{held} bytes");
    assert_eq!(cached(&other), 0);
    // A short one takes little of it.
    drop(tuned);
    let before = compute_in_use();
    assert!(takes(&open()) < 4 << 20);
    assert_eq!(compute_in_use(), before);
}

/// A model that writes many answers in one run has one cache for them, made
/// for the first. It goes for others too once no answer is under way.
#[test]
fn a_batched_model_makes_its_cache_when_asked() {
    let _turn = alone();
    let (batched, other) = (
        LanguageModel::open(map(&tiny_llama(4))).unwrap(),
        llama(4096),
    );
    assert_eq!(compute_in_use(), 0);
    let (text, one) = (write(&batched, PROMPT).text, compute_in_use());
    let two = takes(&other);
    let budget = one.max(two) + one.min(two) / 2;
    start_with(budget);
    for _ in 0..2 {
        assert_eq!(cached(&other), 0);
        assert_eq!(compute_in_use(), two);
        let got = write(&batched, PROMPT);
        assert_eq!((got.text, got.cached_tokens), (text.clone(), 0));
        assert_eq!(compute_in_use(), one);
        assert!(cached(&batched) > 0);
    }
    // Four at once share it, while the other waits.
    thread::scope(|s| {
        let all = [0; 4].map(|_| s.spawn(|| write(&batched, PROMPT).text));
        let next = s.spawn(|| write(&other, PROMPT));
        assert!(all.map(|a| a.join().unwrap()).iter().all(|t| *t == text));
        next.join().unwrap();
    });
    assert!(compute_in_use() <= budget);
}

/// Memory that runs short takes the caches nobody needs right now, down to
/// half of the budget: they would keep it short.
#[test]
fn caches_go_when_memory_runs_short() {
    let _turn = alone();
    let [a, b, c] = [0; 3].map(llama);
    let each = takes(&a);
    start_with(4 * each);
    assert_eq!([&a, &b, &c].map(cached), [0; 3]);
    assert_eq!(compute_in_use(), 3 * each);
    Cache::new(0).shed(0);
    assert_eq!(compute_in_use(), 2 * each);
    assert!(cached(&b) > 0 && cached(&c) > 0);
    assert_eq!(cached(&a), 0);
}

/// Nor do those of chats that end while memory is short keep it so. The
/// last one stays if it can, for the next turn, and so does what is small.
#[test]
fn what_is_put_aside_while_memory_is_short_goes_at_once() {
    let _turn = alone();
    let f = ModelFile::open(map(&converted("tiny-cnn.onnx"))).unwrap();
    let x = vec![0.5; f.spec().size()];
    f.run(&x, 1).unwrap();
    let small = compute_in_use();
    let [a, b] = [0; 2].map(llama);
    // Room for both, and for one with half of it.
    let each = takes(&a);
    assert!((1..each / 8).contains(&small), "{small} beside {each}");
    start_with(2 * each);
    set_memory_short(true);
    assert!(memory_short());
    assert_eq!(cached(&a), 0);
    assert!(cached(&a) > 0);
    during(&a, PROMPT, || {
        assert_eq!(cached(&b), 0);
        assert_eq!(compute_in_use(), each, "b's stays beside a's");
        f.run(&x, 1).unwrap();
        assert_eq!(compute_in_use(), each + small, "the small one goes");
    })
    .unwrap();
    assert!(cached(&a) > 0);
    // They are kept again once it is over.
    set_memory_short(false);
    assert_eq!(cached(&b), 0);
    assert!(cached(&a) > 0 && cached(&b) > 0);
}

/// A chat too large for what is left while memory is critically short waits
/// for that to end: it isn't too large for the server.
#[test]
fn a_chat_waits_for_critical_memory_to_pass() {
    let _turn = alone();
    // Its cache alone is more than what is left then.
    let (long, normal) = (llama(80_000), 256 << 20);
    set_compute_budget_at(true, normal);
    assert_eq!(compute_budget(), 64 << 20);
    // Time enough to be refused in.
    let soon = Cancel::until(Instant::now() + Duration::from_millis(500));
    let late = long.generate(&soon, PROMPT, upto(4));
    assert_eq!(late, Err(Error::DeadlineExceeded));
    thread::scope(|s| {
        let waiting = s.spawn(|| write(&long, PROMPT));
        thread::sleep(Duration::from_millis(50));
        assert_eq!(compute_in_use(), 0);
        // One that still fits doesn't wait for that.
        let begun = Instant::now();
        write(&llama(0), PROMPT);
        assert!(begun.elapsed() < LONG, "it waited behind the long one");
        set_compute_budget_at(false, normal);
        waiting.join().unwrap();
    });
}
