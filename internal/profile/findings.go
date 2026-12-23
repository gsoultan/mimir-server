package profile

import (
	"math"
	"strconv"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

// findings lists what's worth a look, most important first.
func findings(p *mimirv1.DataProfile, cols []*column, read []tidy.Column) []*mimirv1.ProfileFinding {
	var out []*mimirv1.ProfileFinding
	add := func(f *mimirv1.ProfileFinding) { out = append(out, f) }
	if a := p.Answer; a != nil {
		for _, c := range a.GivesAway {
			add(&mimirv1.ProfileFinding{Code: "gives_away", Level: "bad", Column: c})
		}
	}
	for _, c := range read {
		if c.Doubt == "" {
			continue
		}
		f := &mimirv1.ProfileFinding{Code: "read_" + string(c.Doubt), Level: "warn", Column: c.Name, Values: []string{c.Cell, c.Read}}
		if c.Doubt == tidy.Thousands {
			f.Level = "info"
		}
		add(f)
	}
	if p.Duplicates > 0 {
		add(&mimirv1.ProfileFinding{Code: "duplicates", Level: "warn", Count: p.Duplicates, Total: p.Read})
	}
	if t := p.Time; t != nil {
		for _, g := range t.Gaps {
			add(&mimirv1.ProfileFinding{Code: "gap", Level: "warn", Column: p.When, Count: int64(g.Days), Values: []string{g.From, g.To}})
		}
		if t.QuietCount > 0 {
			f := &mimirv1.ProfileFinding{Code: "quiet", Level: "warn", Column: p.Who, Count: t.QuietCount, Total: t.Things}
			for _, q := range t.Quiet[:min(3, len(t.Quiet))] {
				f.Values = append(f.Values, q.Id)
			}
			add(f)
		}
		if f := trend(t); f != nil {
			add(f)
		}
		if f := shortLast(t); f != nil {
			add(f)
		}
		if t.Future > 0 {
			add(&mimirv1.ProfileFinding{Code: "future", Level: "warn", Column: p.When, Count: t.Future})
		}
	}
	for i, c := range p.Columns {
		if c.Kind == "number" {
			if f := codeFinding(c, cols[i]); f != nil {
				add(f)
			}
		}
	}
	for i, c := range p.Columns {
		if c.Kind == "category" || c.Kind == "yesno" {
			if f := variants(c, cols[i]); f != nil {
				add(f)
			}
		}
	}
	for _, c := range p.Columns {
		if empty := p.Read - c.Filled; p.Read > 0 && c.Filled > 0 && float64(empty) > 0.05*float64(p.Read) {
			add(&mimirv1.ProfileFinding{Code: "empty", Level: "warn", Column: c.Name, Count: empty, Total: p.Read})
		}
	}
	if t := p.Time; t != nil && t.Days >= 28 {
		var sum int64
		for _, n := range t.Weekdays {
			sum += n
		}
		for d, n := range t.Weekdays {
			if n == 0 && sum/6 >= 5 {
				add(&mimirv1.ProfileFinding{Code: "no_day", Level: "info", Column: p.When, Count: int64(d)})
			}
		}
	}
	for _, c := range p.Columns {
		if c.Kind == "same" && c.Filled > 0 && len(c.Top) > 0 {
			add(&mimirv1.ProfileFinding{Code: "same", Level: "info", Column: c.Name, Values: []string{c.Top[0].Value}})
		}
	}
	warned := false
	for _, f := range out {
		warned = warned || f.Level == "bad" || f.Level == "warn"
	}
	if !warned && p.Read > 0 {
		add(&mimirv1.ProfileFinding{Code: "ok", Level: "ok", Count: p.Read})
	}
	return out
}

// trend compares rows a step at the start with the end, leaving out a
// last step that isn't full.
func trend(t *mimirv1.TimeProfile) *mimirv1.ProfileFinding {
	b := t.Buckets
	if t.LastPartial && len(b) > 0 {
		b = b[:len(b)-1]
	}
	if len(b) < 16 {
		return nil
	}
	n := min(13, len(b)/4)
	start, end := mean(b[:n]), mean(b[len(b)-n:])
	if start <= 0 || math.Abs(end-start)/start < 0.3 {
		return nil
	}
	return &mimirv1.ProfileFinding{Code: "trend", Level: "warn", A: start, B: end, Count: int64(n)}
}

func shortLast(t *mimirv1.TimeProfile) *mimirv1.ProfileFinding {
	b := t.Buckets
	if !t.LastPartial || len(b) < 4 {
		return nil
	}
	usual := mean(b[max(0, len(b)-9) : len(b)-1])
	if last := float64(b[len(b)-1]); last < 0.6*usual {
		return &mimirv1.ProfileFinding{Code: "short_last", Level: "info", Count: b[len(b)-1], A: usual}
	}
	return nil
}

func mean(v []int64) float64 {
	if len(v) == 0 {
		return 0
	}
	var s int64
	for _, x := range v {
		s += x
	}
	return float64(s) / float64(len(v))
}

func codeFinding(cp *mimirv1.ColumnProfile, c *column) *mimirv1.ProfileFinding {
	codes := c.codes()
	if len(codes) == 0 {
		return nil
	}
	f := &mimirv1.ProfileFinding{Code: "code", Level: "warn", Column: cp.Name, A: cp.Min, B: cp.Max}
	for v, n := range c.counts {
		if x, ok := number(v); ok && codes[x] {
			f.Count += n
			f.Values = append(f.Values, strconv.FormatFloat(x, 'f', -1, 64))
		}
	}
	return f
}

// variants finds one value written several ways: "Jakarta", "jakarta"
// and "JAKARTA ".
func variants(cp *mimirv1.ColumnProfile, c *column) *mimirv1.ProfileFinding {
	if c.more {
		return nil
	}
	groups := map[string][]string{}
	for v := range c.counts {
		k := strings.Join(strings.Fields(strings.ToLower(v)), " ")
		groups[k] = append(groups[k], v)
	}
	if len(groups) == len(c.counts) {
		return nil
	}
	f := &mimirv1.ProfileFinding{Code: "variants", Level: "warn", Column: cp.Name, Count: int64(len(groups)), Total: int64(len(c.counts))}
	// The example is the most common value that's written more than one way.
	var biggest []string
	var most int64
	for _, g := range groups {
		if len(g) < 2 {
			continue
		}
		var n int64
		for _, v := range g {
			n += c.counts[v]
		}
		if n > most || (n == most && strings.Join(g, "") < strings.Join(biggest, "")) {
			biggest, most = g, n
		}
	}
	sortByCount(biggest, c.counts)
	f.Values = biggest[:min(3, len(biggest))]
	return f
}

func sortByCount(v []string, counts map[string]int64) {
	for i := 1; i < len(v); i++ {
		for j := i; j > 0 && (counts[v[j]] > counts[v[j-1]] || counts[v[j]] == counts[v[j-1]] && v[j] < v[j-1]); j-- {
			v[j], v[j-1] = v[j-1], v[j]
		}
	}
}
