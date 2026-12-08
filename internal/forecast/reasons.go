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
	"embed"
	"encoding/json"
	"path"
	"slices"
	"strings"
)

// A reason is kept as parts, each a code and the values its wording
// needs, so it can be worded in any language: the wording of each code
// lives in reasons/<language>.json, one file per language. The web app
// reads the same files (web/src/i18n/reasons), so a language is added in
// one place. A code a language has no wording for is worded in English.

// ReasonPart is one sentence or phrase of a reason: its code, the values
// its wording fills in, phrases it holds by name (such as who it compares
// with), and a list (such as products) worded one by one and joined.
type ReasonPart struct {
	Code   string                `json:"code"`
	Values map[string]string     `json:"values,omitempty"`
	Parts  map[string]ReasonPart `json:"parts,omitempty"`
	Items  []ReasonPart          `json:"items,omitempty"`
}

// Part makes a part from a code and pairs of names and values.
func Part(code string, kv ...string) ReasonPart {
	p := ReasonPart{Code: code}
	if len(kv) > 1 {
		p.Values = make(map[string]string, len(kv)/2)
		for i := 0; i+1 < len(kv); i += 2 {
			p.Values[kv[i]] = kv[i+1]
		}
	}
	return p
}

// With adds a named phrase to p.
func (p ReasonPart) With(name string, q ReasonPart) ReasonPart {
	parts := make(map[string]ReasonPart, len(p.Parts)+1)
	for k, v := range p.Parts {
		parts[k] = v
	}
	parts[name] = q
	p.Parts = parts
	return p
}

//go:embed reasons/*.json
var reasonFiles embed.FS

// English is the language every code has wording in.
const English = "en"

var catalogs = func() map[string]map[string]string {
	out := map[string]map[string]string{}
	entries, err := reasonFiles.ReadDir("reasons")
	if err != nil {
		panic(err)
	}
	for _, e := range entries {
		b, err := reasonFiles.ReadFile(path.Join("reasons", e.Name()))
		if err != nil {
			panic(err)
		}
		m := map[string]string{}
		if err := json.Unmarshal(b, &m); err != nil {
			panic("forecast: reasons/" + e.Name() + ": " + err.Error())
		}
		out[strings.TrimSuffix(e.Name(), ".json")] = m
	}
	return out
}()

// Languages lists the languages reasons can be worded in, English first.
func Languages() []string {
	out := make([]string, 0, len(catalogs))
	for l := range catalogs {
		if l != English {
			out = append(out, l)
		}
	}
	slices.Sort(out)
	return append([]string{English}, out...)
}

// Language is lang if reasons have wording in it, and English otherwise.
// It reads a code such as "id", "id-ID" or "ID".
func Language(lang string) string {
	lang = strings.ToLower(strings.TrimSpace(lang))
	if _, ok := catalogs[lang]; ok {
		return lang
	}
	if base, _, ok := strings.Cut(lang, "-"); ok {
		if _, ok := catalogs[base]; ok {
			return base
		}
	}
	return English
}

// wording finds the wording of code in lang: its singular form when one
// is asked for and there is one, then its usual form, then English's.
func wording(lang, code string, one bool) string {
	for _, l := range []string{lang, English} {
		c := catalogs[l]
		if one {
			if w, ok := c[code+".one"]; ok {
				return w
			}
		}
		if w, ok := c[code]; ok {
			return w
		}
	}
	return ""
}

// Word words one part in lang.
func (p ReasonPart) Word(lang string) string {
	lang = Language(lang)
	w := wording(lang, p.Code, p.Values["n"] == "1")
	if w == "" {
		return ""
	}
	var b strings.Builder
	for {
		i := strings.IndexByte(w, '{')
		if i < 0 {
			b.WriteString(w)
			break
		}
		j := strings.IndexByte(w[i:], '}')
		if j < 0 {
			b.WriteString(w)
			break
		}
		b.WriteString(w[:i])
		name := w[i+1 : i+j]
		switch {
		case name == "items":
			words := make([]string, 0, len(p.Items))
			for _, it := range p.Items {
				words = append(words, it.Word(lang))
			}
			b.WriteString(strings.Join(words, wording(lang, "list.sep", false)))
		default:
			if q, ok := p.Parts[name]; ok {
				b.WriteString(q.Word(lang))
			} else {
				b.WriteString(p.Values[name])
			}
		}
		w = w[i+j+1:]
	}
	return b.String()
}

// Word words parts in lang, as sentences one after another.
func Word(lang string, parts []ReasonPart) string {
	lang = Language(lang)
	words := make([]string, 0, len(parts))
	for _, p := range parts {
		if s := p.Word(lang); s != "" {
			words = append(words, s)
		}
	}
	return strings.Join(words, wording(lang, "sentence.sep", false))
}
