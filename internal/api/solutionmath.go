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
	"strconv"
	"strings"
	"unicode"

	"github.com/gsoultan/mimir-server/internal/store"
)

// A solution's combined answers are worked out here, from what people
// typed or picked: math over numbers and columns, or rules. Nothing they
// type runs as code; math is parsed into a small tree once and worked out
// for each row.

// mathNode is a parsed piece of math.
type mathNode struct {
	op          byte // 0 for a number or a column; '+', '-', '*', '/' or 'n' (negate)
	num         float64
	col         string
	left, right *mathNode
}

// parseMath reads math such as "[Will it fail? confidence] * downtime_cost
// + 2". A column is a plain name (letters, digits and _) or any name in
// square brackets.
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
		if p.i >= len(p.src) || (p.src[p.i] != '+' && p.src[p.i] != '-') {
			return n, nil
		}
		op := byte(p.src[p.i])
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
	if p.i < len(p.src) && p.src[p.i] == '-' {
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
		return &mathNode{col: name}, nil
	default:
		return nil, fmt.Errorf("%q isn't understood there", string(c))
	}
}

// columns returns the column names the math reads.
func (n *mathNode) columns(out []string) []string {
	if n == nil {
		return out
	}
	if n.col != "" {
		out = append(out, n.col)
	}
	return n.right.columns(n.left.columns(out))
}

// eval works the math out; ok is false when a column isn't a number or a
// division is by zero.
func (n *mathNode) eval(get func(string) string) (float64, bool) {
	switch {
	case n.col != "":
		v, err := strconv.ParseFloat(strings.TrimSpace(get(n.col)), 64)
		return v, err == nil
	case n.op == 0:
		return n.num, true
	case n.op == 'n':
		v, ok := n.left.eval(get)
		return -v, ok
	}
	l, ok := n.left.eval(get)
	if !ok {
		return 0, false
	}
	r, ok := n.right.eval(get)
	if !ok {
		return 0, false
	}
	var v float64
	switch n.op {
	case '+':
		v = l + r
	case '-':
		v = l - r
	case '*':
		v = l * r
	case '/':
		if r == 0 {
			return 0, false
		}
		v = l / r
	}
	if math.IsInf(v, 0) || math.IsNaN(v) {
		return 0, false
	}
	return v, true
}

// combiner works out one combined answer for a row.
type combiner struct {
	name  string
	math  *mathNode
	rules []store.SolutionRule
	other string
}

// newCombiner checks a combined answer against the columns it may read
// (the list's, the answers' and earlier combined answers').
func newCombiner(c store.SolutionCombine, known []string) (combiner, error) {
	has := func(col string) bool {
		for _, k := range known {
			if strings.EqualFold(k, col) {
				return true
			}
		}
		return false
	}
	out := combiner{name: c.Name, rules: c.Rules, other: c.Otherwise}
	if strings.TrimSpace(c.Math) != "" {
		if len(c.Rules) > 0 {
			return out, fmt.Errorf("%s: use math or rules, not both", c.Name)
		}
		n, err := parseMath(c.Math)
		if err != nil {
			return out, fmt.Errorf("%s: %v", c.Name, err)
		}
		for _, col := range n.columns(nil) {
			if !has(col) {
				return out, fmt.Errorf("%s: there's no column called %s", c.Name, col)
			}
		}
		out.math = n
		return out, nil
	}
	if len(c.Rules) == 0 {
		return out, fmt.Errorf("%s needs math or at least one rule", c.Name)
	}
	for _, r := range c.Rules {
		switch {
		case strings.TrimSpace(r.Label) == "":
			return out, fmt.Errorf("%s: each rule needs what to say when it holds", c.Name)
		case strings.TrimSpace(r.Column) == "":
			return out, fmt.Errorf("%s: each rule needs a column to look at", c.Name)
		case !has(r.Column):
			return out, fmt.Errorf("%s: there's no column called %s", c.Name, r.Column)
		case r.Op != "over" && r.Op != "under" && r.Op != "equal" && r.Op != "not":
			return out, fmt.Errorf("%s: a rule compares with over, under, equal or not", c.Name)
		case r.Op != "equal" && r.Op != "not":
			if _, ok := ruleNumber(r.Value); !ok {
				return out, fmt.Errorf("%s: %q isn't a number", c.Name, r.Value)
			}
		}
	}
	return out, nil
}

// ruleNumber reads a rule's value: a number, or a percent ("80%" is 0.8).
func ruleNumber(s string) (float64, bool) {
	s = strings.TrimSpace(s)
	div := 1.0
	if strings.HasSuffix(s, "%") {
		s, div = strings.TrimSpace(strings.TrimSuffix(s, "%")), 100
	}
	v, err := strconv.ParseFloat(s, 64)
	return v / div, err == nil
}

// work returns the combined answer for a row whose cells get returns by
// column name.
func (c combiner) work(get func(string) string) string {
	if c.math != nil {
		v, ok := c.math.eval(get)
		if !ok {
			return ""
		}
		return roundCell(v)
	}
	for _, r := range c.rules {
		cell := strings.TrimSpace(get(r.Column))
		if r.Op == "equal" || r.Op == "not" {
			if strings.EqualFold(cell, strings.TrimSpace(r.Value)) == (r.Op == "equal") {
				return r.Label
			}
			continue
		}
		v, err := strconv.ParseFloat(cell, 64)
		want, _ := ruleNumber(r.Value)
		if err != nil {
			continue
		}
		if (r.Op == "over" && v > want) || (r.Op == "under" && v < want) {
			return r.Label
		}
	}
	return c.other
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
