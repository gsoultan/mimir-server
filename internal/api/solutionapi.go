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
	"bufio"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/store"
)

// A solution's standard API gives its answers as JSON an app can rely
// on: every key camelCase, as protobuf's JSON writes them, values typed (numbers as numbers, yes or no
// as true or false, an empty cell as null), the rows under data, what
// each key is under fields, the run under meta, and an error as
// {"error": {...}}. The person picks, per solution, which columns it
// gives, under what key and as what type; Mimir only suggests. The
// first API, under /api/solutions, stays as it was.
const (
	SolutionFieldsV2Path     = "/api/v2/solutions/{id}/fields"
	SolutionResultsV2Path    = "/api/v2/solutions/{id}/results"
	SolutionKeyV2Path        = "/api/v2/solutions/{id}/results/{key}"
	SolutionAnswersV2Path    = "/api/v2/solutions/{id}/answers"
	SolutionRunResultsV2Path = "/api/v2/solutions/{id}/runs/{run}/results"
)

// The types a field's values take.
const (
	typeText     = "text"
	typeInteger  = "integer"
	typeNumber   = "number"
	typeBoolean  = "boolean"
	typeDate     = "date"
	typeDateTime = "datetime"
)

var fieldTypes = []string{typeText, typeInteger, typeNumber, typeBoolean, typeDate, typeDateTime}

// Where a field comes from.
const (
	fromList     = "list"     // the solution's own rows
	fromQuestion = "question" // a question's answer
	fromCombined = "combined" // math or rules over the answers
	fromResult   = "result"   // what the result's shape adds: rank, person, day
	fromMimir    = "mimir"    // problem
)

// fieldSample is how many rows of a result its fields' types are read
// from.
const fieldSample = 500

// apiField is one field of the standard API: the result column col, as
// key, of type typ.
type apiField struct {
	Key      string `json:"key"`
	Label    string `json:"label"`
	From     string `json:"from"`
	Question string `json:"question,omitempty"`
	Type     string `json:"type"`
	Main     bool   `json:"main,omitempty"`
	col      int
}

// fieldSetting is a field as the person sets it: all of apiField, and
// what Mimir found and suggests.
type fieldSetting struct {
	Column       string      `json:"column"`
	Key          string      `json:"key"`
	DefaultKey   string      `json:"defaultKey"`
	Label        string      `json:"label"`
	From         string      `json:"from"`
	Question     string      `json:"question,omitempty"`
	Type         string      `json:"type"`
	DetectedType string      `json:"detectedType"`
	On           bool        `json:"on"`
	Main         bool        `json:"main,omitempty"`
	Values       []string    `json:"values"`
	Suggestion   *suggestion `json:"suggestion,omitempty"`
}

// suggestion is what Mimir suggests for a field: turning it off, as it
// repeats the column Column ("repeats"), or giving it as Type ("type"),
// for Reason ("only_yes_no", "only_0_1").
type suggestion struct {
	Kind   string `json:"kind"`
	Column string `json:"column,omitempty"`
	Type   string `json:"type,omitempty"`
	Reason string `json:"reason,omitempty"`
}

var (
	plainInteger = regexp.MustCompile(`^-?(0|[1-9]\d{0,14})$`)
	jsonNumber   = regexp.MustCompile(`^-?(0|[1-9]\d*)(\.\d+)?([eE][-+]?\d+)?$`)
	notWord      = regexp.MustCompile(`[^A-Za-z0-9]+`)
	validKey     = regexp.MustCompile(`^[a-z][A-Za-z0-9]{0,63}$`)
	// An id, a code or a phone number reads as written, never a number.
	writtenName = regexp.MustCompile(`(?i)(^|[ _])(id|code|no|key|zip|phone|nik|npwp|sku)$`)
	flagName    = regexp.MustCompile(`(?i)^(is|has|can|was|will|should)[ _]|[ _]flag$|^(active|enabled|flag)$`)
)

var (
	yesWords = []string{"true", "yes", "y", "ya", "1"}
	noWords  = []string{"false", "no", "n", "tidak", "0"}
)

// camelKey makes a column's name a key, in camelCase as protobuf's JSON
// and the rest of mimir's APIs write keys: "Next Order amount" is
// nextOrderAmount, sales_person_id is salesPersonId.
func camelKey(name string) string {
	var b strings.Builder
	for i, w := range strings.FieldsFunc(notWord.ReplaceAllString(strings.TrimSpace(name), " "), func(r rune) bool { return r == ' ' }) {
		w = strings.ToLower(w)
		if i > 0 {
			w = strings.ToUpper(w[:1]) + w[1:]
		}
		b.WriteString(w)
	}
	k := b.String()
	if k == "" {
		return "field"
	}
	if k[0] >= '0' && k[0] <= '9' {
		k = "f" + k
	}
	if len(k) > 64 {
		k = k[:64]
	}
	return k
}

// shapeColumns are the columns a result's shape adds.
var shapeColumns = map[string]bool{
	colRank: true, colAlert: true, colAssigned: true, colPerson: true, colDay: true, colStop: true,
	colGroup: true, colAllRows: true, colArrive: true, colLeave: true, colKm: true,
}

// fromOf says where a result column comes from, and for a question's
// answer which question.
func fromOf(st store.SolutionSteps, col string) (string, string) {
	for _, q := range st.Questions {
		if col == q.Label || strings.HasPrefix(col, q.Label+" ") {
			return fromQuestion, q.Label
		}
	}
	for _, c := range st.Combines {
		if c.Kind != store.CombineKeep && col == c.Name {
			return fromCombined, ""
		}
	}
	switch {
	case shapeColumns[col]:
		return fromResult, ""
	case col == colProblem:
		return fromMimir, ""
	}
	return fromList, ""
}

// isYes and isNo read a cell as yes or no.
func isYes(v string) bool { return slices.Contains(yesWords, strings.ToLower(strings.TrimSpace(v))) }
func isNo(v string) bool  { return slices.Contains(noWords, strings.ToLower(strings.TrimSpace(v))) }

// detectType reads the type of a column's values, and up to five of its
// different values. Empty cells say nothing.
func detectType(name string, values []string) (string, []string) {
	var seen []string
	ints, nums, dates, times, bools, any := true, true, true, true, true, false
	for _, v := range values {
		v = strings.TrimSpace(v)
		if v == "" {
			continue
		}
		any = true
		if len(seen) < 5 && !slices.Contains(seen, v) {
			seen = append(seen, v)
		}
		ints = ints && plainInteger.MatchString(v)
		nums = nums && jsonNumber.MatchString(v)
		if dates {
			_, err := time.Parse(time.DateOnly, v)
			dates = err == nil
		}
		if times {
			_, err := time.Parse(time.RFC3339, v)
			times = err == nil
		}
		l := strings.ToLower(v)
		bools = bools && (l == "true" || l == "false")
	}
	switch {
	case !any:
		return typeText, seen
	case writtenName.MatchString(strings.TrimSpace(name)):
		return typeText, seen
	case bools:
		return typeBoolean, seen
	case ints:
		return typeInteger, seen
	case nums:
		return typeNumber, seen
	case dates:
		return typeDate, seen
	case times:
		return typeDateTime, seen
	}
	return typeText, seen
}

// onlyWords says whether every value that isn't empty is one of yes or
// no's words, and there is at least one.
func onlyWords(values []string, words func(string) bool) bool {
	n := 0
	for _, v := range values {
		if strings.TrimSpace(v) == "" {
			continue
		}
		if !words(v) {
			return false
		}
		n++
	}
	return n > 0
}

// buildFields works out a result's fields from its header, a sample of
// its rows, the solution's steps and what the person set. main names the
// column that is the answer.
func buildFields(st store.SolutionSteps, header []string, sample [][]string, saved []store.SolutionAPIField, main string) []fieldSetting {
	set := map[string]store.SolutionAPIField{}
	for _, f := range saved {
		set[f.Column] = f
	}
	column := func(i int) []string {
		out := make([]string, len(sample))
		for j, row := range sample {
			out[j] = cell(row, i)
		}
		return out
	}
	find := func(name string) int {
		return slices.IndexFunc(header, func(h string) bool { return strings.EqualFold(strings.TrimSpace(h), strings.TrimSpace(name)) })
	}
	// A plan's or an assignment's person, when the people come from the
	// rows, repeats the rows' column with their name (or the value they
	// take rows by).
	repeats := map[int]int{}
	if r := st.Result; r.PeopleFromRows && (r.Shape == store.ShapePlan || r.Shape == store.ShapeAssign) {
		who := colPerson
		if r.Shape == store.ShapeAssign {
			who = colAssigned
		}
		if p, of := find(who), find(cmp.Or(r.PeopleName, r.MatchColumn)); p >= 0 && of >= 0 && p != of {
			repeats[p] = of
		}
	}
	// So does any column whose every value is another's, when they hold
	// more than one value.
	cols := make([][]string, len(header))
	for i := range header {
		cols[i] = column(i)
	}
	for i := range header {
		if _, ok := repeats[i]; ok || len(sample) == 0 {
			continue
		}
		for j := range i {
			if _, ok := repeats[j]; ok {
				continue
			}
			if sameValues(cols[i], cols[j]) {
				repeats[i] = j
				break
			}
		}
	}
	out := make([]fieldSetting, 0, len(header))
	used := map[string]int{}
	for i, h := range header {
		from, q := fromOf(st, h)
		typ, seen := detectType(h, cols[i])
		var sug *suggestion
		switch {
		case from == fromQuestion && onlyWords(cols[i], func(v string) bool { return isYes(v) || isNo(v) }) && typ != typeInteger:
			// A yes or no question answers true or false.
			typ = typeBoolean
		case typ == typeInteger && flagName.MatchString(h) && onlyWords(cols[i], func(v string) bool { v = strings.TrimSpace(v); return v == "0" || v == "1" }):
			sug = &suggestion{Kind: "type", Type: typeBoolean, Reason: "only_0_1"}
		case typ == typeText && onlyWords(cols[i], func(v string) bool { return isYes(v) || isNo(v) }):
			sug = &suggestion{Kind: "type", Type: typeBoolean, Reason: "only_yes_no"}
		}
		if of, ok := repeats[i]; ok {
			sug = &suggestion{Kind: "repeats", Column: header[of]}
		}
		key := camelKey(h)
		if n := used[key]; n > 0 {
			used[key] = n + 1
			key = fmt.Sprintf("%s%d", key, n+1)
		}
		used[key]++
		f := fieldSetting{Column: h, Key: key, DefaultKey: key, Label: h, From: from, Question: q, Type: typ, DetectedType: typ,
			On: true, Main: main != "" && h == main, Values: seen, Suggestion: sug}
		if f.Values == nil {
			f.Values = []string{}
		}
		if s, ok := set[h]; ok {
			f.Key = cmp.Or(s.Key, f.Key)
			f.Type = cmp.Or(s.Type, f.Type)
			f.On = !s.Off
			if s.Kept || (sug != nil && sug.Kind == "type" && s.Type != "") || (sug != nil && sug.Kind == "repeats" && s.Off) {
				// Seen and decided.
				f.Suggestion = nil
			}
		}
		out = append(out, f)
	}
	return out
}

// sameValues says whether two columns hold the same value in every row,
// and more than one value in all.
func sameValues(a, b []string) bool {
	first, more := "", false
	for k := range a {
		x, y := strings.TrimSpace(a[k]), strings.TrimSpace(b[k])
		if x != y {
			return false
		}
		if first == "" {
			first = x
		} else if x != "" && x != first {
			more = true
		}
	}
	return more
}

// apiFields are the fields the API gives: those switched on.
func apiFields(all []fieldSetting) []apiField {
	out := make([]apiField, 0, len(all))
	for i, f := range all {
		if f.On {
			out = append(out, apiField{Key: f.Key, Label: f.Label, From: f.From, Question: f.Question, Type: f.Type, Main: f.Main, col: i})
		}
	}
	return out
}

// typedValue reads a cell as its field's type: null when empty, and as
// it is written when it isn't of that type.
func typedValue(v, typ string) any {
	t := strings.TrimSpace(v)
	if t == "" {
		return nil
	}
	switch typ {
	case typeInteger, typeNumber:
		if jsonNumber.MatchString(t) {
			if f, err := strconv.ParseFloat(t, 64); err == nil && !math.IsInf(f, 0) {
				return json.Number(t)
			}
		}
	case typeBoolean:
		switch {
		case isYes(t):
			return true
		case isNo(t):
			return false
		}
	}
	return v
}

// apiRow is one row of the result as the API gives it.
func apiRow(fields []apiField, row []string) orderedRow {
	obj := make(orderedRow, 0, len(fields))
	for _, f := range fields {
		obj = append(obj, [2]any{f.Key, typedValue(cell(row, f.col), f.Type)})
	}
	return obj
}

// apiError answers err as {"error": {"code", "message", "status"}}.
func apiError(w http.ResponseWriter, err error) {
	ce := new(connect.Error)
	if !errors.As(err, &ce) {
		ce = connect.NewError(connect.CodeInternal, err)
	}
	status := httpStatus(ce.Code())
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(map[string]any{"error": map[string]any{"code": ce.Code().String(), "message": ce.Message(), "status": status}})
}

// httpStatus is the HTTP status of a Connect code.
func httpStatus(c connect.Code) int {
	if s, ok := map[connect.Code]int{
		connect.CodeInvalidArgument:    http.StatusBadRequest,
		connect.CodeUnauthenticated:    http.StatusUnauthorized,
		connect.CodePermissionDenied:   http.StatusForbidden,
		connect.CodeNotFound:           http.StatusNotFound,
		connect.CodeFailedPrecondition: http.StatusPreconditionFailed,
		connect.CodeResourceExhausted:  http.StatusRequestEntityTooLarge,
		connect.CodeDeadlineExceeded:   http.StatusGatewayTimeout,
		connect.CodeUnavailable:        http.StatusServiceUnavailable,
	}[c]; ok {
		return s
	}
	return http.StatusInternalServerError
}

func writeAPI(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(v)
}

// runMeta is what the API says about the run a result is from.
func runMeta(sol store.Solution, run store.SolutionRun) map[string]any {
	m := map[string]any{"solutionId": sol.ID, "runId": run.ID}
	if !run.Ended.IsZero() {
		m["finishedAt"] = run.Ended.UTC().Format(time.RFC3339)
	}
	return m
}

// resultSample reads a result file's header and its first rows.
func resultSample(path string) ([]string, [][]string, error) {
	f, header, next, err := openCSV(path)
	if err != nil {
		return nil, nil, err
	}
	defer f.Close()
	var rows [][]string
	for len(rows) < fieldSample {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, nil, err
		}
		rows = append(rows, row)
	}
	return header, rows, nil
}

// runFields are the fields of a run's result.
func (s *Service) runFields(ctx context.Context, sol store.Solution, run store.SolutionRun, path string) ([]fieldSetting, error) {
	header, sample, err := resultSample(path)
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("These results were removed; run it again."))
	}
	saved, err := s.store.SolutionAPIFields(ctx, sol.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	return buildFields(sol.Steps, header, sample, saved, sol.Steps.Result.Main), nil
}

// latestRun is a solution's newest result.
func (s *Service) latestRun(ctx context.Context, sol store.Solution) (store.SolutionRun, error) {
	run, err := s.store.LatestSolutionResult(ctx, sol.ID)
	if errors.Is(err, store.ErrNotFound) {
		return run, connect.NewError(connect.CodeFailedPrecondition, errors.New("This solution has no results yet. Run it once."))
	}
	if err != nil {
		return run, s.internal(ctx, err)
	}
	return run, nil
}

// SolutionFieldsV2Handler serves GET and PUT SolutionFieldsV2Path: what
// the standard API gives for each column of the newest result, with what
// Mimir suggests, and the person's choices.
func (s *Service) SolutionFieldsV2Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		proc := mimirv1connect.SolutionServiceLookupSolutionProcedure
		if r.Method == http.MethodPut {
			proc = mimirv1connect.SolutionServiceUpdateSolutionProcedure
		}
		ctx, err := s.httpCaller(r, proc)
		if err != nil {
			apiError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			apiError(w, err)
			return
		}
		run, err := s.latestRun(ctx, sol)
		if err != nil {
			apiError(w, err)
			return
		}
		if r.Method == http.MethodPut {
			if err := s.saveFields(ctx, sol, r.Body); err != nil {
				apiError(w, err)
				return
			}
		}
		fields, err := s.runFields(ctx, sol, run, s.store.RunResultPath(run))
		if err != nil {
			apiError(w, err)
			return
		}
		writeAPI(w, http.StatusOK, map[string]any{"data": fields, "meta": runMeta(sol, run)})
	})
}

// saveFields keeps what the person set for a solution's fields:
// {"fields": [{"column", "key", "type", "on", "kept"}]}.
func (s *Service) saveFields(ctx context.Context, sol store.Solution, body io.Reader) error {
	var in struct {
		Fields []struct {
			Column string `json:"column"`
			Key    string `json:"key"`
			Type   string `json:"type"`
			On     *bool  `json:"on"`
			Kept   bool   `json:"kept"`
		} `json:"fields"`
	}
	if err := json.NewDecoder(io.LimitReader(body, 1<<20)).Decode(&in); err != nil {
		return invalid("Send the fields as JSON: {\"fields\": [{\"column\", \"key\", \"type\", \"on\"}]}.")
	}
	if len(in.Fields) > 2000 {
		return invalid("Send up to 2000 fields.")
	}
	keys := map[string]string{}
	out := make([]store.SolutionAPIField, 0, len(in.Fields))
	for _, f := range in.Fields {
		col := strings.TrimSpace(f.Column)
		if col == "" {
			return invalid("Each field needs the column it is for.")
		}
		key := strings.TrimSpace(f.Key)
		if key != "" && !validKey.MatchString(key) {
			return invalid("%q can't be a key. Use letters and digits in camelCase, starting with a lowercase letter, such as nextOrderAmount.", key)
		}
		if key != "" {
			if other, ok := keys[key]; ok && other != col {
				return invalid("%s and %s both use the key %q. Give each its own.", other, col, key)
			}
			keys[key] = col
		}
		if f.Type != "" && !slices.Contains(fieldTypes, f.Type) {
			return invalid("%q isn't a type. Use one of %s.", f.Type, strings.Join(fieldTypes, ", "))
		}
		out = append(out, store.SolutionAPIField{Column: col, Key: key, Type: f.Type, Off: f.On != nil && !*f.On, Kept: f.Kept})
	}
	if err := s.store.SetSolutionAPIFields(ctx, sol.ID, out); err != nil {
		return s.internal(ctx, err)
	}
	return nil
}

// SolutionKeyV2Handler serves GET SolutionKeyV2Path: one id's rows of
// the newest result.
func (s *Service) SolutionKeyV2Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceLookupSolutionProcedure)
		if err != nil {
			apiError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			apiError(w, err)
			return
		}
		key := strings.TrimSpace(r.PathValue("key"))
		res, err := s.lookupKeys(ctx, sol, []string{key})
		if err != nil {
			apiError(w, err)
			return
		}
		if len(res.Found) == 0 {
			apiError(w, connect.NewError(connect.CodeNotFound, fmt.Errorf("%q isn't in the latest result.", key)))
			return
		}
		run, err := s.store.GetSolutionRun(ctx, res.Run.GetId())
		if err != nil {
			apiError(w, s.internal(ctx, err))
			return
		}
		all, err := s.runFields(ctx, sol, run, s.store.RunResultPath(run))
		if err != nil {
			apiError(w, err)
			return
		}
		fields := apiFields(all)
		header := make([]string, len(all))
		for i, f := range all {
			header[i] = f.Column
		}
		data := make([]orderedRow, 0, len(res.Found[0].Rows))
		for _, in := range res.Found[0].Rows {
			row := make([]string, len(header))
			for i, c := range header {
				row[i] = in.GetFields()[c]
			}
			data = append(data, apiRow(fields, row))
		}
		meta := runMeta(sol, run)
		meta["key"] = key
		writeAPI(w, http.StatusOK, map[string]any{"data": data, "fields": fields, "meta": meta})
	})
}

// SolutionResultsV2Handler serves GET SolutionResultsV2Path: the newest
// result, every row; ?rows=all gives every row with all its answers.
func (s *Service) SolutionResultsV2Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceGetSolutionRunProcedure)
		if err != nil {
			apiError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			apiError(w, err)
			return
		}
		run, err := s.latestRun(ctx, sol)
		if err != nil {
			apiError(w, err)
			return
		}
		s.serveAPIResult(ctx, w, r, sol, run)
	})
}

// SolutionRunResultsV2Handler serves GET SolutionRunResultsV2Path: one
// run's result.
func (s *Service) SolutionRunResultsV2Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceGetSolutionRunProcedure)
		if err != nil {
			apiError(w, err)
			return
		}
		sol, run, err := s.getRun(ctx, r.PathValue("run"))
		if err != nil || sol.ID != r.PathValue("id") {
			apiError(w, noRun())
			return
		}
		if run.Status != store.JobSucceeded {
			apiError(w, connect.NewError(connect.CodeFailedPrecondition, errors.New("This run has no results; it hasn't finished.")))
			return
		}
		s.serveAPIResult(ctx, w, r, sol, run)
	})
}

// serveAPIResult writes a run's whole result: fields and meta first,
// then the rows as they are read.
func (s *Service) serveAPIResult(ctx context.Context, w http.ResponseWriter, r *http.Request, sol store.Solution, run store.SolutionRun) {
	path := s.store.RunResultPath(run)
	if r.URL.Query().Get("rows") == "all" {
		path = s.store.RunAllPath(run)
	}
	all, err := s.runFields(ctx, sol, run, path)
	if err != nil {
		apiError(w, err)
		return
	}
	f, _, next, err := openCSV(path)
	if err != nil {
		apiError(w, connect.NewError(connect.CodeNotFound, errors.New("These results were removed; run it again.")))
		return
	}
	defer f.Close()
	fields := apiFields(all)
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	bw := bufio.NewWriterSize(w, 1<<16)
	head, _ := json.Marshal(fields)
	meta, _ := json.Marshal(runMeta(sol, run))
	bw.WriteString(`{"fields":`)
	bw.Write(head)
	bw.WriteString(`,"meta":`)
	bw.Write(meta)
	bw.WriteString(`,"data":[`)
	enc := json.NewEncoder(bw)
	for first := true; ; first = false {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			s.log.WarnContext(ctx, "solution: api result", "run_id", run.ID, "error", err)
			break
		}
		if !first {
			bw.WriteByte(',')
		}
		bw.WriteByte('\n')
		if err := enc.Encode(apiRow(fields, row)); err != nil {
			s.log.WarnContext(ctx, "solution: api result", "run_id", run.ID, "error", err)
			break
		}
	}
	bw.WriteString("]}\n")
	bw.Flush()
}

// SolutionAnswersV2Handler serves POST SolutionAnswersV2Path: answers
// rows straight away, {"rows": [{"customer_id": "...", ...}]}, up to
// maxAnswerRows of them; nothing is kept.
func (s *Service) SolutionAnswersV2Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceAnswerSolutionProcedure)
		if err != nil {
			apiError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			apiError(w, err)
			return
		}
		var in struct {
			Rows []map[string]any `json:"rows"`
		}
		dec := json.NewDecoder(io.LimitReader(r.Body, 8<<20))
		dec.UseNumber()
		if err := dec.Decode(&in); err != nil {
			apiError(w, invalid("Send the rows as JSON: {\"rows\": [{\"customer_id\": \"...\"}]}."))
			return
		}
		req := &mimirv1.AnswerSolutionRequest{Id: sol.ID}
		for _, row := range in.Rows {
			fields := make(map[string]string, len(row))
			for k, v := range row {
				fields[k] = cellOf(v)
			}
			req.Rows = append(req.Rows, &mimirv1.SolutionInput{Fields: fields})
		}
		res, err := s.AnswerSolution(ctx, connect.NewRequest(req))
		if err != nil {
			apiError(w, err)
			return
		}
		out := res.Msg
		header := slices.DeleteFunc(slices.Clone(out.GetColumns()), func(c string) bool { return c == colProblem })
		rows := make([][]string, len(out.GetAnswers()))
		for i, a := range out.GetAnswers() {
			rows[i] = make([]string, len(header))
			for j, c := range header {
				rows[i][j] = a.GetValues()[c]
			}
		}
		saved, err := s.store.SolutionAPIFields(ctx, sol.ID)
		if err != nil {
			apiError(w, s.internal(ctx, err))
			return
		}
		fields := apiFields(buildFields(sol.Steps, header, rows, saved, out.GetMain()))
		data := make([]orderedRow, len(rows))
		for i, row := range rows {
			var problem any
			if p := out.GetAnswers()[i].GetProblem(); p != "" {
				problem = p
			}
			data[i] = append(apiRow(fields, row), [2]any{"problem", problem})
		}
		writeAPI(w, http.StatusOK, map[string]any{"data": data, "fields": fields, "meta": map[string]any{"solutionId": sol.ID, "rows": len(rows)}})
	})
}

// cellOf writes a JSON value as a cell: a number as written, true or
// false, null as empty.
func cellOf(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case string:
		return x
	case json.Number:
		return x.String()
	case bool:
		return strconv.FormatBool(x)
	}
	b, _ := json.Marshal(v)
	return string(b)
}
