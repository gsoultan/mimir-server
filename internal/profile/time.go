package profile

import (
	"bytes"
	"encoding/csv"
	"errors"
	"io"
	"math"
	"slices"
	"sort"
	"strings"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

const day = 24 * time.Hour

// timeProfile reads the when column (and the who column of a history) a
// second time and says how the rows spread over time.
func timeProfile(b []byte, when, who int, now time.Time) *mimirv1.TimeProfile {
	cr := csv.NewReader(bytes.NewReader(b))
	cr.FieldsPerRecord = -1
	cr.TrimLeadingSpace = true
	cr.ReuseRecord = true
	if _, err := cr.Read(); err != nil {
		return nil
	}
	var stamps []int64 // seconds, every row with a date
	things := map[string][]int64{}
	hasTime := false
	read := 0
	for read < maxRead {
		rec, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil || when >= len(rec) {
			continue
		}
		read++
		t, ok := date(strings.TrimSpace(rec[when]))
		if !ok {
			continue
		}
		if t.Hour() != 0 || t.Minute() != 0 {
			hasTime = true
		}
		s := t.Unix()
		stamps = append(stamps, s)
		if who >= 0 && who < len(rec) {
			if id := strings.TrimSpace(rec[who]); id != "" {
				things[id] = append(things[id], s)
			}
		}
	}
	if len(stamps) == 0 {
		return nil
	}
	slices.Sort(stamps)
	first, last := time.Unix(stamps[0], 0).UTC(), time.Unix(stamps[len(stamps)-1], 0).UTC()
	firstDay, lastDay := first.Truncate(day), last.Truncate(day)
	days := int(lastDay.Sub(firstDay)/day) + 1
	tp := &mimirv1.TimeProfile{From: firstDay.Format(time.DateOnly), To: lastDay.Format(time.DateOnly), Days: int32(days)}

	// Steps start on the Monday on or before the first day.
	start := firstDay.AddDate(0, 0, -((int(firstDay.Weekday()) + 6) % 7))
	step := 7
	if days > 730 {
		step = 30
	}
	n := int(lastDay.Sub(start)/day)/step + 1
	tp.BucketStart, tp.BucketDays = start.Format(time.DateOnly), int32(step)
	tp.Buckets = make([]int64, n)
	tp.Weekdays = make([]int64, 7)
	if hasTime {
		tp.Hours = make([]int64, 24)
	}
	perDay := map[int]int64{}
	today := now.UTC().Truncate(day).Add(day)
	for _, s := range stamps {
		t := time.Unix(s, 0).UTC()
		d := int(t.Truncate(day).Sub(start) / day)
		tp.Buckets[d/step]++
		tp.Weekdays[(int(t.Weekday())+6)%7]++
		if hasTime {
			tp.Hours[t.Hour()]++
		}
		perDay[d]++
		if !t.Before(today) {
			tp.Future++
		}
	}
	lastEnd := start.AddDate(0, 0, n*step-1)
	tp.LastPartial = lastEnd.After(lastDay)
	tp.Gaps = gaps(perDay, start)
	tp.Months, tp.MonthsSeen = seasons(perDay, start, firstDay, lastDay)
	if who >= 0 {
		history(tp, things, last)
	}
	return tp
}

// gaps finds stretches with no rows that are much longer than the usual
// gap between days that have rows, so a weekend doesn't count.
func gaps(perDay map[int]int64, start time.Time) []*mimirv1.TimeGap {
	ds := make([]int, 0, len(perDay))
	for d := range perDay {
		ds = append(ds, d)
	}
	sort.Ints(ds)
	if len(ds) < 10 {
		return nil
	}
	steps := make([]float64, 0, len(ds)-1)
	for i := 1; i < len(ds); i++ {
		steps = append(steps, float64(ds[i]-ds[i-1]))
	}
	s := slices.Clone(steps)
	slices.Sort(s)
	usual := quantile(s, 0.9)
	limit := max(3, int(math.Ceil(4*usual)))
	var out []*mimirv1.TimeGap
	for i := 1; i < len(ds); i++ {
		missing := ds[i] - ds[i-1] - 1
		if missing >= limit {
			from := start.AddDate(0, 0, ds[i-1]+1)
			to := start.AddDate(0, 0, ds[i]-1)
			out = append(out, &mimirv1.TimeGap{From: from.Format(time.DateOnly), To: to.Format(time.DateOnly), Days: int32(missing)})
		}
	}
	sort.SliceStable(out, func(i, j int) bool { return out[i].Days > out[j].Days })
	if len(out) > 5 {
		out = out[:5]
	}
	return out
}

// history says how often each thing has a row, which have the most, and
// which have gone quiet.
func history(tp *mimirv1.TimeProfile, things map[string][]int64, last time.Time) {
	tp.Things = int64(len(things))
	type thing struct {
		id   string
		rows int
		gap  float64
		s    []int64
	}
	all := make([]thing, 0, len(things))
	first := last.Unix()
	var usual, every []float64
	for id, s := range things {
		slices.Sort(s)
		first = min(first, s[0])
		u := slices.Compact(slices.Clone(s))
		th := thing{id: id, rows: len(s), s: s}
		if len(u) >= 3 {
			g := make([]float64, 0, len(u)-1)
			for i := 1; i < len(u); i++ {
				g = append(g, float64(u[i]-u[i-1])/86400)
			}
			every = append(every, g...)
			slices.Sort(g)
			th.gap = quantile(g, 0.5)
			usual = append(usual, th.gap)
		}
		all = append(all, th)
	}
	if len(usual) > 0 {
		slices.Sort(usual)
		tp.GapDays, tp.GapLow, tp.GapHigh = quantile(usual, 0.5), quantile(usual, 0.25), quantile(usual, 0.75)
	}
	proto := func(t thing) *mimirv1.ThingProfile {
		return &mimirv1.ThingProfile{Id: t.id, Rows: int64(t.rows), GapDays: t.gap,
			First: time.Unix(t.s[0], 0).UTC().Format(time.DateOnly), Last: time.Unix(t.s[len(t.s)-1], 0).UTC().Format(time.DateOnly)}
	}
	sort.Slice(all, func(i, j int) bool {
		if all[i].rows != all[j].rows {
			return all[i].rows > all[j].rows
		}
		return all[i].id < all[j].id
	})
	for _, t := range all[:min(10, len(all))] {
		tp.Busiest = append(tp.Busiest, proto(t))
	}
	end := last.Unix()
	var quiet []thing
	st := &mimirv1.CycleStages{}
	months := newMonths(time.Unix(first, 0).UTC(), last)
	for _, t := range all {
		since := float64(end-t.s[len(t.s)-1]) / 86400
		gone := false
		switch {
		case t.gap <= 0:
			st.Unknown++
		case since > math.Max(2*t.gap, 7):
			gone = true
			quiet = append(quiet, t)
		case since < 0.75*t.gap:
			st.Early++
		case since <= 1.25*t.gap:
			st.Due++
		default:
			st.Late++
		}
		months.add(t.s, gone)
	}
	st.Quiet = int64(len(quiet))
	tp.Stages = st
	tp.Returns, tp.ReturnMost = returns(every)
	tp.Active = months.list
	// Longest quiet first.
	sort.Slice(quiet, func(i, j int) bool { return quiet[i].s[len(quiet[i].s)-1] < quiet[j].s[len(quiet[j].s)-1] })
	tp.QuietCount = int64(len(quiet))
	for _, t := range quiet[:min(10, len(quiet))] {
		tp.Quiet = append(tp.Quiet, proto(t))
	}
}
