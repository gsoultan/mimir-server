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

package forecast

import (
	"encoding/json"
	"os"
	"regexp"
	"slices"
	"testing"
)

func TestWordReasons(t *testing.T) {
	stopped := Part("stopped", "since", "40", "gap", "10")
	if got := stopped.Word("en"); got != "Stopped ordering: last order 40 days ago, usually every 10 days." {
		t.Fatalf("en = %q", got)
	}
	if got := stopped.Word("id-ID"); got == stopped.Word("en") || got == "" {
		t.Fatalf("id = %q", got)
	}
	// A language with no catalog falls back to English.
	if got := stopped.Word("fr"); got != stopped.Word("en") {
		t.Fatalf("fr = %q", got)
	}
	// The singular form is used when n is 1.
	if got := Part("season", "n", "1").Word("en"); got != "Season: last year they ordered once in these weeks." {
		t.Fatalf("season one = %q", got)
	}
	if got := Part("season", "n", "3").Word("en"); got != "Season: last year they ordered 3 times in these weeks." {
		t.Fatalf("season = %q", got)
	}
	// Lists and named phrases.
	most := ReasonPart{Code: "offer.most", Items: []ReasonPart{
		Part("offer.item", "product", "Oil", "n", "9", "total", "9"),
		Part("offer.item", "product", "Sugar", "n", "6", "total", "9"),
	}}.With("who", Part("who.kind_near", "group", "warung", "km", "30"))
	if got := most.Word("en"); got != "Most warung customers within 30 km buy these: Oil (9 of 9), Sugar (6 of 9)." {
		t.Fatalf("offer = %q", got)
	}
	if got := Word("en", []ReasonPart{Part("new"), Part("unknown.code"), Part("target")}); got != "No orders yet. Big likely order, toward this month's target." {
		t.Fatalf("sentences = %q", got)
	}
	if l := Languages(); l[0] != English || !slices.Contains(l, "id") {
		t.Fatalf("languages = %v", l)
	}
}

var placeholder = regexp.MustCompile(`\{[a-z_]+\}`)

// Every language words only codes English has, with the same
// placeholders, and the web app carries the same catalogs.
func TestReasonCatalogs(t *testing.T) {
	en := catalogs[English]
	for lang, c := range catalogs {
		for code, w := range c {
			base, ok := en[code]
			if !ok {
				t.Errorf("%s: %q is not in English", lang, code)
				continue
			}
			want, got := placeholder.FindAllString(base, -1), placeholder.FindAllString(w, -1)
			slices.Sort(want)
			slices.Sort(got)
			if !slices.Equal(slices.Compact(want), slices.Compact(got)) {
				t.Errorf("%s: %q has %v, English %v", lang, code, got, want)
			}
		}
		b, err := os.ReadFile("../../web/src/i18n/reasons/" + lang + ".json")
		if err != nil {
			t.Errorf("web copy of %s: %v", lang, err)
			continue
		}
		var web map[string]string
		if err := json.Unmarshal(b, &web); err != nil {
			t.Fatal(err)
		}
		if len(web) != len(c) {
			t.Errorf("web copy of %s has %d codes, the server %d", lang, len(web), len(c))
		}
		for k, v := range c {
			if web[k] != v {
				t.Errorf("web copy of %s: %q = %q, the server %q", lang, k, web[k], v)
			}
		}
	}
}
