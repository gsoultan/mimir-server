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

package api

import (
	"errors"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
	"unicode"

	"github.com/gsoultan/mimir-server/internal/store"
)

// A solution's combined answers are worked out here, from what people
// typed or picked: math over numbers, dates and columns, decisions with
// conditions, and rows to keep. Nothing they type runs as code; math is
// parsed into a small tree once and worked out for each row.

// mathNode is a parsed piece of math.
type mathNode struct {
	op          byte // 0 for a number or a column; '+', '-', '*', '/', 'n' (negate) or 'f' (a function)
	num         float64
	col         string
	fn          string
	args        []*mathNode
	left, right *mathNode
}

// mathFuncs are the functions math may call, with how many values each
// takes (at least, at most). The whole-list ones (listFuncs) work over
// every row: their second value, when given, is a column to group by.
var mathFuncs = map[string][2]int{
	"max": {1, 20}, "min": {1, 20}, "round": {1, 2}, "roundup": {1, 1}, "rounddown": {1, 1},
	"abs": {1, 1}, "days": {2, 2}, "adddays": {2, 2}, "today": {0, 0},
	"rank": {1, 2}, "mean": {1, 2}, "highest": {1, 2}, "lowest": {1, 2}, "total": {1, 2},
}

// funcNames are other names people may use for mathFuncs.
var funcNames = map[string]string{
	"larger": "max", "largest_of": "max", "smaller": "min", "ceil": "roundup", "floor": "rounddown",
	"daysbetween": "days", "days_between": "days", "add_days": "adddays", "percentrank": "rank",
	"average": "mean", "avg": "mean", "sum": "total",
}

// listFuncs work over the whole list.
var listFuncs = map[string]bool{"rank": true, "mean": true, "highest": true, "lowest": true, "total": true}

// parseMath reads math such as "[Will it fail? confidence] * downtime_cost
// + 2" or "max(Value, 0)". A column is a plain name (letters, digits and
// _) or any name in square brackets.
func parseMath(src string) (*mathNode, error) {
	p := &mathParser{src: []rune(src)}
	n, err := p.sum()
	if err != nil {
		return nil, err
	}
	p.space()
	if p.i < len(p.src) {
		return nil, fmt.Errorf("%q isn't understood there", string(p.src[p.i]))
	}
	if err := n.checkList(false); err != nil {
		return nil, err
	}
	return n, nil
}

type mathParser struct {
	src   []rune
	i     int
	depth int
}

func (p *mathParser) space() {
	for p.i < len(p.src) && unicode.IsSpace(p.src[p.i]) {
		p.i++
	}
}

func (p *mathParser) sum() (*mathNode, error) {
	n, err := p.product()
	if err != nil {
		return nil, err
	}
	for {
		p.space()
		if p.i >= len(p.src) || (p.src[p.i] != '+' && p.src[p.i] != '-' && p.src[p.i] != '−') {
			return n, nil
		}
		op := byte('+')
		if p.src[p.i] != '+' {
			op = '-'
		}
		p.i++
		r, err := p.product()
		if err != nil {
			return nil, err
		}
		n = &mathNode{op: op, left: n, right: r}
	}
}

func (p *mathParser) product() (*mathNode, error) {
	n, err := p.unary()
	if err != nil {
		return nil, err
	}
	for {
		p.space()
		if p.i >= len(p.src) {
			return n, nil
		}
		var op byte
		switch p.src[p.i] {
		case '*', '×', 'x':
			op = '*'
		case '/', '÷':
			op = '/'
		default:
			return n, nil
		}
		if p.src[p.i] == 'x' && (p.i+1 >= len(p.src) || !unicode.IsSpace(p.src[p.i+1])) {
			return n, nil // a name that starts with x, not times
		}
		p.i++
		r, err := p.unary()
		if err != nil {
			return nil, err
		}
		n = &mathNode{op: op, left: n, right: r}
	}
}

func (p *mathParser) unary() (*mathNode, error) {
	p.space()
	if p.i < len(p.src) && (p.src[p.i] == '-' || p.src[p.i] == '−') {
		p.i++
		n, err := p.unary()
		if err != nil {
			return nil, err
		}
		return &mathNode{op: 'n', left: n}, nil
	}
	return p.atom()
}

func (p *mathParser) atom() (*mathNode, error) {
	p.space()
	if p.i >= len(p.src) {
		return nil, errors.New("it ends too soon")
	}
	switch c := p.src[p.i]; {
	case c == '(':
		if p.depth++; p.depth > 50 {
			return nil, errors.New("it has too many brackets")
		}
		p.i++
		n, err := p.sum()
		if err != nil {
			return nil, err
		}
		p.space()
		if p.i >= len(p.src) || p.src[p.i] != ')' {
			return nil, errors.New("a bracket isn't closed")
		}
		p.i++
		p.depth--
		return n, nil
	case c == '[':
		end := p.i + 1
		for end < len(p.src) && p.src[end] != ']' {
			end++
		}
		if end >= len(p.src) {
			return nil, errors.New("a [ isn't closed with ]")
		}
		name := strings.TrimSpace(string(p.src[p.i+1 : end]))
		p.i = end + 1
		if name == "" {
			return nil, errors.New("[ ] needs a column name inside")
		}
		return &mathNode{col: name}, nil
	case unicode.IsDigit(c) || c == '.':
		j := p.i
		for j < len(p.src) && (unicode.IsDigit(p.src[j]) || p.src[j] == '.') {
			j++
		}
		pct := j < len(p.src) && p.src[j] == '%'
		v, err := strconv.ParseFloat(string(p.src[p.i:j]), 64)
		if err != nil {
			return nil, fmt.Errorf("%q isn't a number", string(p.src[p.i:j]))
		}
		p.i = j
		if pct {
			p.i++
			v /= 100
		}
		return &mathNode{num: v}, nil
	case c == '_' || unicode.IsLetter(c):
		j := p.i
		for j < len(p.src) && (p.src[j] == '_' || unicode.IsLetter(p.src[j]) || unicode.IsDigit(p.src[j])) {
			j++
		}
		name := string(p.src[p.i:j])
		p.i = j
		k := p.i
		for k < len(p.src) && unicode.IsSpace(p.src[k]) {
			k++
		}
		if k < len(p.src) && p.src[k] == '(' {
			p.i = k
			return p.call(name)
		}
		return &mathNode{col: name}, nil
	default:
		return nil, fmt.Errorf("%q isn't understood there", string(c))
	}
}

// call reads a function's values in brackets: max(a, b).
func (p *mathParser) call(name string) (*mathNode, error) {
	fn := strings.ToLower(name)
	if f, ok := funcNames[fn]; ok {
		fn = f
	}
	limits, ok := mathFuncs[fn]
	if !ok {
		return nil, fmt.Errorf("there's no %s( ): use max, min, round, roundup, rounddown, abs, days, adddays, today, rank, mean, highest, lowest or total", name)
	}
	if p.depth++; p.depth > 50 {
		return nil, errors.New("it has too many brackets")
	}
	p.i++ // (
	n := &mathNode{op: 'f', fn: fn}
	p.space()
	if p.i < len(p.src) && p.src[p.i] == ')' {
		p.i++
	} else {
		for {
			a, err := p.sum()
			if err != nil {
				return nil, err
			}
			n.args = append(n.args, a)
			p.space()
			if p.i < len(p.src) && (p.src[p.i] == ',' || p.src[p.i] == ';') {
				p.i++
				continue
			}
			if p.i < len(p.src) && p.src[p.i] == ')' {
				p.i++
				break
			}
			return nil, fmt.Errorf("%s( isn't closed with )", name)
		}
	}
	p.depth--
	if len(n.args) < limits[0] || len(n.args) > limits[1] {
		if limits[0] == limits[1] {
			return nil, fmt.Errorf("%s( ) takes %d values", name, limits[0])
		}
		return nil, fmt.Errorf("%s( ) takes %d to %d values", name, limits[0], limits[1])
	}
	if listFuncs[fn] && len(n.args) == 2 && n.args[1].col == "" {
		return nil, fmt.Errorf("%s( )'s second value is a column to group by", name)
	}
	return n, nil
}

// checkList refuses whole-list math inside whole-list math.
func (n *mathNode) checkList(inside bool) error {
	if n == nil {
		return nil
	}
	if n.op == 'f' && listFuncs[n.fn] {
		if inside {
			return fmt.Errorf("%s( ) can't be inside another whole-list function", n.fn)
		}
		inside = true
	}
	for _, a := range n.args {
		if err := a.checkList(inside); err != nil {
			return err
		}
	}
	if err := n.left.checkList(inside); err != nil {
		return err
	}
	return n.right.checkList(inside)
}

// columns returns the column names the math reads.
func (n *mathNode) columns(out []string) []string {
	if n == nil {
		return out
	}
	if n.col != "" {
		out = append(out, n.col)
	}
	for _, a := range n.args {
		out = a.columns(out)
	}
	return n.right.columns(n.left.columns(out))
}

// listNodes adds the whole-list function calls in the math to out.
func (n *mathNode) listNodes(out []*mathNode) []*mathNode {
	if n == nil {
		return out
	}
	if n.op == 'f' && listFuncs[n.fn] {
		return append(out, n)
	}
	for _, a := range n.args {
		out = a.listNodes(out)
	}
	return n.right.listNodes(n.left.listNodes(out))
}

// checkColumns refuses math that reads a column known doesn't have, or
// an answer's column of words (words names each with its question's
// answer, the number to use instead); "today" may be a column, else
// it's today.
func (n *mathNode) checkColumns(known []string, words map[string]string) error {
	for _, col := range n.columns(nil) {
		if !hasColumn(known, col) && !strings.EqualFold(col, "today") {
			return fmt.Errorf("there's no column called %s", col)
		}
		if answer, ok := words[strings.ToLower(col)]; ok {
			return fmt.Errorf("%s holds words, not a number, so math can't use it. Use %s for the answer's number", col, answer)
		}
	}
	return nil
}

// mval is a worked-out value: a number, or a date (days since 1970).
type mval struct {
	v    float64
	date bool
}

// mathEnv is what math reads for one row: its cells, and the whole
// list's numbers once every row is answered.
type mathEnv struct {
	get func(string) string
	// row is the row's place in the list, for list.
	row  int
	list map[*mathNode][]mval
	// day is today, read once.
	day float64
}

func (e *mathEnv) today() float64 {
	if e.day == 0 {
		e.day = dayOf(solutionNow())
	}
	return e.day
}

// cell reads a column's cell as a number, else as a date.
func (e *mathEnv) cell(col string) (mval, bool) {
	s := strings.TrimSpace(e.get(col))
	if s == "" && strings.EqualFold(col, "today") {
		return mval{v: e.today(), date: true}, true
	}
	if v, ok := parseNumber(s); ok {
		return mval{v: v}, true
	}
	if d, ok := parseDate(s); ok {
		return mval{v: d, date: true}, true
	}
	return mval{}, false
}

// eval works the math out as a number; ok is false when a column isn't
// a number or a division is by zero.
func (n *mathNode) eval(get func(string) string) (float64, bool) {
	v, ok := n.evalV(&mathEnv{get: get})
	return v.v, ok
}

func (n *mathNode) evalV(env *mathEnv) (mval, bool) {
	switch {
	case n.op == 'f':
		return n.call(env)
	case n.col != "":
		return env.cell(n.col)
	case n.op == 0:
		return mval{v: n.num}, true
	case n.op == 'n':
		v, ok := n.left.evalV(env)
		return mval{v: -v.v}, ok && !v.date
	}
	l, ok := n.left.evalV(env)
	if !ok {
		return mval{}, false
	}
	r, ok := n.right.evalV(env)
	if !ok {
		return mval{}, false
	}
	var v mval
	switch n.op {
	case '+':
		if l.date && r.date {
			return mval{}, false
		}
		v = mval{v: l.v + r.v, date: l.date || r.date}
	case '-':
		switch {
		case l.date && r.date:
			v = mval{v: l.v - r.v} // days between
		case r.date:
			return mval{}, false
		default:
			v = mval{v: l.v - r.v, date: l.date}
		}
	case '*', '/':
		if l.date || r.date {
			return mval{}, false
		}
		if n.op == '*' {
			v.v = l.v * r.v
		} else {
			if r.v == 0 {
				return mval{}, false
			}
			v.v = l.v / r.v
		}
	}
	if math.IsInf(v.v, 0) || math.IsNaN(v.v) {
		return mval{}, false
	}
	return v, true
}

func (n *mathNode) call(env *mathEnv) (mval, bool) {
	if listFuncs[n.fn] {
		vals, ok := env.list[n]
		if !ok || env.row >= len(vals) {
			return mval{}, false
		}
		v := vals[env.row]
		return v, !math.IsNaN(v.v)
	}
	if n.fn == "today" {
		return mval{v: env.today(), date: true}, true
	}
	args := make([]mval, len(n.args))
	for i, a := range n.args {
		v, ok := a.evalV(env)
		if !ok {
			return mval{}, false
		}
		args[i] = v
	}
	switch n.fn {
	case "max", "min":
		out := args[0]
		for _, a := range args[1:] {
			if a.date != out.date {
				return mval{}, false
			}
			if (n.fn == "max" && a.v > out.v) || (n.fn == "min" && a.v < out.v) {
				out = a
			}
		}
		return out, true
	case "round":
		places := 0.0
		if len(args) == 2 {
			places = math.Round(args[1].v)
		}
		p := math.Pow(10, places)
		return mval{v: math.Round(args[0].v*p) / p, date: args[0].date}, true
	case "roundup":
		return mval{v: math.Ceil(args[0].v), date: args[0].date}, true
	case "rounddown":
		return mval{v: math.Floor(args[0].v), date: args[0].date}, true
	case "abs":
		return mval{v: math.Abs(args[0].v)}, !args[0].date
	case "days":
		// Days from the first date to the second.
		if !args[0].date || !args[1].date {
			return mval{}, false
		}
		return mval{v: args[1].v - args[0].v}, true
	case "adddays":
		if !args[0].date || args[1].date {
			return mval{}, false
		}
		return mval{v: args[0].v + math.Round(args[1].v), date: true}, true
	}
	return mval{}, false
}

// workList works out a whole-list function over every row: rank is a
// row's place from 0 (lowest) to 1 (highest), mean, highest, lowest and
// total are over all rows, or the rows of the same group.
func workList(n *mathNode, rows [][]string, get func(row []string, col string) string) []mval {
	out := make([]mval, len(rows))
	vals := make([]float64, len(rows))
	ok := make([]bool, len(rows))
	groups := make([]string, len(rows))
	for i, row := range rows {
		env := &mathEnv{get: func(c string) string { return get(row, c) }}
		v, good := n.args[0].evalV(env)
		vals[i], ok[i] = v.v, good && !v.date
		if len(n.args) == 2 {
			groups[i] = normWord(get(row, n.args[1].col))
		}
	}
	byGroup := map[string][]float64{}
	for i := range rows {
		if ok[i] {
			byGroup[groups[i]] = append(byGroup[groups[i]], vals[i])
		}
	}
	for _, g := range byGroup {
		slices.Sort(g)
	}
	for i := range rows {
		g := byGroup[groups[i]]
		if !ok[i] || len(g) == 0 {
			out[i] = mval{v: math.NaN()}
			continue
		}
		switch n.fn {
		case "rank":
			if len(g) == 1 {
				out[i].v = 1
			} else {
				below, _ := slices.BinarySearch(g, vals[i])
				out[i].v = float64(below) / float64(len(g)-1)
			}
		case "mean", "total":
			var sum float64
			for _, v := range g {
				sum += v
			}
			out[i].v = sum
			if n.fn == "mean" {
				out[i].v = sum / float64(len(g))
			}
		case "highest":
			out[i].v = g[len(g)-1]
		case "lowest":
			out[i].v = g[0]
		}
	}
	return out
}

// combiner works out one step that puts the answers together for a row.
type combiner struct {
	name string
	// at is the column it writes (set when planned); -1 for keep.
	at      int
	replace bool
	keep    *condGroup
	math    *mathNode
	rules   []rule
	other   string
	// otherMath, when set, works out the otherwise answer.
	otherMath *mathNode
}

// rule is one check of a decision: when holds, it answers label, or
// then worked out.
type rule struct {
	when  condGroup
	label string
	then  *mathNode
}

// newCombiner checks a step against the columns it may read (the list's,
// the answers' and earlier steps'); words are the answers' columns that
// hold words (see checkColumns).
func newCombiner(c store.SolutionCombine, known []string, words map[string]string) (combiner, error) {
	name := strings.TrimSpace(c.Name)
	out := combiner{name: name, at: -1, replace: c.Replace, other: c.Otherwise}
	if c.Kind == store.CombineKeep {
		what := cmpOr(name, "Keep only some rows")
		g, err := newCondGroup(what, c.Match, c.When, known)
		if err != nil {
			return out, err
		}
		out.keep = &g
		return out, nil
	}
	if c.Kind != "" {
		return out, fmt.Errorf("%s: a step is math, a decision or keep only some rows", name)
	}
	if name == "" {
		return out, errors.New("each step needs a name for its column")
	}
	if c.Replace && !hasColumn(known, name) {
		return out, fmt.Errorf("%s: there's no earlier column called %s to change", name, name)
	}
	if strings.TrimSpace(c.Math) != "" {
		if len(c.Rules) > 0 {
			return out, fmt.Errorf("%s: use math or rules, not both", name)
		}
		n, err := parseMath(c.Math)
		if err != nil {
			return out, fmt.Errorf("%s: %v", name, err)
		}
		if err := n.checkColumns(known, words); err != nil {
			return out, fmt.Errorf("%s: %v", name, err)
		}
		out.math = n
		return out, nil
	}
	if len(c.Rules) == 0 {
		return out, fmt.Errorf("%s needs math or at least one rule", name)
	}
	for _, r := range c.Rules {
		g, err := newCondGroup(name, r.Match, r.Conditions(), known)
		if err != nil {
			if len(r.Conditions()) == 0 {
				return out, fmt.Errorf("%s: each rule needs a column to look at", name)
			}
			return out, err
		}
		ru := rule{when: g, label: r.Label}
		if strings.TrimSpace(r.Math) != "" {
			n, err := parseMath(r.Math)
			if err != nil {
				return out, fmt.Errorf("%s: %v", name, err)
			}
			if err := n.checkColumns(known, words); err != nil {
				return out, fmt.Errorf("%s: %v", name, err)
			}
			ru.then = n
		} else if strings.TrimSpace(r.Label) == "" {
			return out, fmt.Errorf("%s: each rule needs what to say when it holds", name)
		}
		out.rules = append(out.rules, ru)
	}
	if strings.TrimSpace(c.OtherwiseMath) != "" {
		n, err := parseMath(c.OtherwiseMath)
		if err != nil {
			return out, fmt.Errorf("%s: otherwise: %v", name, err)
		}
		if err := n.checkColumns(known, words); err != nil {
			return out, fmt.Errorf("%s: otherwise: %v", name, err)
		}
		out.otherMath = n
	}
	return out, nil
}

// listNodes are the step's whole-list function calls.
func (c combiner) listNodes() []*mathNode {
	var out []*mathNode
	if c.keep != nil {
		return c.keep.listNodes(out)
	}
	out = c.math.listNodes(out)
	for _, r := range c.rules {
		out = r.when.listNodes(out)
		out = r.then.listNodes(out)
	}
	return c.otherMath.listNodes(out)
}

// listWide reports whether the step needs the whole list.
func (c combiner) listWide() bool { return len(c.listNodes()) > 0 }

// ruleNumber reads a rule's value: a number, or a percent ("80%" is 0.8).
func ruleNumber(s string) (float64, bool) { return parseNumber(s) }

// work returns the step's answer for a row whose cells get returns by
// column name (keep is false when a keep step leaves the row out).
// current is the cell it changes, for a step that replaces one.
func (c combiner) work(get func(string) string) string {
	v, _, _ := c.workEnv(&mathEnv{get: get}, "")
	return v
}

// workEnv also says which rule gave the answer: its place, or
// len(c.rules) for otherwise (and -1 for math or keep).
func (c combiner) workEnv(env *mathEnv, current string) (cell string, keep bool, rule int) {
	if c.keep != nil {
		return "", c.keep.holds(env), -1
	}
	if c.math != nil {
		return mathCell(c.math, env), true, -1
	}
	for i, r := range c.rules {
		if r.when.holds(env) {
			if r.then != nil {
				return mathCell(r.then, env), true, i
			}
			return r.label, true, i
		}
	}
	if c.otherMath != nil {
		return mathCell(c.otherMath, env), true, len(c.rules)
	}
	if c.replace && c.other == "" {
		return current, true, len(c.rules)
	}
	return c.other, true, len(c.rules)
}

// mathCell works math out into a cell: a number, a date, or empty.
func mathCell(n *mathNode, env *mathEnv) string {
	v, ok := n.evalV(env)
	if !ok {
		return ""
	}
	if v.date {
		return formatDate(v.v)
	}
	return roundCell(v.v)
}

// roundCell writes a worked-out number as people read it: two decimals
// from 1 up, four below, without trailing zeros.
func roundCell(v float64) string {
	places := 2
	if math.Abs(v) < 1 {
		places = 4
	}
	s := strconv.FormatFloat(v, 'f', places, 64)
	if strings.Contains(s, ".") {
		s = strings.TrimRight(strings.TrimRight(s, "0"), ".")
	}
	if s == "-0" {
		s = "0"
	}
	return s
}
