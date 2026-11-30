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

package training

import (
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

// journeys writes a year of made-up customer months. Each month a
// customer got a discount, a call or nothing, at random. A discount
// sells a little more that month but leaves them less happy; a call
// costs a little but makes them happier; a happier customer spends more
// every month after, and an unhappy one who gets unhappier leaves. Only
// looking ahead sees that the call pays.
func journeys(customers int, seed uint64) string {
	var csv strings.Builder
	csv.WriteString("customer,month,mood,orders_last_month,action,revenue,left\n")
	r := rand.New(rand.NewPCG(seed, 1))
	moods := []string{"", "unhappy", "ok", "happy"}
	actions := []string{"discount", "call", "nothing"}
	for c := range customers {
		mood, orders := 1+r.IntN(3), 1+r.IntN(4)
		for month := 1; month <= 12; month++ {
			a := actions[r.IntN(3)]
			revenue := 10.0 * float64(mood)
			next := mood
			switch a {
			case "discount":
				revenue += 6
				if r.Float64() < 0.7 {
					next--
				}
			case "call":
				revenue -= 3
				if r.Float64() < 0.7 {
					next++
				}
			default:
				if r.Float64() < 0.2 {
					next--
				}
			}
			next = min(next, 3)
			left := "no"
			if next <= 0 {
				left = "yes"
			}
			fmt.Fprintf(&csv, "c-%d,%d,%s,%d,%s,%.1f,%s\n", c, month, moods[mood], orders, a, revenue+r.NormFloat64(), left)
			if left == "yes" {
				break
			}
			mood, orders = next, max(0, orders+r.IntN(3)-1)
		}
	}
	return csv.String()
}

func TestPlanAhead(t *testing.T) {
	csv := journeys(500, 3)
	res, ask := fitCells(t, "plan-ahead", "action", csv)
	names := make([]string, len(res.Columns))
	for i, c := range res.Columns {
		names[i] = c.Name
	}
	// The customer, month and leaving aren't part of the situation, nor
	// what each month brought.
	if strings.Join(names, ",") != "mood,orders_last_month" || len(res.Spec.Labels) != 3 {
		t.Fatalf("columns %v, actions %v", names, res.Spec.Labels)
	}
	for _, mood := range []string{"unhappy", "ok"} {
		out := ask(map[string]string{"mood": mood, "orders_last_month": "2"})
		if got := res.Spec.Labels[argmax(out)]; got != "call" {
			t.Errorf("%s: best next step %q (values %v for %v), want call", mood, got, out, res.Spec.Labels)
		}
	}
	// One step ahead, the discount wins: what Pick the best action says.
	best, askBest := fitCells(t, "best-action", "action", csv)
	if got := best.Spec.Labels[argmax(askBest(map[string]string{"mood": "ok", "orders_last_month": "2", "customer": "c-1", "month": "3", "left": "no"}))]; got != "discount" {
		t.Errorf("one step ahead picks %q, want discount", got)
	}
	r := res.Report
	if r == nil || r.Kind != "plan" {
		t.Fatalf("report %+v", r)
	}
	t.Logf("report: journeys %d, logged %.1f, plan %.1f (%.1f to %.1f), effective %.1f, agrees %.2f, steps %.1f",
		r.Examples, r.PlanLogged, r.PlanValue, r.PlanLow, r.PlanHigh, r.PlanEffective, r.PlanAgrees, r.PlanSteps)
	if r.Examples != 100 || r.PlanValue <= r.PlanLogged || r.PlanLow > r.PlanValue || r.PlanHigh < r.PlanValue || r.PlanEffective <= 0 || r.PlanSteps <= 1 {
		t.Errorf("report %+v", r)
	}
}

func TestPlanAheadRefuses(t *testing.T) {
	ctx := context.Background()
	a := mustArch(t, "plan-ahead")
	fit := func(csv string) error {
		_, err := Fit(ctx, Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: []byte(csv), Target: "action"}, Settings: store.Settings{Epochs: 1}}, nil)
		return err
	}
	var one, noWho, noReward, oneAction strings.Builder
	one.WriteString("customer,action,revenue\n")
	noWho.WriteString("mood,action,revenue\n")
	noReward.WriteString("customer,mood,action\n")
	oneAction.WriteString("customer,month,action,revenue\n")
	for i := range 300 {
		fmt.Fprintf(&one, "c-%d,%s,%d\n", i, []string{"a", "b"}[i%2], i%7)
		fmt.Fprintf(&noWho, "%d,%s,%d\n", i%3, []string{"a", "b"}[i%2], i%7)
		fmt.Fprintf(&noReward, "c-%d,%s,%s\n", i%30, []string{"x", "y"}[i%2], []string{"a", "b"}[i%2])
		fmt.Fprintf(&oneAction, "c-%d,%d,a,%d\n", i%30, i/30, i%7)
	}
	for name, tc := range map[string]struct{ csv, says string }{
		"one step each":    {one.String(), "Pick the best action"},
		"no journey":       {noWho.String(), "whose journey"},
		"no reward":        {noReward.String(), "what each step brought"},
		"one action":       {oneAction.String(), "only one action"},
		"too few":          {"customer,month,action,revenue\nc-1,1,a,1\nc-1,2,b,2\n", "at least"},
		"too few journeys": {journeysOf(10, 12), "at least 20"},
	} {
		err := fit(tc.csv)
		if !errors.Is(err, ErrBadTable) || !strings.Contains(err.Error(), tc.says) {
			t.Errorf("%s: %v, want it to say %q", name, err, tc.says)
		}
	}
}

// journeysOf writes n customers of steps months each.
func journeysOf(n, steps int) string {
	var csv strings.Builder
	csv.WriteString("customer,month,action,revenue\n")
	for c := range n {
		for m := range steps {
			fmt.Fprintf(&csv, "c-%d,%d,%s,%d\n", c, m, []string{"a", "b"}[(c+m)%2], (c*m)%5)
		}
	}
	return csv.String()
}
