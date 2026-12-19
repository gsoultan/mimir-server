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

package cluster

import (
	"context"
	"errors"
	"slices"
	"testing"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// groupWorker joins p as a worker that trains table-mlp in groups.
func groupWorker(t *testing.T, p *Pool, name string) (send func(*mimirv1.LinkRequest), got <-chan *mimirv1.LinkResponse, hangUp func()) {
	t.Helper()
	stream, got := scriptedWorker(t, p, store.Worker{ID: name, Name: name}, &mimirv1.Hello{Architectures: []string{"table-mlp"}, GroupArchitectures: []string{"table-mlp"}, Trains: true, Capacity: 1})
	send = func(m *mimirv1.LinkRequest) {
		t.Helper()
		if err := stream.Send(m); err != nil {
			t.Error(err)
		}
	}
	return send, got, func() { stream.CloseRequest(); stream.CloseResponse() }
}

func next(t *testing.T, got <-chan *mimirv1.LinkResponse) *mimirv1.LinkResponse {
	t.Helper()
	select {
	case m := <-got:
		return m
	case <-time.After(10 * time.Second):
		t.Fatal("the pool sent nothing")
		return nil
	}
}

type groupRun struct {
	res     training.Result
	workers string
	ran     bool
	err     error
}

func trainGroup(p *Pool, t training.Task, most int) <-chan groupRun {
	return trainGroupOf(p, t, most, 0)
}

func trainGroupOf(p *Pool, t training.Task, most, least int) <-chan groupRun {
	out := make(chan groupRun, 1)
	go func() {
		var r groupRun
		r.res, r.workers, r.ran, r.err = p.TrainGroup(context.Background(), "job", most, least, t, nil)
		out <- r
	}()
	return out
}

// TestTrainGroup splits a run between two workers, averages what they
// share, keeps member 0's weights, and stops the run when a member goes.
func TestTrainGroup(t *testing.T) {
	p := testPool()
	task := training.Task{Arch: tableMLP(t), Settings: store.Settings{Epochs: 1, BatchSize: 8}}

	// One worker that trains in groups isn't a group.
	sendA, gotA, _ := groupWorker(t, p, "alpha")
	if r := <-trainGroup(p, task, 4); r.ran {
		t.Fatalf("one worker ran a group: %+v", r)
	}
	sendB, gotB, hangUpB := groupWorker(t, p, "beta")

	run := trainGroup(p, task, 4)
	ta, tb := next(t, gotA).GetTrain(), next(t, gotB).GetTrain()
	if ta.GetGroupRank() != 0 || tb.GetGroupRank() != 1 || ta.GetGroupSize() != 2 || tb.GetGroupSize() != 2 {
		t.Fatalf("tasks %v and %v", ta, tb)
	}
	// Member 0 starts the others from its weights: the mean weighs only its.
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_GroupShare{GroupShare: &mimirv1.GroupShare{TaskId: ta.TaskId, Round: 0, Values: []float32{1, 2}, Weight: 1}}})
	sendB(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_GroupShare{GroupShare: &mimirv1.GroupShare{TaskId: tb.TaskId, Round: 0, Values: []float32{5, 6}, Weight: 0}}})
	for _, got := range []<-chan *mimirv1.LinkResponse{gotA, gotB} {
		if m := next(t, got).GetGroupMean(); m.GetRound() != 0 || !slices.Equal(m.GetValues(), []float32{1, 2}) {
			t.Fatalf("round 0 mean = %v", m)
		}
	}
	sendB(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_GroupShare{GroupShare: &mimirv1.GroupShare{TaskId: tb.TaskId, Round: 1, Values: []float32{4, 0}, Weight: 1}}})
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_GroupShare{GroupShare: &mimirv1.GroupShare{TaskId: ta.TaskId, Round: 1, Values: []float32{2, 2}, Weight: 1}}})
	for _, got := range []<-chan *mimirv1.LinkResponse{gotA, gotB} {
		if m := next(t, got).GetGroupMean(); m.GetRound() != 1 || !slices.Equal(m.GetValues(), []float32{3, 1}) {
			t.Fatalf("round 1 mean = %v", m)
		}
	}
	sendB(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: tb.TaskId}}})
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: ta.TaskId, Weights: []byte("model")}}})
	r := <-run
	if r.err != nil || !r.ran || string(r.res.Weights) != "model" || r.workers != "alpha, beta" {
		t.Fatalf("TrainGroup = %+v", r)
	}

	// A member that goes stops the rest, and the run goes back in the queue.
	run = trainGroup(p, task, 4)
	ta, _ = next(t, gotA).GetTrain(), next(t, gotB).GetTrain()
	hangUpB()
	if m := next(t, gotA); m.GetCancel().GetTaskId() != ta.TaskId {
		t.Fatalf("alpha got %v, want its task cancelled", m)
	}
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: ta.TaskId, Cancelled: true}}})
	if r := <-run; !errors.Is(r.err, training.ErrWorkerLost) {
		t.Fatalf("TrainGroup after beta left = %+v", r)
	}
}

// A member that stops to keep its memory stops the rest, and the run goes
// back in the queue as one stopped for memory.
func TestTrainGroupLowMemory(t *testing.T) {
	p := testPool()
	task := training.Task{Arch: tableMLP(t), Settings: store.Settings{Epochs: 1, BatchSize: 8}}
	sendA, gotA, _ := groupWorker(t, p, "alpha")
	sendB, gotB, _ := groupWorker(t, p, "beta")
	run := trainGroup(p, task, 2)
	ta, tb := next(t, gotA).GetTrain(), next(t, gotB).GetTrain()
	sendB(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: tb.TaskId, LowMemory: true}}})
	if m := next(t, gotA); m.GetCancel().GetTaskId() != ta.TaskId {
		t.Fatalf("alpha got %v, want its task cancelled", m)
	}
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: ta.TaskId, Cancelled: true}}})
	if r := <-run; !errors.Is(r.err, training.ErrLowMemory) {
		t.Fatalf("TrainGroup after beta ran short = %+v", r)
	}
}

// A run someone asked to split waits for its workers rather than learning
// on one, takes every one connected when fewer are than it asked for, and
// learns on one only when a single worker could take it.
func TestTrainGroupAsked(t *testing.T) {
	p := testPool()
	task := training.Task{Arch: tableMLP(t), Settings: store.Settings{Epochs: 1, BatchSize: 8}}

	sendA, gotA, _ := groupWorker(t, p, "alpha")
	if r := <-trainGroupOf(p, task, 3, 3); r.ran || r.err != nil {
		t.Fatalf("with one worker connected, TrainGroup = %+v; want it left to one worker", r)
	}
	sendB, gotB, _ := groupWorker(t, p, "beta")
	sendC, gotC, _ := groupWorker(t, p, "gamma")

	// Two of the three are busy with another run: the asked-for run waits.
	run := trainGroupOf(p, task, 2, 2)
	ta, tb := next(t, gotA).GetTrain(), next(t, gotB).GetTrain()
	if r := <-trainGroupOf(p, task, 3, 3); r.ran || !errors.Is(r.err, training.ErrWaitForWorkers) {
		t.Fatalf("with one of three free, TrainGroup = %+v; want it to wait", r)
	}
	// One asked for two waits as well: only gamma is free.
	if r := <-trainGroupOf(p, task, 2, 2); r.ran || !errors.Is(r.err, training.ErrWaitForWorkers) {
		t.Fatalf("with one free, TrainGroup = %+v; want it to wait", r)
	}
	// Left to the server, the same run isn't split, and goes to one.
	if r := <-trainGroupOf(p, task, 3, 0); r.ran || r.err != nil {
		t.Fatalf("unasked, TrainGroup = %+v; want it left to one worker", r)
	}
	sendA(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: ta.TaskId, Weights: []byte("m")}}})
	sendB(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: tb.TaskId}}})
	if r := <-run; r.err != nil || !r.ran {
		t.Fatalf("first run = %+v", r)
	}

	// All three free: a run asking for eight takes all three.
	run = trainGroupOf(p, task, 8, 8)
	sends := []func(*mimirv1.LinkRequest){sendA, sendB, sendC}
	for i, got := range []<-chan *mimirv1.LinkResponse{gotA, gotB, gotC} {
		tk := next(t, got).GetTrain()
		if tk.GetGroupSize() != 3 {
			t.Fatalf("task %v, want a group of 3", tk)
		}
		sends[i](&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_TrainResult{TrainResult: &mimirv1.TrainResult{TaskId: tk.TaskId, Weights: []byte("m")}}})
	}
	if r := <-run; r.err != nil || !r.ran || r.workers != "alpha, beta, gamma" {
		t.Fatalf("run on three = %+v", r)
	}
}
