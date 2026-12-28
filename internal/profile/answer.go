package profile

import (
	"math"
	"slices"
	"sort"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/leak"
)

var positive = map[string]bool{"yes": true, "true": true, "1": true, "y": true, "ya": true, "t": true}

// answerProfile compares each column on its own with the answer, over the
// kept rows: the share of the focus answer (or the answer's average) for
// each of a column's common values, or for five ranges of a number.
func answerProfile(rows [][]string, cols []*mimirv1.ColumnProfile, answer, who int, codes []map[float64]bool) *mimirv1.AnswerProfile {
	ac := cols[answer]
	ap := &mimirv1.AnswerProfile{Column: ac.Name, Number: ac.Kind == "number", Values: ac.Top}
	if !ap.Number {
		ap.Focus = focus(ac.Top)
		if ap.Focus == "" {
			return ap
		}
	}
	// y is the answer as a number: 1 for the focus answer, or its value.
	y := func(r []string) (float64, bool) {
		v := r[answer]
		if v == "" {
			return 0, false
		}
		if ap.Number {
			f, ok := number(v)
			if ok && codes[answer][f] {
				return 0, false
			}
			return f, ok
		}
		if v == ap.Focus {
			return 1, true
		}
		return 0, true
	}
	var spread float64 = 1
	if ap.Number {
		var ys []float64
		for _, r := range rows {
			if f, ok := y(r); ok {
				ys = append(ys, f)
			}
		}
		spread = std(ys)
		if spread == 0 {
			return ap
		}
	}
	for j, c := range cols {
		if j == answer || j == who {
			continue
		}
		switch c.Kind {
		case "number", "category", "yesno":
		default:
			continue
		}
		if givesAway(rows, j, answer) || c.Kind == "number" && (ap.Number || len(ap.Values) == 2) && numberGivesAway(rows, j, y, ap.Number) {
			ap.GivesAway = append(ap.GivesAway, c.Name)
			continue
		}
		var link *mimirv1.AnswerLink
		if c.Kind == "number" && c.Distinct > 6 {
			link = ranges(rows, j, y, codes[j])
		} else {
			link = values(rows, j, y)
		}
		if link == nil || len(link.Groups) < 2 {
			continue
		}
		lo, hi := math.Inf(1), math.Inf(-1)
		for _, g := range link.Groups {
			lo, hi = math.Min(lo, g.Value), math.Max(hi, g.Value)
		}
		link.Column, link.Spread = c.Name, (hi-lo)/spread
		ap.Links = append(ap.Links, link)
	}
	sort.SliceStable(ap.Links, func(i, j int) bool { return ap.Links[i].Spread > ap.Links[j].Spread })
	if len(ap.Links) > 6 {
		ap.Links = ap.Links[:6]
	}
	return ap
}

// focus picks the answer whose share is shown: "yes" for a yes-or-no
// answer, the rarer of two.
func focus(top []*mimirv1.ValueCount) string {
	if len(top) < 2 {
		return ""
	}
	for _, v := range top {
		if positive[strings.ToLower(v.Value)] && len(top) == 2 {
			return v.Value
		}
	}
	if len(top) == 2 {
		return top[1].Value
	}
	// Of more, the rarest that's still common enough to say something
	// about: a fault among readings that are mostly fine.
	var total int64
	for _, v := range top {
		total += v.Count
	}
	pick := top[0]
	for _, v := range top {
		if float64(v.Count) >= 0.01*float64(total) {
			pick = v
		}
	}
	return pick.Value
}

func std(v []float64) float64 {
	if len(v) < 2 {
		return 0
	}
	var m float64
	for _, f := range v {
		m += f
	}
	m /= float64(len(v))
	var s float64
	for _, f := range v {
		s += (f - m) * (f - m)
	}
	return math.Sqrt(s / float64(len(v)-1))
}

// givesAway says a column's values each go with one answer in nearly
// every row, so a model would copy it: a second copy of the answer, or a
// decision made from it.
func givesAway(rows [][]string, col, answer int) bool {
	by := map[string]map[string]int{}
	n := 0
	for _, r := range rows {
		x, a := r[col], r[answer]
		if x == "" || a == "" {
			continue
		}
		if by[x] == nil {
			if len(by) > 1000 {
				return false
			}
			by[x] = map[string]int{}
		}
		by[x][a]++
		n++
	}
	// Each value must hold many rows, so a number column that happens to
	// sort the answers (amounts up to 34 are yes) isn't called a copy.
	if n < 30 || len(by) < 2 || len(by) > n/10 {
		return false
	}
	answers := map[string]bool{}
	pure := 0
	for _, m := range by {
		best, bestA := 0, ""
		for a, k := range m {
			if k > best {
				best, bestA = k, a
			}
		}
		pure += best
		answers[bestA] = true
	}
	return len(answers) >= 2 && float64(pure) >= 0.99*float64(n)
}

// numberGivesAway reports whether number column col alone gives the
// answer away (see package leak): one cut-off of it sorts a yes-or-no
// answer almost every time, or it moves with a number answer almost on a
// straight line. Of several answers, one is often told apart by a single
// number for real, so they aren't judged. Codes such as -1 count as numbers here: "-1 until it
// closed" gives away whether it closed.
func numberGivesAway(rows [][]string, col int, y func([]string) (float64, bool), numberAnswer bool) bool {
	var xs, ys []float64
	for _, r := range rows {
		f, ok := y(r)
		if !ok {
			continue
		}
		x, ok := number(r[col])
		if !ok {
			x = math.NaN()
		}
		xs, ys = append(xs, x), append(ys, f)
	}
	if numberAnswer {
		return leak.Line(xs, ys)
	}
	is := make([]bool, len(ys))
	for i, f := range ys {
		is[i] = f == 1
	}
	return leak.Cut(xs, is)
}

func values(rows [][]string, col int, y func([]string) (float64, bool)) *mimirv1.AnswerLink {
	type acc struct {
		n   int64
		sum float64
	}
	by := map[string]*acc{}
	total := 0
	for _, r := range rows {
		x := r[col]
		f, ok := y(r)
		if x == "" || !ok {
			continue
		}
		a := by[x]
		if a == nil {
			if len(by) > 5000 {
				continue
			}
			a = &acc{}
			by[x] = a
		}
		a.n++
		a.sum += f
		total++
	}
	least := max(10, int64(total/100))
	link := &mimirv1.AnswerLink{}
	for v, a := range by {
		if a.n >= least {
			link.Groups = append(link.Groups, &mimirv1.AnswerGroup{Label: v, Rows: a.n, Value: a.sum / float64(a.n)})
		}
	}
	sort.Slice(link.Groups, func(i, j int) bool {
		if link.Groups[i].Rows != link.Groups[j].Rows {
			return link.Groups[i].Rows > link.Groups[j].Rows
		}
		return link.Groups[i].Label < link.Groups[j].Label
	})
	if len(link.Groups) > 6 {
		link.Groups = link.Groups[:6]
	}
	return link
}

func ranges(rows [][]string, col int, y func([]string) (float64, bool), codes map[float64]bool) *mimirv1.AnswerLink {
	type pair struct{ x, y float64 }
	var ps []pair
	for _, r := range rows {
		x, ok := number(r[col])
		if !ok || codes[x] {
			continue
		}
		f, ok := y(r)
		if !ok {
			continue
		}
		ps = append(ps, pair{x, f})
	}
	if len(ps) < 50 {
		return nil
	}
	slices.SortFunc(ps, func(a, b pair) int {
		switch {
		case a.x < b.x:
			return -1
		case a.x > b.x:
			return 1
		}
		return 0
	})
	link := &mimirv1.AnswerLink{Range: true}
	prev := 0
	for g := range 5 {
		lo, hi := max(g*len(ps)/5, prev), max((g+1)*len(ps)/5, prev)
		// Keep equal values in one group.
		for hi < len(ps) && hi > 0 && ps[hi].x == ps[hi-1].x {
			hi++
		}
		prev = hi
		if lo >= hi {
			continue
		}
		var sum float64
		for _, p := range ps[lo:hi] {
			sum += p.y
		}
		link.Groups = append(link.Groups, &mimirv1.AnswerGroup{From: ps[lo].x, To: ps[hi-1].x, Rows: int64(hi - lo), Value: sum / float64(hi-lo)})
	}
	return link
}
