// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial

package api

import (
	"math"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

// An old run's report gets the scores to judge it against from those it has.
func TestReportProtoFillsBases(t *testing.T) {
	near := func(a, b float64) bool { return math.Abs(a-b) < 1e-9 }
	n := reportProto(&store.Report{Kind: "number", RMSE: 3, R2: 0.75})
	if !near(n.BaseRmse, 6) {
		t.Errorf("base RMSE %v, want 6", n.BaseRmse)
	}
	c := reportProto(&store.Report{Kind: "class", Classes: []store.ClassScore{
		{Label: "stays", Recall: 1, Support: 3, AUC: 0.8},
		{Label: "leaves", Recall: 0, Support: 1, AUC: 0.8},
	}})
	if !near(c.BalancedAccuracy, 0.5) || !near(c.Auc, 0.8) {
		t.Errorf("balanced %v, AUC %v", c.BalancedAccuracy, c.Auc)
	}
	if want := -(0.75*math.Log(0.75) + 0.25*math.Log(0.25)); !near(c.BaseLogLoss, want) {
		t.Errorf("base log loss %v, want %v", c.BaseLogLoss, want)
	}
}
