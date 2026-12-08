// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial

package training

import (
	"context"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestQuickTest(t *testing.T) {
	ctx := context.Background()
	csv := dropColumn(learnedTable(3000, false), "amount")
	src := Source{Kind: store.DatasetTable, CSV: csv, Target: "label"}
	p, err := ProfileOf(src, false)
	if err != nil {
		t.Fatal(err)
	}
	if p.Rows != 3000 || p.Inputs != 3 || p.Labels != 2 || p.Rare <= 0 || p.Rare > 0.5 {
		t.Fatalf("profile %+v", p)
	}
	r, err := QuickTest(ctx, src, false)
	if err != nil {
		t.Fatal(err)
	}
	if r.Of != 3000 || r.Rows > quickRows+quickEach || len(r.Tries) != 6 || r.Baseline <= 0 {
		t.Fatalf("result %+v", r)
	}
	for i, q := range r.Tries {
		if q.Failed || q.Arch == "" || q.Low > q.Plain || q.High < q.Plain {
			t.Errorf("try %+v", q)
		}
		if i > 0 && q.Plain > r.Tries[i-1].Plain {
			t.Errorf("tries out of order: %+v", r.Tries)
		}
	}
	if r.Tries[0].Plain < 0.85 {
		t.Errorf("the best scored %v on an easy table", r.Tries[0].Plain)
	}

	n, err := QuickTest(ctx, Source{Kind: store.DatasetTable, CSV: dropColumn(learnedTable(1500, false), "label"), Target: "amount"}, true)
	if err != nil {
		t.Fatal(err)
	}
	if !n.Number || len(n.Tries) != 5 || n.Tries[0].Plain < 0.5 {
		t.Errorf("number result %+v", n)
	}
}
