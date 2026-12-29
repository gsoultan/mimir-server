// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which kind of model suits a table, and why (Go's
//! internal/arch/recommend.go).
//!
//! Rules, not a test: a quick test settles it when the person runs one.

use super::learner;

/// What the recommendation reads from a table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableProfile {
    pub rows: usize,
    /// The columns it learns from, and how many of them are of each kind.
    pub inputs: usize,
    pub categories: usize,
    pub texts: usize,
    pub numbers: usize,
    /// The share of input cells with nothing in them.
    pub empty: f64,
    /// Whether the answer is a number; else labels counts its answers, rare
    /// is the share of the least common one and rare_label names it.
    pub number: bool,
    pub labels: usize,
    pub rare: f64,
    pub rare_label: String,
    /// Columns each of whose values goes with one answer.
    pub gives_away: Vec<String>,
    /// The column rows are dated by, empty when there is none.
    pub dated: String,
}

/// What matters most to the person teaching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Goal {
    /// The most right answers.
    #[default]
    Best,
    /// Answers people can see the reasons for.
    Explain,
    /// A small, fast model.
    Small,
}

impl Goal {
    /// The goal called name; the most right answers for any other name.
    pub fn named(name: &str) -> Goal {
        match name {
            "explain" => Goal::Explain,
            "small" => Goal::Small,
            _ => Goal::Best,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Goal::Best => "best",
            Goal::Explain => "explain",
            Goal::Small => "small",
        }
    }
}

/// One sentence of why a kind fits a table, or doesn't: a code the web app
/// turns into words in the person's language, and the values the words
/// need.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reason {
    pub code: &'static str,
    /// Counts and a share the sentence uses.
    pub n: usize,
    pub of: usize,
    pub share: f64,
    /// A column or an answer.
    pub name: String,
}

impl Reason {
    /// A sentence without values.
    fn plain(code: &'static str) -> Reason {
        Reason {
            code,
            ..Reason::default()
        }
    }

    /// One about n of so many; of is 0 when there is nothing to compare to.
    fn count(code: &'static str, n: usize, of: usize) -> Reason {
        Reason {
            n,
            of,
            ..Reason::plain(code)
        }
    }

    /// One about a share.
    fn share(code: &'static str, share: f64) -> Reason {
        Reason {
            share,
            ..Reason::plain(code)
        }
    }

    fn called(self, name: &str) -> Reason {
        Reason {
            name: name.into(),
            ..self
        }
    }
}

/// One kind of model for a table and how well it fits.
#[derive(Clone, Debug, PartialEq)]
pub struct Advice {
    /// The architecture's name, and its kind: "boost", "forest", "linear",
    /// "svm", "knn" or "bayes".
    pub arch: String,
    pub family: &'static str,
    pub reasons: Vec<Reason>,
    pub warnings: Vec<Reason>,
    /// Whether it is a bad fit for this table.
    pub poor: bool,
}

/// The table kinds, in the order they are usually best.
const FAMILIES: [&str; 6] = ["boost", "forest", "linear", "svm", "knn", "bayes"];

/// The architecture of a table kind, for a number answer or not; none when
/// there isn't one.
pub fn family_arch(family: &str, number: bool) -> Option<String> {
    let answers = if number { "number" } else { "table" };
    let name = format!("{answers}-{family}");
    learner(&name).is_some().then_some(name)
}

/// The table kind an architecture learns with; none for others.
pub fn family_of(name: &str) -> Option<&'static str> {
    let own = name
        .strip_prefix("table-")
        .or_else(|| name.strip_prefix("number-"))?;
    // Boosted trees with XGBoost's settings are boosted trees.
    let own = if own == "xgboost" { "boost" } else { own };
    FAMILIES.into_iter().find(|f| *f == own)
}

/// Ranks the table kinds for a table and goal, the recommended one first,
/// each with the reasons it fits and the warnings against it.
pub fn recommend(p: &TableProfile, goal: Goal) -> Vec<Advice> {
    let known = |f: &'static str| Some(advise(p, f, family_arch(f, p.number)?));
    let mut out: Vec<Advice> = FAMILIES.into_iter().filter_map(known).collect();
    let pick = pick_family(p, goal);
    out.sort_by_key(|a| (a.family != pick, a.poor));
    if let Some(first) = out.first_mut() {
        let mut reasons = goal_reasons(p, goal, first.family);
        reasons.append(&mut first.reasons);
        first.reasons = reasons;
    }
    out
}

/// The kind the rules recommend.
fn pick_family(p: &TableProfile, goal: Goal) -> &'static str {
    match goal {
        // Without a quick test, the smallest and fastest is a weight per
        // column too. A quick test then picks the smallest within 2 points
        // of the best.
        Goal::Explain | Goal::Small => "linear",
        Goal::Best if p.rows < 150 && p.inputs <= 10 => "linear",
        Goal::Best if p.rows < 500 => "forest",
        Goal::Best => "boost",
    }
}

/// Why the recommended kind fits the goal.
fn goal_reasons(p: &TableProfile, goal: Goal, family: &str) -> Vec<Reason> {
    match (goal, family) {
        (Goal::Explain, _) => vec![Reason::plain("explain"), Reason::plain("explain_cost")],
        (Goal::Small, _) => vec![Reason::plain("small")],
        (_, "boost") => vec![Reason::plain("boost_usual")],
        (_, "forest") => vec![Reason::count("few_rows_forest", p.rows, 0)],
        (_, "linear") => vec![Reason::count("tiny_table", p.rows, p.inputs)],
        _ => Vec::new(),
    }
}

/// Works out why a kind fits a table, and what speaks against it.
fn advise(p: &TableProfile, family: &'static str, arch: String) -> Advice {
    let mut poor = false;
    let (mut reasons, mut warnings) = (Vec::new(), Vec::new());
    let trees = matches!(family, "boost" | "forest");
    if p.categories > 0 {
        if trees {
            reasons.push(Reason::count("categories_trees", p.categories, p.inputs));
        } else if family != "bayes" {
            warnings.push(Reason::count("categories_spread", p.categories, p.inputs));
        }
    }
    if p.empty >= 0.02 {
        if trees {
            reasons.push(Reason::share("empty_trees", p.empty));
        } else {
            warnings.push(Reason::share("empty_filled", p.empty));
        }
    }
    if family == "boost" && p.rows >= 1000 {
        reasons.push(Reason::count("rows_plenty", p.rows, 0));
    }
    if family == "boost" && p.rows < 300 {
        warnings.push(Reason::count("rows_few_boost", p.rows, 0));
    }
    if family == "linear" {
        reasons.push(Reason::plain("weights_readable"));
    }
    if p.texts > 0 {
        reasons.push(Reason::count("text_words", p.texts, 0));
    }
    if !p.number && p.labels >= 2 && p.rare > 0.0 && p.rare < 0.2 {
        reasons.push(Reason::share("rare_answer", p.rare).called(&p.rare_label));
    }
    match family {
        "svm" if p.rows > 10_000 => {
            poor = true;
            warnings.push(Reason::count("svm_slow", p.rows, 0));
        }
        "knn" => {
            if p.rows > 50_000 {
                poor = true;
                warnings.push(Reason::count("knn_slow", p.rows, 0));
            }
            if p.inputs > 30 {
                warnings.push(Reason::count("knn_many_columns", p.inputs, 0));
            }
        }
        "bayes" if p.inputs > 1 => warnings.push(Reason::plain("bayes_linked")),
        _ => {}
    }
    if let Some(first) = p.gives_away.first() {
        warnings.push(Reason::count("gives_away", p.gives_away.len(), 0).called(first));
    }
    Advice {
        arch,
        family,
        reasons,
        warnings,
        poor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: usize, inputs: usize) -> TableProfile {
        TableProfile {
            rows,
            inputs,
            labels: 2,
            ..TableProfile::default()
        }
    }

    fn big() -> TableProfile {
        TableProfile {
            categories: 5,
            numbers: 7,
            rare: 0.12,
            rare_label: "leaves".into(),
            empty: 0.05,
            ..table(20_000, 12)
        }
    }

    #[test]
    fn recommends_by_table_and_goal() {
        for (name, p, goal, want) in [
            ("a big table", big(), Goal::Best, "boost"),
            ("few rows", table(300, 12), Goal::Best, "forest"),
            ("a tiny table", table(100, 4), Goal::Best, "linear"),
            ("easy to explain", big(), Goal::Explain, "linear"),
            ("small and fast", big(), Goal::Small, "linear"),
        ] {
            let got = recommend(&p, goal);
            assert_eq!(got.first().map(|a| a.family), Some(want), "{name}");
        }
    }

    #[test]
    fn says_why() {
        let got = recommend(&big(), Goal::Best);
        let order: Vec<&str> = got.iter().map(|a| a.family).collect();
        // An SVM on 20,000 rows is a poor fit, so it comes last.
        assert_eq!(order, ["boost", "forest", "linear", "knn", "bayes", "svm"]);
        let codes = |r: &[Reason]| r.iter().map(|r| r.code).collect::<Vec<_>>();
        let first = got.first().map(|a| codes(&a.reasons));
        let want = [
            "boost_usual",
            "categories_trees",
            "empty_trees",
            "rows_plenty",
            "rare_answer",
        ];
        assert_eq!(first.as_deref(), Some(&want[..]));
        let last = got.last().map(|a| (a.poor, codes(&a.warnings)));
        let want = vec!["categories_spread", "empty_filled", "svm_slow"];
        assert_eq!(last, Some((true, want)));
    }

    #[test]
    fn a_number_answer_has_kinds_of_its_own() {
        let p = TableProfile {
            number: true,
            ..table(2000, 3)
        };
        let got = recommend(&p, Goal::Best);
        assert_eq!(got.len(), 5);
        for a in got {
            assert!(a.family != "bayes" && a.arch.starts_with("number-"));
        }
        assert_eq!(family_of("number-xgboost"), Some("boost"));
        assert_eq!(family_of("table-bayes"), Some("bayes"));
        assert_eq!((family_of("table-auto"), family_of("boost")), (None, None));
    }
}
