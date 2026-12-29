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

package arch

import (
	"fmt"
	"math"
	"strings"
	"testing"
)

// TestQuarterForecastSane: forecasts by quarter, with a season of 4,
// stay near the values taught, for short and long histories.
func TestQuarterForecastSane(t *testing.T) {
	for _, years := range []int{3, 4, 6, 10} {
		var b strings.Builder
		for y := 0; y < years; y++ {
			for q := range 4 {
				for k, who := range []string{"andi", "budi", "citra"} {
					v := 1000 + 200*q + 50*y + 100*k + (y*7+q*3+k)%5*10
					fmt.Fprintf(&b, "%d-%02d-01,%s,%d\n", 2015+y, q*3+1, who, v)
				}
			}
		}
		c := Cells{Header: []string{"quarter", "salesman", "sales"}, Target: "sales"}
		for _, l := range strings.Split(strings.TrimSpace(b.String()), "\n") {
			c.Rows = append(c.Rows, strings.Split(l, ","))
		}
		l, err := forecaster.Cells(t.Context(), c, nil)
		if err != nil {
			t.Fatal(years, err)
		}
		vals, err := l.Module.(*Ahead).Table.Value().Data[float32](t.Context())
		if err != nil {
			t.Fatal(err)
		}
		hi := float32(0)
		for _, v := range vals {
			hi = max(hi, float32(math.Abs(float64(v))))
		}
		t.Logf("%d years: first %v, largest %v", years, vals[:8], hi)
		if hi > 10000 {
			t.Errorf("%d years: a forecast of %v", years, hi)
		}
	}
}
