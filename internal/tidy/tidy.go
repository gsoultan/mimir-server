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

// Package tidy rewrites a table people bring, a CSV as a spreadsheet, an
// app or a database wrote it, into the plain form the rest of mimir
// reads: commas between the cells, 1250000.5 for a number, 2026-12-31 for
// a date and nothing for a missing value.
//
// It looks at a whole column before it touches a cell, as a column tells
// what one cell can't: whether 1.250 is one and a quarter or one thousand
// two hundred and fifty, and whether 05/12/2026 is in May or December.
// How each column was written is kept, so a question asked later with a
// number written that way is read the same.
package tidy

import (
	"bytes"
	"encoding/csv"
	"errors"
	"io"
	"regexp"
	"strings"

	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// Options say what is known of a table.
type Options struct {
	// Query is set for the rows of a database: its numbers come with a
	// dot before the decimals, all of them kept, so 950.000 is 950.
	Query bool
	// Known are the columns of an earlier version of the table, written
	// the same way.
	Known []schema.Column
}

// Doubt is a way of reading a column that its cells didn't settle.
type Doubt string

const (
	// Thousands: 1.250 was read as 1250, and could be 1.25.
	Thousands Doubt = "thousands"
	// Decimals: 1.250 was read as 1.25, and could be 1250.
	Decimals Doubt = "decimals"
	// DayFirst: 05/12/2026 was read as 5 December, and could be 12 May.
	DayFirst Doubt = "day_first"
)

// Column is what was found of one column.
type Column struct {
	Name  string
	Reads plain.Style
	// Doubt is set when the cells could be read another way too. Cell is
	// one of them and Read what it became.
	Doubt      Doubt
	Cell, Read string
	// Missing counts cells that held a word for a missing value, such as
	// NULL, and are empty now.
	Missing int64
}

// Table is a table in plain form.
type Table struct {
	CSV     []byte
	Columns []Column
}

// Known are the table's columns with how they are written, for
// training.ParseTable.
func (t Table) Known() []schema.Column {
	out := make([]schema.Column, len(t.Columns))
	for i, c := range t.Columns {
		out[i] = schema.Column{Name: c.Name, Reads: c.Reads}
	}
	return out
}

// Read puts the CSV b in plain form. One that needs no change comes back
// as it is, and so does one that can't be read, for its reader to say
// why.
func Read(b []byte, o Options) Table {
	sep, from := separator(b)
	cols, err := look(b[from:], sep, o)
	if err != nil || len(cols) == 0 {
		return Table{CSV: b}
	}
	out := Table{CSV: b, Columns: make([]Column, len(cols))}
	changes := sep != ',' || from > 0
	for i, c := range cols {
		out.Columns[i] = c.Column
		changes = changes || c.changes
	}
	if !changes {
		return out
	}
	if t, err := rewrite(b[from:], sep, cols); err == nil {
		out.CSV = t
	}
	return out
}

// Commas is b with commas between its cells, whatever it had, and its
// cells as they are.
func Commas(b []byte) []byte {
	sep, from := separator(b)
	if sep == ',' && from == 0 {
		return b
	}
	out, err := rewrite(b[from:], sep, nil)
	if err != nil {
		return b
	}
	return out
}

// separator finds what stands between the cells of b, a comma unless its
// lines say otherwise, and where the table starts: after the line sep=;
// that Excel may write first.
func separator(b []byte) (sep rune, from int) {
	head := bytes.TrimPrefix(b, []byte("\ufeff"))
	start := len(b) - len(head)
	if len(head) >= 6 && strings.EqualFold(string(head[:4]), "sep=") && strings.IndexByte(";,|\t", head[4]) >= 0 {
		if i := bytes.IndexByte(head, '\n'); i == 5 || i == 6 {
			return rune(head[4]), start + i + 1
		}
	}
	lines := firstLines(head, 20)
	if len(lines) == 0 {
		return ',', 0
	}
	const seps = ",;\t|"
	best, most := ',', count(lines[0], ',')
	for _, s := range seps[1:] {
		n := count(lines[0], byte(s))
		if n <= most {
			continue
		}
		// The rows must have it as often as the header.
		same := 0
		for _, l := range lines[1:] {
			if count(l, byte(s)) == n {
				same++
			}
		}
		if same*2 >= len(lines)-1 {
			best, most = s, n
		}
	}
	return best, 0
}

// firstLines are the first n lines of b that aren't blank. A line break
// inside quotes doesn't end one.
func firstLines(b []byte, n int) [][]byte {
	var out [][]byte
	quoted, at := false, 0
	b = b[:min(len(b), 1<<20)]
	for i, c := range b {
		if c == '"' {
			quoted = !quoted
		}
		if c != '\n' || quoted {
			continue
		}
		if l := bytes.TrimSpace(b[at:i]); len(l) > 0 {
			if out = append(out, b[at:i]); len(out) == n {
				return out
			}
		}
		at = i + 1
	}
	if len(bytes.TrimSpace(b[at:])) > 0 {
		out = append(out, b[at:])
	}
	return out
}

// count counts sep in line outside quotes.
func count(line []byte, sep byte) int {
	n, quoted := 0, false
	for _, c := range line {
		switch {
		case c == '"':
			quoted = !quoted
		case c == sep && !quoted:
			n++
		}
	}
	return n
}

func reader(b []byte, sep rune) *csv.Reader {
	r := csv.NewReader(bytes.NewReader(b))
	r.Comma = sep
	r.FieldsPerRecord = -1
	r.TrimLeadingSpace = sep != '\t'
	r.ReuseRecord = true
	return r
}

// The kinds of column whose cells are rewritten.
type what int

const (
	words what = iota
	numbers
	dates
	yesNo
)

// seen is what the cells of one column show.
type seen struct {
	Column
	id     bool
	filled int
	// maybe counts words that mean nothing is known if the rest of the
	// column is numbers, dates or yes and no.
	maybe int

	nums                        int
	notNums                     bool
	dots, commas, eDot, eCom    int
	big, small, rupiah, touched int
	dotCell, commaCell          string

	looked, days                  int
	dayFirst, monthFirst, eitherO int
	compact, plainDays            int
	orderCell                     string
	serial, unix                  int

	yes       int
	spellings map[string]int

	is      what
	respell map[string]string
	changes bool
}

// dateName is a name of a column that holds a day, for numbers that only
// a spreadsheet or a program reads as one.
var dateName = regexp.MustCompile(`(?i)(^|[_\s.-])(date|dates|datetime|tanggal|tgl|birthday|dob|deadline)($|[_\s.-])|(date|datetime|tanggal)$|_(at|on)$|[a-z](At|On)$|^(tanggal|tgl|date)|jatuh.?tempo`)

// clockName is a name of a column that may hold seconds since 1970.
var clockName = regexp.MustCompile(`(?i)(^|[_\s.-])(time|timestamp|ts|waktu|created|updated)($|[_\s.-])|timestamp`)

// moneyName is a name of a column that holds money, which has two
// decimals or none, so three digits after a dot are thousands.
var moneyName = regexp.MustCompile(`(?i)(^|[_\s.-])(harga|price|amount|biaya|cost|gaji|salary|omzet|omset|revenue|nominal|bayar|pembayaran|payment|rupiah|rp|idr|tagihan|pendapatan|income|subtotal|sales|penjualan|balance|saldo|fee)($|[_\s.-])`)

// look reads every cell once and works out how each column is written.
func look(b []byte, sep rune, o Options) ([]*seen, error) {
	r := reader(b, sep)
	header, err := r.Read()
	if err != nil {
		return nil, err
	}
	cols := make([]*seen, len(header))
	known := map[string]plain.Style{}
	for _, c := range o.Known {
		known[c.Name] = c.Reads
	}
	for i, h := range header {
		h = strings.Clone(strings.TrimSpace(strings.TrimPrefix(h, "\ufeff")))
		cols[i] = &seen{Column: Column{Name: h, Reads: plain.Usual}, id: schema.IDName(h), spellings: map[string]int{}}
	}
	for {
		rec, err := r.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, err
		}
		for i, v := range rec {
			if i < len(cols) {
				cols[i].add(v)
			}
		}
	}
	// What the rest of the file shows: a file is written in one country.
	dotted, comma := 0, 0
	for _, c := range cols {
		if !c.numeric() || c.id {
			continue
		}
		switch {
		case c.dots > c.commas || c.rupiah > 0 && c.commas == 0:
			dotted++
		case c.commas > c.dots:
			comma++
		}
	}
	abroad := dotted > comma || sep == ';' && comma == 0
	for _, c := range cols {
		c.settle(o.Query, abroad, known[c.Name])
	}
	return cols, nil
}

func (c *seen) add(raw string) {
	v := plain.Clean(raw)
	if plain.Empty(v) {
		if v != "" {
			c.Missing++
		}
		return
	}
	c.filled++
	if plain.EmptyWord(v) {
		c.maybe++
		return
	}
	if len(c.spellings) <= 12 {
		if _, ok := c.spellings[v]; ok {
			c.spellings[v]++
		} else {
			c.spellings[strings.Clone(v)] = 1
		}
	}
	if _, ok := plain.YesNo(v); ok {
		c.yes++
	}
	if !c.notNums {
		c.number(v)
	}
	// A column that isn't dates shows it in its first cells.
	if c.looked < 100 || c.days*2 > c.looked {
		c.looked++
		c.date(v)
	}
}

func (c *seen) number(v string) {
	out, mark, ok := plain.Number(v, plain.Usual)
	if !ok {
		c.notNums = true
		return
	}
	c.nums++
	if out != v {
		c.touched++
	}
	if plain.Rupiah(v) {
		c.rupiah++
	}
	switch mark {
	case plain.Dots:
		c.dots++
	case plain.Commas:
		c.commas++
	case plain.EitherDot:
		if c.eDot++; c.dotCell == "" {
			c.dotCell = strings.Clone(v)
		}
	case plain.EitherComma:
		if c.eCom++; c.commaCell == "" {
			c.commaCell = strings.Clone(v)
		}
	default:
		if len(strings.TrimLeft(out, "-")) > 3 {
			c.big++
		} else {
			c.small++
		}
	}
	if _, ok := plain.SerialDate(v); ok {
		c.serial++
	}
	if _, ok := plain.UnixDate(v); ok {
		c.unix++
	}
}

func (c *seen) date(v string) {
	_, order, ok := plain.Date(v, plain.Usual)
	if !ok {
		return
	}
	c.days++
	switch order {
	case plain.DayFirst:
		c.dayFirst++
	case plain.MonthSecond:
		c.monthFirst++
	case plain.EitherOrder:
		if c.eitherO++; c.orderCell == "" {
			c.orderCell = strings.Clone(v)
		}
	}
	switch {
	case len(v) == 8 && !strings.ContainsAny(v, "-/. "):
		c.compact++
	case schema.IsPlainDate(v):
		c.plainDays++
	}
}

// numeric reports whether every cell that says something is a number.
func (c *seen) numeric() bool { return !c.notNums && c.nums > 0 }

// settle decides how the column is written. abroad is whether the rest
// of the file has commas before its decimals.
func (c *seen) settle(query, abroad bool, known plain.Style) {
	told := c.filled - c.maybe // the cells that say something
	named := dateName.MatchString(c.Name)
	switch {
	case told == 0:
	case c.days > 0 && c.days*10 >= c.looked*9 && (c.compact < c.days || named || told >= 3 && c.compact == told):
		c.is = dates
		switch {
		case c.monthFirst > 0 && c.dayFirst == 0, known == plain.MonthFirst && c.dayFirst == 0:
			c.Reads = plain.MonthFirst
		case c.eitherO > 0 && c.dayFirst == 0:
			c.Doubt, c.Cell = DayFirst, c.orderCell
			c.Read, _, _ = plain.Date(c.orderCell, plain.Usual)
		}
		c.changes = c.plainDays < told
	case c.numeric() && (c.serial == told && (named || known == plain.Serial)):
		c.is, c.Reads, c.changes = dates, plain.Serial, true
	case c.numeric() && (c.unix == told && (named || clockName.MatchString(c.Name) || known == plain.Unix)):
		c.is, c.Reads, c.changes = dates, plain.Unix, true
	case c.numeric() && !c.id:
		c.is = numbers
		c.settleNumbers(query, abroad, known)
		c.changes = c.touched > 0 || c.Reads == plain.Comma && c.eDot+c.eCom > 0
	case c.yes == told && !c.numeric():
		c.is = yesNo
		c.settleWords()
		c.changes = len(c.respell) > 0
	}
	if c.is != words {
		c.Missing += int64(c.maybe)
	}
	c.changes = c.changes || c.Missing > 0
}

// settleNumbers tells dots between thousands from dots before decimals.
func (c *seen) settleNumbers(query, abroad bool, known plain.Style) {
	switch {
	case known == plain.Comma:
		c.Reads = plain.Comma
	case c.dots != c.commas:
		if c.dots > c.commas {
			c.Reads = plain.Comma
		}
	case c.dots > 0: // as many of either: each cell speaks for itself
	case c.eDot > 0 && c.eCom > 0: // 1.250 and 1,250 in one column
	case c.eCom > 0:
		if abroad {
			c.Reads = plain.Comma
		}
	case c.eDot == 0:
	case c.rupiah > 0:
		c.Reads = plain.Comma
	case c.big > 0: // 1250 is written without a dot
	case abroad:
		c.doubt(Thousands)
	case query: // its decimals are all there
	case c.small > 0 && c.eDot >= 3, moneyName.MatchString(c.Name):
		// 950 has no dot and every dot has three digits after it, as
		// thousands do; decimals would have one or two now and then.
		c.doubt(Thousands)
	default:
		c.doubt(Decimals)
	}
}

func (c *seen) doubt(d Doubt) {
	c.Doubt, c.Cell = d, c.dotCell
	if d == Thousands {
		c.Reads = plain.Comma
	}
	c.Read, _, _ = plain.Number(c.Cell, c.Reads)
}

// settleWords writes each answer one way: Ya, YA and ya are the same, as
// they are most often written. In a column of Y and T, T is tidak.
func (c *seen) settleWords() {
	if len(c.spellings) > 12 {
		return
	}
	best := map[string]string{}
	for v, n := range c.spellings {
		low := strings.ToLower(v)
		if b, ok := best[low]; !ok || n > c.spellings[b] || n == c.spellings[b] && v < b {
			best[low] = v
		}
	}
	c.respell = map[string]string{}
	for v := range c.spellings {
		if b := best[strings.ToLower(v)]; b != v {
			c.respell[v] = b
		}
	}
	if _, y := best["y"]; y && len(best) == 2 && best["t"] != "" {
		for v := range c.spellings {
			c.respell[v] = map[string]string{"y": "ya", "t": "tidak"}[strings.ToLower(v)]
		}
	}
}

// cell is v in plain form.
func (c *seen) cell(v string) string {
	v = plain.Clean(v)
	if plain.Empty(v) || c.is != words && plain.EmptyWord(v) {
		return ""
	}
	switch c.is {
	case numbers:
		if out, _, ok := plain.Number(v, c.Reads); ok {
			return out
		}
	case dates:
		if schema.IsPlainDate(v) {
			return v
		}
		if out, _, ok := plain.Date(v, c.Reads); ok {
			return out
		}
	case yesNo:
		if out, ok := c.respell[v]; ok {
			return out
		}
	}
	return v
}

// rewrite writes b with commas between its cells, each in plain form
// when cols are given.
func rewrite(b []byte, sep rune, cols []*seen) ([]byte, error) {
	r := reader(b, sep)
	var buf bytes.Buffer
	buf.Grow(len(b) + len(b)/16)
	w := csv.NewWriter(&buf)
	for first := true; ; first = false {
		rec, err := r.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, err
		}
		if first {
			rec[0] = strings.TrimPrefix(rec[0], "\ufeff")
		} else if cols != nil {
			for i, v := range rec {
				if i < len(cols) {
					rec[i] = cols[i].cell(v)
				}
			}
		}
		// A row of one empty cell would be a blank line, which readers
		// skip; the writer quotes it.
		if err := w.Write(rec); err != nil {
			return nil, err
		}
	}
	w.Flush()
	return buf.Bytes(), w.Error()
}
