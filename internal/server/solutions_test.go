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
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/xuri/excelize/v2"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// runSolutions runs the solution runner until the test ends.
func runSolutions(t *testing.T) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		svc.RunSolutions(ctx, 10*time.Millisecond)
	}()
	t.Cleanup(func() {
		cancel()
		<-done
	})
}

func waitSolution(t *testing.T, c mimirv1connect.SolutionServiceClient, id string) *mimirv1.GetSolutionResponse {
	t.Helper()
	for range 500 {
		got, err := c.GetSolution(context.Background(), connect.NewRequest(&mimirv1.GetSolutionRequest{Id: id}))
		if err != nil {
			t.Fatal(err)
		}
		if got.Msg.GetSolution().GetLatest().GetStatus() >= mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
			return got.Msg
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatalf("solution %s never finished", id)
	return nil
}

// fetch GETs or POSTs url as the cookie's owner.
func fetch(t *testing.T, srv interface{ Client() *http.Client }, method, url, cookie, contentType string, body []byte) (int, http.Header, []byte) {
	t.Helper()
	req, _ := http.NewRequest(method, url, bytes.NewReader(body))
	if cookie != "" {
		req.Header.Set("Cookie", cookie)
	}
	if contentType != "" {
		req.Header.Set("Content-Type", contentType)
	}
	res, err := srv.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	b, _ := io.ReadAll(res.Body)
	return res.StatusCode, res.Header, b
}

func TestBuildASolution(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)

	// A list about crates, not customers: its columns have other names
	// than the ones the model reads.
	list := []byte("crate,w,h,price\nA,1.1,0.9,10\nB,-1.2,-0.8,4\nC,oops,1,7\n")
	rows := &mimirv1.SolutionRows{Csv: list}

	// The check names what the model reads and suggests nothing for w.
	chk, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: rows, ModelIds: []string{modelID}}))
	if err != nil {
		t.Fatal(err)
	}
	if f := chk.Msg.GetFits(); chk.Msg.GetRows() != 3 || len(f) != 1 || !f[0].GetFits() || f[0].GetKind() != "model" || f[0].GetAnswers() != "label" || !slices.Equal(f[0].GetMissing(), []string{"width", "height"}) || len(f[0].GetFound()) != 0 ||
		!slices.Equal(f[0].GetAdds(), []string{"confidence"}) || len(chk.Msg.GetFirst()) != len(chk.Msg.GetColumns()) {
		t.Fatalf("check %v", chk.Msg)
	}
	// The list's first rows come along, for the preview.
	if sm := chk.Msg.GetSample(); len(sm) != 3 || !slices.Equal(sm[0].GetValues(), []string{"A", "1.1", "0.9", "10"}) {
		t.Fatalf("sample %v", sm)
	}

	steps := &mimirv1.SolutionSteps{
		Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit", Matches: map[string]string{"width": "w", "height": "h"}}},
		Combines: []*mimirv1.SolutionCombine{
			{Name: "Worth", Math: "[Fruit confidence] * price"},
			{Name: "Do next", Rules: []*mimirv1.SolutionRule{{Label: "Buy", Column: "Fruit", Op: "equal", Value: "apple"}, {Label: "Look", Column: "price", Op: "over", Value: "5"}}, Otherwise: "Skip"},
		},
	}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"crate", "w", "h", "price", "Fruit", "Fruit confidence", "Worth", "Do next", "problem"}
	if !slices.Equal(try.Msg.GetColumns(), want) || len(try.Msg.GetRows()) != 3 || try.Msg.GetAdded() != 5 || !slices.Equal(try.Msg.GetResultColumns(), want) || len(try.Msg.GetResult()) != 3 {
		t.Fatalf("try %v", try.Msg)
	}
	a, b, c := try.Msg.GetRows()[0].GetValues(), try.Msg.GetRows()[1].GetValues(), try.Msg.GetRows()[2].GetValues()
	if a[4] != "apple" || a[7] != "Buy" || a[6] == "" || b[4] != "pear" || b[7] != "Skip" {
		t.Fatalf("answers %v %v", a, b)
	}
	// A row a question can't read says why, and the rules still run.
	if c[4] != "" || !strings.HasPrefix(c[8], "Fruit: ") || c[7] != "Look" || c[6] != "" {
		t.Fatalf("bad row %v", c)
	}

	// Math that names a column the list doesn't have is refused.
	bad := &mimirv1.SolutionSteps{Questions: steps.GetQuestions(), Combines: []*mimirv1.SolutionCombine{{Name: "X", Math: "nope * 2"}}}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: bad})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("bad math: %v", err)
	}
	// So is a result that ranks by a column that isn't there.
	badShape := &mimirv1.SolutionSteps{Questions: steps.GetQuestions(), Result: &mimirv1.SolutionResult{Shape: "ranked", By: "nope"}}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: badShape})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("bad shape: %v", err)
	}

	// Saved with crate as its id and only a few columns kept, it runs on
	// every row and can be downloaded.
	steps.Result = &mimirv1.SolutionResult{Key: "crate", Main: "Do next", Keep: []string{"price", "Worth"}}
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Crate check", About: "a crate", Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	id := cr.Msg.GetSolution().GetId()
	got := waitSolution(t, sc, id)
	kept := []string{"crate", "price", "Worth", "Do next"}
	if s, r := got.GetSolution(), got.GetSolution().GetResult(); s.GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || r.GetRows() != 3 || r.GetFailed() != 1 || r.GetKeys() != 3 || r.GetResults() != 3 || !slices.Equal(r.GetColumns(), kept) || s.GetAbout() != "a crate" || s.GetSteps().GetQuestions()[0].GetModelName() != "Fruit" || len(got.GetSample()) != 3 {
		t.Fatalf("finished %v", got)
	}
	status, res := download(t, srv, srv.URL+"/api/solutions/"+id+"/results", own.jar.cookie)
	if status != http.StatusOK || len(res) != 4 || !slices.Equal(res[0], kept) || res[1][3] != "Buy" {
		t.Fatalf("download %d %v", status, res)
	}
	status, all := download(t, srv, srv.URL+"/api/solutions/"+id+"/results?rows=all", own.jar.cookie)
	if status != http.StatusOK || !slices.Equal(all[0], want) {
		t.Fatalf("download all %d %v", status, all)
	}
	// The same result as JSON, Excel and a PDF report.
	st, h, body := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results?format=json", own.jar.cookie, "", nil)
	var objs []map[string]any
	if st != 200 || json.Unmarshal(body, &objs) != nil || len(objs) != 3 || objs[0]["crate"] != "A" || objs[0]["price"] != 10.0 || objs[0]["Do next"] != "Buy" {
		t.Fatalf("json %d %s", st, body)
	}
	st, h, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results?format=xlsx", own.jar.cookie, "", nil)
	if st != 200 || !strings.Contains(h.Get("Content-Type"), "spreadsheetml") || !bytes.HasPrefix(body, []byte("PK")) {
		t.Fatalf("xlsx %d %s", st, h)
	}
	wb, err := excelize.OpenReader(bytes.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	if v, _ := wb.GetCellValue(wb.GetSheetList()[0], "B2"); v != "10" {
		t.Fatalf("xlsx B2 = %q", v)
	}
	st, h, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results?format=pdf", own.jar.cookie, "", nil)
	if st != 200 || h.Get("Content-Type") != "application/pdf" || !bytes.HasPrefix(body, []byte("%PDF")) {
		t.Fatalf("pdf %d %s %.20q", st, h, body)
	}
	if st, _, _ := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results?format=doc", own.jar.cookie, "", nil); st != http.StatusBadRequest {
		t.Fatalf("doc format %d", st)
	}

	// An app looks up one crate by its id, with no data to send.
	st, _, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results/B", own.jar.cookie, "", nil)
	if st != 200 || !strings.Contains(string(body), `"Do next":"Skip"`) || !strings.Contains(string(body), `"key":"B"`) {
		t.Fatalf("lookup B %d %s", st, body)
	}
	if st, _, _ := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results/Z", own.jar.cookie, "", nil); st != http.StatusNotFound {
		t.Fatalf("lookup Z %d", st)
	}
	lk, err := sc.LookupSolution(ctx, connect.NewRequest(&mimirv1.LookupSolutionRequest{Id: id, Keys: []string{"A", "C", "Z"}}))
	if err != nil || len(lk.Msg.GetFound()) != 2 || lk.Msg.GetFound()[1].GetRows()[0].GetFields()["Do next"] != "Look" || !slices.Equal(lk.Msg.GetMissing(), []string{"Z"}) {
		t.Fatalf("lookup %v %v", lk, err)
	}

	// With no id column picked, an id column of the result still looks
	// up, and the per row API answers a row a keep step would leave out,
	// saying so.
	byID := &mimirv1.SolutionRows{Csv: bytes.Replace(rows.GetCsv(), []byte("crate,"), []byte("crate_id,"), 1)}
	withKeep := proto.Clone(steps).(*mimirv1.SolutionSteps)
	withKeep.Result = nil
	withKeep.Combines = append(withKeep.Combines, &mimirv1.SolutionCombine{Kind: "keep", When: []*mimirv1.SolutionCondition{{Column: "Do next", Op: "equal", Value: "Buy"}}})
	nk, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Crates by id", Rows: byID, Steps: withKeep}))
	if err != nil {
		t.Fatal(err)
	}
	nkID := nk.Msg.GetSolution().GetId()
	if g := waitSolution(t, sc, nkID); g.GetSolution().GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || g.GetSolution().GetResult().GetKeys() != 0 {
		t.Fatalf("no id column picked: %v", g)
	}
	st, _, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+nkID+"/results/A", own.jar.cookie, "", nil)
	if st != 200 || !strings.Contains(string(body), `"Do next":"Buy"`) || !strings.Contains(string(body), `"key":"A"`) {
		t.Fatalf("lookup by crate_id %d %s", st, body)
	}
	if st, _, _ := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+nkID+"/results/Z", own.jar.cookie, "", nil); st != http.StatusNotFound {
		t.Fatalf("lookup Z by crate_id %d", st)
	}
	one, err := sc.AnswerSolution(ctx, connect.NewRequest(&mimirv1.AnswerSolutionRequest{Id: nkID, Rows: []*mimirv1.SolutionInput{{Fields: map[string]string{"w": "-1", "h": "-1.1", "price": "9"}}}}))
	if err != nil {
		t.Fatal(err)
	}
	if a := one.Msg.GetAnswers()[0]; a.GetValues()["Do next"] != "Look" || !strings.Contains(a.GetProblem(), "leave this row out") {
		t.Fatalf("a row a keep step leaves out: %v", a)
	}
	if _, err := sc.DeleteSolution(ctx, connect.NewRequest(&mimirv1.DeleteSolutionRequest{Id: nkID})); err != nil {
		t.Fatal(err)
	}

	// An app sends rows and gets every answer back, the main one named.
	ans, err := sc.AnswerSolution(ctx, connect.NewRequest(&mimirv1.AnswerSolutionRequest{Id: id, Rows: []*mimirv1.SolutionInput{{Fields: map[string]string{"w": "-1", "h": "-1.1", "price": "9"}}}}))
	if err != nil {
		t.Fatal(err)
	}
	if v := ans.Msg.GetAnswers()[0].GetValues(); v["Fruit"] != "pear" || v["Do next"] != "Look" || ans.Msg.GetAnswers()[0].GetProblem() != "" || ans.Msg.GetMain() != "Do next" {
		t.Fatalf("answer %v", ans.Msg)
	}

	// An app sends a whole new list as an Excel file; it runs without
	// changing the saved rows, and its result is the newest.
	book := excelize.NewFile()
	for i, row := range [][]any{{"crate", "w", "h", "price"}, {"D", 1.3, 1.0, 20}, {"E", -1, -1, 2}} {
		ref, _ := excelize.CoordinatesToCellName(1, i+1)
		book.SetSheetRow("Sheet1", ref, &row)
	}
	var xb bytes.Buffer
	book.Write(&xb)
	st, _, body = fetch(t, srv, "POST", srv.URL+"/api/solutions/"+id+"/runs", own.jar.cookie, "application/octet-stream", xb.Bytes())
	var run mimirv1.SolutionRun
	if st != http.StatusAccepted || protojson.Unmarshal(body, &run) != nil || run.GetSource() != "upload" {
		t.Fatalf("send list %d %s", st, body)
	}
	for range 500 {
		_, _, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/runs/"+run.GetId(), own.jar.cookie, "", nil)
		if protojson.Unmarshal(body, &run) == nil && run.GetStatus() >= mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
			break
		}
		time.Sleep(20 * time.Millisecond)
	}
	if run.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || run.GetRows() != 2 {
		t.Fatalf("sent list run %v", &run)
	}
	status, res = download(t, srv, srv.URL+"/api/solutions/"+id+"/runs/"+run.GetId()+"/results", own.jar.cookie)
	if status != 200 || len(res) != 3 || res[1][0] != "D" || res[1][3] != "Buy" {
		t.Fatalf("sent list results %d %v", status, res)
	}
	if st, _, _ := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results/D", own.jar.cookie, "", nil); st != 200 {
		t.Fatalf("newest result lookup %d", st)
	}
	// A list missing what the questions read is refused at once.
	if st, _, body := fetch(t, srv, "POST", srv.URL+"/api/solutions/"+id+"/runs", own.jar.cookie, "text/csv", []byte("crate,price\nF,3\n")); st != http.StatusBadRequest {
		t.Fatalf("bad list %d %s", st, body)
	}
	runs, err := sc.ListSolutionRuns(ctx, connect.NewRequest(&mimirv1.ListSolutionRunsRequest{Id: id}))
	if err != nil || len(runs.Msg.GetRuns()) != 2 || runs.Msg.GetRuns()[0].GetSource() != "upload" {
		t.Fatalf("runs %v %v", runs, err)
	}

	// Another solution asks this one as a question, under a list whose
	// price column is called cost; it can't be asked back.
	other := []byte("box,w,h,cost\nX,1,1,30\n")
	osteps := &mimirv1.SolutionSteps{Questions: []*mimirv1.SolutionQuestion{{SolutionId: id, Label: "Check", Matches: map[string]string{"price": "cost"}}}}
	chk, err = sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: &mimirv1.SolutionRows{Csv: other}, SolutionIds: []string{id}}))
	if f := chk.Msg.GetFits(); err != nil || len(f) != 1 || f[0].GetKind() != "solution" || !f[0].GetFits() || !slices.Equal(f[0].GetMissing(), []string{"price"}) || f[0].GetSuggestions()[0] != "" ||
		!slices.Contains(f[0].GetAdds(), "Worth") || slices.Contains(f[0].GetAdds(), "Do next") {
		t.Fatalf("check solution %v %v", chk, err)
	}
	ot, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: other}, Steps: osteps}))
	if err != nil {
		t.Fatal(err)
	}
	if cols, v := ot.Msg.GetColumns(), ot.Msg.GetRows()[0].GetValues(); cols[4] != "Check" || v[4] != "Buy" || !slices.Contains(cols, "Check Worth") || !slices.Contains(cols, "Check Fruit") {
		t.Fatalf("nested %v", ot.Msg)
	}
	oc, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Boxes", Rows: &mimirv1.SolutionRows{Csv: other}, Steps: osteps}))
	if err != nil {
		t.Fatal(err)
	}
	loop := &mimirv1.SolutionSteps{Questions: append(steps.GetQuestions(), &mimirv1.SolutionQuestion{SolutionId: oc.Msg.GetSolution().GetId(), Label: "Loop"})}
	if _, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: id, Name: "Crates", Steps: loop})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "can't ask itself") {
		t.Fatalf("loop: %v", err)
	}
	waitSolution(t, sc, oc.Msg.GetSolution().GetId())

	// It can be pinned, listed, changed, run again and deleted.
	if _, err := sc.PinSolution(ctx, connect.NewRequest(&mimirv1.PinSolutionRequest{Pin: &mimirv1.SolutionPin{Kind: "own", Ref: id}})); err != nil {
		t.Fatal(err)
	}
	ls, err := sc.ListSolutions(ctx, connect.NewRequest(&mimirv1.ListSolutionsRequest{}))
	if err != nil || len(ls.Msg.GetSolutions()) != 2 || ls.Msg.GetSolutions()[1].GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("list %v %v", ls, err)
	}
	if _, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: id, Name: "Crates", About: "a crate", Steps: &mimirv1.SolutionSteps{Questions: steps.GetQuestions()}})); err != nil {
		t.Fatal(err)
	}
	if s := waitSolution(t, sc, id).GetSolution(); s.GetName() != "Crates" || len(s.GetResult().GetColumns()) != 7 {
		t.Fatalf("changed %v", s)
	}
	if _, err := sc.RunSolution(ctx, connect.NewRequest(&mimirv1.RunSolutionRequest{Id: id})); err != nil {
		t.Fatal(err)
	}
	waitSolution(t, sc, id)
	if _, err := sc.DeleteSolution(ctx, connect.NewRequest(&mimirv1.DeleteSolutionRequest{Id: id})); err != nil {
		t.Fatal(err)
	}
	pins, err := sc.ListSolutionPins(ctx, connect.NewRequest(&mimirv1.ListSolutionPinsRequest{}))
	if err != nil || len(pins.Msg.GetPins()) != 0 {
		t.Fatalf("pins after delete %v %v", pins, err)
	}
	if _, err := sc.GetSolution(ctx, connect.NewRequest(&mimirv1.GetSolutionRequest{Id: id})); code(err) != connect.CodeNotFound {
		t.Fatalf("deleted: %v", err)
	}
	// The solution that asked it now says which is gone when it runs.
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: other}, Steps: osteps})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("asks a deleted one: %v", err)
	}
}

// TestSolutionShapes tries each shape of result on one list.
func TestSolutionShapes(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	list := []byte("crate,width,height,price,region,day\n" +
		"A,1.1,0.9,10,north,2026-01-05\nB,-1.2,-0.8,4,south,2026-01-05\nC,1.4,1.2,30,north,2026-01-06\n" +
		"D,-0.9,-1.1,8,south,2026-01-06\nE,0.8,1.0,12,north,2026-01-07\nF,-1.5,-1.4,1,south,2026-01-07\n")
	try := func(r *mimirv1.SolutionResult) *mimirv1.TrySolutionResponse {
		t.Helper()
		steps := &mimirv1.SolutionSteps{
			Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}},
			Combines:  []*mimirv1.SolutionCombine{{Name: "Worth", Math: "[Fruit confidence] * price"}},
			Result:    r,
		}
		res, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: list}, Steps: steps}))
		if err != nil {
			t.Fatalf("%s: %v", r.GetShape(), err)
		}
		return res.Msg
	}
	vals := func(m *mimirv1.TrySolutionResponse, col int) []string {
		var out []string
		for _, r := range m.GetResult() {
			out = append(out, r.GetValues()[col])
		}
		return out
	}

	// Ranked: the top two crates by price in each region.
	m := try(&mimirv1.SolutionResult{Shape: "ranked", By: "price", Top: 2, GroupBy: "region", Keep: []string{"region", "price"}})
	if !slices.Equal(m.GetResultColumns(), []string{"Rank", "price", "region", "Worth"}) || !slices.Equal(vals(m, 1), []string{"30", "12", "8", "4"}) || !slices.Equal(vals(m, 0), []string{"1", "2", "1", "2"}) {
		t.Fatalf("ranked %v", m.GetResult())
	}
	// Summary: how many crates and their total price per fruit.
	m = try(&mimirv1.SolutionResult{Shape: "summary", GroupBy: "Fruit", Sums: []*mimirv1.SolutionSum{{How: "sum", Column: "price"}, {How: "count"}}})
	if !slices.Equal(m.GetResultColumns(), []string{"Fruit", "Total price", "Rows"}) || len(m.GetResult()) != 2 || !slices.Equal(m.GetResult()[0].GetValues(), []string{"apple", "52", "3"}) {
		t.Fatalf("summary %v %v", m.GetResultColumns(), m.GetResult())
	}
	// Alerts: only the cheap pears, saying why.
	m = try(&mimirv1.SolutionResult{Shape: "alerts", Keep: []string{"crate"}, Rules: []*mimirv1.SolutionRule{{Label: "Cheap pear", Column: "price", Op: "under", Value: "5"}}})
	if !slices.Equal(vals(m, 0), []string{"B", "F"}) || vals(m, len(m.GetResultColumns())-1)[0] != "Cheap pear" {
		t.Fatalf("alerts %v", m.GetResult())
	}
	// Assign: crates go to the person for their region, dearest first.
	people := []*mimirv1.SolutionPerson{{Name: "Ana", Match: "north"}, {Name: "Budi", Match: "south", Limit: 2}}
	m = try(&mimirv1.SolutionResult{Shape: "assign", People: people, MatchColumn: "region", By: "price", Keep: []string{"crate"}})
	if got := vals(m, 0); !slices.Equal(got, []string{"Ana", "Ana", "Ana", "Budi", "Budi", ""}) || !slices.Equal(vals(m, 1), []string{"C", "E", "A", "D", "B", "F"}) || !strings.Contains(m.GetNotes(), `"left_out":1`) {
		t.Fatalf("assign %v %s", m.GetResult(), m.GetNotes())
	}
	// Plan: two a day from a Monday.
	m = try(&mimirv1.SolutionResult{Shape: "plan", People: people, MatchColumn: "region", By: "price", PerDay: 2, Days: 2, Start: "2026-03-02", Keep: []string{"crate"}})
	if !slices.Equal(m.GetResultColumns()[:4], []string{"Person", "Day", "Stop", "crate"}) || !slices.Equal(vals(m, 1), []string{"2026-03-02", "2026-03-02", "2026-03-03", "2026-03-02", "2026-03-02"}) {
		t.Fatalf("plan %v", m.GetResult())
	}
	// Recommend: the best crate for each region.
	m = try(&mimirv1.SolutionResult{Shape: "recommend", Key: "region", Item: "crate", By: "Worth", Top: 1})
	if !slices.Equal(m.GetResultColumns(), []string{"region", "Rank", "crate", "Worth"}) || !slices.Equal(vals(m, 2), []string{"C", "D"}) {
		t.Fatalf("recommend %v", m.GetResult())
	}
	// Groups: two groups by price.
	m = try(&mimirv1.SolutionResult{Shape: "groups", Count: 2, Using: []string{"price"}, Keep: []string{"crate"}})
	if len(m.GetResult()) != 6 || !strings.Contains(m.GetNotes(), `"name":"Group 1"`) || !strings.Contains(m.GetNotes(), "price") {
		t.Fatalf("groups %v %s", m.GetResult(), m.GetNotes())
	}
	// Timeline: each region's worth over the next three weeks.
	m = try(&mimirv1.SolutionResult{Shape: "timeline", Key: "region", Date: "day", Value: "Worth", Every: "week", Ahead: 3})
	if len(m.GetResultColumns()) != 4 || len(m.GetResult()) != 2 || m.GetResult()[0].GetValues()[0] != "north" || m.GetResult()[0].GetValues()[1] == "" {
		t.Fatalf("timeline %v %v", m.GetResultColumns(), m.GetResult())
	}
	// Recommendations need the id column.
	steps := &mimirv1.SolutionSteps{Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}, Result: &mimirv1.SolutionResult{Shape: "recommend", Item: "crate", By: "price"}}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: list}, Steps: steps})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("recommend without id: %v", err)
	}
}
