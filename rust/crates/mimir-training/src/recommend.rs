// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which kind of model suits a table, and why (Go's
//! internal/arch/recommend.go). Rules, not a test: a quick test (see
//! [`crate::advise`]) settles it when the person runs one.

/// What the recommendation reads from a table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub rows: usize,
    /// The columns it learns from, and how many are of each kind.
    pub inputs: usize,
    pub categories: usize,
    pub texts: usize,
    pub numbers: usize,
    /// The share of their cells with nothing in them.
    pub empty: f64,
    /// The answer is a number. Else `labels` counts its answers, and
    /// `rare` is the share of the least common one, `rare_label`.
    pub number: bool,
    pub labels: usize,
    pub rare: f64,
    pub rare_label: String,
    /// Columns each of whose values goes with one answer.
    pub gives_away: Vec<String>,
    /// The column rows are dated by, when there is one.
    pub dated: String,
}

/// What matters most to the person teaching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Goal {
    /// The most right answers ("best").
    #[default]
    Best,
    /// Answers people can see the reasons for ("explain").
    Explain,
    /// A small, fast model ("small").
    Small,
}

impl Goal {
    /// The goal called name; None for one there isn't.
    pub fn of(name: &str) -> Option<Goal> {
        match name {
            "best" => Some(Goal::Best),
            "explain" => Some(Goal::Explain),
            "small" => Some(Goal::Small),
            _ => None,
        }
    }
}

/// One sentence of why a kind fits a table, or doesn't: a code the web app
/// turns into words in the person's language, and the values the words
/// need.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reason {
    pub code: &'static str,
    /// Counts and a share the sentence uses, and a column or an answer.
    pub n: usize,
    pub of: usize,
    pub share: f64,
    pub name: String,
}

impl Reason {
    fn new(code: &'static str) -> Reason {
        Reason {
            code,
            ..Reason::default()
        }
    }

    fn counting(code: &'static str, n: usize, of: usize) -> Reason {
        Reason {
            n,
            of,
            ..Reason::new(code)
        }
    }

    fn sharing(code: &'static str, share: f64) -> Reason {
        Reason {
            share,
            ..Reason::new(code)
        }
    }
}

/// One kind of model for a table and how well it fits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Advice {
    /// Its name, and its family of [`FAMILIES`].
    pub arch: String,
    pub family: &'static str,
    pub reasons: Vec<Reason>,
    pub warnings: Vec<Reason>,
    /// It is a bad fit for this table.
    pub poor: bool,
}

/// The kinds of table model, in the order they are usually best.
pub const FAMILIES: [&str; 6] = ["boost", "forest", "linear", "svm", "knn", "bayes"];

/// The name of a family's kind, for a number answer or not; None when it
/// has none.
pub fn family_arch(family: &str, number: bool) -> Option<String> {
    let name = format!("{}-{family}", if number { "number" } else { "table" });
    mimir_arch::lookup(&name).map(|_| name)
}

/// The family a kind of model learns with; empty for others.
pub fn family_of(name: &str) -> &'static str {
    let family = name
        .strip_prefix("table-")
        .or_else(|| name.strip_prefix("number-"));
    match family {
        // Boosted trees with XGBoost's settings.
        Some("xgboost") => "boost",
        Some(f) => FAMILIES.into_iter().find(|&k| k == f).unwrap_or_default(),
        None => "",
    }
}

/// Ranks the kinds of model for a table and goal, the recommended one
/// first, each with the reasons it fits and the warnings against it.
pub fn recommend(p: &Profile, goal: Goal) -> Vec<Advice> {
    let mut out: Vec<Advice> = FAMILIES
        .into_iter()
        .filter_map(|f| Some(advise(p, f, family_arch(f, p.number)?)))
        .collect();
    let pick = pick(p, goal);
    out.sort_by_key(|a| (a.family != pick, a.poor));
    if let Some(first) = out.first_mut() {
        let mut why = goal_reasons(p, goal, first.family);
        why.append(&mut first.reasons);
        first.reasons = why;
    }
    out
}

/// The family the rules recommend. The smallest and fastest is a weight
/// per column; a quick test then picks the smallest near enough the best.
fn pick(p: &Profile, goal: Goal) -> &'static str {
    match goal {
        Goal::Explain | Goal::Small => "linear",
        Goal::Best if p.rows < 150 && p.inputs <= 10 => "linear",
        Goal::Best if p.rows < 500 => "forest",
        Goal::Best => "boost",
    }
}

/// Why the recommended family fits the goal.
fn goal_reasons(p: &Profile, goal: Goal, family: &str) -> Vec<Reason> {
    match (goal, family) {
        (Goal::Explain, _) => vec![Reason::new("explain"), Reason::new("explain_cost")],
        (Goal::Small, _) => vec![Reason::new("small")],
        (_, "boost") => vec![Reason::new("boost_usual")],
        (_, "forest") => vec![Reason::counting("few_rows_forest", p.rows, 0)],
        (_, "linear") => vec![Reason::counting("tiny_table", p.rows, p.inputs)],
        _ => Vec::new(),
    }
}

/// Why a family fits a table, and what speaks against it.
fn advise(p: &Profile, family: &'static str, arch: String) -> Advice {
    let (mut reasons, mut warnings, mut poor) = (Vec::new(), Vec::new(), false);
    let trees = family == "boost" || family == "forest";
    if p.categories > 0 && trees {
        reasons.push(Reason::counting("categories_trees", p.categories, p.inputs));
    } else if p.categories > 0 && family != "bayes" {
        warnings.push(Reason::counting(
            "categories_spread",
            p.categories,
            p.inputs,
        ));
    }
    if p.empty >= 0.02 {
        if trees {
            reasons.push(Reason::sharing("empty_trees", p.empty));
        } else {
            warnings.push(Reason::sharing("empty_filled", p.empty));
        }
    }
    if family == "boost" && p.rows >= 1000 {
        reasons.push(Reason::counting("rows_plenty", p.rows, 0));
    }
    if family == "boost" && p.rows < 300 {
        warnings.push(Reason::counting("rows_few_boost", p.rows, 0));
    }
    if family == "linear" {
        reasons.push(Reason::new("weights_readable"));
    }
    if p.texts > 0 {
        reasons.push(Reason::counting("text_words", p.texts, 0));
    }
    if !p.number && p.labels >= 2 && p.rare > 0.0 && p.rare < 0.2 {
        reasons.push(Reason {
            name: p.rare_label.clone(),
            ..Reason::sharing("rare_answer", p.rare)
        });
    }
    match family {
        "svm" if p.rows > 10_000 => {
            poor = true;
            warnings.push(Reason::counting("svm_slow", p.rows, 0));
        }
        "knn" => {
            if p.rows > 50_000 {
                poor = true;
                warnings.push(Reason::counting("knn_slow", p.rows, 0));
            }
            if p.inputs > 30 {
                warnings.push(Reason::counting("knn_many_columns", p.inputs, 0));
            }
        }
        "bayes" if p.inputs > 1 => warnings.push(Reason::new("bayes_linked")),
        _ => {}
    }
    if let Some(name) = p.gives_away.first() {
        warnings.push(Reason {
            name: name.clone(),
            ..Reason::counting("gives_away", p.gives_away.len(), 0)
        });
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
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_picked_for_the_goal_and_the_table() {
        let of = |rows, inputs, goal| {
            let p = Profile {
                rows,
                inputs,
                ..Profile::default()
            };
            recommend(&p, goal).remove(0)
        };
        assert_eq!(of(100, 5, Goal::Best).family, "linear");
        assert_eq!(of(100, 20, Goal::Best).family, "forest");
        assert_eq!(of(20_000, 20, Goal::Best).arch, "table-boost");
        let explained = of(20_000, 20, Goal::Explain);
        assert_eq!(explained.reasons[0].code, "explain");
        assert_eq!(
            (explained.family, Goal::of("small")),
            ("linear", Some(Goal::Small))
        );
        // Kinds too slow for the table come last, and no number is picked
        // by naive Bayes.
        let p = Profile {
            rows: 60_000,
            number: true,
            ..Profile::default()
        };
        let all = recommend(&p, Goal::Best);
        let families: Vec<_> = all.iter().map(|a| a.family).collect();
        assert_eq!(families, ["boost", "forest", "linear", "svm", "knn"]);
        assert!(all[3].poor && all[4].poor);
    }

    #[test]
    fn a_kind_has_a_family() {
        assert_eq!(family_of("number-xgboost"), "boost");
        assert_eq!(family_of("table-knn"), "knn");
        assert_eq!(family_of("table-mlp"), "");
        assert_eq!(family_of("forecast"), "");
    }
}
