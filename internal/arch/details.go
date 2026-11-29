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
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"math"
	"math/rand/v2"
	"regexp"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Pull details out of text (information extraction) ----

// Details are the pieces of a text a model pulls out of it, one per
// label: an order number, an email address, an amount. A model of this
// kind is answered by Pull on the text, from its shape, rather than by its
// module (see DetailsShape).
const Details Output = "details"

const (
	// minEachDetail is the fewest rows whose text holds each detail.
	minEachDetail = 20
	// detailShapes is the most shapes a detail is looked for in.
	detailShapes = 12
	// detailFeatures is the most clues a detail is judged by.
	detailFeatures = 4000
	// detailRunes is how much of a text is read: its first 4,000
	// characters.
	detailRunes = 4000
	// detailPasses is how many times learning goes over the texts.
	detailPasses = 40
)

// DetailsShape is all a model that pulls details out of text knows: the
// column of text it reads, and for each detail what it looks like and
// the words around it. It is the model: a question is answered by Pull.
type DetailsShape struct {
	Text   string        `json:"text"`
	Fields []DetailField `json:"fields"`
}

// DetailField is what one detail looks like.
type DetailField struct {
	Name string `json:"name"`
	// Shapes are the ways its values are written, most common first, as
	// looseShape writes them: w for each word, a space for each run of
	// spaces and any other character as itself, so INV-20391 is w-w.
	// The exact way a stretch is written, as valueShape writes it, is
	// one of its clues.
	Shapes []string `json:"shapes"`
	// Clues are what is around a stretch of text, like the word before
	// it or its shape, each with how much it says the stretch is the
	// detail; None is how much nothing in the text is.
	Clues map[string]float64 `json:"clues"`
	None  float64            `json:"none"`

	patterns []*regexp.Regexp
}

// Detail is one detail pulled out of a text: Text is "" when the text
// doesn't hold it. Start and End count characters from the text's start,
// End one past the last; Chance is how sure the model is, 0 to 1, of this
// answer, a stretch or none.
type Detail struct {
	Label      string
	Text       string
	Start, End int
	Chance     float64
}

// ParseDetails reads a DetailsShape as a model's file keeps it.
func ParseDetails(shape string) (*DetailsShape, error) {
	var s DetailsShape
	if err := json.Unmarshal([]byte(shape), &s); err != nil {
		return nil, fmt.Errorf("a details model's shape: %w", err)
	}
	if s.Text == "" || len(s.Fields) == 0 {
		return nil, fmt.Errorf("a details model's shape names no text or no detail")
	}
	for i := range s.Fields {
		if err := s.Fields[i].compile(); err != nil {
			return nil, err
		}
	}
	return &s, nil
}

func (f *DetailField) compile() error {
	f.patterns = f.patterns[:0]
	for _, sh := range f.Shapes {
		re, err := regexp.Compile(`^(?:` + shapePattern(sh) + `)`)
		if err != nil {
			return fmt.Errorf("a detail's shape %q: %w", sh, err)
		}
		f.patterns = append(f.patterns, re)
	}
	return nil
}

// Pull finds each detail in text, in the order of s.Fields.
func (s *DetailsShape) Pull(text string) []Detail {
	text = clip(text)
	toks := wordSpans(text)
	out := make([]Detail, len(s.Fields))
	for k := range s.Fields {
		f := &s.Fields[k]
		cands := f.candidates(text, toks)
		best, chance := f.choose(cands)
		d := Detail{Label: f.Name, Chance: chance}
		if best >= 0 {
			c := cands[best]
			d.Text = text[c.start:c.end]
			d.Start = utf8.RuneCountInString(text[:c.start])
			d.End = d.Start + utf8.RuneCountInString(d.Text)
		}
		out[k] = d
	}
	return out
}

// clip keeps the first detailRunes characters of text.
func clip(text string) string {
	n := 0
	for i := range text {
		if n == detailRunes {
			return text[:i]
		}
		n++
	}
	return text
}

// valueShape writes how v is written: A for capitals, a for other
// letters, 9 for digits, each run once, a space for a run of spaces and
// any other character as itself.
func valueShape(v string) string {
	var b strings.Builder
	last := rune(-1)
	for _, r := range strings.TrimSpace(v) {
		c := r
		switch {
		case unicode.IsUpper(r):
			c = 'A'
		case unicode.IsLetter(r):
			c = 'a'
		case unicode.IsDigit(r):
			c = '9'
		case unicode.IsSpace(r):
			c = ' '
		}
		if c == last && (c == 'A' || c == 'a' || c == '9' || c == ' ') {
			continue
		}
		b.WriteRune(c)
		last = c
	}
	return b.String()
}

// looseShape writes how v is written, as valueShape does but with w for
// each run of letters and digits, so buyer7@mail.com and sam@mail.com are
// both w@w.w.
func looseShape(v string) string {
	var b strings.Builder
	last := rune(-1)
	for _, r := range strings.TrimSpace(v) {
		c := r
		switch {
		case wordChar(r):
			c = 'w'
		case unicode.IsSpace(r):
			c = ' '
		}
		if c == last && (c == 'w' || c == ' ') {
			continue
		}
		b.WriteRune(c)
		last = c
	}
	return b.String()
}

// shapePattern is the regular expression of a shape valueShape or
// looseShape wrote.
func shapePattern(shape string) string {
	var b strings.Builder
	for _, r := range shape {
		switch r {
		case 'w':
			b.WriteString(`[\pL\pN]+`)
		case 'A':
			b.WriteString(`\p{Lu}+`)
		case 'a':
			b.WriteString(`[\p{Ll}\p{Lo}\p{Lm}]+`)
		case '9':
			b.WriteString(`\p{Nd}+`)
		case ' ':
			b.WriteString(`[ \t]+`)
		default:
			b.WriteString(regexp.QuoteMeta(string(r)))
		}
	}
	return b.String()
}

// span is a stretch of a text, in bytes.
type span struct{ start, end int }

// wordSpans are the runs of letters and digits in text.
func wordSpans(text string) []span {
	var out []span
	start := -1
	for i, r := range text {
		in := unicode.IsLetter(r) || unicode.IsDigit(r)
		switch {
		case in && start < 0:
			start = i
		case !in && start >= 0:
			out = append(out, span{start, i})
			start = -1
		}
	}
	if start >= 0 {
		out = append(out, span{start, len(text)})
	}
	return out
}

// candidate is a stretch of a text that has one of a detail's shapes,
// with its clues.
type candidate struct {
	span
	clues []string
}

// wordChar says whether r is part of a word.
func wordChar(r rune) bool { return unicode.IsLetter(r) || unicode.IsDigit(r) }

// candidates are the stretches of text, starting at a word, that have one
// of f's shapes and end where a word does, each the longest of its shape
// from where it starts.
func (f *DetailField) candidates(text string, toks []span) []candidate {
	var out []candidate
	seen := map[span]bool{}
	firstOf := map[int]bool{}
	for _, t := range toks {
		// A shape may start with a sign before the word, like #, $ or +.
		starts := []int{t.start}
		if r, n := utf8.DecodeLastRuneInString(text[:t.start]); n > 0 && !unicode.IsSpace(r) && !wordChar(r) {
			starts = append(starts, t.start-n)
		}
		for _, st := range starts {
			for p, re := range f.patterns {
				loc := re.FindStringIndex(text[st:])
				if loc == nil || loc[1] == 0 {
					continue
				}
				end := st + loc[1]
				if r, _ := utf8.DecodeRuneInString(text[end:]); end < len(text) && wordChar(r) {
					continue // it would cut a word in two
				}
				sp := span{st, end}
				if seen[sp] {
					continue
				}
				seen[sp] = true
				c := candidate{span: sp, clues: clues(text, toks, sp, f.Shapes[p])}
				if !firstOf[p] {
					firstOf[p] = true
					c.clues = append(c.clues, "first="+f.Shapes[p])
				}
				out = append(out, c)
			}
		}
	}
	return out
}

// clues say what is around the stretch sp of text: the two words before
// it and the one after, the sign right before it, where in the text it
// is and its first word.
func clues(text string, toks []span, sp span, shape string) []string {
	out := []string{"loose=" + shape, "shape=" + valueShape(text[sp.start:sp.end])}
	i, _ := slices.BinarySearchFunc(toks, sp.start, func(t span, at int) int { return cmp.Compare(t.end, at+1) })
	// toks[:i] end before sp starts.
	word := func(t span) string { return strings.ToLower(text[t.start:t.end]) }
	if i > 0 {
		b1 := word(toks[i-1])
		out = append(out, "before="+b1)
		if i > 1 {
			b2 := word(toks[i-2])
			out = append(out, "before2="+b2, "before12="+b2+" "+b1)
		}
	} else {
		out = append(out, "before=")
	}
	if j, _ := slices.BinarySearchFunc(toks, sp.end, func(t span, at int) int { return cmp.Compare(t.start, at) }); j < len(toks) {
		out = append(out, "after="+word(toks[j]))
	} else {
		out = append(out, "after=")
	}
	// The sign right before it, past spaces: "Order #", "Email:".
	before := strings.TrimRightFunc(text[:sp.start], unicode.IsSpace)
	sign := "none"
	if r, _ := utf8.DecodeLastRuneInString(before); before != "" && !wordChar(r) {
		sign = string(r)
		if r == '\n' {
			sign = "line"
		}
	}
	if strings.ContainsRune(text[len(before):sp.start], '\n') || before == "" {
		sign = "line"
	}
	out = append(out, "sign="+sign)
	out = append(out, fmt.Sprintf("at=%d", min(3, 4*sp.start/max(1, len(text)))))
	if first := strings.FieldsFunc(text[sp.start:sp.end], func(r rune) bool { return !wordChar(r) }); len(first) > 1 {
		out = append(out, "starts="+strings.ToLower(first[0]))
	}
	return out
}

// choose picks the candidate f thinks is the detail, -1 for none, and how
// sure it is: a softmax over each candidate's score and None's.
func (f *DetailField) choose(cands []candidate) (int, float64) {
	scores := make([]float64, len(cands))
	most := f.None
	for i, c := range cands {
		for _, k := range c.clues {
			scores[i] += f.Clues[k]
		}
		most = max(most, scores[i])
	}
	sum := math.Exp(f.None - most)
	for _, s := range scores {
		sum += math.Exp(s - most)
	}
	best, top := -1, f.None
	for i, s := range scores {
		if s > top {
			best, top = i, s
		}
	}
	return best, math.Exp(top-most) / sum
}

// detailText is one text a detail is learned from: its candidates and
// which is the detail, -1 when the text doesn't hold it.
type detailText struct {
	cands  []candidate
	answer int
}

// Puller is the module a details model saves: it answers nothing, for
// Pull answers from the shape.
type Puller struct{ fields int }

func (m *Puller) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	return tensor.Zeros(tensor.Float32, x.Shape()[0], m.fields)
}

// details learns to pull details out of a column of text, like an order
// number, an email address or an amount in a message, from a column for
// each that holds it as the text writes it, or nothing when the text
// doesn't. It learns the ways each is written, A-9 for INV-20391, and
// which words around a stretch of that shape mark it, like Order # or
// Total:, by a softmax over the stretches of each text and nothing.
var details = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		names := append([]string{c.Target}, c.Also...)
		if len(c.Also) > MaxAlso {
			return Learned{}, cellsError("at most %d more details can be pulled out beside %q", MaxAlso, c.Target)
		}
		idx := make([]int, len(names))
		for k, name := range names {
			j := slices.Index(c.Header, name)
			switch {
			case j < 0:
				return Learned{}, cellsError("there is no column called %q", name)
			case slices.Contains(idx[:k], j):
				return Learned{}, cellsError("%q is picked twice", name)
			}
			idx[k] = j
		}
		// The text is the column with the most words, of those left.
		tj, words := -1, 0
		for j := range c.Header {
			if slices.Contains(idx, j) {
				continue
			}
			n := 0
			for _, r := range c.Rows {
				n += schema.CountWords(r[j])
			}
			if n > words {
				tj, words = j, n
			}
		}
		if tj < 0 || words < 4*len(c.Rows) {
			return Learned{}, cellsError("no column holds text to pull details out of; add one of messages, emails or notes, a few sentences each")
		}
		texts := make([]string, len(c.Rows))
		toks := make([][]span, len(c.Rows))
		for i, r := range c.Rows {
			texts[i] = clip(r[tj])
			toks[i] = wordSpans(texts[i])
		}
		shape := DetailsShape{Text: c.Header[tj]}
		n := len(c.Rows)
		held := map[int]bool{}
		if n >= 50 {
			for _, i := range rand.New(rand.NewPCG(107, 109)).Perm(n)[:n/5] {
				held[i] = true
			}
		}
		var right, asked float64
		for k, j := range idx {
			// Where each value is in its text, as the text writes it.
			at := make([]span, n)
			var found, written int
			shapes := map[string]int{}
			for i, r := range c.Rows {
				at[i] = span{-1, -1}
				v := strings.TrimSpace(r[j])
				if v == "" {
					continue
				}
				written++
				if sp, ok := findIn(texts[i], v); ok {
					at[i] = sp
					found++
					shapes[looseShape(texts[i][sp.start:sp.end])]++
				}
			}
			if written > 0 && found*2 < written {
				return Learned{}, cellsError("only %d of %d values in %q are written in %q as they are; each must be copied from its text, or left empty when the text doesn't say", found, written, names[k], c.Header[tj])
			}
			if found < minEachDetail {
				return Learned{}, cellsError("only %d texts hold a value of %q; at least %d are needed", found, names[k], minEachDetail)
			}
			f := DetailField{Name: names[k]}
			for sh := range shapes {
				f.Shapes = append(f.Shapes, sh)
			}
			slices.SortFunc(f.Shapes, func(a, b string) int {
				return cmp.Or(cmp.Compare(shapes[b], shapes[a]), cmp.Compare(a, b))
			})
			// The rare ways, under one value in 50, are left out, but at
			// least the commonest few are kept.
			keep := len(f.Shapes)
			for keep > 3 && shapes[f.Shapes[keep-1]]*50 < found {
				keep--
			}
			f.Shapes = f.Shapes[:min(keep, detailShapes)]
			if err := f.compile(); err != nil {
				return Learned{}, err
			}
			// A row whose value isn't in its text says nothing of where it
			// is, and would teach that the text doesn't hold it.
			lost := map[int]bool{}
			for i, r := range c.Rows {
				lost[i] = strings.TrimSpace(r[j]) != "" && at[i].start < 0
			}
			all := make([]detailText, n)
			for i := range c.Rows {
				d := detailText{cands: f.candidates(texts[i], toks[i]), answer: -1}
				if at[i].start >= 0 {
					d.answer = slices.IndexFunc(d.cands, func(c candidate) bool { return c.span == at[i] })
				}
				all[i] = d
			}
			if err := ctx.Err(); err != nil {
				return Learned{}, err
			}
			if len(held) > 0 {
				var train []detailText
				for i, d := range all {
					if !held[i] && !lost[i] {
						train = append(train, d)
					}
				}
				g := f
				g.learn(train)
				for i, d := range all {
					if !held[i] {
						continue
					}
					got, _ := g.choose(d.cands)
					want := -1
					if at[i].start >= 0 {
						want = d.answer
					}
					// A detail the shapes can't find is a miss.
					if got == want && (at[i].start < 0 || want >= 0) {
						right++
					}
					asked++
				}
			}
			var known []detailText
			for i, d := range all {
				if !lost[i] {
					known = append(known, d)
				}
			}
			f.learn(known)
			shape.Fields = append(shape.Fields, f)
			if progress != nil {
				progress(k+1, len(names))
			}
		}
		var accuracy float64
		if asked > 0 {
			accuracy = right / asked
		}
		s, err := shapeJSON(shape)
		cols := []schema.Column{{Name: c.Header[tj], Kind: schema.Text}}
		return Learned{Module: &Puller{fields: len(names)}, Shape: s, Columns: cols, Labels: names, Accuracy: accuracy}, err
	},
	Build: func(shape string) (nn.Module, error) {
		s, err := ParseDetails(shape)
		if err != nil {
			return nil, err
		}
		return &Puller{fields: len(s.Fields)}, nil
	},
}

// findIn finds v in text, ignoring case, where it starts and ends a word;
// the first such place.
func findIn(text, v string) (span, bool) {
	lt, lv := strings.ToLower(text), strings.ToLower(v)
	if len(lt) != len(text) || len(lv) != len(v) {
		// Lowering changed the length: look for it as written.
		lt, lv = text, v
	}
	from := 0
	for {
		i := strings.Index(lt[from:], lv)
		if i < 0 {
			return span{}, false
		}
		s, e := from+i, from+i+len(lv)
		r1, _ := utf8.DecodeLastRuneInString(text[:s])
		r2, _ := utf8.DecodeRuneInString(text[e:])
		if (s == 0 || !wordChar(r1) || !wordChar([]rune(v)[0])) && (e == len(text) || !wordChar(r2) || !wordChar(lastRune(v))) {
			return span{s, e}, true
		}
		from = s + 1
	}
}

func lastRune(s string) rune {
	r, _ := utf8.DecodeLastRuneInString(s)
	return r
}

// learn fits f's clues to texts: a softmax over each text's candidates
// and none, its weights kept small. Only clues seen at least twice, the
// commonest detailFeatures, are kept.
func (f *DetailField) learn(texts []detailText) {
	count := map[string]int{}
	for _, d := range texts {
		for _, c := range d.cands {
			for _, k := range c.clues {
				count[k]++
			}
		}
	}
	var keys []string
	for k, v := range count {
		if v >= 2 {
			keys = append(keys, k)
		}
	}
	slices.SortFunc(keys, func(a, b string) int { return cmp.Or(cmp.Compare(count[b], count[a]), cmp.Compare(a, b)) })
	keys = keys[:min(len(keys), detailFeatures)]
	at := make(map[string]int, len(keys))
	for i, k := range keys {
		at[k] = i
	}
	// Each candidate's clues as places in w.
	type row struct {
		cands  [][]int
		answer int
	}
	rows := make([]row, len(texts))
	for i, d := range texts {
		r := row{answer: d.answer}
		for _, c := range d.cands {
			var fs []int
			for _, k := range c.clues {
				if j, ok := at[k]; ok {
					fs = append(fs, j)
				}
			}
			r.cands = append(r.cands, fs)
		}
		rows[i] = r
	}
	w := make([]float64, len(keys))
	g2 := make([]float64, len(keys)) // AdaGrad's sums of squares
	var none, n2 float64
	const rate, l2 = 0.3, 1e-4
	order := rand.New(rand.NewPCG(113, 127)).Perm(len(rows))
	scores := []float64{}
	for range detailPasses {
		for _, i := range order {
			r := rows[i]
			scores = scores[:0]
			most := none
			for _, fs := range r.cands {
				var s float64
				for _, j := range fs {
					s += w[j]
				}
				scores = append(scores, s)
				most = max(most, s)
			}
			sum := math.Exp(none - most)
			for _, s := range scores {
				sum += math.Exp(s - most)
			}
			// The gradient of the log loss: chance minus 1 for the answer.
			gn := math.Exp(none-most) / sum
			if r.answer < 0 {
				gn--
			}
			n2 += gn * gn
			none -= rate * gn / math.Sqrt(n2+1e-8)
			for c, fs := range r.cands {
				g := math.Exp(scores[c]-most) / sum
				if c == r.answer {
					g--
				}
				for _, j := range fs {
					gj := g + l2*w[j]
					g2[j] += gj * gj
					w[j] -= rate * gj / math.Sqrt(g2[j]+1e-8)
				}
			}
		}
	}
	f.Clues = make(map[string]float64, len(keys))
	for i, k := range keys {
		if math.Abs(w[i]) > 1e-4 {
			f.Clues[k] = math.Round(w[i]*1e4) / 1e4
		}
	}
	f.None = none
}
