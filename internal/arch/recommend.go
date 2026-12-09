// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package arch

import (
	"slices"
	"strings"
)

// TableProfile is what the recommendation reads from a table.
type TableProfile struct {
	Rows int
	// Inputs counts the columns it learns from, and Categories, Texts and
	// Numbers how many of them are of each kind.
	Inputs, Categories, Texts, Numbers int
	// Empty is the share of input cells with nothing in them.
	Empty float64
	// Number says the answer is a number; else Labels counts its answers,
	// Rare is the share of the least common one and RareLabel names it.
	Number    bool
	Labels    int
	Rare      float64
	RareLabel string
	// GivesAway names columns each of whose values goes with one answer.
	GivesAway []string
	// Dated names the column rows are dated by, when there is one.
	Dated string
}

// Goal is what matters most to the person teaching.
type Goal string

const (
	GoalBest    Goal = "best"    // the most right answers
	GoalExplain Goal = "explain" // answers people can see the reasons for
	GoalSmall   Goal = "small"   // a small, fast model
)

// Reason is one sentence of why a kind fits a table, or doesn't: a code
// the web app turns into words in the person's language, and the values
// the words need.
type Reason struct {
	Code string
	// N, Of and Share are counts and a share the sentence uses; Name is a
	// column or an answer.
	N, Of int
	Share float64
	Name  string
}

// Advice is one kind of model for a table and how well it fits.
type Advice struct {
	// Arch is the architecture's name and Family its kind ("boost",
	// "forest", "linear", "svm", "knn" or "bayes").
	Arch, Family string
	Reasons      []Reason
	Warnings     []Reason
	// Poor says it is a bad fit for this table.
	Poor bool
}

// families are the table kinds, in the order they are usually best.
var families = []string{"boost", "forest", "linear", "svm", "knn", "bayes"}

// FamilyArch is the architecture of a table kind, for a number answer
// or not; "" when there is none.
func FamilyArch(family string, number bool) string {
	name := "table-" + family
	if number {
		name = "number-" + family
	}
	if _, ok := Lookup(name); !ok {
		return ""
	}
	return name
}

// FamilyOf is the table kind an architecture learns with; "" for others.
func FamilyOf(name string) string {
	f, ok := strings.CutPrefix(name, "table-")
	if !ok {
		f, ok = strings.CutPrefix(name, "number-")
	}
	if ok && f == "xgboost" {
		// Boosted trees with XGBoost's settings.
		return "boost"
	}
	if ok && slices.Contains(families, f) {
		return f
	}
	return ""
}

// Recommend ranks the table kinds for a table and goal, the recommended
// one first, each with the reasons it fits and the warnings against it.
// Rules, not a test: a quick test (see the training package) settles it
// when the person runs one.
func Recommend(p TableProfile, goal Goal) []Advice {
	var out []Advice
	for _, f := range families {
		name := FamilyArch(f, p.Number)
		if name == "" {
			continue
		}
		out = append(out, advise(p, f, name))
	}
	pick := pickFamily(p, goal)
	slices.SortStableFunc(out, func(a, b Advice) int {
		switch {
		case a.Family == pick:
			return -1
		case b.Family == pick:
			return 1
		case a.Poor != b.Poor:
			if a.Poor {
				return 1
			}
			return -1
		}
		return 0
	})
	if len(out) > 0 {
		out[0].Reasons = append(goalReasons(p, goal, out[0].Family), out[0].Reasons...)
	}
	return out
}

// pickFamily is the kind the rules recommend.
func pickFamily(p TableProfile, goal Goal) string {
	switch goal {
	case GoalExplain:
		return "linear"
	case GoalSmall:
		// Without a quick test, the smallest and fastest: a weight per
		// column. A quick test then picks the smallest within 2 points of
		// the best.
		return "linear"
	}
	switch {
	case p.Rows < 150 && p.Inputs <= 10:
		return "linear"
	case p.Rows < 500:
		return "forest"
	}
	return "boost"
}

// goalReasons say why the recommended kind fits the goal.
func goalReasons(p TableProfile, goal Goal, family string) []Reason {
	switch {
	case goal == GoalExplain:
		return []Reason{{Code: "explain"}, {Code: "explain_cost"}}
	case goal == GoalSmall:
		return []Reason{{Code: "small"}}
	case family == "boost":
		return []Reason{{Code: "boost_usual"}}
	case family == "forest":
		return []Reason{{Code: "few_rows_forest", N: p.Rows}}
	case family == "linear":
		return []Reason{{Code: "tiny_table", N: p.Rows, Of: p.Inputs}}
	}
	return nil
}

// advise works out why a kind fits a table, and what speaks against it.
func advise(p TableProfile, family, name string) Advice {
	a := Advice{Arch: name, Family: family}
	trees := family == "boost" || family == "forest"
	if p.Categories > 0 {
		if trees {
			a.Reasons = append(a.Reasons, Reason{Code: "categories_trees", N: p.Categories, Of: p.Inputs})
		} else if family != "bayes" {
			a.Warnings = append(a.Warnings, Reason{Code: "categories_spread", N: p.Categories, Of: p.Inputs})
		}
	}
	if p.Empty >= 0.02 {
		if trees {
			a.Reasons = append(a.Reasons, Reason{Code: "empty_trees", Share: p.Empty})
		} else {
			a.Warnings = append(a.Warnings, Reason{Code: "empty_filled", Share: p.Empty})
		}
	}
	if family == "boost" && p.Rows >= 1000 {
		a.Reasons = append(a.Reasons, Reason{Code: "rows_plenty", N: p.Rows})
	}
	if family == "boost" && p.Rows < 300 {
		a.Warnings = append(a.Warnings, Reason{Code: "rows_few_boost", N: p.Rows})
	}
	if family == "linear" {
		a.Reasons = append(a.Reasons, Reason{Code: "weights_readable"})
	}
	if p.Texts > 0 {
		a.Reasons = append(a.Reasons, Reason{Code: "text_words", N: p.Texts})
	}
	if !p.Number && p.Labels >= 2 && p.Rare > 0 && p.Rare < 0.2 {
		a.Reasons = append(a.Reasons, Reason{Code: "rare_answer", Share: p.Rare, Name: p.RareLabel})
	}
	switch family {
	case "svm":
		if p.Rows > 10_000 {
			a.Poor = true
			a.Warnings = append(a.Warnings, Reason{Code: "svm_slow", N: p.Rows})
		}
	case "knn":
		if p.Rows > 50_000 {
			a.Poor = true
			a.Warnings = append(a.Warnings, Reason{Code: "knn_slow", N: p.Rows})
		}
		if p.Inputs > 30 {
			a.Warnings = append(a.Warnings, Reason{Code: "knn_many_columns", N: p.Inputs})
		}
	case "bayes":
		if p.Inputs > 1 {
			a.Warnings = append(a.Warnings, Reason{Code: "bayes_linked"})
		}
	}
	if len(p.GivesAway) > 0 {
		a.Warnings = append(a.Warnings, Reason{Code: "gives_away", Name: p.GivesAway[0], N: len(p.GivesAway)})
	}
	return a
}
