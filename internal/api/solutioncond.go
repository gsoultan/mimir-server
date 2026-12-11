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

package api

import (
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/gsoultan/mimir-server/internal/store"
)

// Conditions are what decisions, "keep only some rows" and "only ask
// when" test each row with: a column compared with a value or another
// column, in plain words. They're checked against the columns once, when
// a solution is planned, and then tested for every row.

// condOps are the comparisons, by the word saved for each.
var condOps = map[string]struct {
	// needs is what the value must be: "number", "date", "days",
	// "percent", "words", "weekdays", "months" or "" for none.
	needs string
	// list is true when it compares with the whole list (worked out once
	// all rows are answered).
	list bool
}{
	"over": {needs: "number"}, "at_least": {needs: "number"}, "under": {needs: "number"}, "at_most": {needs: "number"},
	"between": {needs: "number"},
	"equal":   {}, "not": {}, // numbers or words
	"one_of": {needs: "words"}, "not_one_of": {needs: "words"},
	"contains": {needs: "words"}, "not_contains": {needs: "words"},
	"starts": {needs: "words"}, "ends": {needs: "words"},
	"empty": {}, "not_empty": {},
	"yes": {}, "no": {},
	"before": {needs: "date"}, "after": {needs: "date"},
	"days_ago_over": {needs: "days"}, "within_last": {needs: "days"}, "within_next": {needs: "days"},
	"weekday": {needs: "weekdays"}, "month": {needs: "months"},
	"changed_over": {needs: "percent"},
	"top":          {needs: "percent", list: true}, "bottom": {needs: "percent", list: true},
	"above_avg": {list: true}, "below_avg": {list: true},
}

// condOpNames are condOps' words, for people who saved another.
const condOpNames = "over, at_least, under, at_most, between, equal, not, one_of, not_one_of, contains, not_contains, starts, ends, empty, not_empty, yes, no, before, after, days_ago_over, within_last, within_next, weekday, month, changed_over, top, bottom, above_avg or below_avg"

// cond is one condition, ready to test.
type cond struct {
	col, op string
	// with is the column the value is in, when it's another column.
	with string
	// num, num2 are a number value (between's two); when a date value.
	num, num2 float64
	when      float64
	// today compares a date with the day the solution runs.
	today bool
	words []string
	set   []int
	// list is the whole-list math a "top", "bottom", "above_avg" or
	// "below_avg" condition compares the cell with.
	list *mathNode
}

// condGroup is conditions joined by all (the default), any or none.
type condGroup struct {
	match string
	conds []cond
}

// hasColumn reports whether known has col, ignoring case.
func hasColumn(known []string, col string) bool {
	return slices.ContainsFunc(known, func(k string) bool { return strings.EqualFold(k, col) })
}

// newCondGroup checks conditions against the columns they may read.
// what names them for people ("Action", "Only ask when").
func newCondGroup(what, match string, in []store.SolutionCondition, known []string) (condGroup, error) {
	g := condGroup{match: strings.ToLower(strings.TrimSpace(match))}
	switch g.match {
	case "", "all", "any", "none":
	default:
		return g, fmt.Errorf("%s: conditions are joined by all, any or none", what)
	}
	if len(in) == 0 {
		return g, fmt.Errorf("%s needs at least one condition", what)
	}
	for _, c := range in {
		cc, err := newCond(c, known)
		if err != nil {
			return g, fmt.Errorf("%s: %v", what, err)
		}
		g.conds = append(g.conds, cc)
	}
	return g, nil
}

func newCond(c store.SolutionCondition, known []string) (cond, error) {
	out := cond{col: strings.TrimSpace(c.Column), op: strings.ToLower(strings.TrimSpace(c.Op)), with: strings.TrimSpace(c.ValueColumn)}
	spec, ok := condOps[out.op]
	switch {
	case out.col == "":
		return out, fmt.Errorf("each condition needs a column to look at")
	case !hasColumn(known, out.col):
		return out, fmt.Errorf("there's no column called %s", out.col)
	case !ok:
		return out, fmt.Errorf("a condition compares with %s, not %q", condOpNames, c.Op)
	}
	if out.with != "" {
		if !hasColumn(known, out.with) {
			return out, fmt.Errorf("there's no column called %s", out.with)
		}
		if spec.list && out.op != "above_avg" && out.op != "below_avg" {
			return out, fmt.Errorf("%s compares with the whole list, not with another column", out.op)
		}
	}
	val := strings.TrimSpace(c.Value)
	needValue := func() error {
		if val == "" && out.with == "" {
			return fmt.Errorf("%s %s needs a value", out.col, opWords(out.op))
		}
		return nil
	}
	switch spec.needs {
	case "number":
		if out.with != "" && out.op != "between" {
			break
		}
		if err := needValue(); err != nil {
			return out, err
		}
		v, ok := parseNumber(val)
		if !ok {
			return out, fmt.Errorf("%q isn't a number", val)
		}
		out.num = v
		if out.op == "between" {
			v2, ok := parseNumber(c.Value2)
			if !ok {
				return out, fmt.Errorf("between needs two numbers, such as 10 and 20")
			}
			out.num, out.num2 = min(v, v2), max(v, v2)
		}
	case "date":
		if out.with != "" {
			break
		}
		if err := needValue(); err != nil {
			return out, err
		}
		if normWord(val) == "today" {
			out.today = true
			break
		}
		d, ok := parseDate(val)
		if !ok {
			return out, fmt.Errorf("%q isn't a date: write it as 2026-12-31, or today", val)
		}
		out.when = d
	case "days", "percent":
		if out.with != "" && out.op != "changed_over" {
			return out, fmt.Errorf("%s needs a number, not another column", opWords(out.op))
		}
		v, ok := parseNumber(val)
		if !ok || v < 0 {
			return out, fmt.Errorf("%s needs a number, such as 30", opWords(out.op))
		}
		if spec.needs == "percent" && !strings.HasSuffix(val, "%") && v > 1 {
			v /= 100 // "10" means 10%
		}
		out.num = v
		if out.op == "changed_over" && out.with == "" {
			return out, fmt.Errorf("changed by more than needs the column to compare with")
		}
	case "words":
		if out.with != "" {
			break
		}
		if err := needValue(); err != nil {
			return out, err
		}
		if out.op == "one_of" || out.op == "not_one_of" {
			out.words = splitWords(val)
		} else {
			out.words = []string{normWord(val)}
		}
	case "weekdays", "months":
		lo, hi := 0, 6
		if spec.needs == "months" {
			lo, hi = 1, 12
		}
		for _, w := range splitWords(val) {
			n, err := strconv.Atoi(w)
			if err != nil || n < lo || n > hi {
				return out, fmt.Errorf("%s takes numbers from %d to %d", opWords(out.op), lo, hi)
			}
			out.set = append(out.set, n)
		}
		if len(out.set) == 0 {
			return out, fmt.Errorf("%s needs at least one", opWords(out.op))
		}
	default:
		if (out.op == "equal" || out.op == "not") && out.with == "" {
			out.words = []string{normWord(val)}
			out.num, _ = parseNumber(val)
		}
	}
	// Whole-list comparisons work out the list's numbers as math.
	switch out.op {
	case "top", "bottom":
		out.list = &mathNode{op: 'f', fn: "rank", args: []*mathNode{{col: out.col}}}
	case "above_avg", "below_avg":
		args := []*mathNode{{col: out.col}}
		if out.with != "" {
			args = append(args, &mathNode{col: out.with}) // its group
		}
		out.list = &mathNode{op: 'f', fn: "mean", args: args}
	}
	return out, nil
}

// opWords is how a condition word reads to people.
func opWords(op string) string {
	switch op {
	case "days_ago_over":
		return "more than … days ago"
	case "within_last":
		return "within the last … days"
	case "within_next":
		return "within the next … days"
	case "changed_over":
		return "changed by more than"
	}
	return strings.ReplaceAll(op, "_", " ")
}

// listWide reports whether the group compares with the whole list.
func (g condGroup) listWide() bool {
	return slices.ContainsFunc(g.conds, func(c cond) bool { return c.list != nil })
}

// listNodes adds the group's whole-list math to out.
func (g condGroup) listNodes(out []*mathNode) []*mathNode {
	for _, c := range g.conds {
		if c.list != nil {
			out = append(out, c.list)
		}
	}
	return out
}

// holds tests the group for a row.
func (g condGroup) holds(env *mathEnv) bool {
	switch g.match {
	case "any":
		return slices.ContainsFunc(g.conds, func(c cond) bool { return c.holds(env) })
	case "none":
		return !slices.ContainsFunc(g.conds, func(c cond) bool { return c.holds(env) })
	}
	for _, c := range g.conds {
		if !c.holds(env) {
			return false
		}
	}
	return true
}

func (c cond) holds(env *mathEnv) bool {
	cell := strings.TrimSpace(env.get(c.col))
	var other string
	if c.with != "" {
		other = strings.TrimSpace(env.get(c.with))
	}
	num := func() (float64, bool) { return parseNumber(cell) }
	switch c.op {
	case "empty":
		return cell == ""
	case "not_empty":
		return cell != ""
	case "yes", "no":
		yes, ok := truth(cell)
		return ok && yes == (c.op == "yes")
	case "over", "at_least", "under", "at_most", "between":
		v, ok := num()
		if !ok {
			return false
		}
		want := c.num
		if c.with != "" && c.op != "between" {
			if want, ok = parseNumber(other); !ok {
				return false
			}
		}
		switch c.op {
		case "over":
			return v > want
		case "at_least":
			return v >= want
		case "under":
			return v < want
		case "at_most":
			return v <= want
		}
		return v >= c.num && v <= c.num2
	case "equal", "not":
		var same bool
		if c.with != "" {
			same = sameCell(cell, other)
		} else {
			same = sameCell(cell, c.words[0])
		}
		return same == (c.op == "equal")
	case "one_of", "not_one_of":
		words := c.words
		if c.with != "" {
			words = splitWords(other)
		}
		in := slices.ContainsFunc(words, func(w string) bool { return sameCell(cell, w) })
		return cell != "" && in == (c.op == "one_of")
	case "contains", "not_contains", "starts", "ends":
		w := ""
		if c.with != "" {
			w = normWord(other)
		} else {
			w = c.words[0]
		}
		s := normWord(cell)
		switch c.op {
		case "contains":
			return strings.Contains(s, w)
		case "not_contains":
			return !strings.Contains(s, w)
		case "starts":
			return strings.HasPrefix(s, w)
		}
		return strings.HasSuffix(s, w)
	case "before", "after":
		d, ok := parseDate(cell)
		if !ok {
			return false
		}
		want := c.when
		if c.today {
			want = env.today()
		}
		if c.with != "" {
			if want, ok = parseDate(other); !ok {
				return false
			}
		}
		if c.op == "before" {
			return d < want
		}
		return d > want
	case "days_ago_over", "within_last", "within_next":
		d, ok := parseDate(cell)
		if !ok {
			return false
		}
		today := env.today()
		switch c.op {
		case "days_ago_over":
			return today-d > c.num
		case "within_last":
			return d <= today && today-d <= c.num
		}
		return d >= today && d-today <= c.num
	case "weekday", "month":
		d, ok := parseDate(cell)
		if !ok {
			return false
		}
		t := dayTime(d)
		n := int(t.Weekday())
		if c.op == "month" {
			n = int(t.Month())
		}
		return slices.Contains(c.set, n)
	case "changed_over":
		v, ok1 := num()
		was, ok2 := parseNumber(other)
		if !ok1 || !ok2 || was == 0 {
			return false
		}
		return math.Abs(v-was)/math.Abs(was) > c.num
	case "top", "bottom", "above_avg", "below_avg":
		v, ok := num()
		if !ok {
			return false
		}
		got, ok := c.list.evalV(env)
		if !ok {
			return false
		}
		switch c.op {
		case "top":
			return got.v >= 1-c.num
		case "bottom":
			return got.v <= c.num
		case "above_avg":
			return v > got.v
		}
		return v < got.v
	}
	return false
}

// sameCell compares two cells as numbers when both are, else as words.
func sameCell(a, b string) bool {
	x, ok1 := parseNumber(a)
	y, ok2 := parseNumber(b)
	if ok1 && ok2 {
		return x == y
	}
	return normWord(a) == normWord(b)
}

// normWord is a word as conditions compare it: no case, single spaces.
// A word already so, as most cells are, comes back as it is, with nothing
// made for it: conditions and lookups call this for every row.
func normWord(s string) string {
	if isNormWord(s) {
		return s
	}
	return strings.ToLower(strings.Join(strings.Fields(s), " "))
}

// isNormWord reports whether normWord would give s back unchanged: plain
// ASCII with no capitals, and single spaces only between words.
func isNormWord(s string) bool {
	space := true // a space first isn't normal
	for i := 0; i < len(s); i++ {
		switch c := s[i]; {
		case c >= utf8.RuneSelf, 'A' <= c && c <= 'Z', c == '\t', c == '\n', c == '\v', c == '\f', c == '\r':
			return false
		case c == ' ':
			if space {
				return false
			}
			space = true
		default:
			space = false
		}
	}
	return !space || s == ""
}

// splitWords splits a list of values on commas, semicolons or |.
func splitWords(s string) []string {
	var out []string
	for _, w := range strings.FieldsFunc(s, func(r rune) bool { return r == ',' || r == ';' || r == '|' }) {
		if w = normWord(w); w != "" {
			out = append(out, w)
		}
	}
	return out
}

// truth reads a yes or no cell.
func truth(s string) (yes, ok bool) {
	switch normWord(s) {
	case "yes", "y", "true", "1", "ya", "benar":
		return true, true
	case "no", "n", "false", "0", "tidak", "salah":
		return false, true
	}
	return false, false
}

// numberWords are the words that may follow a number people type.
var numberWords = map[string]float64{
	"k": 1e3, "thousand": 1e3, "ribu": 1e3, "rb": 1e3,
	"mn": 1e6, "million": 1e6, "juta": 1e6, "jt": 1e6,
	"b": 1e9, "bn": 1e9, "billion": 1e9, "miliar": 1e9, "milyar": 1e9, "m": 1e6,
	"t": 1e12, "trillion": 1e12, "triliun": 1e12,
}

// parseNumber reads a number as people write it: 1,000,000 or 1.000.000,
// 30% (0.3), 1.5 million, 2 juta, 1B.
func parseNumber(s string) (float64, bool) {
	s = strings.TrimSpace(s)
	if s == "" {
		return 0, false
	}
	if v, err := strconv.ParseFloat(s, 64); err == nil && !math.IsNaN(v) && !math.IsInf(v, 0) {
		return v, true
	}
	div, mul := 1.0, 1.0
	if strings.HasSuffix(s, "%") {
		s, div = strings.TrimSpace(strings.TrimSuffix(s, "%")), 100
	}
	// A word after the number: "1.5 million", "2jt", "1B".
	end := len(s)
	for end > 0 && (s[end-1] >= 'a' && s[end-1] <= 'z' || s[end-1] >= 'A' && s[end-1] <= 'Z' || s[end-1] == '.') {
		end--
	}
	if w := strings.ToLower(strings.TrimSpace(s[end:])); w != "" {
		m, ok := numberWords[w]
		if !ok {
			return 0, false
		}
		mul, s = m, strings.TrimSpace(s[:end])
	}
	s = strings.ReplaceAll(strings.ReplaceAll(s, " ", ""), "_", "")
	dots, commas := strings.Count(s, "."), strings.Count(s, ",")
	switch {
	case dots > 0 && commas > 0:
		// The later one is the decimal point.
		if strings.LastIndex(s, ",") > strings.LastIndex(s, ".") {
			s = strings.ReplaceAll(s, ".", "")
			s = strings.Replace(s, ",", ".", 1)
		} else {
			s = strings.ReplaceAll(s, ",", "")
		}
	case commas > 1 || (commas == 1 && len(s)-strings.Index(s, ",") == 4):
		s = strings.ReplaceAll(s, ",", "")
	case commas == 1:
		s = strings.Replace(s, ",", ".", 1)
	case dots > 1:
		s = strings.ReplaceAll(s, ".", "")
	}
	v, err := strconv.ParseFloat(s, 64)
	if err != nil || math.IsNaN(v) || math.IsInf(v, 0) {
		return 0, false
	}
	return v * mul / div, true
}

// Dates are days since 1970-01-01 (UTC), so math can add days to them.
const secondsPerDay = 86400

var dateLayouts = []string{"2006-01-02", time.RFC3339, "2006-01-02T15:04:05", "2006-01-02 15:04:05", "2006-01-02 15:04", "2006/01/02"}

// parseDate reads a date as days since 1970-01-01.
func parseDate(s string) (float64, bool) {
	s = strings.TrimSpace(s)
	if len(s) < 8 || s[0] < '0' || s[0] > '9' {
		return 0, false
	}
	for _, l := range dateLayouts {
		if t, err := time.Parse(l, s); err == nil {
			return dayOf(t), true
		}
	}
	return 0, false
}

func dayOf(t time.Time) float64 {
	y, m, d := t.Date()
	return float64(time.Date(y, m, d, 0, 0, 0, 0, time.UTC).Unix() / secondsPerDay)
}

func dayTime(d float64) time.Time { return time.Unix(int64(d)*secondsPerDay, 0).UTC() }

// formatDate writes days since 1970 as a date.
func formatDate(d float64) string { return dayTime(math.Floor(d)).Format("2006-01-02") }

// solutionNow is now, in the server's time zone; tests set it.
var solutionNow = time.Now
