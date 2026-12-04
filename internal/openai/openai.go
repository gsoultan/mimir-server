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

// Package openai serves the server's language models over the HTTP API
// OpenAI's clients speak, under /v1: chat completions, completions,
// embeddings and the model list, with answers streamed as server-sent
// events on request, and its speech to text models as audio
// transcriptions and translations. Apps
// and libraries made for OpenAI point their base URL here and send a mimir
// API key; keys, per-model access and limits apply as for any other call.
package openai

import (
	"bytes"
	"cmp"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"math"
	"net/http"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/internal/api"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// maxBody is the largest request body read, but for a recording.
const maxBody = 1 << 20

// Paths of the speech to text calls, which carry a whole recording.
const (
	TranscriptionsPath = "/v1/audio/transcriptions"
	TranslationsPath   = "/v1/audio/translations"
)

// Handler serves /v1/models, /v1/chat/completions, /v1/completions,
// /v1/embeddings, /v1/rerank, /v1/audio/transcriptions and
// /v1/audio/translations.
func Handler(svc *api.Service, st *store.Store, log *slog.Logger) http.Handler {
	h := &handler{svc: svc, st: st, log: log}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/models", h.signedIn(h.models))
	mux.HandleFunc("POST /v1/chat/completions", h.signedIn(h.chat))
	mux.HandleFunc("POST /v1/completions", h.signedIn(h.completions))
	mux.HandleFunc("POST /v1/embeddings", h.signedIn(h.embeddings))
	mux.HandleFunc("POST /v1/rerank", h.signedIn(h.rerank))
	mux.HandleFunc("POST "+TranscriptionsPath, h.signedInWith(maxRecordingBody, h.transcriptions))
	mux.HandleFunc("POST "+TranslationsPath, h.signedInWith(maxRecordingBody, h.translations))
	mux.HandleFunc("/v1/", func(w http.ResponseWriter, r *http.Request) {
		fail(w, http.StatusNotFound, "not_found", "This server answers /v1/models, /v1/chat/completions, /v1/completions, /v1/embeddings, /v1/rerank, /v1/audio/transcriptions and /v1/audio/translations.")
	})
	return mux
}

type handler struct {
	svc *api.Service
	st  *store.Store
	log *slog.Logger
}

// signedIn lets through requests with a valid mimir API key that may ask
// models, carrying who sent them.
func (h *handler) signedIn(next func(http.ResponseWriter, *http.Request)) http.HandlerFunc {
	return h.signedInWith(maxBody, next)
}

// signedInWith is signedIn for requests of up to limit bytes.
func (h *handler) signedInWith(limit int64, next func(http.ResponseWriter, *http.Request)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !strings.HasPrefix(r.Header.Get("Authorization"), "Bearer ") {
			fail(w, http.StatusUnauthorized, "invalid_api_key", "Send a mimir API key: Authorization: Bearer mimir_...")
			return
		}
		p, err := auth.Authenticate(r.Context(), h.st, r.Header, r.RemoteAddr)
		if err != nil || p == nil || p.Key == nil {
			msg := "That API key isn't valid. It may have been revoked."
			if ce := new(connect.Error); errors.As(err, &ce) && connect.CodeOf(err) == connect.CodeUnauthenticated {
				msg = ce.Message()
			}
			fail(w, http.StatusUnauthorized, "invalid_api_key", msg)
			return
		}
		if !p.Can(auth.ModelsPredict) {
			fail(w, http.StatusForbidden, "permission_denied", "This key may not ask models.")
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, limit)
		next(w, r.WithContext(auth.WithPrincipal(r.Context(), *p)))
	}
}

type model struct {
	ID      string `json:"id"`
	Object  string `json:"object"`
	Created int64  `json:"created"`
	OwnedBy string `json:"owned_by"`
}

func (h *handler) models(w http.ResponseWriter, r *http.Request) {
	ms, err := h.svc.LanguageModels(r.Context())
	if err != nil {
		h.fail(w, r, err)
		return
	}
	out := struct {
		Object string  `json:"object"`
		Data   []model `json:"data"`
	}{Object: "list", Data: []model{}}
	for _, m := range ms {
		out.Data = append(out.Data, model{ID: api.APIName(m.Name), Object: "model", Created: m.Created.Unix(), OwnedBy: "mimir"})
	}
	// Embedding models and re-rankers answer /v1/embeddings and
	// /v1/rerank.
	sm, err := h.svc.SearchModels(r.Context())
	if err != nil {
		h.fail(w, r, err)
		return
	}
	for _, m := range sm {
		out.Data = append(out.Data, model{ID: api.APIName(m.Name), Object: "model", Created: m.Created.Unix(), OwnedBy: "mimir"})
	}
	// Collections answer chats from their documents, under their own
	// names; a language model of the same name comes first.
	cs, err := h.svc.Collections(r.Context())
	if err != nil {
		h.fail(w, r, err)
		return
	}
	for _, c := range cs {
		out.Data = append(out.Data, model{ID: api.APIName(c.Name), Object: "model", Created: c.Created.Unix(), OwnedBy: "mimir-documents"})
	}
	writeJSON(w, http.StatusOK, out)
}

// stops reads "stop", which is a string or a list of them.
type stops []string

func (s *stops) UnmarshalJSON(b []byte) error {
	var one string
	if json.Unmarshal(b, &one) == nil {
		*s = stops{one}
		return nil
	}
	var many []string
	if err := json.Unmarshal(b, &many); err != nil {
		return errors.New("stop must be a string or a list of strings")
	}
	*s = many
	return nil
}

// content reads a message's content: a string, or a list of parts of which
// only text parts are understood.
type content string

func (c *content) UnmarshalJSON(b []byte) error {
	var s string
	if json.Unmarshal(b, &s) == nil {
		*c = content(s)
		return nil
	}
	var parts []struct {
		Type string `json:"type"`
		Text string `json:"text"`
	}
	if err := json.Unmarshal(b, &parts); err != nil {
		return errors.New("a message's content must be text or a list of text parts")
	}
	var sb strings.Builder
	for _, p := range parts {
		if p.Type != "text" {
			return fmt.Errorf("these models read text only, not %s parts", p.Type)
		}
		sb.WriteString(p.Text)
	}
	*c = content(sb.String())
	return nil
}

// settings are the request fields chat and completions share.
type settings struct {
	Model               string   `json:"model"`
	Stream              bool     `json:"stream"`
	MaxTokens           *int     `json:"max_tokens"`
	MaxCompletionTokens *int     `json:"max_completion_tokens"`
	Temperature         *float64 `json:"temperature"`
	Seed                *int64   `json:"seed"`
	Stop                stops    `json:"stop"`
	N                   *int     `json:"n"`
	StreamOptions       struct {
		IncludeUsage bool `json:"include_usage"`
	} `json:"stream_options"`
}

// writing turns the settings into a Writing, with the model's defaults for
// what they leave out.
func (s settings) writing(m store.Model) (api.Writing, error) {
	if s.N != nil && *s.N != 1 {
		return api.Writing{}, errors.New("n must be 1: these models write one answer at a time")
	}
	if len(s.Stop) > 4 {
		return api.Writing{}, errors.New("stop can have at most 4 strings")
	}
	w := api.Writing{MaxTokens: m.Language.MaxTokens, Temperature: m.Language.Temperature, Stop: s.Stop}
	switch {
	case s.MaxCompletionTokens != nil:
		w.MaxTokens = *s.MaxCompletionTokens
	case s.MaxTokens != nil:
		w.MaxTokens = *s.MaxTokens
	}
	if w.MaxTokens < 1 {
		return api.Writing{}, errors.New("max_tokens must be at least 1")
	}
	if s.Temperature != nil {
		w.Temperature = *s.Temperature
	}
	if s.Seed != nil {
		w.Seed = uint64(*s.Seed)
	}
	return w, nil
}

type chatMessage struct {
	Role    string  `json:"role"`
	Content content `json:"content"`
	// ToolCalls are an assistant's calls; ToolCallID says which call a
	// tool message answers.
	ToolCalls  []toolCall `json:"tool_calls"`
	ToolCallID string     `json:"tool_call_id"`
}

type chatRequest struct {
	settings
	Messages          []chatMessage   `json:"messages"`
	Tools             []tool          `json:"tools"`
	ToolChoice        json.RawMessage `json:"tool_choice"`
	ParallelToolCalls *bool           `json:"parallel_tool_calls"`
	ResponseFormat    *responseFormat `json:"response_format"`
}

// responseFormat is the shape a chat's answer must take: text, any JSON
// object, or a JSON object of a schema.
type responseFormat struct {
	Type       string `json:"type"`
	JSONSchema *struct {
		Name   string          `json:"name"`
		Schema json.RawMessage `json:"schema"`
		Strict *bool           `json:"strict"`
	} `json:"json_schema"`
}

// shape compiles the format, and returns what to tell the model so that
// it means to write that shape too; nil for text.
func (f *responseFormat) shape() (*runtime.JSONShape, string, error) {
	if f == nil {
		return nil, "", nil
	}
	switch f.Type {
	case "", "text":
		return nil, "", nil
	case "json_object":
		return runtime.AnyJSONObject, "Answer with one JSON object and nothing else.", nil
	case "json_schema":
		if f.JSONSchema == nil || len(f.JSONSchema.Schema) == 0 {
			return nil, "", errors.New("response_format json_schema needs json_schema.schema")
		}
		sh, err := runtime.NewJSONShape(f.JSONSchema.Schema)
		if err != nil {
			return nil, "", errors.New(strings.TrimPrefix(err.Error(), runtime.ErrBadInput.Error()+": "))
		}
		var compact bytes.Buffer
		if err := json.Compact(&compact, f.JSONSchema.Schema); err != nil {
			return nil, "", err
		}
		return sh, "Answer with one JSON object and nothing else, matching this JSON Schema:\n" + compact.String(), nil
	}
	return nil, "", fmt.Errorf("response_format type is text, json_object or json_schema, not %q", f.Type)
}

func (h *handler) chat(w http.ResponseWriter, r *http.Request) {
	var req chatRequest
	if !h.read(w, r, &req) {
		return
	}
	m, err := h.svc.LanguageModel(r.Context(), req.Model)
	if connect.CodeOf(err) == connect.CodeNotFound && !store.ValidID(req.Model) {
		if c, cerr := h.svc.CollectionByAPIName(r.Context(), req.Model); cerr == nil {
			h.grounded(w, r, c, req)
			return
		}
	}
	if err != nil {
		h.fail(w, r, err)
		return
	}
	wr, err := req.writing(m)
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", err.Error())
		return
	}
	tu, err := readTools(req.Tools, req.ToolChoice, req.ParallelToolCalls)
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", err.Error())
		return
	}
	shape, shapeNote, err := req.ResponseFormat.shape()
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", err.Error())
		return
	}
	if shape != nil && tu != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", "Use tools or a JSON response_format, not both: an answer that calls a tool isn't the JSON asked for.")
		return
	}
	wr.JSON = shape
	// System and developer messages, wherever they are, become the
	// instructions; without any, the model's own apply. Earlier tool calls
	// and their answers are written as the model writes and reads them,
	// answers to calls made together in one user turn.
	var instructions []string
	answers := false // the last message is answers to tool calls
	for _, msg := range req.Messages {
		tool := false
		switch msg.Role {
		case "system", "developer":
			instructions = append(instructions, string(msg.Content))
		case runtime.RoleUser:
			wr.Messages = append(wr.Messages, runtime.Message{Role: msg.Role, Content: string(msg.Content)})
		case runtime.RoleAssistant:
			wr.Messages = append(wr.Messages, runtime.Message{Role: msg.Role, Content: writeCalls(string(msg.Content), msg.ToolCalls)})
		case "tool":
			tool = true
			if answers {
				wr.Messages[len(wr.Messages)-1].Content += "\n" + writeResponse(string(msg.Content))
			} else {
				wr.Messages = append(wr.Messages, runtime.Message{Role: runtime.RoleUser, Content: writeResponse(string(msg.Content))})
			}
		default:
			fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("Messages can be from system, developer, user, assistant or tool, not %q.", msg.Role))
			return
		}
		answers = tool
	}
	system := m.Language.Instructions
	if instructions != nil {
		system = strings.Join(instructions, "\n\n")
	}
	if tu != nil {
		if strings.TrimSpace(system) != "" {
			system += "\n\n"
		}
		system += tu.instructions()
	}
	if shapeNote != "" {
		if strings.TrimSpace(system) != "" {
			system += "\n\n"
		}
		system += shapeNote
	}
	if strings.TrimSpace(system) != "" {
		wr.Messages = append([]runtime.Message{{Role: runtime.RoleSystem, Content: system}}, wr.Messages...)
	}
	if wr.Messages == nil {
		wr.Messages = []runtime.Message{} // a chat, though an empty one
	}
	h.answer(w, r, api.APIName(m.Name), req.settings, wr, "chat.completion", tu, func(wr api.Writing) (api.Written, error) {
		return h.svc.Write(r.Context(), m, wr)
	})
}

// grounded answers a chat sent to a collection from its documents:
// system and developer messages add to the collection's instructions,
// and the answer cites the passages it was given as [1], [2] and so on.
// Collections call no tools: tools offered are left unused, and a chat
// that must call one is refused.
func (h *handler) grounded(w http.ResponseWriter, r *http.Request, c store.Collection, req chatRequest) {
	if tu, err := readTools(req.Tools, req.ToolChoice, req.ParallelToolCalls); err != nil || (tu != nil && tu.must) {
		fail(w, http.StatusBadRequest, "invalid_request_error", "Collections answer from their documents and don't call tools; leave tool_choice out or set it to auto or none.")
		return
	}
	var extra []string
	var chat []runtime.Message
	for _, msg := range req.Messages {
		switch msg.Role {
		case "system", "developer":
			extra = append(extra, string(msg.Content))
		case runtime.RoleUser, runtime.RoleAssistant:
			chat = append(chat, runtime.Message{Role: msg.Role, Content: string(msg.Content)})
		default:
			fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("Messages can be from system, developer, user or assistant, not %q: collections don't call tools.", msg.Role))
			return
		}
	}
	g, err := h.svc.Ground(r.Context(), c, chat, strings.Join(extra, "\n\n"), 5)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	wr, err := req.writing(g.Model)
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", err.Error())
		return
	}
	h.answer(w, r, api.APIName(c.Name), req.settings, wr, "chat.completion", nil, func(wr api.Writing) (api.Written, error) {
		res, _, err := h.svc.WriteGrounded(r.Context(), g, wr, func([]store.Passage) func(string) error { return wr.OnText })
		return res, err
	})
}

type completionRequest struct {
	settings
	Prompt json.RawMessage `json:"prompt"`
}

func (h *handler) completions(w http.ResponseWriter, r *http.Request) {
	var req completionRequest
	if !h.read(w, r, &req) {
		return
	}
	var prompt string
	if json.Unmarshal(req.Prompt, &prompt) != nil {
		var list []string
		if json.Unmarshal(req.Prompt, &list) != nil || len(list) != 1 {
			fail(w, http.StatusBadRequest, "invalid_request_error", "prompt must be a string, or a list of one string.")
			return
		}
		prompt = list[0]
	}
	m, err := h.svc.LanguageModel(r.Context(), req.Model)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	wr, err := req.writing(m)
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", err.Error())
		return
	}
	wr.Prompt = prompt
	h.answer(w, r, api.APIName(m.Name), req.settings, wr, "text_completion", nil, func(wr api.Writing) (api.Written, error) {
		return h.svc.Write(r.Context(), m, wr)
	})
}

type embeddingRequest struct {
	Model          string          `json:"model"`
	Input          json.RawMessage `json:"input"`
	EncodingFormat string          `json:"encoding_format"`
	Dimensions     *int            `json:"dimensions"`
}

// embeddings answers /v1/embeddings: an embedding of each input text, of
// length 1, from an embedding model, or from the mean of a language
// model's last hidden states. Texts go to an embedding model as they are:
// an app adds the prompts the model wants, such as E5's "query: ".
func (h *handler) embeddings(w http.ResponseWriter, r *http.Request) {
	var req embeddingRequest
	if !h.read(w, r, &req) {
		return
	}
	var texts []string
	var one string
	if json.Unmarshal(req.Input, &one) == nil {
		texts = []string{one}
	} else if json.Unmarshal(req.Input, &texts) != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", "input must be a string or a list of strings; lists of tokens aren't taken.")
		return
	}
	switch req.EncodingFormat {
	case "", "float", "base64":
	default:
		fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("encoding_format is float or base64, not %q.", req.EncodingFormat))
		return
	}
	m, err := h.svc.EmbeddingModel(r.Context(), req.Model)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	res, err := h.svc.Embed(r.Context(), m, texts, runtime.AsIs)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	if d := req.Dimensions; d != nil && len(res.Vectors) > 0 && *d != len(res.Vectors[0]) {
		fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("%s makes embeddings of %d dimensions; leave dimensions out or send %d.", m.Name, len(res.Vectors[0]), len(res.Vectors[0])))
		return
	}
	data := make([]map[string]any, len(res.Vectors))
	for i, v := range res.Vectors {
		var e any = v
		if req.EncodingFormat == "base64" {
			e = encodeFloats(v)
		}
		data[i] = map[string]any{"object": "embedding", "index": i, "embedding": e}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"object": "list", "data": data, "model": api.APIName(m.Name),
		"usage": map[string]int{"prompt_tokens": res.Tokens, "total_tokens": res.Tokens},
	})
}

type rerankRequest struct {
	Model           string            `json:"model"`
	Query           string            `json:"query"`
	Documents       []json.RawMessage `json:"documents"`
	TopN            *int              `json:"top_n"`
	ReturnDocuments *bool             `json:"return_documents"`
}

// rerank answers /v1/rerank, as Cohere's, Jina's and vLLM's do: a
// re-ranker's score of how well each document answers the query, from 0
// to 1, best first. A document is a string or an object with a text.
func (h *handler) rerank(w http.ResponseWriter, r *http.Request) {
	var req rerankRequest
	if !h.read(w, r, &req) {
		return
	}
	docs := make([]string, len(req.Documents))
	for i, d := range req.Documents {
		var obj struct {
			Text string `json:"text"`
		}
		if json.Unmarshal(d, &docs[i]) != nil && json.Unmarshal(d, &obj) != nil {
			fail(w, http.StatusBadRequest, "invalid_request_error", "documents must be a list of strings, or of objects with a text.")
			return
		} else if docs[i] == "" {
			docs[i] = obj.Text
		}
	}
	if req.TopN != nil && *req.TopN < 1 {
		fail(w, http.StatusBadRequest, "invalid_request_error", "top_n must be at least 1.")
		return
	}
	m, err := h.svc.RerankModel(r.Context(), req.Model)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	sc, err := h.svc.Rank(r.Context(), m, req.Query, docs)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	order := make([]int, len(sc))
	for i := range order {
		order[i] = i
	}
	slices.SortStableFunc(order, func(a, b int) int { return cmp.Compare(sc[b], sc[a]) })
	if req.TopN != nil {
		order = order[:min(*req.TopN, len(order))]
	}
	results := make([]map[string]any, len(order))
	for k, i := range order {
		res := map[string]any{"index": i, "relevance_score": sc[i]}
		if req.ReturnDocuments == nil || *req.ReturnDocuments {
			res["document"] = map[string]string{"text": docs[i]}
		}
		results[k] = res
	}
	writeJSON(w, http.StatusOK, map[string]any{"object": "list", "model": api.APIName(m.Name), "results": results})
}

// encodeFloats writes v as OpenAI's base64 encoding does: little-endian
// float32s, in standard base64.
func encodeFloats(v []float32) string {
	b := make([]byte, 4*len(v))
	for i, x := range v {
		binary.LittleEndian.PutUint32(b[4*i:], math.Float32bits(x))
	}
	return base64.StdEncoding.EncodeToString(b)
}

// answer has write write the answer and sends it whole, or as events
// when the request asked to stream; name is the model's, as apps call it.
// With tools, the tool calls in the answer are sent as such.
func (h *handler) answer(w http.ResponseWriter, r *http.Request, name string, s settings, wr api.Writing, object string, tu *toolUse, write func(api.Writing) (api.Written, error)) {
	id := newID(object)
	created := time.Now().Unix()
	chat := object == "chat.completion"
	if !s.Stream {
		res, err := write(wr)
		if err != nil {
			h.fail(w, r, err)
			return
		}
		choice := map[string]any{"index": 0, "finish_reason": finish(res)}
		if chat {
			msg := map[string]any{"role": "assistant", "content": res.Text}
			if tu != nil {
				if before, calls := tu.read(res.Text); len(calls) > 0 {
					msg["content"], msg["tool_calls"] = nil, calls
					if t := strings.TrimSpace(before); t != "" {
						msg["content"] = t
					}
					choice["finish_reason"] = "tool_calls"
				}
			}
			choice["message"] = msg
		} else {
			choice["text"] = res.Text
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"id": id, "object": object, "created": created, "model": name,
			"choices": []any{choice}, "usage": usage(res),
		})
		return
	}

	flusher, _ := w.(http.Flusher)
	started := false
	start := func() {
		if started {
			return
		}
		started = true
		hd := w.Header()
		hd.Set("Content-Type", "text/event-stream")
		hd.Set("Cache-Control", "no-store")
		hd.Set("X-Accel-Buffering", "no")
		w.WriteHeader(http.StatusOK)
	}
	event := func(v any) error {
		start()
		b, _ := json.Marshal(v)
		if _, err := fmt.Fprintf(w, "data: %s\n\n", b); err != nil {
			return err
		}
		if flusher != nil {
			flusher.Flush()
		}
		return nil
	}
	chunkObject := object
	if chat {
		chunkObject = "chat.completion.chunk"
	}
	chunk := func(text string, first bool, reason any) map[string]any {
		c := map[string]any{"index": 0, "finish_reason": reason}
		if chat {
			delta := map[string]any{}
			if first {
				delta["role"] = "assistant"
			}
			if text != "" {
				delta["content"] = text
			}
			c["delta"] = delta
		} else {
			c["text"] = text
		}
		return map[string]any{"id": id, "object": chunkObject, "created": created, "model": name, "choices": []any{c}}
	}
	first := true
	text := func(t string) error {
		err := event(chunk(t, first, nil))
		first = false
		return err
	}
	wr.OnText = text
	var st *streamer
	if tu != nil {
		st = &streamer{send: text}
		wr.OnText = st.write
	}
	res, err := write(wr)
	if err != nil {
		if !started {
			h.fail(w, r, err)
			return
		}
		_, typ, msg := describe(err)
		_ = event(map[string]any{"error": map[string]any{"message": msg, "type": typ}})
		return
	}
	reason := finish(res)
	if st != nil {
		// Send what was held back: the calls, or text that wasn't one.
		if before, calls := tu.read(res.Text); len(calls) > 0 {
			if len(before) > st.sent {
				_ = text(before[st.sent:])
			}
			c := chunk("", first, nil)
			deltas := make([]map[string]any, len(calls))
			for i, call := range calls {
				deltas[i] = map[string]any{"index": i, "id": call.ID, "type": call.Type, "function": call.Function}
			}
			c["choices"].([]any)[0].(map[string]any)["delta"].(map[string]any)["tool_calls"] = deltas
			if event(c) != nil {
				return
			}
			first, reason = false, "tool_calls"
		} else if len(res.Text) > st.sent {
			_ = text(res.Text[st.sent:])
		}
	}
	last := chunk("", first, reason)
	if s.StreamOptions.IncludeUsage {
		last["usage"] = usage(res)
	}
	if event(last) == nil {
		fmt.Fprint(w, "data: [DONE]\n\n")
		if flusher != nil {
			flusher.Flush()
		}
	}
}

func finish(res api.Written) string {
	if res.Finished {
		return "stop"
	}
	return "length"
}

// usage counts the tokens of an answer as OpenAI does, with the prompt's
// tokens the model had already read for an earlier answer as cached
// tokens.
func usage(res api.Written) map[string]any {
	return map[string]any{
		"prompt_tokens": res.PromptTokens, "completion_tokens": res.GeneratedTokens, "total_tokens": res.PromptTokens + res.GeneratedTokens,
		"prompt_tokens_details": map[string]int{"cached_tokens": res.CachedTokens},
	}
}

func newID(object string) string {
	var b [12]byte
	rand.Read(b[:])
	prefix := "cmpl-"
	if object == "chat.completion" {
		prefix = "chatcmpl-"
	}
	return prefix + hex.EncodeToString(b[:])
}

// read decodes a JSON request body into v, answering a bad one itself.
func (h *handler) read(w http.ResponseWriter, r *http.Request, v any) bool {
	b, err := io.ReadAll(r.Body)
	if err != nil {
		fail(w, http.StatusRequestEntityTooLarge, "invalid_request_error", "The request can be at most 1 MB.")
		return false
	}
	if err := json.Unmarshal(b, v); err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", "The request isn't valid JSON for this endpoint: "+err.Error())
		return false
	}
	return true
}

// fail answers with an API error from the server's own errors.
func (h *handler) fail(w http.ResponseWriter, r *http.Request, err error) {
	status, typ, msg := describe(err)
	if status == http.StatusInternalServerError {
		h.log.ErrorContext(r.Context(), "openai", "error", err)
	}
	fail(w, status, typ, msg)
}

// describe maps an error from the API service to an HTTP status, an
// OpenAI error type and a message.
func describe(err error) (int, string, string) {
	msg := err.Error()
	var ce *connect.Error
	if errors.As(err, &ce) {
		msg = ce.Message()
	}
	switch connect.CodeOf(err) {
	case connect.CodeInvalidArgument:
		return http.StatusBadRequest, "invalid_request_error", msg
	case connect.CodeNotFound:
		return http.StatusNotFound, "model_not_found", msg
	case connect.CodePermissionDenied:
		return http.StatusForbidden, "permission_denied", msg
	case connect.CodeResourceExhausted:
		return http.StatusTooManyRequests, "rate_limit_exceeded", msg
	case connect.CodeUnavailable:
		return http.StatusServiceUnavailable, "server_error", msg
	case connect.CodeCanceled:
		return 499, "canceled", msg
	}
	if errors.Is(err, context.Canceled) {
		return 499, "canceled", "The request ended before the model finished writing."
	}
	return http.StatusInternalServerError, "server_error", "Something went wrong on the server."
}

func fail(w http.ResponseWriter, status int, typ, msg string) {
	writeJSON(w, status, map[string]any{"error": map[string]any{"message": msg, "type": typ, "code": typ}})
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(v)
}
