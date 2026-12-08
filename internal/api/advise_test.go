// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial

package api

import (
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/training"
)

func TestSettle(t *testing.T) {
	p := arch.TableProfile{Rows: 5000, Inputs: 8, Labels: 2, Rare: 0.3}
	try := func(f string, v, half float64) training.QuickTry {
		return training.QuickTry{Family: f, Plain: v, Low: v - half, High: v + half}
	}
	clear := &training.QuickResult{Tries: []training.QuickTry{try("forest", 0.92, 0.01), try("boost", 0.88, 0.01), try("linear", 0.80, 0.01)}}
	if got := settle(arch.Recommend(p, arch.GoalBest), clear, arch.GoalBest); got[0].Family != "forest" || got[0].Reasons[0].Code != "test_best" {
		t.Errorf("a clear winner: %s %+v", got[0].Family, got[0].Reasons)
	}
	close := &training.QuickResult{Close: true, Tries: []training.QuickTry{try("forest", 0.905, 0.02), try("boost", 0.90, 0.02), try("linear", 0.80, 0.02)}}
	if got := settle(arch.Recommend(p, arch.GoalBest), close, arch.GoalBest); got[0].Family != "boost" || got[0].Reasons[0].Code != "test_close" {
		t.Errorf("too close to call: %s %+v", got[0].Family, got[0].Reasons)
	}
	small := &training.QuickResult{Tries: []training.QuickTry{try("boost", 0.92, 0.01), try("bayes", 0.91, 0.01), try("linear", 0.85, 0.01)}}
	if got := settle(arch.Recommend(p, arch.GoalSmall), small, arch.GoalSmall); got[0].Family != "bayes" {
		t.Errorf("small and fast within 2 points: %s", got[0].Family)
	}
	if got := settle(arch.Recommend(p, arch.GoalExplain), small, arch.GoalExplain); got[0].Family != "linear" || got[0].Reasons[0].Code != "test_cost" {
		t.Errorf("easy to explain: %s %+v", got[0].Family, got[0].Reasons)
	}
}
