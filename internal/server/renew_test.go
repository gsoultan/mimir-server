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
	"encoding/json"
	"io"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/webhook"
)

// teachFromFile uploads csv as a table and teaches a model from it,
// returning the model's and the dataset's ids.
func teachFromFile(t *testing.T, c clients, name, csv string) (string, string) {
	t.Helper()
	ctx := context.Background()
	ds, err := c.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: name + " file", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(csv), Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	job, err := c.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: name, Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 6, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	j, _ := c.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: job.Msg.GetJob().GetId()}))
	if j.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("first run %v", j.Msg.GetJob())
	}
	return j.Msg.GetJob().GetModelId(), ds.Msg.GetDataset().GetId()
}

// fruitRows is blobs without its header, from row from on.
func fruitRows(n, from int) string {
	lines := strings.Split(strings.TrimSpace(blobs(from+n)), "\n")[1+from:]
	return strings.Join(lines, "\n") + "\n"
}

func TestRenewExamplesFromAFile(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	first := blobs(200)
	modelID, datasetID := teachFromFile(t, own, "Sorter", first)
	renew := func(file string, use mimirv1.FileUse, check bool) (*mimirv1.RenewExamplesResponse, error) {
		r, err := own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: modelID, File: []byte(file), FileName: "fruit-new.csv", Use: use, CheckOnly: check}))
		if err != nil {
			return nil, err
		}
		return r.Msg, nil
	}

	// A model taught from a file can be renewed; its one file so far is
	// the first run's.
	ls, err := own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID}))
	if err != nil || !ls.Msg.GetRenewable() || ls.Msg.GetSource() != "upload" || len(ls.Msg.GetFiles()) != 1 || ls.Msg.GetFiles()[0].GetRows() != 200 || !ls.Msg.GetFiles()[0].GetLive() {
		t.Fatalf("ListExampleFiles = %v, %v", ls, err)
	}

	// Files that can't be learned from are refused with a reason, and
	// nothing changes.
	refused := []struct {
		name, file string
		use        mimirv1.FileUse
		code       connect.Code
		says       string
	}{
		{"empty", "", 0, connect.CodeInvalidArgument, "empty"},
		{"zip", "PK\x03\x04rest of a zip", 0, connect.CodeInvalidArgument, "ZIP"},
		{"pdf", "%PDF-1.7 ...", 0, connect.CodeInvalidArgument, "PDF"},
		{"binary", "a,b\x00\x01\x02", 0, connect.CodeInvalidArgument, "isn't text"},
		{"no answer column", "width,height,sort\n1,1,apple\n", 0, connect.CodeInvalidArgument, `no "kind" column`},
		{"header only", "width,height,kind\n", 0, connect.CodeInvalidArgument, "no rows"},
		{"too few rows", "width,height,kind\n1,1,apple\n-1,-1,pear\n", 0, connect.CodeInvalidArgument, "at least"},
		{"same file", first, 0, connect.CodeFailedPrecondition, "same file"},
		{"same rows, other order", "width,height,kind\n" + reverse(fruitRows(200, 0)), mimirv1.FileUse_FILE_USE_REPLACE, connect.CodeFailedPrecondition, "same file"},
		{"add, other columns", "width,height,colour,kind\n" + coloured(fruitRows(20, 200)), mimirv1.FileUse_FILE_USE_ADD, connect.CodeInvalidArgument, "same columns"},
		{"add, nothing new", "width,height,kind\n" + fruitRows(30, 0), mimirv1.FileUse_FILE_USE_ADD, connect.CodeFailedPrecondition, "already in the examples"},
		{"bad use", first, 7, connect.CodeInvalidArgument, "replace"},
	}
	for _, c := range refused {
		for _, check := range []bool{true, false} {
			if _, err := renew(c.file, c.use, check); code(err) != c.code || !strings.Contains(err.Error(), c.says) {
				t.Errorf("%s (check only %v): %v", c.name, check, err)
			}
		}
	}
	if ls, _ := own.training.ListJobs(ctx, connect.NewRequest(&mimirv1.ListJobsRequest{})); len(ls.Msg.GetJobs()) != 1 {
		t.Fatalf("refused files queued passes: %d jobs", len(ls.Msg.GetJobs()))
	}

	// Checking says what changed and suggests a use, storing nothing.
	more := "width,height,kind\n" + fruitRows(260, 0) // the 200 rows and 60 more
	r, err := renew(more, 0, true)
	if err != nil {
		t.Fatal(err)
	}
	c := r.GetCheck()
	if c.GetRows() != 260 || c.GetPreviousRows() != 200 || c.GetOverlapRows() != 200 || c.GetSuggested() != mimirv1.FileUse_FILE_USE_REPLACE ||
		c.GetUse() != mimirv1.FileUse_FILE_USE_REPLACE || c.GetLearnRows() != 260 || !c.GetCanAdd() || c.GetRelearns() || c.GetFewerRows() || r.GetJob() != nil || c.GetDataCheck() == nil {
		t.Fatalf("check of a fuller file %v", r)
	}
	newOnly := "width,height,kind\n" + fruitRows(40, 200)
	if r, err := renew(newOnly, 0, true); err != nil || r.GetCheck().GetSuggested() != mimirv1.FileUse_FILE_USE_ADD || r.GetCheck().GetOverlapRows() != 0 || r.GetCheck().GetLearnRows() != 240 {
		t.Fatalf("check of the newest rows only = %v, %v", r, err)
	}
	if r, err := renew(newOnly, mimirv1.FileUse_FILE_USE_REPLACE, true); err != nil || !r.GetCheck().GetFewerRows() || r.GetCheck().GetLearnRows() != 40 {
		t.Fatalf("replacing with far fewer rows = %v, %v", r, err)
	}
	changed := "width,height,colour,kind\n" + coloured(fruitRows(100, 0)) + "1,1,red,plum\n" + "1.1,1,red,plum\n"
	if r, err := renew(changed, 0, true); err != nil || !slices.Equal(r.GetCheck().GetAddedColumns(), []string{"colour"}) || !slices.Equal(r.GetCheck().GetNewAnswers(), []string{"plum"}) || !r.GetCheck().GetRelearns() || r.GetCheck().GetCanAdd() {
		t.Fatalf("check of changed columns and answers = %v, %v", r, err)
	}
	if d, _ := own.datasets.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: datasetID})); d.Msg.GetDataset().GetRows() != 200 {
		t.Fatalf("a check changed the rows: %d", d.Msg.GetDataset().GetRows())
	}

	// Replacing: a pass continues from the same model and makes version 2.
	r, err = renew(more, mimirv1.FileUse_FILE_USE_REPLACE, false)
	if err != nil {
		t.Fatal(err)
	}
	j := r.GetJob()
	if j.GetBaseModelId() != modelID || j.GetStatus() != mimirv1.JobStatus_JOB_STATUS_QUEUED || j.GetFile().GetFileName() != "fruit-new.csv" || j.GetFile().GetRows() != 260 || r.GetOwnCopy() || r.GetReplacedWaiting() {
		t.Fatalf("renewed %v", r)
	}
	runner.Tick(ctx)
	got, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.GetId()}))
	if g := got.Msg.GetJob(); g.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || g.GetModelId() != modelID || g.GetFile().GetFileName() != "fruit-new.csv" ||
		!strings.Contains(g.GetNote(), "fruit-new.csv") || !strings.Contains(g.GetNote(), "kept aside") {
		t.Fatalf("renewed pass %v", g)
	}
	if ms, _ := own.models.ListModels(ctx, connect.NewRequest(&mimirv1.ListModelsRequest{})); len(ms.Msg.GetModels()) != 1 {
		t.Fatalf("renewing made another model: %d", len(ms.Msg.GetModels()))
	}
	ls, _ = own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID}))
	if fs := ls.Msg.GetFiles(); len(fs) != 2 || fs[0].GetFileName() != "fruit-new.csv" || fs[0].GetVersionNumber() != 2 || fs[0].GetUse() != mimirv1.FileUse_FILE_USE_REPLACE || fs[1].GetVersionNumber() != 1 || fs[1].GetRows() != 200 {
		t.Fatalf("files after replacing %v", fs)
	}

	// Adding: the newest rows join the examples; rows already there are
	// left out once.
	week := "width,height,kind\n" + fruitRows(20, 260) + fruitRows(5, 0)
	r, err = renew(week, mimirv1.FileUse_FILE_USE_ADD, false)
	if err != nil {
		t.Fatal(err)
	}
	if c := r.GetCheck(); c.GetLearnRows() != 280 || c.GetDuplicates() != 5 || r.GetJob().GetFile().GetAddedRows() != 20 {
		t.Fatalf("added %v", r)
	}
	// A second file before that pass starts takes its place: only the
	// newest waits.
	week2 := "width,height,kind\n" + fruitRows(20, 280)
	r2, err := renew(week2, mimirv1.FileUse_FILE_USE_ADD, false)
	if err != nil || !r2.GetReplacedWaiting() || r2.GetCheck().GetLearnRows() != 300 {
		t.Fatalf("second file = %v, %v", r2, err)
	}
	waited, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: r.GetJob().GetId()}))
	if waited.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_CANCELLED || !strings.Contains(waited.Msg.GetJob().GetNote(), "newer file") {
		t.Fatalf("pass that waited %v", waited.Msg.GetJob())
	}
	runner.Tick(ctx)
	if d, _ := own.datasets.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: datasetID})); d.Msg.GetDataset().GetRows() != 300 {
		t.Fatalf("rows after adding twice: %d", d.Msg.GetDataset().GetRows())
	}

	// The same weekly file sent again is refused, even though the examples
	// now hold more than it, and even when asked to replace.
	for _, use := range []mimirv1.FileUse{mimirv1.FileUse_FILE_USE_UNSPECIFIED, mimirv1.FileUse_FILE_USE_REPLACE} {
		if _, err := renew(week2, use, true); code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "same file") {
			t.Fatalf("same added file again (%v): %v", use, err)
		}
	}

	// Uploaded examples don't keep learning on a schedule.
	if _, err := own.training.SetRepeat(ctx, connect.NewRequest(&mimirv1.SetRepeatRequest{Id: j.GetId(), RepeatSeconds: 86400})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "newer one") {
		t.Fatalf("schedule on an upload: %v", err)
	}
	if _, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Again", Architecture: "table-mlp", DatasetId: datasetID, RepeatSeconds: 86400})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("new run with a schedule on an upload: %v", err)
	}

	// People who can only look can't renew.
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}}))
	v := signIn(t, srv, "v@example.com")
	if _, err := v.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: modelID, File: []byte(more)})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("viewer renew: %v", err)
	}
	if ls, err := v.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID})); err != nil || len(ls.Msg.GetFiles()) != 4 {
		t.Fatalf("viewer list = %v, %v", ls, err)
	}
}

// coloured adds a colour column before each fruit row's kind.
func coloured(rows string) string {
	return strings.ReplaceAll(strings.ReplaceAll(rows, ",apple", ",red,apple"), ",pear", ",green,pear")
}

func reverse(rows string) string {
	lines := strings.Split(strings.TrimSpace(rows), "\n")
	slices.Reverse(lines)
	return strings.Join(lines, "\n") + "\n"
}

// Examples another model learned from too are copied, not changed.
func TestRenewSharedExamples(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	a, datasetID := teachFromFile(t, own, "A", blobs(200))
	job, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "B", Architecture: "table-mlp", DatasetId: datasetID, Settings: &mimirv1.TrainingSettings{Epochs: 2}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	r, err := own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: a, File: []byte(blobs(240)), Use: mimirv1.FileUse_FILE_USE_REPLACE}))
	if err != nil || !r.Msg.GetOwnCopy() || r.Msg.GetJob().GetDatasetId() == datasetID {
		t.Fatalf("renew shared = %v, %v", r, err)
	}
	if d, _ := own.datasets.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: datasetID})); d.Msg.GetDataset().GetRows() != 200 {
		t.Fatalf("shared rows changed: %d", d.Msg.GetDataset().GetRows())
	}
	runner.Tick(ctx)
	// The next file follows the copy, not the shared examples.
	r, err = own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: a, File: []byte(blobs(240)), CheckOnly: true}))
	if code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "same file") {
		t.Fatalf("same file after a copy = %v, %v (job %s)", r, err, job.Msg.GetJob().GetId())
	}
}

// Models not taught from an uploaded file say why they can't be renewed.
func TestRenewNotFromAFile(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	m := createModel(t, own, "Digits", "mnist-mlp")
	ls, err := own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: m.GetId()}))
	if err != nil || ls.Msg.GetRenewable() || !strings.Contains(ls.Msg.GetReason(), "uploaded as a file") {
		t.Fatalf("uploaded model = %v, %v", ls, err)
	}
	if _, err := own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: m.GetId(), File: []byte(blobs(50))})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("renew an uploaded model: %v", err)
	}
	if _, err := own.datasets.SetRenewal(ctx, connect.NewRequest(&mimirv1.SetRenewalRequest{ModelId: m.GetId(), EverySeconds: 7 * 86400})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("reminder on an uploaded model: %v", err)
	}
	if _, err := own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: "0190a0a0-0000-7000-8000-000000000000", File: []byte(blobs(50))})); code(err) != connect.CodeNotFound {
		t.Fatalf("renew a missing model: %v", err)
	}
}

// A model can expect a newer file every so often; a late one is reported
// once, to webhooks.
func TestRenewalReminder(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	modelID, _ := teachFromFile(t, own, "Sorter", blobs(100))
	for _, bad := range []int64{-1, 3600, 400 * 86400} {
		if _, err := own.datasets.SetRenewal(ctx, connect.NewRequest(&mimirv1.SetRenewalRequest{ModelId: modelID, EverySeconds: bad})); code(err) != connect.CodeInvalidArgument {
			t.Fatalf("every %d: %v", bad, err)
		}
	}
	got := make(chan string, 4)
	receiver := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		got <- r.Header.Get("Mimir-Event")
	}))
	defer receiver.Close()
	svc.AllowPrivateWebhooks = true
	if _, err := own.hooks.CreateWebhook(ctx, connect.NewRequest(&mimirv1.CreateWebhookRequest{Name: "h", Url: receiver.URL, Events: []string{"model.file_due"}})); err != nil {
		t.Fatal(err)
	}
	set, err := own.datasets.SetRenewal(ctx, connect.NewRequest(&mimirv1.SetRenewalRequest{ModelId: modelID, EverySeconds: 7 * 86400, Use: mimirv1.FileUse_FILE_USE_ADD}))
	if err != nil || set.Msg.GetModel().GetRenewal().GetEverySeconds() != 7*86400 || set.Msg.GetModel().GetRenewal().GetUse() != mimirv1.FileUse_FILE_USE_ADD {
		t.Fatalf("SetRenewal = %v, %v", set, err)
	}
	ls, _ := own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID}))
	if rn := ls.Msg.GetRenewal(); rn.GetDueTime() == nil || rn.GetLate() || rn.GetDueTime().AsTime().Sub(rn.GetLastFileTime().AsTime()) != 7*24*time.Hour {
		t.Fatalf("renewal %v", rn)
	}
	// Not late yet within the grace days; late after them, once.
	svc.RemindFiles(ctx, time.Now().Add(8*24*time.Hour))
	svc.RemindFiles(ctx, time.Now().Add(10*24*time.Hour))
	svc.RemindFiles(ctx, time.Now().Add(11*24*time.Hour))
	dispatcher.Tick(ctx)
	select {
	case ev := <-got:
		if ev != "model.file_due" {
			t.Fatalf("event %q", ev)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("no late-file event")
	}
	select {
	case ev := <-got:
		t.Fatalf("a second event %q", ev)
	case <-time.After(300 * time.Millisecond):
	}
	if !slices.Contains(webhook.EventTypes, "model.file_due") {
		t.Fatal("model.file_due isn't an event webhooks can subscribe to")
	}
}

// Apps send a newer file over plain HTTP with an API key.
func TestRenewFromAnApp(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	modelID, _ := teachFromFile(t, own, "Sorter", blobs(100))
	key, err := own.keys.CreateApiKey(ctx, connect.NewRequest(&mimirv1.CreateApiKeyRequest{Name: "export", Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_EDITOR, AllModels: true}}))
	if err != nil {
		t.Fatal(err)
	}
	send := func(file, use, secret string) (int, map[string]any) {
		var body bytes.Buffer
		w := multipart.NewWriter(&body)
		f, _ := w.CreateFormFile("file", "export.csv")
		io.WriteString(f, file)
		if use != "" {
			w.WriteField("use", use)
		}
		w.Close()
		req, _ := http.NewRequest("POST", srv.URL+"/api/models/"+modelID+"/examples", &body)
		req.Header.Set("Content-Type", w.FormDataContentType())
		if secret != "" {
			req.Header.Set("Authorization", "Bearer "+secret)
		}
		res, err := srv.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		var out map[string]any
		json.NewDecoder(res.Body).Decode(&out)
		return res.StatusCode, out
	}
	if st, _ := send(blobs(150), "", ""); st != http.StatusUnauthorized {
		t.Fatalf("no key: %d", st)
	}
	if st, out := send(blobs(150), "sideways", key.Msg.GetSecret()); st != http.StatusBadRequest {
		t.Fatalf("bad use: %d %v", st, out)
	}
	st, out := send(blobs(150), "", key.Msg.GetSecret())
	if st != http.StatusOK || out["job"] == nil {
		t.Fatalf("sent = %d %v", st, out)
	}
	if file := out["job"].(map[string]any)["file"].(map[string]any); file["fileName"] != "export.csv" || file["use"] != "FILE_USE_REPLACE" {
		t.Fatalf("file %v", file)
	}
	if st, out := send(blobs(150), "replace", key.Msg.GetSecret()); st != http.StatusPreconditionFailed || !strings.Contains(out["message"].(string), "same file") {
		t.Fatalf("same file again: %d %v", st, out)
	}
	// Raw bodies work too.
	req, _ := http.NewRequest("POST", srv.URL+"/api/models/"+modelID+"/examples?use=add&name=week.csv", strings.NewReader("width,height,kind\n"+fruitRows(20, 150)))
	req.Header.Set("Authorization", "Bearer "+key.Msg.GetSecret())
	res, err := srv.Client().Do(req)
	if err != nil || res.StatusCode != http.StatusOK {
		t.Fatalf("raw body: %v %v", res, err)
	}
	res.Body.Close()
}
