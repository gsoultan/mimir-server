package server_test

import (
	"context"
	"fmt"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// Solutions that each ask the next one many times would multiply into a
// plan too big to build or run; the server says so at once instead.
func TestNestedSolutionsCantMultiply(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	rows := &mimirv1.SolutionRows{Csv: []byte("crate,w,h,price\nA,1.1,0.9,10\n")}
	const wide = 25
	ask := func(q func(i int) *mimirv1.SolutionQuestion) *mimirv1.SolutionSteps {
		qs := make([]*mimirv1.SolutionQuestion, wide)
		for i := range qs {
			qs[i] = q(i)
		}
		return &mimirv1.SolutionSteps{Questions: qs}
	}
	// The bottom solution asks the model; each one above asks the one
	// below it wide times: wide³ questions for each row at the top.
	below := ""
	for level := range 3 {
		steps := ask(func(i int) *mimirv1.SolutionQuestion {
			if below == "" {
				return &mimirv1.SolutionQuestion{ModelId: modelID, Label: fmt.Sprintf("Fruit %d", i), Matches: map[string]string{"width": "w", "height": "h"}}
			}
			return &mimirv1.SolutionQuestion{SolutionId: below, Label: fmt.Sprintf("Ask %d", i)}
		})
		if level == 2 {
			start := time.Now()
			_, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
			if err == nil || !strings.Contains(err.Error(), "add up to more than") {
				t.Fatalf("a %d-question-per-row solution: %v", wide*wide*wide, err)
			}
			if took := time.Since(start); took > 10*time.Second {
				t.Fatalf("refusing took %v", took)
			}
			t.Logf("refused in %v", time.Since(start).Round(time.Millisecond))
			return
		}
		cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: fmt.Sprintf("Level %d", level), Rows: rows, Steps: steps}))
		if err != nil {
			t.Fatal(err)
		}
		below = cr.Msg.GetSolution().GetId()
	}
}
