package profile

import (
	"fmt"
	"strings"
	"testing"
	"time"
)

// A cycle: 20 machines serviced every 10 days for two years, twice as
// often in December; M0 stops in June of the second year, M19 starts then.
func TestCycle(t *testing.T) {
	var b strings.Builder
	b.WriteString("machine,serviced\n")
	start := time.Date(2024, 1, 1, 0, 0, 0, 0, time.UTC)
	end := time.Date(2025, 12, 31, 0, 0, 0, 0, time.UTC)
	june := time.Date(2025, 6, 1, 0, 0, 0, 0, time.UTC)
	for m := range 20 {
		for d := start.AddDate(0, 0, m%10); !d.After(end); {
			if !(m == 0 && !d.Before(june)) && !(m == 19 && d.Before(june)) {
				fmt.Fprintf(&b, "M%d,%s\n", m, d.Format(time.DateOnly))
			}
			if d.Month() == time.December {
				d = d.AddDate(0, 0, 5)
			} else {
				d = d.AddDate(0, 0, 10)
			}
		}
	}
	p, err := Of([]byte(b.String()), Options{Now: end})
	if err != nil {
		t.Fatal(err)
	}
	tp := p.Time
	if tp == nil || p.Who != "machine" {
		t.Fatalf("read by %q", p.Who)
	}
	s := tp.Stages
	if s.Quiet != 1 || s.Quiet != tp.QuietCount || s.Unknown != 0 || s.Early+s.Due+s.Late+s.Quiet != 20 {
		t.Errorf("stages %v of 20", s)
	}
	var n, ten int64
	for _, r := range tp.Returns {
		n += r.Count
		if r.FromDays <= 10 && (r.ToDays > 10 || r.ToDays == 0) {
			ten = r.Count
		}
	}
	if n != p.Rows-20 || ten*2 < n || tp.ReturnMost != 10 {
		t.Errorf("returns %v, 8 in 10 within %v", tp.Returns, tp.ReturnMost)
	}
	if len(tp.Active) != 24 {
		t.Fatalf("%d months", len(tp.Active))
	}
	for i, m := range tp.Active {
		wantFresh, wantQuiet := int64(0), int64(0)
		switch m.Month {
		case "2025-06":
			wantFresh = 1
		case "2025-05":
			wantQuiet = 1
		}
		if m.Active != 19 && m.Month != "2025-06" || m.Fresh != wantFresh || m.Quiet != wantQuiet || m.Partial {
			t.Errorf("month %d: %v", i, m)
		}
	}
	if len(tp.Months) != 12 || tp.MonthsSeen != 2 || tp.Months[11] < 1.5 || tp.Months[5] > 1 {
		t.Errorf("months %v seen %d, want December far above", tp.Months, tp.MonthsSeen)
	}
}

// Less than a whole year says nothing about the time of year, and a few
// weeks nothing about months.
func TestCycleShort(t *testing.T) {
	p, err := Of(orders(), Options{Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if p.Time.Months != nil {
		t.Errorf("half a year has months %v", p.Time.Months)
	}
	if first := p.Time.Active[0]; !first.Partial || first.Fresh != 0 {
		t.Errorf("the first month %v, want a part of one with nobody new", first)
	}
	steps, most := returns([]float64{0.125, 0.125, 0.125, 0.25})
	if most > 0.25 || steps[len(steps)-1].ToDays != 0 {
		t.Errorf("hourly returns %v, 8 in 10 within %v", steps, most)
	}
}
