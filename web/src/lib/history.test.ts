import { describe, expect, test } from "bun:test";

import { columnWords, guessWhen, guessWho, numberColumns, one, slug } from "./history";

describe("guessing the columns", () => {
  const columns = ["invoice_no", "date", "company_id", "total_amount", "status"];
  const rows = [["INV-1", "2026-01-03", "CO-1", "1,250.50", "paid"], ["INV-2", "2026-01-04", "CO-2", "300", "cancelled"]];

  test("who a row is about", () => {
    expect(guessWho(columns)).toBe("company_id");
    expect(guessWho(["visit_id", "outlet", "visit_date"])).toBe("outlet");
    expect(guessWho(["a", "b"])).toBe("a");
  });

  test("when it happened", () => {
    expect(guessWhen(columns, rows)).toBe("date");
    expect(guessWhen(["id", "created_at", "tanggal"], [["1", "x", "03/01/2026"]])).toBe("tanggal");
  });

  test("which columns are amounts", () => {
    expect(numberColumns(columns, rows, ["company_id", "date"])).toEqual(["total_amount"]);
  });
});

describe("names", () => {
  test("slug and singular", () => {
    expect(slug(" Sales Visits ")).toBe("sales_visits");
    expect(slug("!!")).toBe("rows");
    expect(one("invoices")).toBe("invoice");
    expect(one("entries")).toBe("entry");
  });

  test("columns of the examples", () => {
    expect(columnWords("as_of_date")).toBe("the past date");
    expect(columnWords("invoices_last_30d")).toBe("last 30 days");
    expect(columnWords("total_amount_trend_90d")).toBe("change in %, last 90 days");
    expect(columnWords("days_since_last_invoice")).toBe("days since the last");
    expect(columnWords("invoice_next_30d", undefined, "invoice_next_30d")).toBe("the answer");
  });
});
