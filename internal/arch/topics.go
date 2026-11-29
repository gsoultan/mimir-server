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
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- What the text is about (topic modelling) ----

const (
	// minTopics and maxTopics bound how many topics a model finds.
	minTopics, maxTopics = 2, 10
	// topicDocs is the most texts the topics are found from.
	topicDocs = 5000
	// topicVocab is the most words the topics are made of.
	topicVocab = 3000
	// topicWords is how many words name a topic.
	topicWords = 4
	// minTopicTexts is the fewest texts a table needs.
	minTopicTexts = 100
)

// stopWords are words too common to say what a text is about, in English
// and Indonesian.
var stopWords = func() map[string]bool {
	out := map[string]bool{}
	for _, w := range strings.Fields(`a about above after again against all also am an and any are as at be because been
	before being below between both but by can could did do does doing down during each few for from further had has
	have having he her here hers herself him himself his how i if in into is it its itself just me more most my myself
	no nor not now of off on once only or other our ours ourselves out over own same she should so some still such than
	that the their theirs them themselves then there these they this those through to too under until up very was we
	were what when where which while who whom why will with would you your yours yourself yourselves get got im ive dont
	didnt cant wont isnt its thats please thanks thank hi hello dear one two would also really much many even like
	yang dan di ke dari ini itu dengan untuk pada adalah tidak ada saya kami kita anda mereka dia akan sudah belum juga
	atau karena jadi bisa harus lagi masih sangat hanya oleh dalam sebagai tersebut para agar namun tapi tetapi bahwa
	saat setelah sebelum sampai seperti lebih kalau jika mau ya nya pun lah kah apa siapa mana kapan bagaimana mengapa
	terima kasih tolong mohon halo hai pak bu ibu bapak kak sih dong deh aja saja gak nggak ga tdk sdh blm yg dgn utk`) {
		out[w] = true
	}
	return out
}()

// TopicsShape sizes a Topics.
type TopicsShape struct {
	// Features is the width of a question's text, as schema encodes it.
	Features int `json:"features"`
	Topics   int `json:"topics"`
	// Weights, [Features, Topics], and Bias, [Topics], turn a text into
	// how much of it is about each topic.
	Weights []float32 `json:"weights"`
	Bias    []float32 `json:"bias"`
	// Sharp scales the log shares, so a text clearly about one topic
	// says so: fit on texts kept aside; 0 reads as 1.
	Sharp float64 `json:"sharp,omitempty"`
}

// Topics says how much a text is about each topic: Forward maps x,
// [batch, Features], to [batch, Topics], the log of each topic's share,
// which a softmax turns into shares that add up to 1.
type Topics struct{ shape TopicsShape }

func NewTopics(s TopicsShape) *Topics { return &Topics{shape: s} }

func (m *Topics) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := m.shape
	if x.Rank() != 2 || x.Shape()[1] != s.Features {
		return tensor.Failed(fmt.Errorf("topics: input %v, want [batch, %d]: %w", x.Shape(), s.Features, tensor.ErrShape))
	}
	n := x.Shape()[0]
	z := x.MatMul(tensor.FromSlice(s.Weights, s.Features, s.Topics)).Add(tensor.FromSlice(s.Bias, 1, s.Topics).Expand(n, s.Topics))
	out := z.Maximum(scalar(1e-3)).Log()
	if s.Sharp > 0 && s.Sharp != 1 {
		out = out.Mul(scalar(s.Sharp))
	}
	return out
}

// textColumn picks the column of free text to find topics in: the target
// when it is text, else the one with the most words.
func (c Cells) textColumn() int {
	best, words := -1, 0
	for j := range c.Header {
		cols, _ := Cells{Header: c.Header[j : j+1], Rows: column1(c.Rows, j), Kinds: c.Kinds}.encode([]int{0})
		if len(cols) != 1 || cols[0].Kind != schema.Text {
			continue
		}
		if c.Header[j] == c.Target {
			return j
		}
		n := 0
		for _, r := range c.Rows {
			n += schema.CountWords(r[j])
		}
		if n > words {
			best, words = j, n
		}
	}
	return best
}

// column1 returns column j of rows as rows of one cell.
func column1(rows [][]string, j int) [][]string {
	out := make([][]string, len(rows))
	for i, r := range rows {
		out[i] = []string{r[j]}
	}
	return out
}

// bagOfWords is texts as TF-IDF rows over a vocabulary.
type bagOfWords struct {
	vocab []string
	// rows[i] are text i's words, by place in vocab, and their weights,
	// scaled to length 1.
	rows [][]wordWeight
}

type wordWeight struct {
	w int
	v float64
}

// bag reads texts as TF-IDF over the words in at least 3 texts and at
// most half of them, the topicVocab commonest.
func bag(texts []string) bagOfWords {
	docs := make([][]string, len(texts))
	df := map[string]int{}
	for i, s := range texts {
		seen := map[string]bool{}
		for _, w := range schema.Words(s) {
			if utf8.RuneCountInString(w) < 3 || stopWords[w] || strings.Trim(w, "0123456789") == "" {
				continue
			}
			docs[i] = append(docs[i], w)
			if !seen[w] {
				seen[w] = true
				df[w]++
			}
		}
	}
	var vocab []string
	for w, n := range df {
		if n >= 3 && n <= len(texts)/2 {
			vocab = append(vocab, w)
		}
	}
	slices.SortFunc(vocab, func(a, b string) int { return cmp.Or(cmp.Compare(df[b], df[a]), cmp.Compare(a, b)) })
	vocab = vocab[:min(len(vocab), topicVocab)]
	at := map[string]int{}
	for k, w := range vocab {
		at[w] = k
	}
	out := bagOfWords{vocab: vocab, rows: make([][]wordWeight, len(texts))}
	for i, ws := range docs {
		tf := map[int]float64{}
		for _, w := range ws {
			if k, ok := at[w]; ok {
				tf[k]++
			}
		}
		var norm float64
		row := make([]wordWeight, 0, len(tf))
		for k, n := range tf {
			v := (1 + math.Log(n)) * math.Log(float64(len(texts))/float64(df[vocab[k]]))
			row = append(row, wordWeight{k, v})
			norm += v * v
		}
		norm = math.Sqrt(norm)
		for h := range row {
			row[h].v /= norm
		}
		slices.SortFunc(row, func(a, b wordWeight) int { return cmp.Compare(a.w, b.w) })
		out.rows[i] = row
	}
	return out
}

// nmf factors b's rows, n texts by V words, into W, n by k, how much of
// each text is each topic, and H, k by V, each topic's words, all at
// least 0, by multiplicative updates on the squared error.
func nmf(ctx context.Context, b bagOfWords, k int, seed uint64) (w, h []float64, err error) {
	n, v := len(b.rows), len(b.vocab)
	r := rand.New(rand.NewPCG(seed, 107))
	w, h = make([]float64, n*k), make([]float64, k*v)
	scale := math.Sqrt(1 / float64(k*v))
	for i := range w {
		w[i] = scale * (0.5 + r.Float64())
	}
	for i := range h {
		h[i] = scale * (0.5 + r.Float64())
	}
	const eps = 1e-10
	xht := make([]float64, n*k)
	wtx := make([]float64, k*v)
	hht, wtw := make([]float64, k*k), make([]float64, k*k)
	for iter := range 150 {
		if iter%10 == 0 && ctx.Err() != nil {
			return nil, nil, ctx.Err()
		}
		// W <- W * (X H') / (W H H')
		clear(xht)
		for i, row := range b.rows {
			for _, e := range row {
				for t := range k {
					xht[i*k+t] += e.v * h[t*v+e.w]
				}
			}
		}
		for a := range k {
			for c := range k {
				var s float64
				for j := range v {
					s += h[a*v+j] * h[c*v+j]
				}
				hht[a*k+c] = s
			}
		}
		for i := range n {
			for t := range k {
				var d float64
				for c := range k {
					d += w[i*k+c] * hht[c*k+t]
				}
				w[i*k+t] *= xht[i*k+t] / (d + eps)
			}
		}
		// H <- H * (W' X) / (W' W H)
		clear(wtx)
		for i, row := range b.rows {
			for _, e := range row {
				for t := range k {
					wtx[t*v+e.w] += w[i*k+t] * e.v
				}
			}
		}
		for a := range k {
			for c := range k {
				var s float64
				for i := range n {
					s += w[i*k+a] * w[i*k+c]
				}
				wtw[a*k+c] = s
			}
		}
		for t := range k {
			for j := range v {
				var d float64
				for c := range k {
					d += wtw[t*k+c] * h[c*v+j]
				}
				h[t*v+j] *= wtx[t*v+j] / (d + eps)
			}
		}
	}
	return w, h, nil
}

// topWords returns topic t's words, the weightiest first.
func topWords(h []float64, v, t, top int) []int {
	idx := make([]int, v)
	for j := range idx {
		idx[j] = j
	}
	slices.SortFunc(idx, func(a, b int) int { return cmp.Compare(h[t*v+b], h[t*v+a]) })
	return idx[:min(top, v)]
}

// mainTopic is the topic text i is most about, or -1 when it is about
// none.
func mainTopic(w []float64, k, i int) int {
	best := -1
	for t := range k {
		if w[i*k+t] > 1e-6 && (best < 0 || w[i*k+t] > w[i*k+best]) {
			best = t
		}
	}
	return best
}

// topics finds what a table's texts are about: a few topics, each named
// by its commonest words, by non-negative matrix factorization of the
// texts' TF-IDF. It tries 2 to 10 topics and keeps the most that are
// each the main topic of enough texts and share few words. A new text
// gets how much it is about each topic.
var topics = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		col := c.textColumn()
		if col < 0 {
			return Learned{}, cellsError("no column holds free text, like a message, review or note; add one, or pick another kind of model")
		}
		var texts []string
		var rows [][]string
		for _, r := range c.Rows {
			if schema.CountWords(r[col]) >= 2 {
				texts, rows = append(texts, r[col]), append(rows, r)
			}
		}
		if len(texts) < minTopicTexts {
			return Learned{}, cellsError("only %d rows of %q have a few words of text; at least %d are needed to find topics", len(texts), c.Header[col], minTopicTexts)
		}
		// The topics are found from at most topicDocs texts.
		order := rand.New(rand.NewPCG(109, 113)).Perm(len(texts))
		fitOn := order[:min(len(order), topicDocs)]
		sample := make([]string, len(fitOn))
		for h, i := range fitOn {
			sample[h] = texts[i]
		}
		b := bag(sample)
		if len(b.vocab) < 10 {
			return Learned{}, cellsError("the texts of %q share too few words to find topics in; topics need words that come up in several texts", c.Header[col])
		}
		n, v := len(b.rows), len(b.vocab)
		// A topic count is good when every topic is the main one of at
		// least 3 in 100 texts and shares at most one of its first five
		// words with another; the most such topics wins.
		var bestW, bestH []float64
		bestK := 0
		for k := minTopics; k <= maxTopics; k++ {
			w, h, err := nmf(ctx, b, k, uint64(k))
			if err != nil {
				return Learned{}, err
			}
			if progress != nil {
				progress(k-minTopics+1, maxTopics-minTopics+2)
			}
			count := make([]int, k)
			for i := range n {
				if t := mainTopic(w, k, i); t >= 0 {
					count[t]++
				}
			}
			ok := slices.Min(count)*100 >= 3*n
			for a := 0; a < k && ok; a++ {
				wa := topWords(h, v, a, 5)
				for c2 := a + 1; c2 < k && ok; c2++ {
					shared := 0
					for _, j := range topWords(h, v, c2, 5) {
						if slices.Contains(wa, j) {
							shared++
						}
					}
					ok = shared <= 1
				}
			}
			if ok || bestK == 0 {
				bestW, bestH, bestK = w, h, k
			}
		}
		k := bestK
		labels := make([]string, k)
		seen := map[string]int{}
		for t := range k {
			var ws []string
			for _, j := range topWords(bestH, v, t, topicWords) {
				ws = append(ws, b.vocab[j])
			}
			labels[t] = strings.Join(ws, ", ")
			if seen[labels[t]]++; seen[labels[t]] > 1 {
				labels[t] = fmt.Sprintf("%s (%d)", labels[t], seen[labels[t]])
			}
		}
		// A question reads the text as the schema encodes it; a ridge
		// regression from that to each text's topic shares answers it.
		sub := Cells{Header: c.Header, Rows: rows, Kinds: c.Kinds}
		cols, x := sub.encode([]int{col})
		f := schema.Width(cols)
		target := make([]float64, n*k)
		for i := range n {
			var s float64
			for t := range k {
				s += bestW[i*k+t]
			}
			for t := range k {
				if s > 0 {
					target[i*k+t] = bestW[i*k+t] / s
				}
			}
		}
		xs := rowsOf(x, f, fitOn)
		cut := n / 5
		fit := func(from, to int) ([]float32, []float32) { return ridge(xs[from*f:to*f], target[from*k:to*k], f, k, 1) }
		// Scored on texts kept aside: how often the answer's main topic
		// is the topic the texts were found to be most about.
		var accuracy float64
		sharp := 1.0
		if cut >= 20 {
			wts, bias := fit(cut, n)
			mod := NewTopics(TopicsShape{Features: f, Topics: k, Weights: wts, Bias: bias})
			out, err := mod.Forward(tensor.FromSlice(xs[:cut*f], cut, f)).Data[float32](ctx)
			if err != nil {
				return Learned{}, err
			}
			right, scored := 0, 0
			for i := range cut {
				want := mainTopic(bestW, k, i)
				if want < 0 {
					continue
				}
				scored++
				row := out[i*k : (i+1)*k]
				if slices.Index(row, slices.Max(row)) == want {
					right++
				}
			}
			if scored > 0 {
				accuracy = float64(right) / float64(scored)
			}
			// The sharpness whose shares are nearest the texts' own.
			best := math.Inf(1)
			for _, s := range []float64{1, 1.5, 2, 3, 4, 6, 8} {
				var kl float64
				for i := range cut {
					row := out[i*k : (i+1)*k]
					top := slices.Max(row)
					var sum float64
					for _, v := range row {
						sum += math.Exp(s * float64(v-top))
					}
					for t, v := range row {
						p := math.Exp(s*float64(v-top)) / sum
						if q := target[i*k+t]; q > 0 {
							kl += q * math.Log(q/max(p, 1e-12))
						}
					}
				}
				if kl < best {
					best, sharp = kl, s
				}
			}
		}
		wts, bias := fit(0, n)
		shape := TopicsShape{Features: f, Topics: k, Weights: wts, Bias: bias, Sharp: sharp}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(shape)
		return Learned{Module: NewTopics(shape), Shape: s, Columns: cols, Labels: labels, Accuracy: accuracy}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s TopicsShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a topics model's shape: %w", err)
		}
		if len(s.Weights) != s.Features*s.Topics || len(s.Bias) != s.Topics {
			return nil, fmt.Errorf("a topics model's shape doesn't fit %d features and %d topics", s.Features, s.Topics)
		}
		return NewTopics(s), nil
	},
}

// ridge solves for weights, [f, k], and a bias, [k], that best turn rows
// of x, f numbers each, into rows of y, k numbers each, with lambda
// keeping the weights small.
func ridge(x []float32, y []float64, f, k int, lambda float64) ([]float32, []float32) {
	n := len(x) / f
	d := f + 1 // the last is the bias
	a := make([]float64, d*d)
	rhs := make([]float64, d*k)
	row := make([]float64, d)
	for i := range n {
		for j := range f {
			row[j] = float64(x[i*f+j])
		}
		row[f] = 1
		for p := range d {
			if row[p] == 0 {
				continue
			}
			for q := range d {
				a[p*d+q] += row[p] * row[q]
			}
			for t := range k {
				rhs[p*k+t] += row[p] * y[i*k+t]
			}
		}
	}
	for p := range f {
		a[p*d+p] += lambda
	}
	a[f*d+f] += 1e-9
	// Gaussian elimination with partial pivoting.
	for col := range d {
		piv := col
		for r := col + 1; r < d; r++ {
			if math.Abs(a[r*d+col]) > math.Abs(a[piv*d+col]) {
				piv = r
			}
		}
		if piv != col {
			for q := range d {
				a[col*d+q], a[piv*d+q] = a[piv*d+q], a[col*d+q]
			}
			for t := range k {
				rhs[col*k+t], rhs[piv*k+t] = rhs[piv*k+t], rhs[col*k+t]
			}
		}
		p := a[col*d+col]
		if p == 0 {
			continue
		}
		for r := range d {
			if r == col || a[r*d+col] == 0 {
				continue
			}
			m := a[r*d+col] / p
			for q := col; q < d; q++ {
				a[r*d+q] -= m * a[col*d+q]
			}
			for t := range k {
				rhs[r*k+t] -= m * rhs[col*k+t]
			}
		}
	}
	w, b := make([]float32, f*k), make([]float32, k)
	for p := range d {
		piv := a[p*d+p]
		for t := range k {
			var v float64
			if piv != 0 {
				v = rhs[p*k+t] / piv
			}
			if p == f {
				b[t] = float32(v)
			} else {
				w[p*k+t] = float32(v)
			}
		}
	}
	return w, b
}
