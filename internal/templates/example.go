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
	"archive/zip"
	"bytes"
	"encoding/csv"
	"fmt"
	"hash/fnv"
	"image"
	"image/color"
	"image/jpeg"
	"math"
	"math/rand/v2"
	"slices"
	"strconv"
	"strings"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// Sizes of the made-up example data.
const (
	ExampleRows        = 2000 // rows of a table template
	ExamplePhotoRows   = 600  // rows of a photos-with-details template
	ExamplePhotosEach  = 60   // photos per folder of a photo template
	examplePhotoPixels = 64   // width and height of a made-up photo
)

// Example returns a template's made-up example data: a CSV, or a ZIP for
// templates that read photos. The same template always gives the same
// data. The answers follow from the other columns, so a model taught from
// it learns something, but none of it is real.
func Example(t Template) (name, contentType string, data []byte, err error) {
	h := fnv.New64a()
	h.Write([]byte(t.ID))
	g := &gen{t: t, r: rand.New(rand.NewPCG(h.Sum64(), 7))}
	switch t.Data {
	case Photos:
		data, err = g.photos()
		return t.ID + "-example.zip", "application/zip", data, err
	case PhotoTable:
		data, err = g.photoTable()
		return t.ID + "-example.zip", "application/zip", data, err
	}
	var buf bytes.Buffer
	switch t.Arch {
	case recommendArch:
		err = g.picks(&buf, ExampleRows)
	case bestActionArch:
		err = g.actions(&buf, ExampleRows)
	case planArch:
		err = g.journeys(&buf, ExampleRows)
	case nearbyArch:
		err = g.nearby(&buf, ExampleRows)
	case survivalArch:
		err = g.survival(&buf, ExampleRows)
	case multiLabelArch:
		err = g.lines(&buf, ExampleRows)
	case duplicatesArch:
		err = g.accounts(&buf, ExampleRows/4)
	case togetherArch:
		err = g.baskets(&buf, ExampleRows)
	case fewAnswersArch:
		err = g.fewAnswers(&buf, ExampleRows*2)
	case upliftArch:
		err = g.campaign(&buf, ExampleRows*2)
	case ratingArch:
		err = g.ratings(&buf, ExampleRows)
	case orderArch:
		err = g.lists(&buf, ExampleRows)
	case severalArch:
		err = g.several(&buf, ExampleRows)
	case detailsArch:
		err = g.messages(&buf, ExampleRows)
	default:
		err = g.table(&buf, ExampleRows, nil)
	}
	if err != nil {
		return "", "", nil, err
	}
	name = t.Table
	if name == "" {
		name = t.ID
	}
	return name + "-example.csv", "text/csv", buf.Bytes(), nil
}

// The model types of Ranked templates whose examples are made their own
// way.
const (
	recommendArch  = "recommend"
	bestActionArch = "best-action"
	planArch       = "plan-ahead"
	nearbyArch     = "recommend-nearby"
	survivalArch   = "time-to-event"
	multiLabelArch = "multi-label"
	duplicatesArch = "find-duplicates"
	togetherArch   = "goes-together"
	discountArch   = "discount-response"
	fewAnswersArch = "few-answers"
	upliftArch     = "who-to-target"
	ratingArch     = "rating-scale"
	severalArch    = "several-numbers"
	orderArch      = "put-in-order"
	detailsArch    = "pull-details"
)

type gen struct {
	t Template
	r *rand.Rand
}

// answers returns the values the answer column takes in the examples.
func (g *gen) answers() []string {
	a := g.t.Answer()
	var out []string
	for _, e := range a.Examples {
		if e != "" && !slices.Contains(out, e) {
			out = append(out, e)
		}
	}
	if g.t.Kind == YesNo {
		yes, no := "yes", "no"
		for _, e := range out {
			if v, ok := yesNo(e); ok && v {
				yes = e
			} else if ok {
				no = e
			}
		}
		return []string{no, yes}
	}
	if len(out) < 2 {
		out = append(out, "other")
	}
	return out
}

// table writes rows of made-up data. photo, when set, names the photo of
// row i and is told its answer index.
func (g *gen) table(w *bytes.Buffer, rows int, photo func(i, answer int) string) error {
	cw := csv.NewWriter(w)
	g.header(cw)
	inputs := g.t.Inputs()
	answers := g.answers()
	// Each input column gets a hidden score per row; the answer is a
	// weighted mix of them, with some noise, so it can be learned.
	classes := len(answers)
	if g.t.Kind == Number {
		classes = 1
	}
	weights := make([][]float64, classes)
	for c := range weights {
		weights[c] = make([]float64, len(inputs))
		for j := range inputs {
			weights[c][j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
			if g.t.Arch == discountArch && strings.Contains(inputs[j].Name, "discount") {
				weights[c][j] = 1.5 // a bigger discount closes more deals
			}
		}
	}
	answer := g.t.Answer()
	lo, hi, whole, positive := numberRange(answer.Examples)
	for i := range rows {
		z := make([]float64, len(inputs))
		for j := range z {
			z[j] = g.r.NormFloat64()
		}
		score := make([]float64, classes)
		for c := range score {
			for j, in := range inputs {
				if in.Kind != schema.Text && in.Kind != schema.Photo {
					score[c] += weights[c][j] * z[j]
				}
			}
			score[c] = score[c]/math.Sqrt(float64(max(1, len(inputs)))) + 0.35*g.r.NormFloat64()
		}
		var value string
		at := 0 // the answer's index, for picking text and photos
		switch g.t.Kind {
		case Number:
			v := (lo+hi)/2 + score[0]*(hi-lo)/2
			value = formatNumber(v, whole, positive)
			at = nearest(answer.Examples, v)
		case YesNo:
			if score[0] > 1.0 { // about one row in six says yes
				at = 1
			}
			value = answers[at]
		default:
			for c := range score {
				if score[c] > score[at] {
					at = c
				}
			}
			value = answers[at]
		}
		rec := make([]string, 0, len(g.t.Columns))
		for j, in := range inputs {
			rec = append(rec, g.cell(in, z[j], value, i, at, photo))
		}
		cw.Write(append(rec, value))
	}
	cw.Flush()
	return cw.Error()
}

// header writes the template's column names.
func (g *gen) header(cw *csv.Writer) {
	header := make([]string, len(g.t.Columns))
	for i, c := range g.t.Columns {
		header[i] = c.Name
	}
	cw.Write(header)
}

// picks writes made-up order lines for a recommend template, whose first
// column says who picked and whose answer is the item. Customers fall
// into a few groups of similar taste, and each works through a list of
// products of their own, mostly their group's favourites in an order of
// their own, so what a customer buys next can be told from what customers
// like them bought. A customer who reaches the end of the list orders it
// again. Some customers order far more often than others, as in real
// order books.
func (g *gen) picks(w *bytes.Buffer, rows int) error {
	const customers, products, tastes, favourites = 200, 60, 6, 12
	inputs := g.t.Inputs()
	people := names(inputs[0].Examples, "C-", customers)
	items := names(g.t.Answer().Examples, "P-", products)
	fav := make([][]int, tastes)
	for k := range fav {
		fav[k] = g.r.Perm(products)[:favourites]
	}
	lists := make([][]int, customers)
	for c := range lists {
		k := g.r.IntN(tastes)
		for _, i := range g.r.Perm(favourites) {
			lists[c] = append(lists[c], fav[k][i])
			if g.r.Float64() < 0.15 { // now and then, something else
				lists[c] = append(lists[c], g.r.IntN(products))
			}
		}
	}
	next := make([]int, customers)
	cw := csv.NewWriter(w)
	g.header(cw)
	for range rows {
		c := int(float64(customers) * math.Pow(g.r.Float64(), 1.3))
		p := lists[c][next[c]%len(lists[c])]
		next[c]++
		rec := []string{people[c]}
		for _, in := range inputs[1:] {
			// Inside the examples' range, so an amount is never zero.
			rec = append(rec, g.cell(in, 2*g.r.Float64()-1, items[p], 0, 0, nil))
		}
		cw.Write(append(rec, items[p]))
	}
	cw.Flush()
	return cw.Error()
}

// baskets writes made-up order lines for a goes-together template, whose
// first column is the order and whose answer is the product. Products
// fall into a few sets that are bought together, like a dish and its
// ingredients: an order takes a set and two to five of its products,
// and now and then something from outside it, so what goes with a
// product can be told from the orders it is in.
func (g *gen) baskets(w *bytes.Buffer, rows int) error {
	const products, sets, each = 60, 10, 6
	inputs := g.t.Inputs()
	items := names(g.t.Answer().Examples, "P-", products)
	cw := csv.NewWriter(w)
	g.header(cw)
	order := 0
	for rows > 0 {
		order++
		set := g.r.IntN(sets)
		n := 2 + g.r.IntN(4)
		var lines []int
		for _, k := range g.r.Perm(each)[:n] {
			lines = append(lines, set*each+k)
		}
		if g.r.Float64() < 0.3 {
			lines = append(lines, g.r.IntN(products))
		}
		id := names(inputs[0].Examples, "O-", order)[order-1]
		for _, p := range lines {
			rec := []string{id}
			for _, in := range inputs[1:] {
				rec = append(rec, g.cell(in, 2*g.r.Float64()-1, items[p], 0, 0, nil))
			}
			cw.Write(append(rec, items[p]))
			rows--
		}
	}
	cw.Flush()
	return cw.Error()
}

// actions writes a made-up log for a best-action template, whose answer
// is the action taken and whose last input says how it turned out. Each
// row is a situation and an action picked at random, as when people try
// different steps; whether it worked depends on how well the action
// suits the situation, so the best one differs from row to row.
func (g *gen) actions(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	situation, reward := inputs[:len(inputs)-1], inputs[len(inputs)-1]
	acts := g.answers()
	weights := make([][]float64, len(acts))
	bias := make([]float64, len(acts))
	for a := range weights {
		bias[a] = 0.6 * g.r.NormFloat64()
		weights[a] = make([]float64, len(situation))
		for j := range situation {
			weights[a][j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
		}
	}
	lo, hi, whole, positive := numberRange(reward.Examples)
	cw := csv.NewWriter(w)
	g.header(cw)
	for i := range rows {
		a := g.r.IntN(len(acts))
		s := bias[a]
		rec := make([]string, 0, len(g.t.Columns))
		for j, in := range situation {
			z := g.r.NormFloat64()
			if in.Kind != schema.Text && in.Kind != schema.Photo {
				s += 1.5 * weights[a][j] * z / math.Sqrt(float64(max(1, len(situation))))
			}
			rec = append(rec, g.cell(in, z, acts[a], i, a, nil))
		}
		chance := 1 / (1 + math.Exp(0.8-s))
		var out string
		switch {
		case reward.Kind == schema.Number:
			out = formatNumber(lo+chance*(hi-lo), whole, positive)
		case g.r.Float64() < chance:
			out = "yes"
		default:
			out = "no"
		}
		cw.Write(append(rec, out, acts[a]))
	}
	cw.Flush()
	return cw.Error()
}

// journeys writes made-up journeys for a plan-ahead template, whose
// inputs are who, when, the situation, what each step brought and
// whether the journey ended there, and whose answer is the step taken.
// A hidden mood, shown as the first category of the situation, sets
// what each step brings: the first step brings more at once but sours
// the mood, the second costs a little but lifts it, and the rest leave
// it be or let it slip. A journey whose mood sinks below the lowest
// ends. Steps are picked at random, as when people try different ones,
// so only looking ahead shows that the second pays.
func (g *gen) journeys(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	if len(inputs) < 5 {
		return g.table(w, rows, nil)
	}
	situation, reward := inputs[2:len(inputs)-2], inputs[len(inputs)-2]
	acts := g.answers()
	moodAt := slices.IndexFunc(situation, func(c Column) bool { return c.Kind == schema.Category && len(distinctExamples(c)) >= 2 })
	levels := 3
	var moods []string
	if moodAt >= 0 {
		moods = distinctExamples(situation[moodAt])
		levels = len(moods)
	}
	lo, hi, whole, positive := numberRange(reward.Examples)
	cw := csv.NewWriter(w)
	g.header(cw)
	who := distinctExamples(inputs[0])
	prefix := "c-"
	if len(who) > 0 {
		prefix = strings.TrimRight(who[0], "0123456789")
	}
	const months = 12
	for c, written := 0, 0; written < rows; c++ {
		mood := 1 + g.r.IntN(levels)
		zs := make([]float64, len(situation))
		for j := range zs {
			zs[j] = g.r.NormFloat64()
		}
		for month := 1; month <= months && written < rows; month++ {
			a := g.r.IntN(len(acts))
			share := float64(mood) / float64(levels)
			next := mood
			switch a {
			case 0:
				share += 0.2
				if g.r.Float64() < 0.7 {
					next--
				}
			case 1:
				share -= 0.1
				if g.r.Float64() < 0.7 {
					next++
				}
			default:
				if g.r.Float64() < 0.2 {
					next--
				}
			}
			next = min(next, levels)
			rec := []string{fmt.Sprintf("%s%d", prefix, 1000+c), strconv.Itoa(month)}
			for j, in := range situation {
				if j == moodAt {
					rec = append(rec, moods[mood-1])
					continue
				}
				zs[j] = 0.8*zs[j] + 0.6*g.r.NormFloat64()
				rec = append(rec, g.cell(in, zs[j], acts[a], written, a, nil))
			}
			got := lo + max(0, share+0.05*g.r.NormFloat64())*(hi-lo)/1.2
			ended := "no"
			if next <= 0 {
				ended = "yes"
			}
			cw.Write(append(rec, formatNumber(got, whole, positive), ended, acts[a]))
			written++
			if ended == "yes" {
				break
			}
			mood = next
		}
	}
	cw.Flush()
	return cw.Error()
}

// distinctExamples returns c's examples, each once.
func distinctExamples(c Column) []string {
	var out []string
	for _, e := range c.Examples {
		if e != "" && !slices.Contains(out, e) {
			out = append(out, e)
		}
	}
	return out
}

// nearby writes made-up order lines for a recommend-nearby template,
// whose inputs are the customer, its category, latitude and longitude,
// then any amounts, and whose answer is the product. Customers sit around
// the example places, a few kilometres from the centre, and buy mostly
// what their category buys plus a few products local to their place, so
// what customers of the same kind nearby buy says what a customer will
// want. The catalogue is the example products and more, up to 60.
func (g *gen) nearby(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	distinct := func(c Column) []string {
		var out []string
		for _, e := range c.Examples {
			if e != "" && !slices.Contains(out, e) {
				out = append(out, e)
			}
		}
		return out
	}
	cats := distinct(inputs[1])
	if len(cats) == 0 {
		cats = []string{"retail"}
	}
	type place struct{ lat, lon float64 }
	var places []place
	for i := range min(len(inputs[2].Examples), len(inputs[3].Examples)) {
		lat, ok1 := schema.ParseNumber(inputs[2].Examples[i])
		lon, ok2 := schema.ParseNumber(inputs[3].Examples[i])
		if ok1 && ok2 && !slices.Contains(places, place{lat, lon}) {
			places = append(places, place{lat, lon})
		}
	}
	if len(places) == 0 {
		places = []place{{0, 0}}
	}
	// The example products, and more like a real catalogue.
	products := distinct(g.t.Answer())
	products = append(products, names(nil, "SKU-", max(0, 60-len(products)))...)
	// Each category has a core of products; each place adds its own.
	core := make([][]int, len(cats))
	for k := range core {
		core[k] = g.r.Perm(len(products))[:min(5, len(products))]
	}
	local := make([][][]int, len(places))
	for c := range local {
		local[c] = make([][]int, len(cats))
		for k := range local[c] {
			local[c][k] = g.r.Perm(len(products))[:min(3, len(products))]
		}
	}
	customers := max(rows/5, 10)
	people := names(inputs[0].Examples, "C-", customers)
	cw := csv.NewWriter(w)
	g.header(cw)
	for u := range customers {
		c, k := g.r.IntN(len(places)), g.r.IntN(len(cats))
		// About 10 km around the centre.
		lat := places[c].lat + 0.06*g.r.NormFloat64()
		lon := places[c].lon + 0.06*g.r.NormFloat64()
		likes := append(slices.Clone(core[k]), local[c][k]...)
		picked := map[int]bool{}
		for range 3 + g.r.IntN(5) {
			p := likes[g.r.IntN(len(likes))]
			if g.r.Float64() < 0.1 {
				p = g.r.IntN(len(products))
			}
			if picked[p] {
				continue
			}
			picked[p] = true
			rec := []string{people[u], cats[k], strconv.FormatFloat(lat, 'f', 5, 64), strconv.FormatFloat(lon, 'f', 5, 64)}
			for _, in := range inputs[4:] {
				rec = append(rec, g.cell(in, 2*g.r.Float64()-1, products[p], 0, 0, nil))
			}
			cw.Write(append(rec, products[p]))
		}
	}
	cw.Flush()
	return cw.Error()
}

// survival writes made-up rows for a time-to-event template, whose last
// input is how many days each row was watched and whose answer says
// whether it happened. How soon it happens follows the other inputs;
// each row is watched for a while, so for some it hasn't happened yet.
func (g *gen) survival(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	situation := inputs[:len(inputs)-1]
	lo, hi, _, _ := numberRange(inputs[len(inputs)-1].Examples)
	// The usual time is a third of the way into the watch.
	typical := lo + (hi-lo)/3
	weights := make([]float64, len(situation))
	for j := range weights {
		weights[j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
	}
	yes, no := "yes", "no"
	cw := csv.NewWriter(w)
	g.header(cw)
	for i := range rows {
		rec := make([]string, 0, len(g.t.Columns))
		score := 0.0
		for j, in := range situation {
			z := g.r.NormFloat64()
			if in.Kind != schema.Text && in.Kind != schema.Photo {
				score += weights[j] * z / math.Sqrt(float64(max(1, len(situation))))
			}
			rec = append(rec, g.cell(in, z, "", i, 0, nil))
		}
		when := g.r.ExpFloat64() * typical * math.Exp(-1.2*score)
		watch := lo + g.r.Float64()*(hi-lo)
		out := no
		if when <= watch {
			watch, out = when, yes
		}
		cw.Write(append(rec, formatNumber(max(watch, 0.5), false, true), out))
	}
	cw.Flush()
	return cw.Error()
}

// names makes n names like the examples: their letters before the
// number, such as C- of C-1042, then 1001, 1002 and on. fallback is the
// letters when no example has any.
func names(examples []string, fallback string, n int) []string {
	prefix := fallback
	for _, e := range examples {
		if p := strings.TrimRight(e, "0123456789"); p != "" && p != e {
			prefix = p
			break
		}
	}
	out := make([]string, n)
	for i := range out {
		out[i] = prefix + strconv.Itoa(1001+i)
	}
	return out
}

// cell makes one input cell from its hidden score z.
func (g *gen) cell(c Column, z float64, answer string, row, at int, photo func(i, answer int) string) string {
	switch c.Kind {
	case schema.Number:
		lo, hi, whole, positive := numberRange(c.Examples)
		return formatNumber((lo+hi)/2+z*(hi-lo)/2, whole, positive)
	case schema.YesNo:
		if z > 0.4 {
			return "yes"
		}
		return "no"
	case schema.Category:
		var vals []string
		for _, e := range c.Examples {
			if e != "" && !slices.Contains(vals, e) {
				vals = append(vals, e)
			}
		}
		if len(vals) == 0 {
			return ""
		}
		k := int(normal(z) * float64(len(vals)))
		return vals[min(k, len(vals)-1)]
	case schema.Text:
		return g.text(c, answer, at)
	case schema.Photo:
		if photo != nil {
			return photo(row, at)
		}
	}
	return ""
}

// text makes a message for a row: mostly the example written next to the
// same answer, mixed with words from the others, so the words hint at the
// answer without giving it away every time.
func (g *gen) text(c Column, answer string, at int) string {
	var same, all []string
	ans := g.t.Answer().Examples
	for k, e := range c.Examples {
		if e == "" {
			continue
		}
		all = append(all, e)
		if g.t.Kind == Number && k == at || g.t.Kind != Number && k < len(ans) && ans[k] == answer {
			same = append(same, e)
		}
	}
	if len(all) == 0 {
		return ""
	}
	base := all[g.r.IntN(len(all))]
	if len(same) > 0 && g.r.Float64() < 0.8 {
		base = same[g.r.IntN(len(same))]
	}
	filler := []string{"please", "today", "again", "thanks", "this week", "as soon as possible", "for the second time", "on site"}
	if g.r.Float64() < 0.5 {
		base += ", " + filler[g.r.IntN(len(filler))]
	}
	return base
}

// photos makes a ZIP of photo folders.
func (g *gen) photos() ([]byte, error) {
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	for c, f := range g.t.Folders {
		for i := range ExamplePhotosEach {
			w, err := zw.CreateHeader(&zip.FileHeader{Name: fmt.Sprintf("%s-example/%s/%s-%03d.jpg", g.t.ID, f.Name, f.Name, i+1), Method: zip.Store})
			if err != nil {
				return nil, err
			}
			if err := jpeg.Encode(w, g.picture(c, len(g.t.Folders)), &jpeg.Options{Quality: 85}); err != nil {
				return nil, err
			}
		}
	}
	if err := zw.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// photoTable makes a ZIP of a data.csv and the photos it names.
func (g *gen) photoTable() ([]byte, error) {
	type pic struct {
		name   string
		answer int
	}
	var pics []pic
	prefix := "photo"
	for _, c := range g.t.Columns {
		if c.Kind == schema.Photo && len(c.Examples) > 0 {
			base := c.Examples[0]
			base = base[strings.LastIndex(base, "/")+1:]
			prefix = strings.TrimRight(strings.TrimSuffix(base, ".jpg"), "0123456789")
		}
	}
	var table bytes.Buffer
	err := g.table(&table, ExamplePhotoRows, func(i, answer int) string {
		name := fmt.Sprintf("%s%05d.jpg", prefix, i+1)
		pics = append(pics, pic{name, answer})
		return "photos/" + name
	})
	if err != nil {
		return nil, err
	}
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	w, err := zw.Create("data.csv")
	if err != nil {
		return nil, err
	}
	w.Write(table.Bytes())
	classes := len(g.answers())
	for _, p := range pics {
		w, err := zw.CreateHeader(&zip.FileHeader{Name: "photos/" + p.name, Method: zip.Store})
		if err != nil {
			return nil, err
		}
		if err := jpeg.Encode(w, g.picture(p.answer, classes), &jpeg.Options{Quality: 85}); err != nil {
			return nil, err
		}
	}
	if err := zw.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// picture draws a made-up photo for answer c of n: a background and a
// shape whose colour and form depend on the answer, at a random place, so
// each answer looks different but no two photos are the same.
func (g *gen) picture(c, n int) image.Image {
	const side = examplePhotoPixels
	img := image.NewRGBA(image.Rect(0, 0, side, side))
	hue := float64(c) / float64(max(n, 1))
	bg := hsv(hue+0.5, 0.15, 0.9)
	fg := hsv(hue, 0.7, 0.55)
	cx, cy := side/2+g.r.IntN(17)-8, side/2+g.r.IntN(17)-8
	rad := float64(12 + g.r.IntN(8))
	shape := c % 3
	for y := range side {
		for x := range side {
			dx, dy := float64(x-cx), float64(y-cy)
			var in bool
			switch shape {
			case 0: // a round spot
				in = dx*dx+dy*dy < rad*rad
			case 1: // a square
				in = math.Abs(dx) < rad*0.8 && math.Abs(dy) < rad*0.8
			default: // stripes
				in = (x+y+c*5)%14 < 5 && math.Abs(dx) < rad && math.Abs(dy) < rad
			}
			col := bg
			if in {
				col = fg
			}
			n := g.r.IntN(25) - 12
			img.Set(x, y, color.RGBA{jitter(col.R, n), jitter(col.G, n), jitter(col.B, n), 255})
		}
	}
	return img
}

func jitter(v uint8, n int) uint8 { return uint8(min(255, max(0, int(v)+n))) }

// hsv returns a colour from hue (0 to 1, wrapping), saturation and value.
func hsv(h, s, v float64) color.RGBA {
	h = math.Mod(h, 1) * 6
	i := math.Floor(h)
	f := h - i
	p, q, t := v*(1-s), v*(1-s*f), v*(1-s*(1-f))
	var r, g, b float64
	switch int(i) {
	case 0:
		r, g, b = v, t, p
	case 1:
		r, g, b = q, v, p
	case 2:
		r, g, b = p, v, t
	case 3:
		r, g, b = p, q, v
	case 4:
		r, g, b = t, p, v
	default:
		r, g, b = v, p, q
	}
	return color.RGBA{uint8(r * 255), uint8(g * 255), uint8(b * 255), 255}
}

// numberRange reads example numbers: their range, widened when they are
// all the same, whether they are whole, and whether none is negative.
func numberRange(examples []string) (lo, hi float64, whole, positive bool) {
	lo, hi, whole, positive = math.Inf(1), math.Inf(-1), true, true
	for _, e := range examples {
		f, ok := schema.ParseNumber(e)
		if !ok {
			continue
		}
		lo, hi = min(lo, f), max(hi, f)
		whole = whole && !strings.Contains(e, ".")
		positive = positive && f >= 0
	}
	if math.IsInf(lo, 1) {
		return 0, 1, false, true
	}
	if hi-lo < 1e-9 {
		pad := max(math.Abs(lo)*0.3, 1)
		lo, hi = lo-pad, hi+pad
	}
	return lo, hi, whole, positive
}

func formatNumber(v float64, whole, positive bool) string {
	if positive {
		v = max(v, 0)
	}
	if whole {
		return strconv.FormatFloat(math.Round(v), 'f', 0, 64)
	}
	return strconv.FormatFloat(v, 'f', 2, 64)
}

// nearest returns the index of the example closest to v.
func nearest(examples []string, v float64) int {
	best, at := math.Inf(1), 0
	for i, e := range examples {
		if f, ok := schema.ParseNumber(e); ok && math.Abs(f-v) < best {
			best, at = math.Abs(f-v), i
		}
	}
	return at
}

// normal is the share of a standard normal below z.
func normal(z float64) float64 { return 0.5 * (1 + math.Erf(z/math.Sqrt2)) }

// yesNo reads yes or no words.
func yesNo(v string) (bool, bool) {
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "yes", "y", "true", "1":
		return true, true
	case "no", "n", "false", "0":
		return false, true
	}
	return false, false
}

// lines writes made-up rows for a multi-label template, whose answer
// lists several values separated by semicolons. Each value has its own
// mix of the inputs, so which ones a row gets can be learned, and a row
// may get none, one or several.
func (g *gen) lines(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	var labels []string
	for _, e := range g.t.Answer().Examples {
		for _, v := range strings.Split(e, ";") {
			if v = strings.TrimSpace(v); v != "" && !slices.Contains(labels, v) {
				labels = append(labels, v)
			}
		}
	}
	weights := make([][]float64, len(labels))
	for l := range weights {
		weights[l] = make([]float64, len(inputs))
		for j := range inputs {
			weights[l][j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
		}
	}
	cw := csv.NewWriter(w)
	g.header(cw)
	for i := range rows {
		z := make([]float64, len(inputs))
		for j := range z {
			z[j] = g.r.NormFloat64()
		}
		var got []string
		for l, name := range labels {
			s := 0.0
			for j, in := range inputs {
				if in.Kind != schema.Text {
					s += weights[l][j] * z[j]
				}
			}
			s = s/math.Sqrt(float64(max(1, len(inputs)))) + 0.4*g.r.NormFloat64()
			if s > 0.2 {
				got = append(got, name)
			}
		}
		rec := make([]string, 0, len(g.t.Columns))
		for j, in := range inputs {
			rec = append(rec, g.cell(in, z[j], "", i, 0, nil))
		}
		cw.Write(append(rec, strings.Join(got, "; ")))
	}
	cw.Flush()
	return cw.Error()
}

// accounts writes a made-up customer master for a duplicate finder: each
// business once, and about one in six again under another spelling, such
// as with the legal form moved, other case, or a phone written another
// way.
func (g *gen) accounts(w *bytes.Buffer, rows int) error {
	first := []string{"Maju", "Sinar", "Sumber", "Cahaya", "Mitra", "Karya", "Berkah", "Indah", "Jaya", "Abadi", "Makmur", "Sentosa", "Mulia", "Prima", "Agung", "Lestari"}
	second := []string{"Jaya", "Abadi", "Rejeki", "Makmur", "Sejahtera", "Bersama", "Utama", "Mandiri", "Sentosa", "Perkasa", "Gemilang", "Lancar"}
	forms := []string{"PT", "CV", "Toko", "UD"}
	streets := []string{"Sudirman", "Ahmad Yani", "Diponegoro", "Gatot Subroto", "Merdeka", "Pahlawan", "Veteran", "Asia Afrika"}
	cities := []string{"Jakarta", "Surabaya", "Bandung", "Medan", "Semarang", "Makassar"}
	ids := names(g.t.Answer().Examples, "C-", rows)
	cw := csv.NewWriter(w)
	g.header(cw)
	type biz struct{ name, form, street, city, phone, mail string }
	var made []biz
	for i := range rows {
		var b biz
		twin := len(made) > 10 && g.r.IntN(6) == 0
		if twin {
			b = made[g.r.IntN(len(made))]
			switch g.r.IntN(3) {
			case 0: // the legal form at the end
				b.name = b.name + ", " + b.form
			case 1:
				b.name = strings.ToUpper(b.form + " " + b.name)
			default:
				b.name = strings.ToLower(b.form + ". " + b.name)
			}
			b.phone = strings.ReplaceAll(b.phone, " ", "-")
			b.street = strings.Replace(b.street, "Jl. ", "Jalan ", 1)
		} else {
			b = biz{
				name:   first[g.r.IntN(len(first))] + " " + second[g.r.IntN(len(second))] + fmt.Sprintf(" %d", 1+g.r.IntN(99)),
				form:   forms[g.r.IntN(len(forms))],
				street: fmt.Sprintf("Jl. %s %d", streets[g.r.IntN(len(streets))], 1+g.r.IntN(200)),
				city:   cities[g.r.IntN(len(cities))],
				phone:  fmt.Sprintf("0%d %03d %04d", 21+g.r.IntN(70), g.r.IntN(1000), g.r.IntN(10000)),
			}
			b.mail = strings.ToLower(strings.ReplaceAll(b.name, " ", "")) + "@mail.co.id"
			made = append(made, b)
		}
		name := b.name
		if !twin {
			name = b.form + " " + b.name
		}
		rec := []string{}
		for _, in := range g.t.Inputs() {
			switch in.Name {
			case "customer_name":
				rec = append(rec, name)
			case "address":
				rec = append(rec, b.street)
			case "city":
				rec = append(rec, b.city)
			case "phone":
				rec = append(rec, b.phone)
			case "email":
				rec = append(rec, b.mail)
			default:
				rec = append(rec, "")
			}
		}
		cw.Write(append(rec, ids[i]))
	}
	cw.Flush()
	return cw.Error()
}

// fewAnswers writes a table template's rows with only one answer in ten
// filled in, as when a few have been sorted by hand.
func (g *gen) fewAnswers(w *bytes.Buffer, rows int) error {
	var all bytes.Buffer
	if err := g.table(&all, rows, nil); err != nil {
		return err
	}
	recs, err := csv.NewReader(&all).ReadAll()
	if err != nil {
		return err
	}
	for i, r := range recs[1:] {
		if i%10 != 0 {
			r[len(r)-1] = ""
		}
	}
	cw := csv.NewWriter(w)
	cw.WriteAll(recs)
	return cw.Error()
}

// campaign writes the rows of a who-to-target template: the situation,
// whether each got the action, picked at random, and whether it turned
// out well. The action helps rows high on the first situation column,
// does nothing for the middle and puts the lowest a little off.
func (g *gen) campaign(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	situation := inputs[:len(inputs)-1]
	weights := make([]float64, len(situation))
	for j := range weights {
		weights[j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
	}
	yes, no := "yes", "no"
	cw := csv.NewWriter(w)
	g.header(cw)
	for i := range rows {
		rec := make([]string, 0, len(g.t.Columns))
		base, lift := 0.0, 0.0
		for j, in := range situation {
			z := g.r.NormFloat64()
			if in.Kind != schema.Text && in.Kind != schema.Photo {
				base += weights[j] * z / math.Sqrt(float64(max(1, len(situation))))
				if j == 0 {
					lift = z
				}
			}
			rec = append(rec, g.cell(in, z, "", i, 0, nil))
		}
		got := g.r.IntN(2) == 0
		p := 1 / (1 + math.Exp(-(base - 1)))
		if got {
			p += 0.25 * math.Tanh(lift)
		}
		out := no
		if g.r.Float64() < p {
			out = yes
		}
		gave := no
		if got {
			gave = yes
		}
		cw.Write(append(rec, gave, out))
	}
	cw.Flush()
	return cw.Error()
}

// ratings writes the rows of a rating template, whose answers come in
// the order the examples list them, lowest first: a row's step follows
// a weighted mix of its columns.
func (g *gen) ratings(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	steps := g.answers()
	weights := make([]float64, len(inputs))
	for j := range weights {
		weights[j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
	}
	cw := csv.NewWriter(w)
	g.header(cw)
	k := float64(len(steps))
	for i := range rows {
		rec := make([]string, 0, len(g.t.Columns))
		score := 0.0
		for j, in := range inputs {
			z := g.r.NormFloat64()
			if in.Kind != schema.Text && in.Kind != schema.Photo {
				score += weights[j] * z / math.Sqrt(float64(max(1, len(inputs))))
			}
			rec = append(rec, g.cell(in, z, "", i, 0, nil))
		}
		at := int(math.Round((k-1)/2 + (score+0.3*g.r.NormFloat64())*(k-1)/3))
		cw.Write(append(rec, steps[max(0, min(len(steps)-1, at))]))
	}
	cw.Flush()
	return cw.Error()
}

// several writes rows whose answer and Also columns are each a weighted
// mix of the other columns, so all of them can be learned at once.
func (g *gen) several(w *bytes.Buffer, rows int) error {
	answered := func(c Column) bool { return c.Name == g.t.Answer().Name || slices.Contains(g.t.Also, c.Name) }
	var reads []int // the columns the answers follow from
	for j, c := range g.t.Columns {
		if !answered(c) {
			reads = append(reads, j)
		}
	}
	weights := make([][]float64, len(g.t.Columns))
	for j, c := range g.t.Columns {
		if answered(c) {
			weights[j] = make([]float64, len(reads))
			for k := range reads {
				weights[j][k] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
			}
		}
	}
	cw := csv.NewWriter(w)
	g.header(cw)
	for i := range rows {
		z := make([]float64, len(g.t.Columns))
		for _, j := range reads {
			z[j] = g.r.NormFloat64()
		}
		rec := make([]string, len(g.t.Columns))
		for j, c := range g.t.Columns {
			if !answered(c) {
				rec[j] = g.cell(c, z[j], "", i, 0, nil)
				continue
			}
			score := 0.0
			for k, r := range reads {
				if t := g.t.Columns[r].Kind; t != schema.Text && t != schema.Photo {
					score += weights[j][k] * z[r]
				}
			}
			score = score/math.Sqrt(float64(max(1, len(reads)))) + 0.1*g.r.NormFloat64()
			lo, hi, whole, positive := numberRange(c.Examples)
			rec[j] = formatNumber((lo+hi)/2+score*(hi-lo)/2, whole, positive)
		}
		cw.Write(rec)
	}
	cw.Flush()
	return cw.Error()
}

// lists writes rows shown together in lists of 8 to 12, the first column
// naming the list: how good each row turned out follows from the other
// columns, plus a shift for each list, as some searches are busier.
func (g *gen) lists(w *bytes.Buffer, rows int) error {
	inputs := g.t.Inputs()
	reads := inputs[1:]
	weights := make([]float64, len(reads))
	for j := range weights {
		weights[j] = (0.5 + g.r.Float64()) * float64(1-2*g.r.IntN(2))
	}
	answer := g.t.Answer()
	lo, hi, whole, positive := numberRange(answer.Examples)
	cw := csv.NewWriter(w)
	g.header(cw)
	for list, i := 0, 0; i < rows; list++ {
		shift := g.r.NormFloat64() * 0.5
		size := 8 + g.r.IntN(5)
		for k := 0; k < size && i < rows; k, i = k+1, i+1 {
			rec := []string{fmt.Sprintf("S-%05d", 10001+list)}
			score := 0.0
			for j, in := range reads {
				z := g.r.NormFloat64()
				if in.Kind != schema.Text && in.Kind != schema.Photo {
					score += weights[j] * z / math.Sqrt(float64(max(1, len(reads))))
				}
				rec = append(rec, g.cell(in, z, "", i, 0, nil))
			}
			score += shift + 0.3*g.r.NormFloat64()
			cw.Write(append(rec, formatNumber((lo+hi)/2+score*(hi-lo)/2, whole, positive)))
		}
	}
	cw.Flush()
	return cw.Error()
}

// messages writes customer messages in English and Indonesian, each
// naming an order number, most an amount and an email address, among
// dates, phone numbers and other numbers written alike. The columns
// named email, amount and order_no hold each as the message writes it,
// or nothing when it doesn't; any other column holds the message.
func (g *gen) messages(w *bytes.Buffer, rows int) error {
	r := g.r
	names := []string{"sari", "budi", "dewi", "agus", "maria", "john", "lina", "rina", "tom", "putri", "andi", "nina"}
	hosts := []string{"gmail.com", "yahoo.co.id", "outlook.com", "mail.com", "kantor.co.id"}
	cw := csv.NewWriter(w)
	g.header(cw)
	for range rows {
		order := ""
		switch r.IntN(10) {
		case 0:
		case 1, 2, 3:
			order = fmt.Sprintf("SO%d", 100000+r.IntN(900000))
		default:
			order = fmt.Sprintf("INV-%05d", r.IntN(100000))
		}
		email := ""
		if r.IntN(4) != 0 {
			sep := []string{"", ".", "_"}[r.IntN(3)]
			email = names[r.IntN(len(names))] + sep + fmt.Sprint(r.IntN(100)) + "@" + hosts[r.IntN(len(hosts))]
			if r.IntN(3) == 0 {
				email = names[r.IntN(len(names))] + "." + names[r.IntN(len(names))][:1] + "@" + hosts[r.IntN(len(hosts))]
			}
		}
		amount := ""
		if r.IntN(3) != 0 {
			amount = fmt.Sprintf("Rp %d.%03d", 5+r.IntN(995), 500*r.IntN(2))
		}
		phone := fmt.Sprintf("08%d%08d", 11+r.IntN(9), r.IntN(100000000))
		date := fmt.Sprintf("%d/%d/2026", 1+r.IntN(28), 1+r.IntN(12))
		var parts []string
		en := r.IntN(2) == 0
		switch {
		case order == "" && en:
			parts = append(parts, fmt.Sprintf("Hello, I can't log in since %s.", date))
		case order == "":
			parts = append(parts, fmt.Sprintf("Halo, saya tidak bisa masuk sejak %s.", date))
		case en:
			parts = append(parts, fmt.Sprintf([]string{"Hi, my order %s placed on %s hasn't arrived.", "Order #%s came damaged, the box was open.", "Where is order %s? It's been a week."}[r.IntN(3)], order, date))
		default:
			parts = append(parts, fmt.Sprintf([]string{"Halo, pesanan saya %s dari tanggal %s belum sampai.", "Tolong cek invoice %s, barangnya rusak.", "Nomor pesanan %s salah kirim, mohon dibantu."}[r.IntN(3)], order, date))
		}
		if amount != "" {
			if en {
				parts = append(parts, []string{"I paid " + amount + " for it.", "Please refund " + amount + "."}[r.IntN(2)])
			} else {
				parts = append(parts, []string{"Total " + amount + " sudah saya transfer.", "Mohon refund " + amount + "."}[r.IntN(2)])
			}
		}
		if r.IntN(2) == 0 {
			parts = append(parts, []string{"Call me at " + phone + ".", "WA " + phone, "Ticket " + fmt.Sprint(1000+r.IntN(9000)) + " from last week."}[r.IntN(3)])
		}
		if email != "" {
			parts = append(parts, []string{"Reply to " + email, "Email saya: " + email, "You can reach me at " + email + "."}[r.IntN(3)])
		}
		parts = append(parts, []string{"Thanks", "Terima kasih", "Thank you!", "Salam"}[r.IntN(4)])
		rec := make([]string, len(g.t.Columns))
		for j, c := range g.t.Columns {
			switch c.Name {
			case "order_no":
				rec[j] = order
			case "email":
				rec[j] = email
			case "amount":
				rec[j] = amount
			default:
				rec[j] = strings.Join(parts, " ")
			}
		}
		cw.Write(rec)
	}
	cw.Flush()
	return cw.Error()
}
