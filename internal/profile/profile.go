// Package profile describes what is in a table: each column, how full it
// is, what's odd about it, how the rows move over time and what goes with
// the answer. It reads a CSV once and keeps only counts and samples, so a
// big table is profiled in one pass.
package profile

import (
	"bytes"
	"encoding/csv"
	"errors"
	"io"
	"maps"
	"math"
	"math/rand/v2"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

const (
	// maxRead bounds the rows looked at; the rest are only counted.
	maxRead = 2_000_000
	// maxDistinct bounds the different values counted for a column.
	maxDistinct = 10_000
	// keepNumbers is how many values of a number column are kept to find
	// its middle and spread.
	keepNumbers = 200_000
	// keepRows is how many whole rows are kept to compare columns with the
	// answer.
	keepRows = 50_000
)

// Options are what the profile is told about the table.
type Options struct {
	// Answer names the answer column, if there is one.
	Answer string
	// Now is today, for dates in the future; zero means time.Now.
	Now time.Time
	// Read is how package tidy read each column, to say where a cell
	// could mean something else.
	Read []tidy.Column
}

type column struct {
	name     string
	filled   int64
	counts   map[string]int64
	more     bool
	numbers  int64 // cells that read as a number
	dates    int64 // cells that read as a date
	nums     []float64
	numSeen  int64
	times    bool
	first    time.Time
	last     time.Time
	words    int64
	maxWords int
}

// Of profiles a CSV table with a header row.
func Of(b []byte, o Options) (*mimirv1.DataProfile, error) {
	if o.Now.IsZero() {
		o.Now = time.Now()
	}
	cr := csv.NewReader(bytes.NewReader(b))
	cr.FieldsPerRecord = -1
	cr.TrimLeadingSpace = true
	header, err := cr.Read()
	if errors.Is(err, io.EOF) {
		return &mimirv1.DataProfile{}, nil
	}
	if err != nil {
		return nil, err
	}
	for i := range header {
		header[i] = strings.TrimSpace(strings.TrimPrefix(header[i], "\ufeff"))
	}
	cols := make([]*column, len(header))
	for i, h := range header {
		cols[i] = &column{name: h, counts: map[string]int64{}}
	}
	rng := rand.New(rand.NewPCG(7, 11))
	seen := map[uint64]struct{}{}
	var p mimirv1.DataProfile
	var kept [][]string
	var filled, cells int64
	for {
		rec, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			continue // a broken line is skipped, as reading the table does
		}
		p.Rows++
		if p.Read >= maxRead {
			continue
		}
		p.Read++
		row := make([]string, len(cols))
		for i := range cols {
			if i < len(rec) {
				row[i] = strings.TrimSpace(rec[i])
			}
		}
		h := hashRow(row)
		if _, ok := seen[h]; ok {
			p.Duplicates++
		} else {
			seen[h] = struct{}{}
		}
		for i, c := range cols {
			v := row[i]
			cells++
			if v == "" {
				continue
			}
			filled++
			c.add(v, rng)
		}
		if len(kept) < keepRows {
			kept = append(kept, row)
		} else if j := rng.Int64N(p.Read); j < keepRows {
			kept[j] = row
		}
	}
	if cells > 0 {
		p.Filled = float64(filled) / float64(cells)
	}
	kinds := make([]string, len(cols))
	for i, c := range cols {
		kinds[i] = c.kind(p.Read)
	}
	codes := make([]map[float64]bool, len(cols))
	for i, c := range cols {
		cp := &mimirv1.ColumnProfile{Name: c.name, Kind: kinds[i], Filled: c.filled, Distinct: int64(len(c.counts)), DistinctMore: c.more}
		if kinds[i] != "id" {
			cp.Top = top(c.counts, 8)
		}
		switch kinds[i] {
		case "number":
			codes[i] = c.codes()
			c.numberStats(cp, codes[i], &p)
		case "date":
			c.dateStats(cp)
		case "text":
			if c.filled > 0 {
				cp.Words = int32(math.Round(float64(c.words) / float64(c.filled)))
			}
		}
		p.Columns = append(p.Columns, cp)
	}
	answer := -1
	for i, c := range cols {
		if o.Answer != "" && c.name == o.Answer {
			answer = i
			p.Columns[i].Role = "answer"
		}
	}
	who, when := findWho(p.Columns, answer), findWhen(p.Columns, answer)
	p.Shape = mimirv1.DataShape_DATA_SHAPE_TABLE
	if when >= 0 {
		p.When = header[when]
		p.Columns[when].Role = "when"
		if who >= 0 {
			p.Shape = mimirv1.DataShape_DATA_SHAPE_HISTORY
			p.Who = header[who]
			p.Columns[who].Role = "who"
		}
		p.Time = timeProfile(b, when, who, o.Now)
	}
	if answer >= 0 {
		p.Answer = answerProfile(kept, p.Columns, answer, who, codes)
	}
	p.Findings = findings(&p, cols, o.Read)
	return &p, nil
}

func hashRow(row []string) uint64 {
	var h uint64 = 14695981039346656037
	for _, v := range row {
		for i := 0; i < len(v); i++ {
			h ^= uint64(v[i])
			h *= 1099511628211
		}
		h ^= 0xff
		h *= 1099511628211
	}
	return h
}

func (c *column) add(v string, rng *rand.Rand) {
	c.filled++
	if _, ok := c.counts[v]; ok || len(c.counts) < maxDistinct {
		c.counts[v]++
	} else {
		c.more = true
	}
	if f, ok := number(v); ok {
		c.numbers++
		c.numSeen++
		if len(c.nums) < keepNumbers {
			c.nums = append(c.nums, f)
		} else if j := rng.Int64N(c.numSeen); j < keepNumbers {
			c.nums[j] = f
		}
	} else if t, ok := date(v); ok {
		c.dates++
		if t.Hour() != 0 || t.Minute() != 0 {
			c.times = true
		}
		if c.first.IsZero() || t.Before(c.first) {
			c.first = t
		}
		if t.After(c.last) {
			c.last = t
		}
	}
	w := len(strings.Fields(v))
	c.words += int64(w)
	c.maxWords = max(c.maxWords, w)
}

// number reads a cell as a number: plain digits, a decimal point, and a
// sign; thousands separators aren't guessed.
func number(v string) (float64, bool) {
	f, err := strconv.ParseFloat(v, 64)
	if err != nil || math.IsNaN(f) || math.IsInf(f, 0) {
		return 0, false
	}
	return f, true
}

var layouts = []string{
	"2006-01-02", "2006-01-02 15:04", "2006-01-02 15:04:05", time.RFC3339, "2006-01-02T15:04:05", "2006-01-02T15:04",
	"2006/01/02", "02/01/2006", "02-01-2006", "02/01/2006 15:04", "2006-01-02 15:04:05.000",
}

// date reads a cell as a date, day first when it's ambiguous.
func date(v string) (time.Time, bool) {
	if len(v) < 8 || len(v) > 35 {
		return time.Time{}, false
	}
	for _, l := range layouts {
		if t, err := time.Parse(l, v); err == nil {
			return t, true
		}
	}
	return time.Time{}, false
}

var yesNo = map[string]bool{"yes": true, "no": true, "true": true, "false": true, "y": true, "n": true, "0": true, "1": true, "ya": true, "tidak": true, "t": true, "f": true}

func (c *column) kind(rows int64) string {
	if c.filled == 0 {
		return "same"
	}
	if len(c.counts) == 1 && c.filled == rows {
		return "same"
	}
	if len(c.counts) == 2 && !c.more {
		all := true
		for v := range c.counts {
			all = all && yesNo[strings.ToLower(v)]
		}
		if all {
			return "yesno"
		}
	}
	if float64(c.numbers) >= 0.95*float64(c.filled) {
		return "number"
	}
	if float64(c.dates) >= 0.95*float64(c.filled) {
		return "date"
	}
	distinct := int64(len(c.counts))
	if c.filled >= 20 && (c.more || float64(distinct) >= 0.98*float64(c.filled)) {
		if float64(c.words)/float64(c.filled) >= 3 {
			return "text"
		}
		return "id"
	}
	if c.filled > 0 && float64(c.words)/float64(c.filled) >= 4 && float64(distinct) > 0.5*float64(c.filled) {
		return "text"
	}
	return "category"
}

func top(counts map[string]int64, n int) []*mimirv1.ValueCount {
	out := make([]*mimirv1.ValueCount, 0, len(counts))
	for v, c := range counts {
		out = append(out, &mimirv1.ValueCount{Value: v, Count: c})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Count != out[j].Count {
			return out[i].Count > out[j].Count
		}
		return out[i].Value < out[j].Value
	})
	if len(out) > n {
		out = out[:n]
	}
	return out
}

// maxCodes is the most values on each side taken for codes for "no
// value": a system has one or a few, not dozens.
const maxCodes = 3

// nines matches the numbers people write for "no value": 999, -9999.
var nines = regexp.MustCompile(`^-?999+$`)

// codes finds values that look like codes for "no value": common (at
// least 3 rows), far beyond the middle half, and alone out there, as -999
// among temperatures. Prices with a long tail also have common values far
// from the middle, such as a product sold ten times for 1,999, but with
// others around and beyond them; those are real, unless they are all
// nines.
func (c *column) codes() map[float64]bool {
	if len(c.nums) < 20 {
		return nil
	}
	s := slices.Clone(c.nums)
	slices.Sort(s)
	q1, q3 := quantile(s, 0.25), quantile(s, 0.75)
	iqr := q3 - q1
	if iqr <= 0 {
		return nil
	}
	out := map[float64]bool{}
	rows := map[float64]int64{}
	for v, n := range c.counts {
		if f, ok := number(v); ok {
			rows[f] += int64(n)
		}
	}
	for _, f := range s {
		rows[f] += 0 // seen, though past the values counted
	}
	values := slices.Sorted(maps.Keys(rows))
	far := func(f float64) bool { return rows[f] >= 3 && (f < q1-10*iqr || f > q3+10*iqr) }
	for _, f := range values {
		if far(f) && nines.MatchString(strconv.FormatFloat(f, 'f', -1, 64)) {
			out[f] = true
		}
	}
	// From each end inwards: a code is farther from the next value than
	// the rest are from each other.
	lo, hi := 0, len(values)-1
	for range maxCodes {
		if hi-lo >= 2 && far(values[hi]) && values[hi]-values[hi-1] > values[hi-1]-values[lo] {
			out[values[hi]] = true
			hi--
		}
		if hi-lo >= 2 && far(values[lo]) && values[lo+1]-values[lo] > values[hi]-values[lo+1] {
			out[values[lo]] = true
			lo++
		}
	}
	return out
}

func quantile(sorted []float64, q float64) float64 {
	if len(sorted) == 0 {
		return 0
	}
	i := q * float64(len(sorted)-1)
	lo := int(math.Floor(i))
	hi := min(lo+1, len(sorted)-1)
	return sorted[lo] + (sorted[hi]-sorted[lo])*(i-float64(lo))
}

func (c *column) numberStats(cp *mimirv1.ColumnProfile, codes map[float64]bool, p *mimirv1.DataProfile) {
	s := make([]float64, 0, len(c.nums))
	var sum float64
	for _, f := range c.nums {
		if !codes[f] {
			s = append(s, f)
			sum += f
		}
	}
	if len(s) == 0 {
		return
	}
	slices.Sort(s)
	cp.Min, cp.Max = s[0], s[len(s)-1]
	cp.Mean = sum / float64(len(s))
	cp.Median = quantile(s, 0.5)
	cp.P95 = quantile(s, 0.95)
	from, to := cp.Min, cp.Max
	// A long tail would squash the rest into one bar: stop at the value 99
	// in 100 are under, and let the last bar hold the few beyond.
	if p99 := quantile(s, 0.99); to > from && p99 < from+(to-from)*0.5 {
		to, cp.BinsClipped = p99, true
	}
	cp.BinsFrom, cp.BinsTo = from, to
	cp.Bins = make([]int64, 20)
	for _, f := range s {
		i := 0
		if to > from {
			i = int((f - from) / (to - from) * 20)
		}
		cp.Bins[max(0, min(19, i))]++
	}
	// The kept values may be a sample: bring the bins up to every row.
	if n := c.numSeen - countCodes(c, codes); int64(len(s)) < n && len(s) > 0 {
		k := float64(n) / float64(len(s))
		for i := range cp.Bins {
			cp.Bins[i] = int64(math.Round(float64(cp.Bins[i]) * k))
		}
	}
}

func countCodes(c *column, codes map[float64]bool) int64 {
	var n int64
	for v, k := range c.counts {
		if f, ok := number(v); ok && codes[f] {
			n += k
		}
	}
	return n
}

func (c *column) dateStats(cp *mimirv1.ColumnProfile) {
	if !c.first.IsZero() {
		cp.First, cp.Last = c.first.Format(time.DateOnly), c.last.Format(time.DateOnly)
	}
	cp.HasTime = c.times
}

var whoName = regexp.MustCompile(`(?i)(^|[_\s-])(id|code|no|number|nr|key)$|^(customer|client|machine|device|account|user|member|store|outlet|shop|patient|employee|sensor|meter|vehicle|asset|site|branch|company|supplier|vendor|product|sku|item|tenant|student)s?([_\s-]|$)|(customer|client|machine|device|account|user|member|patient|employee|sensor|vehicle|company)`)

// findWho picks the column a history's rows are about: named like an id
// or a thing (customer_id, machine), with values that come back on at
// least two rows each, on average. An order or reading id is on one row,
// or a few lines of one order: it has no history to learn from, even when
// it has more different values than are counted.
func findWho(cols []*mimirv1.ColumnProfile, answer int) int {
	best, bestScore := -1, 0
	for i, c := range cols {
		if i == answer || c.Filled < 20 {
			continue
		}
		switch c.Kind {
		case "category", "number", "id":
		default:
			continue
		}
		if c.Kind == "number" && c.Min != math.Trunc(c.Min) {
			continue
		}
		if !whoName.MatchString(c.Name) || c.DistinctMore || c.Distinct < 2 || float64(c.Distinct) > 0.5*float64(c.Filled) {
			continue
		}
		score := 1
		if strings.HasSuffix(strings.ToLower(c.Name), "id") {
			score++
		}
		if score > bestScore {
			best, bestScore = i, score
		}
	}
	return best
}

func findWhen(cols []*mimirv1.ColumnProfile, answer int) int {
	best := -1
	for i, c := range cols {
		if i == answer || c.Kind != "date" {
			continue
		}
		if best < 0 || c.Filled > cols[best].Filled {
			best = i
		}
	}
	return best
}
