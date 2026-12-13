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
	"context"
	"strconv"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

func TestGetModelExample(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	modelID, _ := teachFromFile(t, own, "Sorter", blobs(60))
	example := func(c clients) (*mimirv1.GetModelExampleResponse, error) {
		r, err := c.models.GetModelExample(ctx, connect.NewRequest(&mimirv1.GetModelExampleRequest{ModelId: modelID}))
		if err != nil {
			return nil, err
		}
		return r.Msg, nil
	}

	// Each example is a real row: its numbers, and the answer it had.
	// They aren't all the same row.
	seen := map[string]bool{}
	for range 10 {
		ex, err := example(own)
		if err != nil {
			t.Fatal(err)
		}
		f := ex.GetFields()
		if len(f) != 2 || (ex.GetAnswer() != "apple" && ex.GetAnswer() != "pear") {
			t.Fatalf("example = %v", ex)
		}
		if _, err := strconv.ParseFloat(f["width"], 64); err != nil {
			t.Fatalf("width = %q", f["width"])
		}
		seen[f["width"]] = true
	}
	if len(seen) < 2 {
		t.Errorf("10 examples were all the same row: %v", seen)
	}

	// Someone who may only use the model can't read its examples.
	if _, err := own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}})); err != nil {
		t.Fatal(err)
	}
	if _, err := example(signIn(t, srv, "v@example.com")); code(err) != connect.CodePermissionDenied {
		t.Errorf("viewer: %v", err)
	}

	// A model that doesn't exist is missing.
	if _, err := own.models.GetModelExample(ctx, connect.NewRequest(&mimirv1.GetModelExampleRequest{ModelId: "nope"})); code(err) != connect.CodeNotFound {
		t.Errorf("missing model: %v", err)
	}
}
