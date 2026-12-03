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

package standalone

import (
	"crypto/subtle"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"sync"

	"github.com/gsoultan/mimir-server/internal/device"
)

// maxQuestion bounds a question's size: room for a photo or a short sound.
const maxQuestion = 32 << 20

// handler answers with one model.
type handler struct {
	info  Info
	token string
	mu    sync.Mutex // the runner answers one question at a time
	r     *device.Runner
}

// Handler answers with the model info over HTTP. When token is set,
// requests must send it as a bearer token.
func Handler(info Info, weights []byte, token string) (http.Handler, error) {
	r := device.New()
	if err := r.Load(info.Model, weights); err != nil {
		return nil, err
	}
	h := &handler{info: info, token: token, r: r}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) { w.Write([]byte("ok\n")) })
	mux.HandleFunc("GET /{$}", h.about)
	mux.HandleFunc("POST /predict", h.predict)
	return mux, nil
}

// allowed checks the request's token, when one is required.
func (h *handler) allowed(r *http.Request) bool {
	if h.token == "" {
		return true
	}
	got, ok := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
	return ok && subtle.ConstantTimeCompare([]byte(got), []byte(h.token)) == 1
}

// column is a column as GET / describes it.
type column struct {
	Name   string   `json:"name"`
	Kind   string   `json:"kind"`
	Values []string `json:"values,omitempty"`
}

func (h *handler) about(w http.ResponseWriter, r *http.Request) {
	if !h.allowed(r) {
		reply(w, http.StatusUnauthorized, map[string]string{"error": "Send Authorization: Bearer <token>."})
		return
	}
	m := h.info.Model
	cols := make([]column, 0, len(m.Columns))
	for _, c := range m.Columns {
		cols = append(cols, column{Name: c.Name, Kind: string(c.Kind), Values: c.Values})
	}
	reply(w, http.StatusOK, map[string]any{
		"name": h.info.Name, "description": h.info.Description, "type": m.Architecture,
		"columns": cols, "answers": m.Labels, "ask": "POST /predict",
	})
}

// question is a question as sent: device.Question with the photo and the
// sound as base64.
type question struct {
	Fields map[string]string `json:"fields"`
	Input  []float32         `json:"input"`
	Photo  []byte            `json:"photo"`
	Sound  []byte            `json:"sound"`
	TopK   int               `json:"topK"`
}

func (h *handler) predict(w http.ResponseWriter, r *http.Request) {
	if !h.allowed(r) {
		reply(w, http.StatusUnauthorized, map[string]string{"error": "Send Authorization: Bearer <token>."})
		return
	}
	var q question
	dec := json.NewDecoder(http.MaxBytesReader(w, r.Body, maxQuestion))
	if err := dec.Decode(&q); err != nil {
		reply(w, http.StatusBadRequest, map[string]string{"error": fmt.Sprintf("Send a question as JSON: %v", err)})
		return
	}
	h.mu.Lock()
	a, err := h.r.Predict(r.Context(), h.info.Model.ID, device.Question{Fields: q.Fields, Input: q.Input, Photo: q.Photo, Sound: q.Sound, TopK: q.TopK})
	h.mu.Unlock()
	if err != nil {
		reply(w, http.StatusBadRequest, map[string]string{"error": err.Error()})
		return
	}
	reply(w, http.StatusOK, a)
}

func reply(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	json.NewEncoder(w).Encode(v)
}
