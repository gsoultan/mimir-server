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

// Package askdata answers questions about a team's data asked in plain
// words, such as "which customers in Surabaya will likely leave?", in the
// web app. A language model of the team picks which of the server's MCP
// tools to use (which model to ask about which dataset, or which
// documents to read), the server runs them as the person asking, and the
// model answers from what they returned. The person sees each step, and
// the rows a model was asked about as a table.
//
// Each step the model writes is a JSON object in a fixed shape, which
// the server makes it keep to as it writes (see runtime.JSONShape), so
// even a small model's steps can always be read.
package askdata

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"slices"
	"strings"
	"unicode/utf8"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/api"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/mcp"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Path is where the web app asks.
const Path = "POST /api/ask-data"

const (
	// maxSteps bounds the tools one question uses.
	maxSteps = 6
	// maxResult is the most characters of a tool's answer the model
	// reads; the person sees all of it.
	maxResult = 3000
	// maxQuestion bounds a question, and maxTurns the earlier turns sent
	// with it.
	maxQuestion = 2000
	maxTurns    = 20
	// modelRows is how many rows of a tool's answer the model reads.
	modelRows = 8
	// stepTokens is the longest step the model writes, and maxAnswer
	// the most characters of its answer.
	stepTokens = 512
	maxAnswer  = 1000
)

// Turn is one message of the conversation so far.
type Turn struct {
	Role    string `json:"role"` // user or assistant
	Content string `json:"content"`
}

// Request is a question, with the conversation before it.
type Request struct {
	// Model is the language model to think with, by id.
	Model    string `json:"model"`
	Question string `json:"question"`
	Turns    []Turn `json:"turns"`
}

// Event is one line of the answer stream: a step, then another, and at
// last the answer, or an error.
type Event struct {
	Step   *Step  `json:"step,omitempty"`
	Answer string `json:"answer,omitempty"`
	Table  *Table `json:"table,omitempty"`
	Error  string `json:"error,omitempty"`
	Done   bool   `json:"done,omitempty"`
}

// Step is a tool the model used: which, with what, and what it gave.
type Step struct {
	Tool      string          `json:"tool"`
	Title     string          `json:"title"`
	Arguments json.RawMessage `json:"arguments"`
	Failed    bool            `json:"failed,omitempty"`
	// Result is the tool's answer, or why it failed.
	Result string `json:"result"`
}

// Table is the rows a model was asked about, to show as a table.
type Table struct {
	Dataset string     `json:"dataset"`
	Columns []string   `json:"columns"`
	Rows    [][]string `json:"rows"`
	Matched int        `json:"matched"`
	Kept    int        `json:"kept"`
}

// Asker answers questions about data.
type Asker struct {
	svc   *api.Service
	st    *store.Store
	tools *mcp.Toolbox
	log   *slog.Logger
}

// New returns an Asker that runs the server's MCP tools.
func New(svc *api.Service, st *store.Store, log *slog.Logger) *Asker {
	return &Asker{svc: svc, st: st, tools: mcp.NewToolbox(svc, st, log), log: log}
}

// Handler serves the web app's questions at Path, as a stream of JSON
// lines, one Event each.
func (a *Asker) Handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := auth.Check(r.Context(), a.st, a.svc.MustEnroll, mimirv1connect.PredictServiceChatProcedure, r.Header, r.RemoteAddr)
		if err != nil {
			fail(w, err)
			return
		}
		var req Request
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&req); err != nil {
			fail(w, connect.NewError(connect.CodeInvalidArgument, errors.New("The question can't be read.")))
			return
		}
		m, err := a.check(ctx, &req)
		if err != nil {
			fail(w, err)
			return
		}
		w.Header().Set("Content-Type", "application/x-ndjson")
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Accel-Buffering", "no")
		flusher, _ := w.(http.Flusher)
		enc := json.NewEncoder(w)
		send := func(e Event) error {
			if err := enc.Encode(e); err != nil {
				return err
			}
			if flusher != nil {
				flusher.Flush()
			}
			return nil
		}
		if err := a.Ask(ctx, m, req, send); err != nil {
			send(Event{Error: message(err), Done: true})
		}
	})
}

// check reads a request and returns its language model.
func (a *Asker) check(ctx context.Context, req *Request) (store.Model, error) {
	req.Question = strings.TrimSpace(req.Question)
	switch {
	case req.Question == "":
		return store.Model{}, invalid("Write a question.")
	case utf8.RuneCountInString(req.Question) > maxQuestion:
		return store.Model{}, invalid("A question can be at most %d characters.", maxQuestion)
	case len(req.Turns) > maxTurns:
		return store.Model{}, invalid("This conversation is long; start a new one.")
	}
	for _, t := range req.Turns {
		if t.Role != runtime.RoleUser && t.Role != runtime.RoleAssistant {
			return store.Model{}, invalid("Earlier turns are from the user or the assistant.")
		}
	}
	return a.svc.LanguageModel(ctx, req.Model)
}

// choice is what the model writes first each time: the tool to use
// next, or none with the answer. The tool's arguments it writes next, in
// the shape of that tool's arguments.
type choice struct {
	Tool   string `json:"tool"`
	Answer string `json:"answer"`
}

// Ask answers req with language model m, sending each step and then the
// answer to send.
func (a *Asker) Ask(ctx context.Context, m store.Model, req Request, send func(Event) error) error {
	tools := a.tools.Tools()

	// The model starts knowing what there is, rather than spending a
	// step on finding out.
	listed, have, failed := a.tools.Call(ctx, "list_models", nil)
	if failed {
		return errors.New(have)
	}
	if err := send(Event{Step: &Step{Tool: "list_models", Title: "Look at your models and data", Arguments: json.RawMessage("{}"), Result: have}}); err != nil {
		return err
	}
	known := namesOf(listed)
	var names []string
	shapes := map[string]*runtime.JSONShape{}
	for _, t := range tools {
		if t.Name == "list_models" || (t.Name == "score_dataset" && len(known.datasets) == 0) ||
			(strings.HasSuffix(t.Name, "_documents") && len(known.collections) == 0) || (t.Name != "search_documents" && t.Name != "ask_documents" && len(known.models) == 0) {
			continue
		}
		names = append(names, t.Name)
		shapes[t.Name] = argShape(t.InputSchema, known)
	}
	pick, err := choiceShape(names)
	if err != nil {
		return err
	}

	msgs := []runtime.Message{{Role: runtime.RoleSystem, Content: instructions(tools, names, have)}}
	for _, t := range req.Turns {
		msgs = append(msgs, runtime.Message{Role: t.Role, Content: t.Content})
	}
	msgs = append(msgs, runtime.Message{Role: runtime.RoleUser, Content: req.Question})

	write := func(shape *runtime.JSONShape) (string, error) {
		w, err := a.svc.Write(ctx, m, api.Writing{Messages: msgs, MaxTokens: stepTokens, Temperature: 0, JSON: shape})
		if err != nil {
			return "", err
		}
		if !w.Finished {
			a.log.Info("ask data: step cut off", "model", m.Name, "tokens", stepTokens, "start", head(w.Text, 300), "end", tail(w.Text, 100))
			return "", errUnfinished
		}
		return w.Text, nil
	}
	var table *Table
	// unfinished turns a step the model didn't finish into the table it
	// has found so far, or a plain error when it has none.
	unfinished := func(err error) error {
		if !errors.Is(err, errUnfinished) {
			return err
		}
		if table != nil {
			return send(Event{Answer: "Here is what I found in your data.", Table: table, Done: true})
		}
		return invalid("%s didn't finish its answer. Try a shorter question, or a bigger model.", m.Name)
	}
	made := map[string]string{} // calls made, and how they went
	for n := 0; ; n++ {
		if n == maxSteps {
			// Out of steps: answer from what it has.
			pick, _ = choiceShape(nil)
			msgs = append(msgs, runtime.Message{Role: runtime.RoleUser, Content: `Answer now from what the tools gave: write {"tool": "none"}.`})
		}
		text, err := write(pick)
		if err != nil {
			return unfinished(err)
		}
		var c choice
		if err := json.Unmarshal([]byte(text), &c); err != nil {
			return err
		}
		if c.Tool == "none" || c.Tool == "" {
			msgs = append(msgs,
				runtime.Message{Role: runtime.RoleAssistant, Content: text},
				runtime.Message{Role: runtime.RoleUser, Content: `Now write your answer for the user in a few plain sentences, as {"answer": "..."}.`})
			text, err := write(answerShape)
			if err != nil {
				return unfinished(err)
			}
			if err := json.Unmarshal([]byte(text), &c); err != nil {
				return err
			}
			if strings.TrimSpace(c.Answer) == "" {
				return invalid("%s couldn't answer this from your data. Try asking more simply, or a bigger model.", m.Name)
			}
			return send(Event{Answer: strings.TrimSpace(c.Answer), Table: table, Done: true})
		}
		msgs = append(msgs,
			runtime.Message{Role: runtime.RoleAssistant, Content: text},
			runtime.Message{Role: runtime.RoleUser, Content: "Now write the arguments for " + c.Tool + " as one JSON object."})
		args, err := write(shapes[c.Tool])
		if err != nil {
			return unfinished(err)
		}
		if prev, ok := made[c.Tool+args]; ok {
			// The same call again gives the same answer: say so, and
			// have the model answer from it next.
			msgs = append(msgs,
				runtime.Message{Role: runtime.RoleAssistant, Content: args},
				runtime.Message{Role: runtime.RoleUser, Content: "You already made this call; it gave the result above (" + prev + "). Answer now."})
			n = max(n, maxSteps-1)
			continue
		}
		out, result, failed := a.tools.Call(ctx, c.Tool, json.RawMessage(args))
		if ctx.Err() != nil {
			return ctx.Err()
		}
		made[c.Tool+args] = map[bool]string{true: "it failed", false: "it worked"}[failed]
		if t := tableOf(out); t != nil {
			table = t
		}
		if err := send(Event{Step: &Step{Tool: c.Tool, Title: titleOf(tools, c.Tool), Arguments: json.RawMessage(args), Failed: failed, Result: result}}); err != nil {
			return err
		}
		msgs = append(msgs,
			runtime.Message{Role: runtime.RoleAssistant, Content: args},
			runtime.Message{Role: runtime.RoleUser, Content: resultNote(c.Tool, forModel(out, result), failed)})
	}
}

// forModel is a tool's answer as the model reads it: at most the first
// few rows of a list, since the person sees them all as a table, without
// indents.
func forModel(out any, text string) string {
	if out == nil {
		return text
	}
	b, err := json.Marshal(out)
	if err != nil {
		return text
	}
	var m map[string]any
	if json.Unmarshal(b, &m) != nil {
		return compact(text)
	}
	if rows, ok := m["rows"].([]any); ok && len(rows) > modelRows {
		m["rows"] = rows[:modelRows]
		m["note"] = fmt.Sprintf("The first %d of %d rows; the user sees them all.", modelRows, len(rows))
	}
	b, _ = json.Marshal(m)
	return string(b)
}

// known is what list_models found, by name.
type known struct{ models, datasets, collections, labels []string }

// namesOf reads the names of the models (that aren't language models),
// datasets and collections from list_models's answer.
func namesOf(listed any) known {
	b, _ := json.Marshal(listed)
	var l struct {
		Models []struct {
			Name    string   `json:"name"`
			Answers string   `json:"answers"`
			Labels  []string `json:"labels"`
		} `json:"models"`
		Datasets    []struct{ Name string } `json:"datasets"`
		Collections []struct{ Name string } `json:"collections"`
	}
	json.Unmarshal(b, &l)
	var k known
	for _, m := range l.Models {
		if m.Answers != "text" {
			k.models = append(k.models, m.Name)
		}
		for _, l := range m.Labels {
			if !slices.Contains(k.labels, l) {
				k.labels = append(k.labels, l)
			}
		}
	}
	for _, d := range l.Datasets {
		k.datasets = append(k.datasets, d.Name)
	}
	for _, c := range l.Collections {
		k.collections = append(k.collections, c.Name)
	}
	return k
}

// argShape is the shape of a tool's arguments: its input schema, with the
// model, dataset and collection limited to those there are, by name.
func argShape(schema map[string]any, k known) *runtime.JSONShape {
	b, _ := json.Marshal(schema)
	var s map[string]any
	json.Unmarshal(b, &s)
	props, _ := s["properties"].(map[string]any)
	for name, list := range map[string][]string{"model": k.models, "dataset": k.datasets, "collection": k.collections, "answer": k.labels} {
		if _, ok := props[name]; ok && len(list) > 0 && len(list) <= 64 {
			props[name] = map[string]any{"enum": list}
		}
	}
	b, _ = json.Marshal(s)
	if sh, err := runtime.NewJSONShape(b); err == nil {
		return sh
	}
	return runtime.AnyJSONObject
}

// choiceShape is the shape of a choice: a tool (one of names, or none)
// or the answer.
func choiceShape(names []string) (*runtime.JSONShape, error) {
	schema := map[string]any{
		"type": "object",
		"properties": map[string]any{
			"tool": map[string]any{"enum": append(slices.Clone(names), "none")},
		},
		"required":             []string{"tool"},
		"additionalProperties": false,
	}
	b, err := json.Marshal(schema)
	if err != nil {
		return nil, err
	}
	return runtime.NewJSONShape(b)
}

// answerShape is the shape of the answer, once the model has chosen to
// give it.
var answerShape = func() *runtime.JSONShape {
	sh, err := runtime.NewJSONShape([]byte(fmt.Sprintf(`{"type":"object","properties":{"answer":{"type":"string","maxLength":%d}},"required":["answer"],"additionalProperties":false}`, maxAnswer)))
	if err != nil {
		panic(err)
	}
	return sh
}()

// instructions tells the model what it is for, its tools, and what there
// is to ask about.
func instructions(tools []mcp.ToolInfo, names []string, have string) string {
	var b strings.Builder
	b.WriteString(`You answer questions about the user's own business data, in plain words for people who aren't technical.
You can use these tools; each runs as the user:
`)
	for _, t := range tools {
		if !slices.Contains(names, t.Name) {
			continue
		}
		fmt.Fprintf(&b, "- %s(%s): %s\n", t.Name, argNames(t.InputSchema), t.Description)
	}
	b.WriteString(`
Each time, write {"tool": "<a tool>"} to use a tool, and then its arguments when asked; or write {"tool": "none"} and then your answer when asked.
A model's labels are the values of the column it learned to answer, a dataset's answer_column: for a column such as will_leave, the label yes means will leave.
To find which rows match a question about the future, such as who will leave or buy, use score_dataset with the model that answers it and the dataset with its columns, with where for filters such as a city, and answer for the outcome asked about.
Use only the models, datasets and collections listed below, by name. Answer only from what the tools gave; if they can't answer the question, say so and say what data or model would.
Keep the answer short. The rows a tool found are shown to the user as a table, so name a few and give the count rather than listing them all.

What there is:
`)
	b.WriteString(truncate(compact(have), maxResult))
	return b.String()
}

// argNames lists a tool's arguments, the required ones marked with *.
func argNames(schema map[string]any) string {
	props, _ := schema["properties"].(map[string]any)
	required, _ := schema["required"].([]string)
	names := make([]string, 0, len(props))
	for n := range props {
		names = append(names, n)
	}
	slices.SortFunc(names, func(a, b string) int {
		ra, rb := slices.Contains(required, a), slices.Contains(required, b)
		switch {
		case ra && !rb:
			return -1
		case rb && !ra:
			return 1
		}
		return strings.Compare(a, b)
	})
	for i, n := range names {
		if slices.Contains(required, n) {
			names[i] += "*"
		}
	}
	return strings.Join(names, ", ")
}

// resultNote tells the model what a tool gave.
func resultNote(tool, text string, failed bool) string {
	if failed {
		return fmt.Sprintf("%s failed: %s\nFix the arguments and try again, or answer.", tool, text)
	}
	return fmt.Sprintf("%s gave:\n%s\nAnswer the question now if this is enough; the user sees these rows as a table. Use another tool only if something is still missing.", tool, truncate(compact(text), maxResult))
}

// compact writes a tool's JSON answer without its indents, which the
// model doesn't need, to keep within what it remembers.
func compact(text string) string {
	var b bytes.Buffer
	if json.Compact(&b, []byte(text)) != nil {
		return text
	}
	return b.String()
}

func truncate(s string, n int) string {
	if len(s) <= n {
		return s
	}
	cut := n
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return s[:cut] + "\n… (cut short)"
}

// titleOf is a tool's title, for people.
func titleOf(tools []mcp.ToolInfo, name string) string {
	for _, t := range tools {
		if t.Name == name {
			return t.Title
		}
	}
	return name
}

// tableOf returns the rows score_dataset found, as a table; nil for any
// other tool's answer.
func tableOf(out any) *Table {
	b, err := json.Marshal(out)
	if err != nil {
		return nil
	}
	var res struct {
		Dataset string `json:"dataset"`
		Matched *int   `json:"matched"`
		Kept    int    `json:"kept"`
		Rows    []struct {
			Values map[string]string `json:"values"`
			Label  string            `json:"label"`
			Chance *float32          `json:"chance"`
			Value  *float64          `json:"value"`
		} `json:"rows"`
	}
	if json.Unmarshal(b, &res) != nil || res.Matched == nil {
		return nil
	}
	t := &Table{Dataset: res.Dataset, Matched: *res.Matched, Kept: res.Kept, Rows: [][]string{}}
	seen := map[string]bool{}
	for _, r := range res.Rows {
		for c := range r.Values {
			if !seen[c] {
				seen[c] = true
				t.Columns = append(t.Columns, c)
			}
		}
	}
	slices.Sort(t.Columns)
	t.Columns = append(t.Columns, "answer", "chance")
	for _, r := range res.Rows {
		row := make([]string, 0, len(t.Columns))
		for _, c := range t.Columns[:len(t.Columns)-2] {
			row = append(row, r.Values[c])
		}
		ans, chance := r.Label, ""
		if r.Value != nil {
			ans = fmt.Sprintf("%.4g", *r.Value)
		}
		if r.Chance != nil {
			chance = fmt.Sprintf("%.0f%%", *r.Chance*100)
		}
		t.Rows = append(t.Rows, append(row, ans, chance))
	}
	return t
}

func invalid(format string, a ...any) error {
	return connect.NewError(connect.CodeInvalidArgument, fmt.Errorf(format, a...))
}

// message is an error's words for people.
func message(err error) string {
	var ce *connect.Error
	switch {
	case errors.As(err, &ce) && connect.CodeOf(err) != connect.CodeInternal && connect.CodeOf(err) != connect.CodeUnknown:
		return ce.Message()
	case errors.Is(err, context.Canceled):
		return "The question was stopped."
	}
	return "Something went wrong on the server."
}

func fail(w http.ResponseWriter, err error) {
	status := map[connect.Code]int{
		connect.CodeInvalidArgument:    http.StatusBadRequest,
		connect.CodeUnauthenticated:    http.StatusUnauthorized,
		connect.CodePermissionDenied:   http.StatusForbidden,
		connect.CodeNotFound:           http.StatusNotFound,
		connect.CodeFailedPrecondition: http.StatusPreconditionFailed,
		connect.CodeResourceExhausted:  http.StatusTooManyRequests,
	}[connect.CodeOf(err)]
	if status == 0 {
		status = http.StatusInternalServerError
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(map[string]string{"error": message(err)})
}

// errUnfinished is a step the model stopped writing before it was done.
var errUnfinished = errors.New("unfinished step")

// tail is the last n bytes of s, for logs.
func tail(s string, n int) string {
	if len(s) <= n {
		return s
	}
	return s[len(s)-n:]
}

// head is the first n bytes of s, for logs.
func head(s string, n int) string {
	return s[:min(len(s), n)]
}
