package profile

import (
	"fmt"
	"strconv"
	"strings"
	"testing"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

var now = time.Date(2026, 12, 18, 0, 0, 0, 0, time.UTC)

func find(p *mimirv1.DataProfile, code string) *mimirv1.ProfileFinding {
	for _, f := range p.Findings {
		if f.Code == code {
			return f
		}
	}
	return nil
}

func colOf(p *mimirv1.DataProfile, name string) *mimirv1.ColumnProfile {
	for _, c := range p.Columns {
		if c.Name == name {
			return c
		}
	}
	return nil
}

// table makes applicants: an ID, a city written several ways, an amount
// with a -999 code, a copy of the answer, and an answer that follows the
// amount.
func table() []byte {
	var b strings.Builder
	b.WriteString("applicant_id,city,amount,note,firmware,decision,approved\n")
	cities := []string{"Jakarta", "jakarta", "Bandung", "Medan", "JAKARTA"}
	for i := range 200 {
		amount := fmt.Sprint(10 + i%50)
		if i%40 == 0 {
			amount = "-999"
		}
		ok := "no"
		if i%50 < 25 {
			ok = "yes"
		}
		note := ""
		if i%3 == 0 {
			note = "called"
		}
		fmt.Fprintf(&b, "A%04d,%s,%s,%s,v2,%s,%s\n", i, cities[i%len(cities)], amount, note, ok, ok)
	}
	b.WriteString("A0001,jakarta,11,,v2,yes,yes\n") // a copy of row 1
	return []byte(b.String())
}

func TestTable(t *testing.T) {
	p, err := Of(table(), Options{Answer: "approved", Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if p.Rows != 201 || p.Duplicates != 1 {
		t.Fatalf("rows %d duplicates %d, want 201 and 1", p.Rows, p.Duplicates)
	}
	if p.Shape != mimirv1.DataShape_DATA_SHAPE_TABLE || p.Time != nil {
		t.Errorf("shape %v time %v, want a table without time", p.Shape, p.Time)
	}
	kinds := map[string]string{"applicant_id": "id", "city": "category", "amount": "number", "note": "category", "firmware": "same", "approved": "yesno"}
	for name, kind := range kinds {
		if c := colOf(p, name); c.Kind != kind {
			t.Errorf("%s read as %s, want %s", name, c.Kind, kind)
		}
	}
	if c := colOf(p, "amount"); c.Min != 10 || c.Max != 59 {
		t.Errorf("amount runs %v to %v, want 10 to 59 without the -999 code", c.Min, c.Max)
	}
	if f := find(p, "code"); f == nil || f.Column != "amount" || f.Values[0] != "-999" || f.Count != 5 {
		t.Errorf("code finding %v, want -999 five times in amount", f)
	}
	if f := find(p, "variants"); f == nil || f.Column != "city" || f.Count != 3 || f.Total != 5 {
		t.Errorf("variants finding %v, want city written 5 ways for 3", f)
	}
	if f := find(p, "gives_away"); f == nil || f.Column != "decision" {
		t.Errorf("gives_away finding %v, want decision", f)
	}
	if f := find(p, "empty"); f == nil || f.Column != "note" || f.Count != 134 {
		t.Errorf("empty finding %v, want note empty in 134 rows", f)
	}
	if f := find(p, "same"); f == nil || f.Column != "firmware" {
		t.Errorf("same finding %v, want firmware", f)
	}
	a := p.Answer
	if a == nil || a.Focus != "yes" || len(a.Links) == 0 || a.Links[0].Column != "amount" || !a.Links[0].Range {
		t.Fatalf("answer %v, want yes and amount ranges first", a)
	}
	g := a.Links[0].Groups
	if g[0].Value < 0.9 || g[len(g)-1].Value > 0.1 {
		t.Errorf("small amounts should be yes and large ones no: %v", g)
	}
}

// orders makes orders by customer: every customer orders every 3 days,
// except C9 who stops in March, and nobody orders for two weeks in May.
func orders() []byte {
	var b strings.Builder
	b.WriteString("customer_id,order_date,amount\n")
	start := time.Date(2026, 1, 5, 0, 0, 0, 0, time.UTC)
	for d := 0; d < 180; d += 3 {
		day := start.AddDate(0, 0, d)
		if day.Month() == time.May && day.Day() <= 14 {
			continue
		}
		for c := range 10 {
			if c == 9 && day.Month() > time.March {
				continue
			}
			fmt.Fprintf(&b, "C%d,%s,%d\n", c, day.Format(time.DateOnly), 100+c)
		}
	}
	return []byte(b.String())
}

func TestHistory(t *testing.T) {
	p, err := Of(orders(), Options{Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if p.Shape != mimirv1.DataShape_DATA_SHAPE_HISTORY || p.Who != "customer_id" || p.When != "order_date" {
		t.Fatalf("read as %v by %q at %q, want a history by customer_id at order_date", p.Shape, p.Who, p.When)
	}
	tp := p.Time
	if tp.Things != 10 || tp.GapDays != 3 || tp.BucketDays != 7 || tp.Hours != nil {
		t.Errorf("things %d gap %v step %d hours %v", tp.Things, tp.GapDays, tp.BucketDays, tp.Hours)
	}
	if tp.QuietCount != 1 || tp.Quiet[0].Id != "C9" {
		t.Errorf("quiet %d %v, want C9", tp.QuietCount, tp.Quiet)
	}
	if len(tp.Gaps) != 1 || tp.Gaps[0].Days < 14 || tp.Gaps[0].To[:7] != "2026-05" {
		t.Errorf("gaps %v, want the two weeks in May", tp.Gaps)
	}
	if find(p, "quiet") == nil || find(p, "gap") == nil {
		t.Errorf("findings %v, want quiet and gap", p.Findings)
	}
	var sum int64
	for _, n := range tp.Buckets {
		sum += n
	}
	if sum != p.Rows {
		t.Errorf("weeks hold %d rows of %d", sum, p.Rows)
	}
}

func TestTimesAndFuture(t *testing.T) {
	var b strings.Builder
	b.WriteString("machine,read_at,temp\n")
	start := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	for h := 0; h < 24*30; h += 6 {
		fmt.Fprintf(&b, "M1,%s,%d\n", start.Add(time.Duration(h)*time.Hour).Format("2006-01-02 15:04"), 60+h%5)
	}
	p, err := Of([]byte(b.String()), Options{Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if p.Time == nil || len(p.Time.Hours) != 24 || p.Time.Hours[6] == 0 || p.Time.Hours[7] != 0 {
		t.Fatalf("hours %v, want rows at 0, 6, 12 and 18", p.Time.GetHours())
	}
	if p.Time.Future == 0 || find(p, "future") == nil {
		t.Errorf("readings after 18 Dec should count as in the future: %d", p.Time.Future)
	}
	if c := colOf(p, "read_at"); c.First != "2026-12-01" || c.Last != "2026-12-30" {
		t.Errorf("read_at runs %s to %s", c.First, c.Last)
	}
	if !colOf(p, "read_at").HasTime {
		t.Error("read_at has times")
	}
}

func TestEmptyAndOk(t *testing.T) {
	p, err := Of([]byte("a,b\n"), Options{Now: now})
	if err != nil || p.Rows != 0 || len(p.Findings) != 0 {
		t.Fatalf("an empty table: %v %v", p, err)
	}
	p, err = Of([]byte("size,colour\n1,red\n2,blue\n3,red\n4,green\n"), Options{Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if len(p.Findings) != 1 || p.Findings[0].Code != "ok" {
		t.Errorf("a clean table should only say ok: %v", p.Findings)
	}
}

// A row id isn't who a history is about, the column that repeats is:
// whether the id has more values than are counted, or comes back on a
// few lines of one order.
func TestHistoryNotByRowID(t *testing.T) {
	for _, tc := range []struct {
		name       string
		rows, each int
	}{{"long", 2*maxDistinct + 3000, 1}, {"order lines", 3000, 4}} {
		var b strings.Builder
		b.WriteString("order_id,customer_id,order_date,amount\n")
		for i := range tc.rows {
			o := i
			if tc.each > 1 {
				o = i * (tc.each - 1) / tc.each // every few rows, two lines of one order
			}
			fmt.Fprintf(&b, "O-%06d,C-%03d,2026-%02d-%02d,%d\n", o, i%120, 1+i%12, 1+i%28, 100+i%50)
		}
		p, err := Of([]byte(b.String()), Options{Now: now})
		if err != nil {
			t.Fatal(err)
		}
		if p.Who != "customer_id" {
			t.Errorf("%s: who %q, want customer_id", tc.name, p.Who)
		}
	}
}

// Cells that could mean something else are pointed out with how they
// were read; a file that shows how it is written has none.
func TestSaysHowItRead(t *testing.T) {
	look := func(csv string) *mimirv1.DataProfile {
		td := tidy.Read([]byte(csv), tidy.Options{})
		p, err := Of(td.CSV, Options{Now: now, Read: td.Columns})
		if err != nil {
			t.Fatal(err)
		}
		return p
	}
	p := look("harga,berat,tanggal\n950,1.250,05/12/2026\n1.250,2.750,06/12/2026\n12.500,3.125,07/12/2026\n2.000,4.500,08/12/2026\n")
	for code, want := range map[string][]string{"read_thousands": {"1.250", "1250"}, "read_decimals": {"1.250", "1.250"}, "read_day_first": {"05/12/2026", "2026-12-05"}} {
		if f := find(p, code); f == nil || fmt.Sprint(f.Values) != fmt.Sprint(want) {
			t.Errorf("%s is %v, want %v", code, f, want)
		}
	}
	p = look("harga,tanggal\nRp 950,31/12/2026\nRp 1.250,06/12/2026\n")
	for _, code := range []string{"read_thousands", "read_decimals", "read_day_first"} {
		if f := find(p, code); f != nil {
			t.Errorf("a clear file has %v", f)
		}
	}
}

func TestCodesAreNotDearThings(t *testing.T) {
	codesOf := func(cells ...string) map[float64]bool {
		c := &column{counts: map[string]int64{}}
		add := func(v string, times int) {
			f, _ := strconv.ParseFloat(v, 64)
			c.counts[v] += int64(times)
			for range times {
				c.nums = append(c.nums, f)
			}
		}
		for i := range 200 {
			add(strconv.Itoa(20+i%60), 1)
		}
		for _, v := range cells {
			add(v, 5)
		}
		return c.codes()
	}
	// A shop's dear products sell a few times each at the same price.
	if got := codesOf("1199", "1349.99", "1999", "2200", "6735", "4799"); len(got) != 0 {
		t.Errorf("real prices taken for codes: %v", got)
	}
	for _, v := range []string{"-999", "9999", "99999", "-1000000", "65535"} {
		f, _ := strconv.ParseFloat(v, 64)
		if got := codesOf(v); len(got) != 1 || !got[f] {
			t.Errorf("codes with %s: %v", v, got)
		}
	}
	if got := codesOf("-999", "9999", "1999", "2500"); len(got) != 2 {
		t.Errorf("two codes among dear things: %v", got)
	}
}

// A number column filled in only once the answer is known gives it away,
// and is a serious finding, as a category column that does is.
func TestNumberGivesAway(t *testing.T) {
	var b strings.Builder
	b.WriteString("tickets,days_to_close,price,closed\n")
	for i := range 600 {
		closed, days := "no", -1
		if i%3 == 0 {
			closed, days = "yes", 1+i%20
		}
		fmt.Fprintf(&b, "%d,%d,%d,%s\n", i%7, days, (i*7)%50, closed)
	}
	p, err := Of([]byte(b.String()), Options{Answer: "closed", Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if got := p.GetAnswer().GetGivesAway(); len(got) != 1 || got[0] != "days_to_close" {
		t.Fatalf("gives away %v, want days_to_close", got)
	}
	f := find(p, "gives_away")
	if f == nil || f.Column != "days_to_close" || f.Level != "bad" {
		t.Fatalf("finding %v", f)
	}
}
