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
	"strings"
	"testing"
)

func TestParseAmount(t *testing.T) {
	for in, want := range map[string]float64{
		"1234.5": 1234.5, "1,234.50": 1234.5, "$1,234.50": 1234.5, "-$1,234.50": -1234.5,
		"(12.00)": -12, "Rp 1.234.567": 1234567, "1.234,50": 1234.5, "IDR 15.000,25": 15000.25,
		"12,5": 12.5, "1,234": 1234, "€ 99": 99, "12.50 USD": 12.5, "1e+06": 1e6,
		"1.2345679025e+08": 123456790.25, "123456789012345.6789": 123456789012345.6789, "0": 0,
	} {
		got, ok := parseAmount(in)
		if !ok || got != want {
			t.Errorf("parseAmount(%q) = %v, %v; want %v", in, got, ok, want)
		}
	}
	for _, in := range []string{"", "abc", "NaN", "Inf", "1+2", "0x10", "--", "$"} {
		if got, ok := parseAmount(in); ok {
			t.Errorf("parseAmount(%q) = %v; want no amount", in, got)
		}
	}
}

func TestParseDayNumbers(t *testing.T) {
	want, _ := parseDay("2026-12-08")
	for _, in := range []string{"1796742180", "1796742180000", "2461383.0870838887", "2026-12-08T14:59:05+07:00", "2026-12-08 14:59:05.123+07"} {
		if got, ok := parseDay(in); !ok || got != want {
			t.Errorf("parseDay(%q) = %s, %v; want 2026-12-08", in, Date(got), ok)
		}
	}
	for _, in := range []string{"42", "1234.5", "99999999999999"} {
		if _, ok := parseDay(in); ok {
			t.Errorf("parseDay(%q) read a date", in)
		}
	}
}

func TestReadSaysWhy(t *testing.T) {
	for _, c := range []struct{ orders, want string }{
		{"order_date,customer_id,amount\n", "the orders have no rows"},
		{"order_date,customer_id,amount\n2026-01-02,,5\n2026-01-03,,6\n", "none of the 2 orders could be read: customer_id was empty in all 2 rows"},
		{"order_date,customer_id,amount\n,a,5\n", "the only order couldn't be read: order_date was empty"},
		{"order_date,customer_id,amount\nyesterday,a,5\n2026-01-02,a,\n", `order_date "yesterday" isn't a date in 1 row; amount was empty in 1 row`},
		{"order_date,customer_id,amount\n2026-01-02,a,lots\n", `amount "lots" isn't a number`},
	} {
		_, err := Read([]byte(c.orders), nil)
		if err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("Read(%q) = %v; want %q", c.orders, err, c.want)
		}
	}
	h, err := Read([]byte("order_date,customer_id,amount\n2026-01-02,a,\"$1,234.50\"\n2026-01-03,a,Rp 15.000\n"), nil)
	if err != nil || h.Orders != 2 {
		t.Fatalf("money amounts: %v", err)
	}
	if _, err := Read([]byte("order_date,customer_id,amount\n2026-01-02,a,5\n"), []byte("customer_id,visit_date\na,someday\n")); err == nil || !strings.Contains(err.Error(), `visit_date "someday" isn't a date`) {
		t.Errorf("visits: %v", err)
	}
	if _, err := ReadPromos([]byte("promo,start_date,end_date\nX,2026-02-01,2026-01-01\n")); err == nil || !strings.Contains(err.Error(), "end_date 2026-01-01 is before start_date 2026-02-01") {
		t.Errorf("promos: %v", err)
	}
	if _, err := ReadDaysOff([]byte("date,end_date\nsoon,\n")); err == nil || !strings.Contains(err.Error(), `date "soon" isn't a date`) {
		t.Errorf("days off: %v", err)
	}
}

func TestThousands(t *testing.T) {
	for n, want := range map[int]string{0: "0", 999: "999", 1000: "1,000", 71718: "71,718", 1234567: "1,234,567"} {
		if got := thousands(n); got != want {
			t.Errorf("thousands(%d) = %q", n, got)
		}
	}
}
