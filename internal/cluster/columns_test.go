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
	"reflect"
	"testing"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// TestColumnsKeepEverySetting sends a column with every field set to a
// worker and back. A text column's width was once left out, so a model
// taught on a worker from a table with text could not answer.
func TestColumnsKeepEverySetting(t *testing.T) {
	var c schema.Column
	v := reflect.ValueOf(&c).Elem()
	for i := range v.NumField() {
		switch f := v.Field(i); f.Kind() {
		case reflect.String:
			f.SetString("text")
		case reflect.Float64:
			f.SetFloat(float64(i) + 0.5)
		case reflect.Bool:
			f.SetBool(true)
		case reflect.Int:
			f.SetInt(int64(1000 + i))
		case reflect.Slice:
			f.Set(reflect.ValueOf([]string{"a", "b"}))
		default:
			t.Fatalf("set %s in this test", v.Type().Field(i).Name)
		}
	}
	got := ColumnsFromProto(ColumnsToProto([]schema.Column{c}))
	if !reflect.DeepEqual(got, []schema.Column{c}) {
		t.Fatalf("got %+v\nwant %+v", got[0], c)
	}
}
