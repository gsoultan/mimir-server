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

package runtime

import (
	"errors"
	"strings"
	"testing"
)

const customerSchema = `{
  "type": "object",
  "properties": {
    "name": {"type": "string"},
    "age": {"type": "integer"},
    "score": {"type": "number"},
    "vip": {"type": "boolean"},
    "plan": {"enum": ["basic", "pro", 3]},
    "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 2},
    "note": {"type": ["string", "null"]},
    "address": {"$ref": "#/$defs/address"},
    "either": {"anyOf": [{"type": "string"}, {"type": "object", "properties": {"x": {"type": "number"}}, "required": ["x"], "additionalProperties": false}]}
  },
  "required": ["name", "age"],
  "additionalProperties": false,
  "$defs": {"address": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"], "additionalProperties": false}}
}`

func TestJSONShape(t *testing.T) {
	sh, err := NewJSONShape([]byte(customerSchema))
	if err != nil {
		t.Fatal(err)
	}
	good := []string{
		`{"name":"Ani","age":31}`,
		`{ "age": -4, "name": "B\"oé" }`,
		"{\n  \"name\": \"x\",\n  \"age\": 0,\n  \"score\": 1.5e-3,\n  \"vip\": false,\n  \"plan\": \"pro\",\n  \"tags\": [\"a\", \"b\"],\n  \"note\": null\n}",
		`{"name":"x","age":1,"plan":3,"tags":[],"note":"n","address":{"city":"Surabaya"}}`,
		`{"name":"x","age":1,"either":"s"}`,
		`{"name":"x","age":1,"either":{"x":2}}`,
	}
	for _, g := range good {
		st := sh.start()
		if !st.feed([]byte(g)) || !st.complete() {
			t.Errorf("refused %s", g)
		}
	}
	bad := []string{
		`{"name":"Ani"}`,                       // age is required
		`{"name":"Ani","age":3.5}`,             // age is an integer
		`{"name":"Ani","age":1,"other":1}`,     // no other properties
		`{"name":"Ani","age":1,"name":"B"}`,    // a property twice
		`{"name":"Ani","age":1,"plan":"gold"}`, // not in the enum
		`{"name":"Ani","age":1,"tags":["a","b","c"]}`,
		`{"name":"Ani","age":1,"vip":"yes"}`,
		`{"name":"Ani","age":01}`,
		`{"name":"Ani","age":1,}`,
		`{"name":"Ani","age":1,"address":{}}`,
		`{"name":"Ani","age":1,"either":{"x":2,"y":1}}`,
		`{"name":"Ani","age":1} extra`,
		`Sure! {"name":"Ani","age":1}`,
		`{"name":"Ani` + "\n" + `","age":1}`,
		`{"name":"x","age":1` + "                                                     }",
	}
	for _, b := range bad {
		st := sh.start()
		if st.feed([]byte(b)) && st.complete() {
			t.Errorf("took %s", b)
		}
	}
	// Any object, as json_object asks for.
	for _, g := range []string{`{}`, `{"a":[1,{"b":null}],"c":true}`} {
		st := AnyJSONObject.start()
		if !st.feed([]byte(g)) || !st.complete() {
			t.Errorf("any object refused %s", g)
		}
	}
	for _, b := range []string{`[]`, `"x"`, `{"a":}`} {
		st := AnyJSONObject.start()
		if st.feed([]byte(b)) && st.complete() {
			t.Errorf("any object took %s", b)
		}
	}
	// A partial answer is allowed but not complete.
	st := sh.start()
	if !st.feed([]byte(`{"na`)) || st.complete() {
		t.Error("a partial key")
	}
}

func TestJSONShapeMaxLength(t *testing.T) {
	sh, err := NewJSONShape([]byte(`{"type":"object","properties":{"city":{"type":"string","maxLength":4}},"additionalProperties":{"type":"string"}}`))
	if err != nil {
		t.Fatal(err)
	}
	for _, g := range []string{`{"city":"Bali"}`, `{"city":"é\nüx"}`, `{"city":"Abcd"}`, `{"city":""}`} {
		if st := sh.start(); !st.feed([]byte(g)) || !st.complete() {
			t.Errorf("refused %s", g)
		}
	}
	long := `{"` + strings.Repeat("k", maxKey+1) + `":"v"}`
	for _, b := range []string{`{"city":"Jakarta"}`, `{"city":"Abcde"}`, long} {
		if st := sh.start(); st.feed([]byte(b)) && st.complete() {
			t.Errorf("took %s", b)
		}
	}
}

func TestJSONShapeRefuses(t *testing.T) {
	for _, s := range []string{
		`[]`,
		`{"type":"string"}`,
		`{"type":"object","properties":{"a":{"anyOf":[{"type":"string"},{"enum":["x"]}]}}}`,
		`{"type":"object","properties":{"a":{"$ref":"https://example.com/s.json"}}}`,
		`{"type":"object","required":["b"],"properties":{"a":{}}}`,
	} {
		if _, err := NewJSONShape([]byte(s)); !errors.Is(err, ErrBadInput) {
			t.Errorf("%s: %v", s, err)
		}
	}
}
