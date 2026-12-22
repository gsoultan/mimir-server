package profile

import (
	"math"
	"slices"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// returnSteps is how many steps the times between rows are counted in,
// at most.
const returnSteps = 14

// returnWidths are the widths a step may have, in days: hours, days,
// weeks and months, so its ends are times people say.
var returnWidths = []float64{1. / 24, 2. / 24, 3. / 24, 6. / 24, 12. / 24, 1, 2, 3, 7, 14, 30, 60, 90, 180, 365}

// returns counts the times between rows in even steps up to a little past
// what 95 in 100 are within, and says what 8 in 10 are within.
func returns(every []float64) ([]*mimirv1.ReturnStep, float64) {
	if len(every) == 0 {
		return nil, 0
	}
	slices.Sort(every)
	far := quantile(every, 0.95)
	width := returnWidths[len(returnWidths)-1]
	for _, w := range returnWidths {
		if far/w < returnSteps-1 {
			width = w
			break
		}
	}
	n := min(returnSteps, int(far/width)+2)
	out := make([]*mimirv1.ReturnStep, n)
	for i := range out {
		out[i] = &mimirv1.ReturnStep{FromDays: float64(i) * width, ToDays: float64(i+1) * width}
	}
	out[n-1].ToDays = 0
	for _, g := range every {
		// A hair more than the step's start, so 3 hours is not 2.9999.
		out[min(n-1, int(g/width+1e-9))].Count++
	}
	return out, quantile(every, 0.8)
}

// months counts how many things have a row in each month.
type months struct {
	from  int // year*12 + month of the first in list
	start int // and of the first row
	list  []*mimirv1.ActiveMonth
}

// maxMonths bounds the months shown, the latest kept.
const maxMonths = 36

func monthOf(t time.Time) int { return t.Year()*12 + int(t.Month()) - 1 }

// monthStart is the first day of month m.
func monthStart(m int) time.Time {
	return time.Date(m/12, time.Month(m%12+1), 1, 0, 0, 0, 0, time.UTC)
}

// newMonths holds the months from first to last; none when they are too
// close together to compare months.
func newMonths(first, last time.Time) *months {
	if last.Sub(first) < 90*day {
		return &months{}
	}
	from, to := monthOf(first), monthOf(last)
	m := &months{from: from}
	for k := from; k <= to; k++ {
		start := monthStart(k)
		m.list = append(m.list, &mimirv1.ActiveMonth{Month: start.Format("2006-01"),
			Partial: first.Truncate(day).After(start) || last.Truncate(day).Before(start.AddDate(0, 1, -1))})
	}
	if cut := len(m.list) - maxMonths; cut > 0 {
		m.from, m.list = m.from+cut, m.list[cut:]
	}
	m.start = from
	return m
}

// add counts one thing by its rows, in order; gone says it went quiet
// after the last.
func (m *months) add(s []int64, gone bool) {
	if len(m.list) == 0 {
		return
	}
	at := func(sec int64) int { return monthOf(time.Unix(sec, 0).UTC()) }
	was := -1
	for _, sec := range s {
		k := at(sec)
		if k != was && k >= m.from {
			m.list[k-m.from].Active++
		}
		was = k
	}
	if k := at(s[0]); k >= m.from && k > m.start {
		m.list[k-m.from].Fresh++
	}
	if k := at(s[len(s)-1]); gone && k >= m.from {
		m.list[k-m.from].Quiet++
	}
}

// seasons compares the months of the year by their rows a day, over the
// months the rows cover whole, and says how often the least seen was. It
// gives nothing until every month has been seen.
func seasons(perDay map[int]int64, start, first, last time.Time) ([]float64, int32) {
	var sum [12]float64
	var seen [12]int
	for k := monthOf(first); k <= monthOf(last); k++ {
		from := monthStart(k)
		to := from.AddDate(0, 1, 0)
		if from.Before(first) || to.AddDate(0, 0, -1).After(last) {
			continue
		}
		rows := int64(0)
		for d := from; d.Before(to); d = d.AddDate(0, 0, 1) {
			rows += perDay[int(d.Sub(start)/day)]
		}
		sum[k%12] += float64(rows) / float64(to.Sub(from)/day)
		seen[k%12]++
	}
	least := slices.Min(seen[:])
	if least == 0 {
		return nil, 0
	}
	out := make([]float64, 12)
	mean := 0.0
	for i := range out {
		out[i] = sum[i] / float64(seen[i])
		mean += out[i] / 12
	}
	if mean == 0 {
		return nil, 0
	}
	for i := range out {
		out[i] = math.Round(out[i]/mean*1000) / 1000
	}
	return out, int32(least)
}
