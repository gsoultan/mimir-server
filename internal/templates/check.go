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
	"fmt"
	"math"
	"regexp"
	"slices"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/training"
)

// Levels of a check note.
const (
	bad  = "bad"
	warn = "warn"
	info = "info"
)

// cellsOnly are the model types that read only the columns their
// template names, not others the data has.
var cellsOnly = map[string]bool{"recommend": true, "recommend-nearby": true, "forecast": true}

// MaxMissingPhotos bounds the list of rows whose photo is missing.
const MaxMissingPhotos = 1000

type check struct{ *mimirv1.DataCheck }

func (c check) note(level, title, body string) {
	c.Notes = append(c.Notes, &mimirv1.CheckNote{Level: level, Title: title, Body: body})
}

// finish orders the notes worst first and sets the verdict.
func (c check) finish() *mimirv1.DataCheck {
	rank := map[string]int{bad: 0, warn: 1, info: 2}
	slices.SortStableFunc(c.Notes, func(a, b *mimirv1.CheckNote) int { return cmp.Compare(rank[a.Level], rank[b.Level]) })
	c.Verdict = "good"
	if len(c.Notes) > 0 {
		switch c.Notes[0].Level {
		case bad:
			c.Verdict = "bad"
		case warn:
			c.Verdict = "warn"
		}
	}
	return c.DataCheck
}

// CheckTable checks a parsed table, against a template when t is not nil.
// match pairs template columns with the table's, as Match returns, and
// missing names the rows whose photo isn't there, for photo_table data.
func CheckTable(t *Template, tab *training.Table, match map[string]string, missing []string) *mimirv1.DataCheck {
	c := check{&mimirv1.DataCheck{Rows: int64(tab.Rows), Skipped: int64(tab.Skipped), AnswerColumn: tab.Target, NumberAnswer: tab.Numeric}}
	byName := map[string]int{}
	for i, col := range tab.Columns {
		byName[col.Name] = i
	}
	column := func(name string, kind schema.Kind, found string) *mimirv1.ColumnCheck {
		cc := &mimirv1.ColumnCheck{Name: name, Kind: string(kind), Found: found, Status: "ok"}
		switch {
		case found == "":
			cc.Status = "missing"
		case found == tab.Target:
			cc.Answer = true
			if found != name {
				cc.Status = "renamed"
			}
		default:
			i := byName[found]
			col, p := tab.Columns[i], tab.Profile[i]
			cc.FoundKind, cc.Empty, cc.Unreadable, cc.Words = string(col.Kind), int64(p.Empty), int64(p.Unreadable), p.Words
			cc.Distinct, cc.TellsAnswer = int64(p.Distinct), p.TellsAnswer
			switch {
			case found != name:
				cc.Status = "renamed"
			case kind != "" && col.Kind != kind:
				cc.Status = "kind"
			}
		}
		return cc
	}

	if t != nil {
		c.RowsMin, c.RowsGood, c.RowsGreat = t.RowsMin, t.RowsGood, t.RowsGreat
		used := map[string]bool{}
		var lost, more []string
		for _, tc := range t.Columns {
			found := match[tc.Name]
			used[found] = true
			cc := column(tc.Name, tc.Kind, found)
			cc.Optional = tc.Optional
			c.Columns = append(c.Columns, cc)
			switch {
			case found != "" || tc.Name == t.Answer().Name:
			case tc.Optional:
				more = append(more, tc.Name)
			default:
				lost = append(lost, tc.Name)
			}
		}
		for _, h := range tab.Header {
			if !used[h] {
				c.ExtraColumns = append(c.ExtraColumns, h)
			}
		}
		answer := t.Answer()
		if match[answer.Name] != tab.Target {
			c.note(bad, "Which column is the answer?",
				fmt.Sprintf("There is no column called %s, so the last column, %s, is the answer for now. Pick the column that holds %s.", answer.Name, tab.Target, strings.ToLower(strings.TrimSuffix(answer.Meaning, "."))))
		}
		if len(lost) > 0 {
			c.note(warn, plural(len(lost), "column isn't there", "columns aren't there")+": "+strings.Join(lost, ", ")+".",
				"If they're under other names, pick them. Otherwise it learns from the columns you have, and may guess less well.")
		}
		if len(more) > 0 {
			c.note(info, "More columns make answers more specific:", strings.Join(more, ", ")+
				". You don't need them, but each one you add that tells rows apart lets the model answer more precisely for each row.")
		}
		if len(c.ExtraColumns) > 0 {
			if cellsOnly[t.Architecture()] {
				c.note(info, "Your own columns aren't used by this model type:", strings.Join(c.ExtraColumns, ", ")+
					". It learns only from the columns the template names. A yes-or-no or group template can learn from all of them.")
			} else {
				c.note(info, "Your own columns are used too:", strings.Join(c.ExtraColumns, ", ")+
					". Any column known before the answer, and that tells rows apart, can make answers more specific. After teaching, the model's page shows which columns mattered most.")
			}
		}
		for _, cc := range c.Columns {
			if cc.Status == "kind" {
				c.note(info, fmt.Sprintf("%s reads as %s.", cc.Found, kindWord(schema.Kind(cc.FoundKind))),
					fmt.Sprintf("The template expects %s. It still learns; check the column holds what the template describes.", kindWord(schema.Kind(cc.Kind))))
			}
		}
		if t.Kind == Number && !tab.Numeric {
			c.note(bad, "The answer needs a number in every row.", fmt.Sprintf("Some rows of %s hold words. Fix or remove them, then upload again.", tab.Target))
		}
	} else {
		for _, col := range tab.Columns {
			c.Columns = append(c.Columns, column(col.Name, col.Kind, col.Name))
		}
		c.Columns = append(c.Columns, column(tab.Target, "", tab.Target))
	}

	rowsNote(c, t, int64(tab.Rows), "rows")
	c.DateColumn, c.DateColumns, c.DatePicked = tab.DateColumn, tab.DateColumns, tab.DatePicked
	switch {
	case cellsModel(t):
	case tab.DatePicked != "" && tab.DateColumn != tab.DatePicked:
		c.note(warn, fmt.Sprintf("%s doesn't hold dates in most rows.", tab.DatePicked),
			"So the model is scored on random rows, which can make it look better than it will do in use. Pick the column that says when each row happened, or let mimir pick.")
	case tab.DateColumn != "":
		c.note(info, fmt.Sprintf("Scored on the latest rows by %s.", tab.DateColumn),
			"The rows held out to score the model are the most recent ones, not random ones, so its accuracy is what to expect when it learns from the past and answers the future.")
	case len(tab.DateColumns) > 0:
		c.note(info, "Scored on random rows.",
			"If the rows come from over time, pick the column that says when each row happened. The model is then scored on the latest rows, which is what to expect in use.")
	}
	if tab.Skipped > 0 {
		c.note(info, plural(tab.Skipped, "row has", "rows have")+" no answer.", "They are left out.")
	}
	for _, cc := range c.Columns {
		if cc.Status == "missing" || cc.Answer {
			continue
		}
		if cc.Unreadable > 0 {
			c.note(warn, fmt.Sprintf("%s has %s that aren't numbers.", cc.Found, plural(int(cc.Unreadable), "cell", "cells")),
				"They read as the column's average. Fix them if they're typos.")
		}
		if share := float64(cc.Empty) / float64(max(tab.Rows, 1)); share > 0.2 {
			means := "Empty number cells read as the column's average; empty words read as unknown. Fill in what you can."
			if slices.ContainsFunc(tab.Columns, func(x schema.Column) bool { return x.Blank && x.Name == cc.Found }) {
				means = "The model is told which are empty, so it can learn from that too. Fill in what you can."
			}
			c.note(warn, fmt.Sprintf("%s is empty in %d%% of rows.", cc.Found, int(math.Round(share*100))), means)
		}
		if columnNotes(c, cc, tab) {
			continue
		}
		if cc.FoundKind == string(schema.Text) {
			c.note(info, fmt.Sprintf("%s holds about %s per row.", cc.Found, plural(int(math.Round(cc.Words)), "word", "words")),
				"Text is read word by word. A few words per row is enough to help.")
		}
	}

	// The answers.
	type count struct {
		v string
		n int
	}
	var counts []count
	for v, n := range tab.Answers {
		counts = append(counts, count{v, n})
	}
	slices.SortFunc(counts, func(a, b count) int { return cmp.Or(cmp.Compare(b.n, a.n), cmp.Compare(a.v, b.v)) })
	for _, k := range counts[:min(20, len(counts))] {
		c.Answers = append(c.Answers, &mimirv1.AnswerCount{Value: k.v, Count: int64(k.n)})
	}
	// Answers that differ only in case or spacing are one answer spelled
	// several ways, and would be learned as several.
	if tab.Classes != nil {
		alike := map[string][]string{}
		for _, k := range counts {
			key := strings.Join(strings.Fields(strings.ToLower(strings.NewReplacer("_", " ", "-", " ").Replace(k.v))), " ")
			alike[key] = append(alike[key], k.v)
		}
		var groups [][]string
		for _, g := range alike {
			if len(g) > 1 {
				groups = append(groups, g)
			}
		}
		slices.SortFunc(groups, func(a, b []string) int { return strings.Compare(a[0], b[0]) })
		for _, g := range groups[:min(3, len(groups))] {
			c.note(warn, fmt.Sprintf("%s look like the same answer.", quoteJoin(g)),
				fmt.Sprintf("They differ only in capitals or spaces, so the model learns them as %d answers. Make them the same in the file, then upload again.", len(g)))
		}
	}
	// A ranked answer is a list of many items or actions, each rarer than
	// a class would be, so only a class answer is checked for balance.
	if t == nil || t.Kind != Number && t.Kind != Ranked && t.Architecture() != "multi-label" && t.Architecture() != "pull-details" {
		if tab.Classes != nil {
			low := counts[len(counts)-1]
			switch {
			case low.n < 20:
				c.note(warn, fmt.Sprintf("Only %s say %s.", plural(low.n, "row", "rows"), low.v),
					"That's too few to learn that answer well. Aim for 100 or more."+balance(t))
			case low.n < 100:
				c.note(info, fmt.Sprintf("Only %s say %s.", plural(low.n, "row", "rows"), low.v),
					"That's enough to start, but 100 or more would make it much more reliable."+balance(t))
			}
		}
	} else if tab.Numeric {
		vs := slices.Clone(tab.V)
		slices.Sort(vs)
		median := math.Abs(float64(vs[len(vs)/2]))
		big := 0
		for _, v := range vs {
			if median > 0 && math.Abs(float64(v)) > 10*median {
				big++
			}
		}
		if big > 0 {
			c.note(info, "A few very large numbers.", fmt.Sprintf("%s more than ten times the usual value. Check they aren't typos; they're still used.", plural(big, "row is", "rows are")))
		}
	}

	if len(missing) > 0 {
		c.MissingPhotoCount = int64(len(missing))
		c.MissingPhotos = missing[:min(len(missing), MaxMissingPhotos)]
		c.note(warn, plural(len(missing), "row has", "rows have")+" no photo in the ZIP.",
			"They are left out. Download the list to see which, then add the photos and upload again.")
	}
	suggest(c, t, tab)
	return c.finish()
}

// CheckPhotos checks a ZIP of photo folders, against a template when t
// is not nil.
func CheckPhotos(t *Template, folders map[string][]string, loose int) *mimirv1.DataCheck {
	return checkFolders(t, folders, loose, "photo", "photos")
}

// CheckSounds checks a ZIP of sound folders.
func CheckSounds(folders map[string][]string, loose int) *mimirv1.DataCheck {
	return checkFolders(nil, folders, loose, "sound", "sounds")
}

// checkFolders checks a ZIP of folders of one and many, one folder per
// answer.
func checkFolders(t *Template, folders map[string][]string, loose int, one, many string) *mimirv1.DataCheck {
	c := check{&mimirv1.DataCheck{}}
	var names []string
	for name, files := range folders {
		names = append(names, name)
		c.Rows += int64(len(files))
	}
	slices.Sort(names)
	expected := map[string]bool{}
	if t != nil {
		c.RowsMin, c.RowsGood, c.RowsGreat = t.RowsMin, t.RowsGood, t.RowsGreat
		var lost []string
		for _, f := range t.Folders {
			expected[f.Name] = true
			if _, ok := folders[f.Name]; !ok {
				lost = append(lost, f.Name)
			}
		}
		if len(lost) > 0 {
			c.note(info, plural(len(lost), "folder isn't there", "folders aren't there")+": "+strings.Join(lost, ", ")+".",
				"The model only learns the answers it has folders for. That's fine if those don't happen for you.")
		}
	}
	low, lowName := math.MaxInt, ""
	for _, name := range names {
		n := len(folders[name])
		c.Folders = append(c.Folders, &mimirv1.FolderCheck{Name: name, Photos: int64(n), Expected: expected[name]})
		c.Answers = append(c.Answers, &mimirv1.AnswerCount{Value: name, Count: int64(n)})
		if n < low {
			low, lowName = n, name
		}
	}
	switch {
	case len(names) == 0:
		c.note(bad, fmt.Sprintf("No %s in folders.", many), fmt.Sprintf("Put the %s of each answer in a folder named after it, then zip the folders together.", many))
	case len(names) == 1:
		c.note(bad, fmt.Sprintf("All %s are in one folder.", many), fmt.Sprintf("There's only %s, so there's nothing to tell apart. Add a folder for each other answer.", names[0]))
	default:
		need := int64(20)
		if t != nil {
			need = t.RowsMin
		}
		if int64(low) < need {
			c.note(warn, fmt.Sprintf("%s has only %s.", lowName, plural(low, one, many)),
				fmt.Sprintf("Aim for %d or more in every folder, or that answer will be guessed poorly.%s", need, balance(t)))
		}
	}
	if loose > 0 {
		c.note(info, plural(loose, one+" isn't", many+" aren't")+" in a folder.", fmt.Sprintf("They are left out, since a %s's folder is its answer.", one))
	}
	return c.finish()
}

// CheckBoxes checks a ZIP of photos and boxes: photos named, things
// found of each kind, and photos the table names that aren't there.
func CheckBoxes(photos int, things map[string]int, missing []string) *mimirv1.DataCheck {
	c := check{&mimirv1.DataCheck{Rows: int64(photos)}}
	var names []string
	total := 0
	for name, n := range things {
		names = append(names, name)
		total += n
	}
	slices.Sort(names)
	for _, name := range names {
		c.Answers = append(c.Answers, &mimirv1.AnswerCount{Value: name, Count: int64(things[name])})
	}
	low, lowName := math.MaxInt, ""
	for _, name := range names {
		if things[name] < low {
			low, lowName = things[name], name
		}
	}
	if low < 50 {
		c.note(warn, fmt.Sprintf("%s has only %s.", lowName, plural(low, "box", "boxes")),
			"Aim for 50 or more boxes of every kind of thing, or that kind will be found poorly.")
	}
	if photos < 100 {
		c.note(warn, fmt.Sprintf("Only %s.", plural(photos, "photo", "photos")), "300 photos or more works well.")
	}
	if len(missing) > 0 {
		c.note(warn, plural(len(missing), "photo the table names isn't", "photos the table names aren't")+" in the ZIP.", "Their rows are left out.")
		c.MissingPhotos = missing[:min(len(missing), MaxMissingPhotos)]
	}
	return c.finish()
}

// CheckMasks checks a ZIP of photos and masks: covered counts the photos
// each kind of thing is painted in, and missing names photos with no mask.
func CheckMasks(photos int, covered map[string]int, missing []string) *mimirv1.DataCheck {
	c := check{&mimirv1.DataCheck{Rows: int64(photos)}}
	var names []string
	for name := range covered {
		names = append(names, name)
	}
	slices.Sort(names)
	for _, name := range names {
		c.Answers = append(c.Answers, &mimirv1.AnswerCount{Value: name, Count: int64(covered[name])})
	}
	for _, name := range names {
		switch n := covered[name]; {
		case n == 0:
			c.note(warn, fmt.Sprintf("No mask is painted with %s.", name), "Its colour isn't in any mask, so the model can't learn to outline it. Check the colour in labels.csv matches the masks.")
		case n < 30:
			c.note(warn, fmt.Sprintf("%s is in only %s.", name, plural(n, "photo", "photos")), "Aim for 30 or more photos of every kind of thing, or that kind will be outlined poorly.")
		}
	}
	if photos < 50 {
		c.note(warn, fmt.Sprintf("Only %s.", plural(photos, "photo", "photos")), "200 photos or more works well.")
	}
	if len(missing) > 0 {
		c.note(warn, plural(len(missing), "photo has no mask", "photos have no mask")+".", "They are left out. A mask has its photo's name in the masks folder, like masks/photo1.png for photo1.jpg.")
		c.MissingPhotos = missing[:min(len(missing), MaxMissingPhotos)]
	}
	return c.finish()
}

// rowsNote compares how many examples there are with the template's
// targets.
func rowsNote(c check, t *Template, rows int64, unit string) {
	if t == nil || t.RowsMin == 0 {
		return
	}
	switch {
	case rows < t.RowsMin:
		c.note(warn, fmt.Sprintf("%s %s, fewer than this usually needs.", thousands(rows), unit),
			fmt.Sprintf("%s is a good start. It can still learn, but don't rely on its answers yet.", thousands(t.RowsMin)))
	case rows < t.RowsGood:
		c.note(info, fmt.Sprintf("%s %s, enough to start.", thousands(rows), unit),
			fmt.Sprintf("%s would make it better.", thousands(t.RowsGood)))
	}
}

func balance(t *Template) string {
	if t == nil || t.Balance == "" {
		return ""
	}
	return " " + t.Balance
}

func plural(n int, one, many string) string {
	if n == 1 {
		return "1 " + one
	}
	return fmt.Sprintf("%d %s", n, many)
}

// kindWord names a column kind in plain words.
func kindWord(k schema.Kind) string {
	switch k {
	case schema.Number:
		return "numbers"
	case schema.Category:
		return "categories"
	case schema.YesNo:
		return "yes or no"
	case schema.Text:
		return "free text"
	case schema.Photo:
		return "photo names"
	}
	return string(k)
}

// thousands writes a count with commas: 12,000.
func thousands(n int64) string {
	s := fmt.Sprint(n)
	for i := len(s) - 3; i > 0 && s[i-1] != '-'; i -= 3 {
		s = s[:i] + "," + s[i:]
	}
	return s
}

// idName says a column is an ID by its name.
var idName = regexp.MustCompile(`(^|[_\s-])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\s-]|^(id|uuid|guid)$`)

// IsID reports whether a checked column looks like an ID: different in
// every row, and not a measurement unless its name says so.
func IsID(cc *mimirv1.ColumnCheck, rows int64) bool {
	filled := rows - cc.Empty
	return filled >= 20 && cc.Distinct >= min(filled, training.MaxDistinct) && (cc.FoundKind != string(schema.Number) || idName.MatchString(strings.ToLower(cc.Found)))
}

// columnNotes says what to know about one input column: that it is an ID,
// that it never changes, or that it gives the answer away. It reports
// whether the column was an ID or empty, which says all there is to say
// about it.
func columnNotes(c check, cc *mimirv1.ColumnCheck, tab *training.Table) bool {
	filled := int64(tab.Rows) - cc.Empty
	if filled == 0 {
		c.note(info, fmt.Sprintf("%s is empty.", cc.Found), "It tells the model nothing. Fill it in or leave it out; it does no harm.")
		return true
	}
	id := IsID(cc, int64(tab.Rows))
	switch {
	case id:
		c.note(info, fmt.Sprintf("%s looks like an ID.", cc.Found),
			"It only tells rows apart, so it tells the model nothing about a new row. It does no harm; just don't expect it to help.")
	case cc.Distinct == 1 && cc.FoundKind != string(schema.Number):
		c.note(info, fmt.Sprintf("%s is the same in every row.", cc.Found), "It tells the model nothing. It does no harm.")
	case cc.TellsAnswer && cc.FoundKind == string(schema.Number):
		c.note(warn, fmt.Sprintf("%s gives the answer away.", cc.Found),
			fmt.Sprintf("%s on its own tells the answer in nearly every row. If it's only known once the answer is (like days until a ticket closed), or worked out from the answer, take it out of the file: the model would score well here and poorly in use.", cc.Found))
	case cc.TellsAnswer:
		c.note(warn, fmt.Sprintf("%s gives the answer away.", cc.Found),
			fmt.Sprintf("Every value of %s goes with exactly one answer. If it's the answer under another name, or only known once the answer is (like a reason for leaving), take it out of the file: the model would score well here and poorly in use.", cc.Found))
	}
	return id
}

// quoteJoin writes "a", "b" and "c".
func quoteJoin(vs []string) string {
	q := make([]string, len(vs))
	for i, v := range vs {
		q[i] = fmt.Sprintf("%q", v)
	}
	if len(q) == 1 {
		return q[0]
	}
	return strings.Join(q[:len(q)-1], ", ") + " and " + q[len(q)-1]
}

// cellsModel reports whether t's model type reads the table's cells
// itself, holding out rows its own way.
func cellsModel(t *Template) bool {
	if t == nil {
		return false
	}
	a, ok := arch.Lookup(t.Architecture())
	return ok && a.Learner != nil && a.Learner.Cells != nil
}
