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
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestUserTemplates makes templates of a team's own, shared and private,
// teaches from one, and drafts one from a model.
func TestUserTemplates(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	tpls := mimirv1connect.NewTemplateServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	in := &mimirv1.TemplateInput{
		Name: "Late delivery", Question: "Will this delivery arrive late?", Kind: "yes_no",
		RowMeans: "One delivery", Source: "The delivery app", RowsMin: 50, Tips: []string{" Leave out cancelled ones. ", ""},
		Columns: []*mimirv1.TemplateColumn{
			{Name: "distance_km", Kind: "number", Meaning: "How far it goes", Examples: []string{"42"}},
			{Name: "courier", Kind: "category", Examples: []string{"JNE"}},
			{Name: "was_late", Kind: "text", Meaning: "Did it arrive late?", Optional: true},
		},
	}
	cr, err := tpls.CreateTemplate(ctx, connect.NewRequest(&mimirv1.CreateTemplateRequest{Template: in}))
	if err != nil {
		t.Fatal(err)
	}
	tm := cr.Msg.GetTemplate()
	ans := tm.GetColumns()[2]
	if !tm.GetTeam() || !tm.GetMine() || !tm.GetCanEdit() || tm.GetMadeBy() != "Owner" || tm.GetCategory() != "team" ||
		ans.GetKind() != "yesno" || ans.GetOptional() || tm.GetRowsGood() != 250 || len(tm.GetTips()) != 1 || tm.GetPredicts() != "Did it arrive late?" {
		t.Fatalf("created %v", tm)
	}
	if _, err := tpls.CreateTemplate(ctx, connect.NewRequest(&mimirv1.CreateTemplateRequest{Template: in})); code(err) != connect.CodeAlreadyExists {
		t.Fatalf("same name again: %v", err)
	}
	bad := &mimirv1.TemplateInput{Name: "Bad", Question: "?", Kind: "yes_no", Columns: []*mimirv1.TemplateColumn{{Name: "A b", Kind: "number"}, {Name: "a_b"}}}
	if _, err := tpls.CreateTemplate(ctx, connect.NewRequest(&mimirv1.CreateTemplateRequest{Template: bad})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("two columns alike: %v", err)
	}
	ls, err := tpls.ListTemplates(ctx, connect.NewRequest(&mimirv1.ListTemplatesRequest{}))
	if err != nil || len(ls.Msg.GetTemplates()) != 101 || ls.Msg.GetTemplates()[0].GetId() != tm.GetId() {
		t.Fatalf("ListTemplates = %d, %v", len(ls.Msg.GetTemplates()), err)
	}
	if _, err := tpls.GetTemplateExample(ctx, connect.NewRequest(&mimirv1.GetTemplateExampleRequest{TemplateId: tm.GetId()})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("example of a team template: %v", err)
	}
	if _, err := tpls.UpdateTemplate(ctx, connect.NewRequest(&mimirv1.UpdateTemplateRequest{Id: "energy-use", Template: in})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("change a built-in template: %v", err)
	}

	// Data checked against it matches the columns and finds the answer.
	csv := "Distance KM,courier,was_late\n" + strings.Repeat("10,JNE,no\n90,SiCepat,yes\n", 30)
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Deliveries", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(csv), TemplateId: tm.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if ck := ds.Msg.GetCheck(); ck.GetAnswerColumn() != "was_late" || ck.GetColumns()[0].GetFound() != "Distance KM" {
		t.Fatalf("check %v", ck)
	}

	// An editor makes a private one the owner doesn't see, and can't
	// change the owner's.
	if _, err := own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{
		Email: "ed@example.com", Name: "Dana", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_EDITOR},
	})); err != nil {
		t.Fatal(err)
	}
	ed := signIn(t, srv, "ed@example.com")
	etpls := mimirv1connect.NewTemplateServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(ed.jar))
	in.Name, in.Private = "Dana's", true
	if _, err := etpls.CreateTemplate(ctx, connect.NewRequest(&mimirv1.CreateTemplateRequest{Template: in})); err != nil {
		t.Fatal(err)
	}
	if ls, _ := tpls.ListTemplates(ctx, connect.NewRequest(&mimirv1.ListTemplatesRequest{})); len(ls.Msg.GetTemplates()) != 101 {
		t.Fatalf("owner sees %d templates, want 101", len(ls.Msg.GetTemplates()))
	}
	els, _ := etpls.ListTemplates(ctx, connect.NewRequest(&mimirv1.ListTemplatesRequest{}))
	if len(els.Msg.GetTemplates()) != 102 || els.Msg.GetTemplates()[1].GetCanEdit() || els.Msg.GetTemplates()[1].GetMadeBy() != "Owner" {
		t.Fatalf("editor list %d", len(els.Msg.GetTemplates()))
	}
	if _, err := etpls.DeleteTemplate(ctx, connect.NewRequest(&mimirv1.DeleteTemplateRequest{Id: tm.GetId()})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("editor deletes the owner's: %v", err)
	}

	// A model taught from a table drafts a template of its columns.
	eds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Energy", TemplateId: "energy-use", Example: true}))
	if err != nil {
		t.Fatal(err)
	}
	m := teach(t, own, eds.Msg.GetDataset().GetId(), "number-mlp", 1)
	dr, err := tpls.DraftTemplate(ctx, connect.NewRequest(&mimirv1.DraftTemplateRequest{ModelId: m.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if d := dr.Msg.GetTemplate(); d.GetKind() != "number" || len(d.GetColumns()) != 11 || d.GetColumns()[10].GetName() != "kwh" || d.GetRowsMin() != 2000 {
		t.Fatalf("draft %v", d)
	}

	if _, err := tpls.DeleteTemplate(ctx, connect.NewRequest(&mimirv1.DeleteTemplateRequest{Id: tm.GetId()})); err != nil {
		t.Fatal(err)
	}
	if _, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Again", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(csv), TemplateId: tm.GetId()})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("deleted template: %v", err)
	}
}
