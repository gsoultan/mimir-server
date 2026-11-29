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

package templates

import (
	"cmp"
	"math"
	"math/rand/v2"
	"slices"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/training"
)

const (
	// MinPictureRows is the fewest rows a table is drawn from; with fewer,
	// the pictures would mostly show chance.
	MinPictureRows = 20
	// pictureRows is how many rows, at most, the pictures are worked
	// out from. A random sample of this many draws a table as well as
	// all of it, and keeps a check quick on a million rows.
	pictureRows = 5000
	// mapPoints is how many rows, at most, are put on the map.
	mapPoints = 400
	// mapAnswers is how many answers the map tells apart by colour.
	mapAnswers = 6
	// togetherColumns is how many columns are compared with each other.
	togetherColumns = 12
	// signalBins is how many steps a number is cut into to see how much
	// it says about the answer.
	signalBins = 10
	// signalClasses is how many answers are told apart when measuring a
	// column; rarer answers count as one.
	signalClasses = 20
	// mapFeatures bounds how many numbers a row becomes on the map.
	mapFeatures = 400
	// answerBins is how many steps a number answer is drawn in.
	answerBins = 20
)

// picColumn is one column as the pictures read it: a number per sampled
// row, the category's place for a category column.
type picColumn struct {
	name      string
	kind      schema.Kind
	values    []string // a category column's values
	off       int      // where its numbers start in a row of tab.X
	v         []float64
	constant  bool
	givesAway bool
}

// Pictures works out the pictures of a table's columns and answers before
// any model learns from it: how much each column says about the answer,
// which columns go together, the rows on a map, and how a number answer is
// spread. It returns nil for a table of fewer than MinPictureRows rows.
// It is deterministic: the same table always draws the same pictures.
func Pictures(tab *training.Table) *mimirv1.DataPictures {
	if tab == nil || tab.Rows < MinPictureRows {
		return nil
	}
	rng := rand.New(rand.NewPCG(1, 2))
	rows := make([]int, tab.Rows)
	for i := range rows {
		rows[i] = i
	}
	if len(rows) > pictureRows {
		rng.Shuffle(len(rows), func(i, j int) { rows[i], rows[j] = rows[j], rows[i] })
		rows = rows[:pictureRows]
		slices.Sort(rows)
	}
	p := &mimirv1.DataPictures{Rows: int64(len(rows))}
	cols := picColumns(tab, rows, p)

	// The answer, as a step per row for measuring columns against it.
	number := tab.Numeric && (tab.Classes == nil || len(tab.Classes) > signalClasses)
	var ans []int
	var rising []float64 // the answer as a number, for with_answer
	switch {
	case number:
		v := make([]float64, len(rows))
		for i, r := range rows {
			v[i] = float64(tab.V[r])
		}
		ans, rising = steps(v, signalBins), v
	case tab.Classes != nil && len(tab.Y) == tab.Rows:
		ans = classSteps(tab, rows)
		if len(tab.Classes) == 2 {
			p.RisingAnswer = tab.Classes[1]
			rising = make([]float64, len(rows))
			for i, r := range rows {
				rising[i] = float64(tab.Y[r])
			}
		}
	}

	if ans != nil && entropy(ans) > 0 {
		h := entropy(ans)
		shuffled := slices.Clone(ans)
		for _, c := range cols {
			if c.kind == schema.Text || c.kind == schema.Photo {
				continue
			}
			x := steps(c.v, signalBins)
			if c.kind == schema.Category || c.kind == schema.YesNo {
				x = codes(c.v)
			}
			// Measured on a few rows, any column seems to say something
			// about the answer by chance; take away what it says about
			// the same answers shuffled.
			chance := 0.0
			for range 3 {
				rng.Shuffle(len(shuffled), func(i, j int) { shuffled[i], shuffled[j] = shuffled[j], shuffled[i] })
				chance += mutual(x, shuffled) / 3
			}
			s := &mimirv1.ColumnSignal{Column: c.name, GivesAway: c.givesAway, Score: float32(clamp((mutual(x, ans)-chance)/h, 0, 1))}
			if rising != nil && !c.constant && (c.kind == schema.Number || c.kind == schema.YesNo) {
				w := float32(spearman(c.v, rising))
				s.WithAnswer = &w
			}
			p.Signals = append(p.Signals, s)
		}
		slices.SortStableFunc(p.Signals, func(a, b *mimirv1.ColumnSignal) int { return cmp.Compare(b.Score, a.Score) })
	}

	together(p, cols)
	placeRows(p, tab, rows, cols, number, rng)
	if number {
		answerSpread(p, tab.V)
	}
	return p
}

// picColumns reads the sampled rows of each column the pictures can
// draw, and names those they can't in p.LeftOut.
func picColumns(tab *training.Table, rows []int, p *mimirv1.DataPictures) []picColumn {
	f := len(tab.Features)
	var cols []picColumn
	off := 0
	for j, col := range tab.Columns {
		at := off
		off += col.Width()
		prof := training.Profile{}
		if j < len(tab.Profile) {
			prof = tab.Profile[j]
		}
		cc := &mimirv1.ColumnCheck{Found: col.Name, FoundKind: string(col.Kind), Empty: int64(prof.Empty), Distinct: int64(prof.Distinct)}
		switch {
		case col.Kind == schema.Text || col.Kind == schema.Photo || IsID(cc, int64(tab.Rows)):
			p.LeftOut = append(p.LeftOut, col.Name)
			continue
		case col.Kind != schema.Number && col.Kind != schema.YesNo && col.Kind != schema.Category:
			continue
		}
		c := picColumn{name: col.Name, kind: col.Kind, values: col.Values, off: at, givesAway: prof.TellsAnswer, v: make([]float64, len(rows))}
		for i, r := range rows {
			x := tab.X[r*f : (r+1)*f]
			if col.Kind == schema.Category {
				k := slices.Index(x[at:at+len(col.Values)], 1)
				if k < 0 {
					k = len(col.Values)
				}
				c.v[i] = float64(k)
			} else {
				c.v[i] = float64(x[at])
			}
		}
		c.constant = !slices.ContainsFunc(c.v, func(v float64) bool { return v != c.v[0] })
		cols = append(cols, c)
	}
	return cols
}

// classSteps gives each sampled row its answer's place among the most
// common signalClasses answers, the rest sharing one more place.
func classSteps(tab *training.Table, rows []int) []int {
	n := make([]int, len(tab.Classes))
	for _, r := range rows {
		n[tab.Y[r]]++
	}
	order := make([]int, len(n))
	for i := range order {
		order[i] = i
	}
	slices.SortStableFunc(order, func(a, b int) int { return cmp.Compare(n[b], n[a]) })
	place := make([]int, len(n))
	for i, c := range order {
		place[c] = min(i, signalClasses)
	}
	out := make([]int, len(rows))
	for i, r := range rows {
		out[i] = place[tab.Y[r]]
	}
	return out
}

// together compares the number and yes-or-no columns with each other,
// those that say most about the answer first.
func together(p *mimirv1.DataPictures, cols []picColumn) {
	byName := map[string]*picColumn{}
	var names []string
	for i, c := range cols {
		if !c.constant && (c.kind == schema.Number || c.kind == schema.YesNo) {
			byName[c.name] = &cols[i]
			names = append(names, c.name)
		}
	}
	if len(p.Signals) > 0 {
		var ranked []string
		for _, s := range p.Signals {
			if byName[s.Column] != nil {
				ranked = append(ranked, s.Column)
			}
		}
		names = ranked
	}
	names = names[:min(len(names), togetherColumns)]
	if len(names) < 2 {
		return
	}
	ranks := make([][]float64, len(names))
	for i, name := range names {
		ranks[i] = rank(byName[name].v)
	}
	p.Together = names
	p.Matrix = make([]float32, len(names)*len(names))
	for i := range names {
		p.Matrix[i*len(names)+i] = 1
		for j := range i {
			r := float32(pearson(ranks[i], ranks[j]))
			p.Matrix[i*len(names)+j], p.Matrix[j*len(names)+i] = r, r
		}
	}
}

// placeRows puts a sample of rows on the two sides that keep most of how
// they differ (principal components), and says how often rows near each
// other share an answer.
func placeRows(p *mimirv1.DataPictures, tab *training.Table, rows []int, cols []picColumn, number bool, rng *rand.Rand) {
	f := len(tab.Features)
	// Each column becomes numbers scaled to the same spread; a category
	// becomes one number per value, weighed so that it counts about as
	// much as one column whatever its number of values.
	type feature struct {
		at     int
		weight float64
	}
	var feats []feature
	for _, c := range cols {
		if c.constant {
			continue
		}
		if c.kind == schema.Category {
			w := 1 / math.Sqrt(float64(max(len(c.values), 1)))
			for k := range c.values {
				feats = append(feats, feature{c.off + k, w})
			}
		} else {
			feats = append(feats, feature{c.off, 1})
		}
		if len(feats) >= mapFeatures {
			feats = feats[:mapFeatures]
			break
		}
	}
	n, d := len(rows), len(feats)
	z := make([]float64, n*d)
	kept := feats[:0]
	cz := 0
	for _, ft := range feats {
		mean, sq := 0.0, 0.0
		for _, r := range rows {
			mean += float64(tab.X[r*f+ft.at])
		}
		mean /= float64(n)
		for _, r := range rows {
			dv := float64(tab.X[r*f+ft.at]) - mean
			sq += dv * dv
		}
		sd := math.Sqrt(sq / float64(n))
		if sd == 0 {
			continue
		}
		for i, r := range rows {
			z[i*d+cz] = (float64(tab.X[r*f+ft.at]) - mean) / sd * ft.weight
		}
		kept = append(kept, ft)
		cz++
	}
	if cz < 2 {
		return
	}
	// Squeeze out the columns that turned out flat.
	if cz < d {
		for i := range n {
			copy(z[i*cz:(i+1)*cz], z[i*d:i*d+cz])
		}
		z = z[:n*cz]
		d = cz
	}
	total := 0.0
	for _, v := range z {
		total += v * v
	}
	v1, l1 := topDirection(z, n, d, nil, rng)
	v2, l2 := topDirection(z, n, d, v1, rng)
	if total > 0 {
		p.MapKept = float32(clamp((l1+l2)/total, 0, 1))
	}

	// Which answers get a colour of their own.
	place := map[int32]int32{}
	if !number && tab.Classes != nil && len(tab.Y) == tab.Rows {
		n := make([]int, len(tab.Classes))
		for _, r := range rows {
			n[tab.Y[r]]++
		}
		order := make([]int, len(n))
		for i := range order {
			order[i] = i
		}
		slices.SortStableFunc(order, func(a, b int) int { return cmp.Compare(n[b], n[a]) })
		for i, c := range order[:min(len(order), mapAnswers)] {
			if n[c] == 0 {
				break
			}
			place[int32(c)] = int32(i)
			p.MapAnswers = append(p.MapAnswers, tab.Classes[c])
		}
	}
	answerOf := func(r int) int32 {
		if len(p.MapAnswers) == 0 {
			return -1
		}
		if a, ok := place[tab.Y[r]]; ok {
			return a
		}
		return -1
	}

	// Pick the rows to draw: a few of every coloured answer first, so
	// a rare answer still shows, then the rest at random.
	order := rng.Perm(n)
	picked := make([]bool, n)
	var chosen []int
	if len(p.MapAnswers) > 1 {
		each := make([]int, len(p.MapAnswers)+1)
		for _, i := range order {
			a := answerOf(rows[i]) + 1
			if each[a] < mapPoints/(2*len(each)) {
				each[a]++
				picked[i] = true
				chosen = append(chosen, i)
			}
		}
	}
	for _, i := range order {
		if len(chosen) >= mapPoints {
			break
		}
		if !picked[i] {
			picked[i] = true
			chosen = append(chosen, i)
		}
	}
	slices.Sort(chosen)
	for _, i := range chosen {
		row := z[i*d : (i+1)*d]
		pt := &mimirv1.MapPoint{X: float32(dot(row, v1)), Y: float32(dot(row, v2)), Answer: answerOf(rows[i])}
		if number || tab.Numeric && len(tab.V) == tab.Rows {
			pt.Value = float64(tab.V[rows[i]])
		}
		p.Points = append(p.Points, pt)
	}
	neighbours(p, number && len(tab.V) == tab.Rows)
}

// neighbours says how often each point's 5 nearest neighbours on the map
// share its answer, against how often they would by chance; for a number
// answer, how closely a point's value follows its neighbours'.
func neighbours(p *mimirv1.DataPictures, number bool) {
	pts := p.Points
	const k = 5
	if len(pts) <= k || !number && len(p.MapAnswers) < 2 {
		return
	}
	type near struct {
		i int
		d float64
	}
	agree, own, around := 0.0, make([]float64, len(pts)), make([]float64, len(pts))
	ds := make([]near, 0, len(pts))
	for i, a := range pts {
		ds = ds[:0]
		for j, b := range pts {
			if j != i {
				dx, dy := float64(a.X-b.X), float64(a.Y-b.Y)
				ds = append(ds, near{j, dx*dx + dy*dy})
			}
		}
		slices.SortFunc(ds, func(x, y near) int { return cmp.Or(cmp.Compare(x.d, y.d), cmp.Compare(x.i, y.i)) })
		same, sum := 0, 0.0
		for _, nb := range ds[:k] {
			if pts[nb.i].Answer == a.Answer {
				same++
			}
			sum += pts[nb.i].Value
		}
		agree += float64(same) / k
		own[i], around[i] = a.Value, sum/k
	}
	if number {
		p.MapNeighbours = float32(spearman(own, around))
		return
	}
	p.MapNeighbours = float32(agree / float64(len(pts)))
	count := map[int32]int{}
	for _, pt := range pts {
		count[pt.Answer]++
	}
	chance := 0.0
	for _, c := range count {
		s := float64(c) / float64(len(pts))
		chance += s * s
	}
	p.MapChance = float32(chance)
}

// answerSpread counts a number answer's values in answerBins even steps,
// between the values that 1 in 200 rows are below and 1 in 200 above, so
// a few very large or small values don't flatten the rest.
func answerSpread(p *mimirv1.DataPictures, v []float32) {
	if len(v) == 0 {
		return
	}
	s := make([]float64, len(v))
	for i, x := range v {
		s[i] = float64(x)
	}
	slices.Sort(s)
	lo, hi := s[int(float64(len(s)-1)*0.005)], s[int(math.Ceil(float64(len(s)-1)*0.995))]
	if lo == hi {
		lo, hi = s[0], s[len(s)-1]
	}
	p.AnswerClipped = s[0] < lo || s[len(s)-1] > hi
	if lo == hi {
		p.AnswerBins = []*mimirv1.AnswerBin{{From: lo, To: hi, Count: int64(len(s))}}
		return
	}
	step := (hi - lo) / answerBins
	p.AnswerBins = make([]*mimirv1.AnswerBin, answerBins)
	for i := range p.AnswerBins {
		p.AnswerBins[i] = &mimirv1.AnswerBin{From: lo + float64(i)*step, To: lo + float64(i+1)*step}
	}
	p.AnswerBins[answerBins-1].To = hi
	for _, x := range s {
		i := int((x - lo) / step)
		p.AnswerBins[min(max(i, 0), answerBins-1)].Count++
	}
}

// topDirection finds the direction along which the rows of z (n × d)
// spread the most, other than along not, by power iteration; it returns
// it with the spread along it (the sum of squares).
func topDirection(z []float64, n, d int, not []float64, rng *rand.Rand) ([]float64, float64) {
	v := make([]float64, d)
	for i := range v {
		v[i] = rng.Float64() - 0.5
	}
	u := make([]float64, n)
	l := 0.0
	for range 100 {
		if not != nil {
			axpy(-dot(v, not), not, v)
		}
		if !normalize(v) {
			return v, 0
		}
		for i := range n {
			u[i] = dot(z[i*d:(i+1)*d], v)
		}
		w := make([]float64, d)
		for i := range n {
			axpy(u[i], z[i*d:(i+1)*d], w)
		}
		next := math.Sqrt(dot(w, w))
		v = w
		if math.Abs(next-l) <= 1e-9*max(next, 1) {
			l = next
			break
		}
		l = next
	}
	if not != nil {
		axpy(-dot(v, not), not, v)
	}
	normalize(v)
	// Point it the same way every time: its largest part positive.
	big := 0
	for i := range v {
		if math.Abs(v[i]) > math.Abs(v[big]) {
			big = i
		}
	}
	if v[big] < 0 {
		for i := range v {
			v[i] = -v[i]
		}
	}
	return v, l
}

func dot(a, b []float64) float64 {
	s := 0.0
	for i := range a {
		s += a[i] * b[i]
	}
	return s
}

func axpy(a float64, x, y []float64) {
	for i := range x {
		y[i] += a * x[i]
	}
}

func normalize(v []float64) bool {
	n := math.Sqrt(dot(v, v))
	if n == 0 || math.IsNaN(n) {
		return false
	}
	for i := range v {
		v[i] /= n
	}
	return true
}

// steps cuts numbers into at most k steps of about as many rows each;
// equal numbers always share a step.
func steps(v []float64, k int) []int {
	s := slices.Clone(v)
	slices.Sort(s)
	var cuts []float64
	for i := 1; i < k; i++ {
		c := s[i*len(s)/k]
		if len(cuts) == 0 || c > cuts[len(cuts)-1] {
			cuts = append(cuts, c)
		}
	}
	out := make([]int, len(v))
	for i, x := range v {
		at, found := slices.BinarySearch(cuts, x)
		if found {
			at++
		}
		out[i] = at
	}
	return out
}

// codes numbers the different values of v from 0.
func codes(v []float64) []int {
	seen := map[float64]int{}
	out := make([]int, len(v))
	for i, x := range v {
		c, ok := seen[x]
		if !ok {
			c = len(seen)
			seen[x] = c
		}
		out[i] = c
	}
	return out
}

// entropy is how uncertain a value is, in nats.
func entropy(a []int) float64 {
	n := map[int]int{}
	for _, x := range a {
		n[x]++
	}
	h := 0.0
	for _, c := range n {
		p := float64(c) / float64(len(a))
		h -= p * math.Log(p)
	}
	return h
}

// mutual is how much knowing a says about b, in nats.
func mutual(a, b []int) float64 {
	type pair struct{ a, b int }
	joint, na, nb := map[pair]int{}, map[int]int{}, map[int]int{}
	for i := range a {
		joint[pair{a[i], b[i]}]++
		na[a[i]]++
		nb[b[i]]++
	}
	n := float64(len(a))
	m := 0.0
	for k, c := range joint {
		pj := float64(c) / n
		m += pj * math.Log(pj*n*n/(float64(na[k.a])*float64(nb[k.b])))
	}
	return max(m, 0)
}

// rank gives each value its place in order from 1, equal values sharing
// their average place.
func rank(v []float64) []float64 {
	idx := make([]int, len(v))
	for i := range idx {
		idx[i] = i
	}
	slices.SortStableFunc(idx, func(a, b int) int { return cmp.Compare(v[a], v[b]) })
	out := make([]float64, len(v))
	for i := 0; i < len(idx); {
		j := i
		for j < len(idx) && v[idx[j]] == v[idx[i]] {
			j++
		}
		r := float64(i+j+1) / 2
		for _, at := range idx[i:j] {
			out[at] = r
		}
		i = j
	}
	return out
}

// pearson is how closely b rises and falls with a, -1 to 1; 0 when
// either never changes.
func pearson(a, b []float64) float64 {
	n := float64(len(a))
	if n == 0 {
		return 0
	}
	ma, mb := 0.0, 0.0
	for i := range a {
		ma += a[i]
		mb += b[i]
	}
	ma, mb = ma/n, mb/n
	sab, saa, sbb := 0.0, 0.0, 0.0
	for i := range a {
		da, db := a[i]-ma, b[i]-mb
		sab += da * db
		saa += da * da
		sbb += db * db
	}
	if saa == 0 || sbb == 0 {
		return 0
	}
	return clamp(sab/math.Sqrt(saa*sbb), -1, 1)
}

// spearman is pearson on the values' places in order, so it follows a
// rise that isn't a straight line and isn't thrown by a few huge values.
func spearman(a, b []float64) float64 { return pearson(rank(a), rank(b)) }

func clamp(v, lo, hi float64) float64 { return min(max(v, lo), hi) }
