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
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/google/uuid"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Answers are written to the store in batches, like usage counts. At most
// maxPendingAnswers wait for the next flush; past that, answers are still
// given but not kept, so a slow database never holds up predictions.
const maxPendingAnswers = 20_000

// A model has dropped when, over at least qualityMinFeedback answers with
// feedback in the last 7 days, it gets more than qualityDrop fewer right
// than its held-out score.
const (
	qualityMinFeedback = 20
	qualityDrop        = 0.10
	qualityWeek        = 7 * 24 * time.Hour
)

// answerLog holds answers until FlushAnswers writes them.
type answerLog struct {
	// flushing is held while a batch is written, so a flush returns only
	// once every answer queued before it is in the store, even those
	// another flush took first.
	flushing sync.Mutex
	mu       sync.Mutex
	pending  []store.Answer
	dropped  int64
}

// keepAnswer queues a for the store and returns its id, or "" when the
// queue is full.
func (s *Service) keepAnswer(a store.Answer) string {
	id, err := uuid.NewV7()
	if err != nil {
		return ""
	}
	a.ID = id.String()
	l := &s.answers
	l.mu.Lock()
	defer l.mu.Unlock()
	if len(l.pending) >= maxPendingAnswers {
		l.dropped++
		return ""
	}
	l.pending = append(l.pending, a)
	return a.ID
}

// FlushAnswers writes queued answers to the store. The server calls it
// every few seconds and on shutdown.
func (s *Service) FlushAnswers(ctx context.Context) error {
	if err := s.flushKnownHits(ctx); err != nil {
		s.log.WarnContext(ctx, "known answers: couldn't count their hits", "error", err)
	}
	l := &s.answers
	l.flushing.Lock()
	defer l.flushing.Unlock()
	l.mu.Lock()
	batch, dropped := l.pending, l.dropped
	l.pending, l.dropped = nil, 0
	l.mu.Unlock()
	if dropped > 0 {
		s.log.WarnContext(ctx, "answers: queue full, some not kept for feedback", "dropped", dropped)
	}
	if len(batch) == 0 {
		return nil
	}
	if err := s.store.AddAnswers(ctx, batch); err != nil {
		l.mu.Lock() // keep them for next time, as room allows
		for _, a := range batch {
			if len(l.pending) >= maxPendingAnswers {
				break
			}
			l.pending = append(l.pending, a)
		}
		l.mu.Unlock()
		return err
	}
	return nil
}

// queued reports whether an answer is still waiting to be written. It
// looks through the queue, at most maxPendingAnswers, rather than keep an
// index of it: feedback on an answer not yet written is rare, while
// predictions, which would each fill the index, are many.
func (s *Service) queued(id string) bool {
	s.answers.mu.Lock()
	defer s.answers.mu.Unlock()
	for i := range s.answers.pending {
		if s.answers.pending[i].ID == id {
			return true
		}
	}
	return false
}

func (s *Service) SendFeedback(ctx context.Context, req *connect.Request[mimirv1.SendFeedbackRequest]) (*connect.Response[mimirv1.SendFeedbackResponse], error) {
	id := req.Msg.GetPredictionId()
	if !store.ValidID(id) {
		return nil, predictionNotFound(id)
	}
	a, err := s.store.GetAnswer(ctx, id)
	if errors.Is(err, store.ErrAnswerNotFound) && s.queued(id) {
		// Feedback sent right after the prediction: write it now.
		if err := s.FlushAnswers(ctx); err != nil {
			return nil, s.internal(ctx, err)
		}
		a, err = s.store.GetAnswer(ctx, id)
	}
	if errors.Is(err, store.ErrAnswerNotFound) || err == nil && a.ShadowOf != "" {
		// A shadow answer's id is never handed out; its feedback comes
		// with the live answer's.
		return nil, predictionNotFound(id)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	// The caller must still be allowed the model; another team's answer
	// reads as missing.
	m, err := s.get(ctx, a.ModelID)
	if err != nil {
		return nil, predictionNotFound(id)
	}
	labels := m.Labels
	if a, ok := arch.Lookup(m.Architecture); ok {
		labels = arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels}).Labels
	}
	label := req.Msg.GetLabel()
	if a.Number && label != "" {
		return nil, invalid("%s answers with a number: send the right one as value.", m.Name)
	}
	if !a.Number {
		if label == "" {
			return nil, invalid("Send the right answer as label, one of: %s.", joinLabels(labels))
		}
		if len(labels) > 0 && !contains(labels, label) {
			return nil, invalid("%q isn't one of %s's answers: %s.", label, m.Name, joinLabels(labels))
		}
	}
	a, err = s.store.SetFeedback(ctx, id, label, req.Msg.GetValue())
	if errors.Is(err, store.ErrAnswerNotFound) {
		return nil, predictionNotFound(id)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.SendFeedbackResponse{Correct: a.Correct}), nil
}

// maxKeptFields is the most a question's fields may take, keys and values,
// to be kept with its answer; a larger one is answered but kept without
// them.
const maxKeptFields = 8 << 10

// keptFields returns the fields a question was asked with, to keep with
// its answer, or nil when they are too large.
func keptFields(f map[string]string) map[string]string {
	n := 0
	for k, v := range f {
		if n += len(k) + len(v); n > maxKeptFields {
			return nil
		}
	}
	return f
}

func predictionNotFound(id string) error {
	return connect.NewError(connect.CodeNotFound, fmt.Errorf("No prediction with id %q is kept: predictions are kept for feedback for 30 days.", id))
}

func joinLabels(labels []string) string {
	const most = 10
	if len(labels) > most {
		return fmt.Sprintf("%s and %d more", joinLabels(labels[:most]), len(labels)-most)
	}
	out := ""
	for i, l := range labels {
		if i > 0 {
			out += ", "
		}
		out += l
	}
	return out
}

func (s *Service) GetModelQuality(ctx context.Context, req *connect.Request[mimirv1.GetModelQualityRequest]) (*connect.Response[mimirv1.GetModelQualityResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	days := int(req.Msg.GetDays())
	switch {
	case days == 0:
		days = 30
	case days < 0 || days > 365:
		return nil, invalid("days must be between 1 and 365.")
	}
	now := time.Now()
	rows, err := s.store.AnswerDays(ctx, m.ID, now.Add(-time.Duration(days-1)*24*time.Hour))
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.GetModelQualityResponse{}
	for _, d := range rows {
		res.Days = append(res.Days, &mimirv1.QualityDay{Day: timestamppb.New(d.Day), Answers: d.Answers, Feedback: d.Feedback, Correct: d.Correct})
	}
	q := week(rows, now)
	res.WeekAnswers, res.WeekFeedback, res.WeekAccuracy = q.answers, q.feedback, q.accuracy()
	res.Dropped = q.dropped(m.Accuracy)
	d, ok, err := s.store.GetDataCheck(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	// A check made for another version says nothing about this one.
	if ok && d.VersionID == m.VersionID && len(d.Baseline) > 0 {
		res.DataChecked, res.DataQuestions, res.DataCheckTime = true, d.Questions, timestamppb.New(d.CheckTime)
		for _, c := range d.Changes {
			res.DataChanges = append(res.DataChanges, &mimirv1.DataChange{Column: c.Column, ALot: c.ALot, Score: c.Score, Summary: c.Summary})
			res.DataChanged = res.DataChanged || c.ALot
		}
	}
	return connect.NewResponse(res), nil
}

// tally is a model's answers and feedback over some days.
type tally struct{ answers, feedback, correct int64 }

func (t tally) accuracy() float64 {
	if t.feedback == 0 {
		return 0
	}
	return float64(t.correct) / float64(t.feedback)
}

// dropped reports whether t is enough feedback to say the model does
// clearly worse in use than its held-out score.
func (t tally) dropped(trained float64) bool {
	return trained > 0 && t.feedback >= qualityMinFeedback && t.accuracy()+1e-9 < trained-qualityDrop
}

// week sums the days of the last 7, today included.
func week(days []store.AnswerDay, now time.Time) tally {
	from := store.Day(now.Add(-qualityWeek + 24*time.Hour))
	var t tally
	for _, d := range days {
		if !d.Day.Before(from) {
			t.answers += d.Answers
			t.feedback += d.Feedback
			t.correct += d.Correct
		}
	}
	return t
}

// CheckQuality alerts owners, and sends a model.accuracy_dropped webhook,
// for each model doing clearly worse in use than its held-out score; at
// most once a day for each. The server calls it every hour.
func (s *Service) CheckQuality(ctx context.Context) error {
	now := time.Now()
	rows, err := s.store.AnswerDays(ctx, "", now.Add(-qualityWeek))
	if err != nil {
		return err
	}
	per := map[string][]store.AnswerDay{}
	for _, d := range rows {
		per[d.ModelID] = append(per[d.ModelID], d)
	}
	today := store.Day(now).Format(time.DateOnly)
	for id, days := range per {
		q := week(days, now)
		if q.feedback < qualityMinFeedback {
			continue
		}
		m, err := s.store.Get(ctx, id)
		if err != nil || !q.dropped(m.Accuracy) {
			continue
		}
		key := "quality_alert:" + id
		if last, _ := s.store.GetSetting(ctx, key); last == today {
			continue
		}
		if err := s.store.SetSetting(ctx, key, today); err != nil {
			return err
		}
		live, trained := q.accuracy()*100, m.Accuracy*100
		said, job := s.retrainOnAlert(ctx, m, fmt.Sprintf("it got %.0f%% right in the last week, against %.0f%% when it was trained.", live, trained), now)
		if s.Notifier != nil {
			next := "Look at its versions on the model's page, or teach it again with newer examples."
			if said != "" {
				next = said
			}
			s.Notifier.Notify(ctx, "Accuracy dropped: "+m.Name, fmt.Sprintf(
				"%s got %.0f%% of the last week's answers right, by the feedback apps sent on %d of them. It got %.0f%% right when it was trained.\n\n%s",
				m.Name, live, q.feedback, trained, next))
		}
		event := map[string]any{
			"model":    map[string]any{"id": m.ID, "name": m.Name, "architecture": m.Architecture, "version_id": m.VersionID},
			"week":     map[string]any{"answers": q.answers, "feedback": q.feedback, "accuracy": q.accuracy()},
			"accuracy": m.Accuracy,
		}
		if said != "" {
			event["retrain"] = map[string]any{"job_id": job, "note": said}
		}
		s.emitIn(ctx, m.TeamID, "model.accuracy_dropped", event)
		s.log.WarnContext(ctx, "model accuracy dropped", "model_id", m.ID, "week_accuracy", q.accuracy(), "trained_accuracy", m.Accuracy, "feedback", q.feedback)
	}
	return nil
}
