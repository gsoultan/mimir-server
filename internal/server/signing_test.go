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


package server_test

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/sha256"
	"strings"
	"testing"

	"connectrpc.com/connect"
	mim "github.com/gsoultan/mimir-model"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/api"
)

// sign returns file signed with key.
func sign(t *testing.T, file []byte, key ed25519.PrivateKey) []byte {
	t.Helper()
	f, err := mim.Parse(file)
	if err != nil {
		t.Fatal(err)
	}
	w, err := mim.NewWriterFrom(f)
	if err != nil {
		t.Fatal(err)
	}
	if err := w.Sign(key, "Model team"); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if _, err := w.WriteTo(&buf); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// TestSignedModels uploads .mim files to a server that trusts one key:
// files that key signed are taken, and with signatures required, unsigned
// files, files signed by another key and files changed after signing are
// refused with a reason.
func TestSignedModels(t *testing.T) {
	ctx := context.Background()
	trusted, key, _ := ed25519.GenerateKey(nil)
	_, other, _ := ed25519.GenerateKey(nil)
	_, file := digits(t)
	good := sign(t, file, key)
	byOther := sign(t, file, other)
	changed := bytes.Clone(good)
	f, _ := mim.Parse(changed)
	changed[f.Preamble().DataOffset] ^= 0x40
	// Rewrite the weights' stored hash, as someone hiding the change would.
	wt, _ := f.Section(mim.SectionWeights)
	for i, s := range f.Sections() {
		if s.Kind == mim.SectionWeights {
			h := sha(changed[wt.Offset : wt.Offset+wt.Length])
			copy(changed[f.Preamble().IndexOffset+16+uint64(i)*64+32:], h)
		}
	}

	upload := func(c clients, name string, b []byte) error {
		_, err := c.models.CreateModel(ctx, connect.NewRequest(&mimirv1.CreateModelRequest{Name: name, Architecture: "mim", Weights: b}))
		return err
	}
	for _, required := range []bool{false, true} {
		srv := startServerWith(t, false, func(s *api.Service) {
			s.ModelSigning = api.ModelSigning{Keys: []ed25519.PublicKey{trusted}, Required: required}
		})
		c := owner(t, srv)
		if err := upload(c, "Signed", good); err != nil {
			t.Errorf("required=%v: a file signed by the trusted key: %v", required, err)
		}
		for _, bad := range []struct {
			name, want string
			b          []byte
		}{
			{"Other key", "doesn't trust", byOther},
			{"Changed", "changed after it was signed", changed},
		} {
			err := upload(c, bad.name, bad.b)
			if code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), bad.want) {
				t.Errorf("required=%v: %s: %v", required, bad.name, err)
			}
		}
		err := upload(c, "Unsigned", file)
		if required && (code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "isn't signed")) {
			t.Errorf("unsigned file with signatures required: %v", err)
		}
		if !required && err != nil {
			t.Errorf("unsigned file: %v", err)
		}
	}
}

func TestModelSigningNeedsKeys(t *testing.T) {
	if err := (api.ModelSigning{Required: true}).Validate(); err == nil {
		t.Error("requiring signatures with no trusted key was accepted")
	}
}

func sha(b []byte) []byte {
	h := sha256.Sum256(b)
	return h[:]
}
