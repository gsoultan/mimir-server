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
	"context"
	"errors"
	"fmt"
	"math"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/exam"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// knownTTL is how long Predict uses a model's known answers before
// reading them again, so a change made on another server of a cluster
// takes effect soon; changes made here take effect at once.
const knownTTL = 30 * time.Second

// knownCache holds each model's known answers, as Predict reads them,
// and the hits counted since the last flush.
type knownCache struct {
	mu    sync.Mutex
	lists map[string]knownList // by model id
	hits  map[string]int64     // by known answer id
}

type knownList struct {
	at time.Time
	ks []store.KnownAnswer
}

// knownAnswers returns model id's known answers, from the cache when
// fresh. An error reading them is logged, and the model answers itself.
func (s *Service) knownAnswers(ctx context.Context, id string) []store.KnownAnswer {
	c := &s.known
	c.mu.Lock()
	l, ok := c.lists[id]
	c.mu.Unlock()
	if ok && time.Since(l.at) < knownTTL {
		return l.ks
	}
	ks, err := s.store.ListKnownAnswers(ctx, id)
	if err != nil {
		s.log.WarnContext(ctx, "known answers: couldn't read them", "model_id", id, "error", err)
		return l.ks
	}
	c.mu.Lock()
	if c.lists == nil {
		c.lists = map[string]knownList{}
	}
	c.lists[id] = knownList{at: time.Now(), ks: ks}
	c.mu.Unlock()
	return ks
}

// forgetKnown has the next Predict of model id read its known answers
// again.
func (s *Service) forgetKnown(id string) {
	s.known.mu.Lock()
	delete(s.known.lists, id)
	s.known.mu.Unlock()
}

// knownAnswer returns the known answer of model m for a question asked by
// column name, and counts its hit; ok is false when none matches.
func (s *Service) knownAnswer(ctx context.Context, m store.Model, a arch.Architecture, fields map[string]string) (store.KnownAnswer, bool) {
	if len(fields) == 0 || exam.Supported(m, a) != "" {
		return store.KnownAnswer{}, false
	}
	k, ok := store.PickKnown(s.knownAnswers(ctx, m.ID), fields)
	if !ok {
		return k, false
	}
	c := &s.known
	c.mu.Lock()
	if c.hits == nil {
		c.hits = map[string]int64{}
	}
	c.hits[k.ID]++
	c.mu.Unlock()
	return k, true
}

// flushKnownHits writes the hits counted since the last flush.
func (s *Service) flushKnownHits(ctx context.Context) error {
	c := &s.known
	c.mu.Lock()
	hits := c.hits
	c.hits = nil
	c.mu.Unlock()
	if len(hits) == 0 {
		return nil
	}
	if err := s.store.CountKnownAnswerHits(ctx, hits, time.Now()); err != nil {
		c.mu.Lock() // count them next time
		if c.hits == nil {
			c.hits = map[string]int64{}
		}
		for id, n := range hits {
			c.hits[id] += n
		}
		c.mu.Unlock()
		return err
	}
	return nil
}

// knownResponse is Predict's answer from known answer k.
func knownResponse(k store.KnownAnswer, number bool, start time.Time) *mimirv1.PredictResponse {
	res := &mimirv1.PredictResponse{KnownAnswerId: k.ID, DurationMicros: time.Since(start).Microseconds()}
	if number {
		res.Number, res.Value = true, k.Value
		res.Output = &mimirv1.Tensor{Shape: []int64{1}, Values: []float32{float32(k.Value)}}
		return res
	}
	res.Guesses = []*mimirv1.Guess{{Label: k.Label, Probability: 1}}
	return res
}

// caseModel returns the model a known answer or test question request
// names, once it is one that can have them.
func (s *Service) caseModel(ctx context.Context, id string) (store.Model, arch.Architecture, error) {
	m, err := s.get(ctx, id)
	if err != nil {
		return m, arch.Architecture{}, err
	}
	a, ok := arch.Lookup(m.Architecture)
	if !ok {
		return m, a, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("This model's type (%s) isn't available on this server anymore.", m.Architecture))
	}
	if why := exam.Supported(m, a); why != "" {
		return m, a, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	return m, a, nil
}

const (
	maxCaseNote  = 500
	maxCaseLabel = 200
	maxCaseValue = 1000 // characters of one field's value
)

// caseFields checks the fields of a known answer (match) or a test
// question against model m's columns: names it has, written as the
// columns are, values short enough. Empty values are left out.
func caseFields(m store.Model, fields map[string]string, what string) (map[string]string, error) {
	out := make(map[string]string, len(fields))
	for name, v := range fields {
		i := slices.IndexFunc(m.Columns, func(c schema.Column) bool { return strings.EqualFold(c.Name, strings.TrimSpace(name)) })
		if i < 0 {
			return nil, invalid("%s has no column %q.", m.Name, name)
		}
		v = strings.TrimSpace(v)
		if utf8.RuneCountInString(v) > maxCaseValue {
			return nil, invalid("The value for %s is too long: at most %d characters.", m.Columns[i].Name, maxCaseValue)
		}
		if v != "" {
			out[m.Columns[i].Name] = v
		}
	}
	if len(out) == 0 {
		return nil, invalid("Fill in at least one column %s.", what)
	}
	return out, nil
}

// caseAnswer checks the answer of a known answer or test question: one of
// the model's labels, or a finite number.
func caseAnswer(m store.Model, a arch.Architecture, label string, value float64) (string, float64, error) {
	if a.Answers() == arch.Number {
		if math.IsNaN(value) || math.IsInf(value, 0) {
			return "", 0, invalid("Send the answer as a number.")
		}
		return "", value, nil
	}
	labels := exam.Labels(m, a)
	i := slices.IndexFunc(labels, func(l string) bool { return strings.EqualFold(l, strings.TrimSpace(label)) })
	if i < 0 {
		return "", 0, invalid("%s answers %s; say one of them.", m.Name, joinLabels(labels))
	}
	return labels[i], 0, nil
}

func cleanNote(note string) (string, error) {
	note = strings.TrimSpace(note)
	if utf8.RuneCountInString(note) > maxCaseNote {
		return "", invalid("The note is too long: at most %d characters.", maxCaseNote)
	}
	return note, nil
}

func caseError(err error, what string) error {
	switch {
	case errors.Is(err, store.ErrCaseNotFound):
		return connect.NewError(connect.CodeNotFound, fmt.Errorf("No such %s on this model.", what))
	case errors.Is(err, store.ErrTooManyCases):
		return connect.NewError(connect.CodeResourceExhausted, fmt.Errorf("This model has as many %ss as it can keep. Delete some first.", what))
	}
	return nil
}

func knownToProto(k store.KnownAnswer) *mimirv1.KnownAnswer {
	p := &mimirv1.KnownAnswer{
		Id: k.ID, Match: k.Match, Label: k.Label, Value: k.Value, Note: k.Note, Hits: k.Hits,
		CreateTime: timestamppb.New(k.Created),
	}
	if !k.LastHit.IsZero() {
		p.LastHitTime = timestamppb.New(k.LastHit)
	}
	return p
}

func testToProto(q store.TestQuestion) *mimirv1.TestQuestion {
	return &mimirv1.TestQuestion{
		Id: q.ID, Fields: q.Fields, Label: q.Label, Value: q.Value, Note: q.Note,
		CreateTime: timestamppb.New(q.Created),
	}
}

func (s *Service) ListKnownAnswers(ctx context.Context, req *connect.Request[mimirv1.ListKnownAnswersRequest]) (*connect.Response[mimirv1.ListKnownAnswersResponse], error) {
	m, _, err := s.caseModel(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	ks, err := s.store.ListKnownAnswers(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListKnownAnswersResponse{}
	for _, k := range ks {
		res.KnownAnswers = append(res.KnownAnswers, knownToProto(k))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) SaveKnownAnswer(ctx context.Context, req *connect.Request[mimirv1.SaveKnownAnswerRequest]) (*connect.Response[mimirv1.SaveKnownAnswerResponse], error) {
	m, a, err := s.caseModel(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	in := req.Msg.GetKnownAnswer()
	match, err := caseFields(m, in.GetMatch(), "to match")
	if err != nil {
		return nil, err
	}
	label, value, err := caseAnswer(m, a, in.GetLabel(), in.GetValue())
	if err != nil {
		return nil, err
	}
	note, err := cleanNote(in.GetNote())
	if err != nil {
		return nil, err
	}
	p, _ := auth.From(ctx)
	k, err := s.store.SaveKnownAnswer(ctx, store.KnownAnswer{
		ID: in.GetId(), ModelID: m.ID, Match: match, Label: label, Value: value, Note: note, CreatedBy: p.Actor(),
	})
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(m.ID)
	}
	if e := caseError(err, "known answer"); e != nil {
		return nil, e
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.forgetKnown(m.ID)
	s.audit(ctx, p.Actor(), "model.update", m.Name, "saved a known answer: "+describeCase(match, label, value, a))
	return connect.NewResponse(&mimirv1.SaveKnownAnswerResponse{KnownAnswer: knownToProto(k)}), nil
}

func (s *Service) DeleteKnownAnswer(ctx context.Context, req *connect.Request[mimirv1.DeleteKnownAnswerRequest]) (*connect.Response[mimirv1.DeleteKnownAnswerResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	err = s.store.DeleteKnownAnswer(ctx, m.ID, req.Msg.GetId())
	if e := caseError(err, "known answer"); e != nil {
		return nil, e
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.forgetKnown(m.ID)
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "model.update", m.Name, "deleted a known answer")
	return connect.NewResponse(&mimirv1.DeleteKnownAnswerResponse{}), nil
}

// describeCase is a known answer or test question for the audit log.
func describeCase(fields map[string]string, label string, value float64, a arch.Architecture) string {
	keys := make([]string, 0, len(fields))
	for k := range fields {
		keys = append(keys, k)
	}
	slices.Sort(keys)
	parts := make([]string, 0, len(keys))
	for _, k := range keys {
		parts = append(parts, fmt.Sprintf("%s = %s", k, fields[k]))
	}
	answer := label
	if a.Answers() == arch.Number {
		answer = fmt.Sprint(value)
	}
	return fmt.Sprintf("%s → %s", strings.Join(parts, ", "), answer)
}

func (s *Service) ListTestQuestions(ctx context.Context, req *connect.Request[mimirv1.ListTestQuestionsRequest]) (*connect.Response[mimirv1.ListTestQuestionsResponse], error) {
	m, _, err := s.caseModel(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	qs, err := s.store.ListTestQuestions(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListTestQuestionsResponse{}
	for _, q := range qs {
		res.TestQuestions = append(res.TestQuestions, testToProto(q))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) SaveTestQuestion(ctx context.Context, req *connect.Request[mimirv1.SaveTestQuestionRequest]) (*connect.Response[mimirv1.SaveTestQuestionResponse], error) {
	m, a, err := s.caseModel(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	in := req.Msg.GetTestQuestion()
	fields, err := caseFields(m, in.GetFields(), "to ask")
	if err != nil {
		return nil, err
	}
	label, value, err := caseAnswer(m, a, in.GetLabel(), in.GetValue())
	if err != nil {
		return nil, err
	}
	note, err := cleanNote(in.GetNote())
	if err != nil {
		return nil, err
	}
	p, _ := auth.From(ctx)
	q, err := s.store.SaveTestQuestion(ctx, store.TestQuestion{
		ID: in.GetId(), ModelID: m.ID, Fields: fields, Label: label, Value: value, Note: note, CreatedBy: p.Actor(),
	})
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(m.ID)
	}
	if e := caseError(err, "test question"); e != nil {
		return nil, e
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "model.update", m.Name, "saved a test question: "+describeCase(fields, label, value, a))
	return connect.NewResponse(&mimirv1.SaveTestQuestionResponse{TestQuestion: testToProto(q)}), nil
}

func (s *Service) DeleteTestQuestion(ctx context.Context, req *connect.Request[mimirv1.DeleteTestQuestionRequest]) (*connect.Response[mimirv1.DeleteTestQuestionResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	err = s.store.DeleteTestQuestion(ctx, m.ID, req.Msg.GetId())
	if e := caseError(err, "test question"); e != nil {
		return nil, e
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "model.update", m.Name, "deleted a test question")
	return connect.NewResponse(&mimirv1.DeleteTestQuestionResponse{}), nil
}

// versionKey is the cache key of a model's version that is neither live
// nor on trial, such as one answering its test questions.
func versionKey(versionID string) string { return "version/" + versionID }

func (s *Service) RunTestQuestions(ctx context.Context, req *connect.Request[mimirv1.RunTestQuestionsRequest]) (*connect.Response[mimirv1.RunTestQuestionsResponse], error) {
	m, a, err := s.caseModel(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	vm, key, number := m, m.ID, 0
	if id := req.Msg.GetVersionId(); id != "" && id != m.VersionID {
		v, err := s.store.GetVersion(ctx, m.ID, id)
		if err != nil {
			return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("%s has no version %q.", m.Name, id))
		}
		vm.VersionID, vm.SHA256, vm.SizeBytes = v.ID, v.SHA256, v.SizeBytes
		vm.InputShape, vm.Labels, vm.Features, vm.Columns = v.InputShape, v.Labels, v.Features, v.Columns
		key, number = versionKey(v.ID), v.Number
	}
	qs, err := s.store.ListTestQuestions(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if number == 0 {
		vs, _ := s.store.ListVersions(ctx, m.ID)
		for _, v := range vs {
			if v.ID == vm.VersionID {
				number = v.Number
			}
		}
	}
	timeout := s.PredictTimeout
	if timeout <= 0 {
		timeout = DefaultPredictTimeout
	}
	spec := arch.Resolve(a, arch.Spec{InputShape: vm.InputShape, Labels: vm.Labels})
	run := func(ctx context.Context, input []float32) (runtime.Result, error) {
		pctx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		return s.run(ctx, pctx, vm, key, a, spec, input)
	}
	sc := exam.Take(ctx, a, vm, runtime.Cutoff(m.Cutoff), qs, run)
	if key != m.ID {
		s.cache.Forget(key)
	}
	res := &mimirv1.RunTestQuestionsResponse{VersionId: vm.VersionID, VersionNumber: int32(number), Right: int32(sc.Right), Total: int32(sc.Total)}
	for _, r := range sc.Results {
		res.Results = append(res.Results, &mimirv1.TestResult{TestQuestionId: r.QuestionID, Label: r.Label, Value: r.Value, Right: r.Right, Error: r.Err})
	}
	return connect.NewResponse(res), nil
}
