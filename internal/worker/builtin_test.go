package worker

import (
	"testing"

	"github.com/gsoultan/mimir-server/internal/training"
)

// A worker started with a memory limit plans each run for its share of
// it, as a run on the console does; one without plans for none.
func TestBuiltinBudget(t *testing.T) {
	var limit int64 = 1 << 30
	want := int64(float64(limit) * training.BudgetShare)
	for name, h := range Builtin(t.TempDir(), limit) {
		var got int64
		switch h := h.(type) {
		case *handler:
			got = h.budget
		case fineTuner:
			got = h.h.budget
		default:
			t.Fatalf("%s: unexpected handler %T", name, h)
		}
		if got != want {
			t.Errorf("%s: budget %d, want %d", name, got, want)
		}
	}
	for name, h := range Builtin(t.TempDir()) {
		if h, ok := h.(*handler); ok && h.budget != 0 {
			t.Errorf("%s: budget %d without a limit, want 0", name, h.budget)
		}
	}
}
