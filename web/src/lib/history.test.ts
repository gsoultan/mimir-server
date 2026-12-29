import { describe, expect, test } from "bun:test";

import { create } from "@bufbuild/protobuf";

import { HistorySpecSchema } from "../api/gen/mimir/v1/visit_pb";
import { columnWords, guessWhen, guessWho, joined, matchWho, numberColumns, one, questionWords, slug, spanOn, spanWords, whoOf } from "./history";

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

describe("answers about several columns together", () => {
  const spec = create(HistorySpecSchema, {
    logs: [{ name: "orders", who: "customer_id", also: ["product"], when: "date" }],
    question: { kind: "count", log: 0, aheadDays: 30 },
  });

  test("in words", () => {
    expect(whoOf(spec)).toEqual(["customer_id", "product"]);
    expect(whoOf(create(HistorySpecSchema, { logs: [{ who: "machine_id" }] }))).toEqual(["machine_id"]);
    expect(joined(["a", "b", "c"])).toBe("a, b and c");
    expect(columnWords("product", spec)).toBe("who");
    expect(questionWords(spec)).toBe("How many orders each customer_id and product will have in the next 30 days.");
  });

  test("lined up with another table", () => {
    const none = { who: [], cols: [] };
    expect(matchWho(["customer_id", "product"], none, ["visit_no", "Customer_ID"])).toEqual(["Customer_ID", ""]);
    // What was matched by hand stays when a column is added before it.
    expect(matchWho(["site", "customer_id"], { who: ["customer_id"], cols: ["cust"] }, ["cust", "site"])).toEqual(["site", "cust"]);
    expect(matchWho(["customer_id"], { who: ["customer_id"], cols: ["gone"] }, ["cust"])).toEqual([""]);
  });
});

describe("calendar periods", () => {
  const ymd = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const on = (s: string) => { const [y, m, d] = s.split("-").map(Number); return new Date(y!, m! - 1, d!); };
  const span = (p: Partial<{ aheadDays: number; period: string; count: number; skip: number; rest: boolean }>) => ({ aheadDays: 30, period: "", count: 1, skip: 0, rest: false, ...p });

  // The same cases as the server's TestPeriodWindows.
  test.each([
    [span({}), "2026-12-29", "2026-12-29", "2027-01-27"],
    [span({ period: "day" }), "2026-12-31", "2027-01-01", "2027-01-01"],
    [span({ period: "week" }), "2026-12-29", "2027-01-04", "2027-01-10"],
    [span({ period: "week" }), "2027-01-03", "2027-01-04", "2027-01-10"],
    [span({ period: "month" }), "2027-01-31", "2027-02-01", "2027-02-28"],
    [span({ period: "month" }), "2028-01-30", "2028-02-01", "2028-02-29"],
    [span({ period: "month", rest: true, count: 4 }), "2026-09-10", "2026-09-10", "2026-12-31"],
    [span({ period: "month", skip: 1 }), "2026-08-31", "2026-10-01", "2026-10-31"],
    [span({ period: "quarter" }), "2026-09-30", "2026-10-01", "2026-12-31"],
    [span({ period: "semester" }), "2026-07-01", "2027-01-01", "2027-06-30"],
    [span({ period: "year", count: 2, skip: 1 }), "2026-06-01", "2028-01-01", "2029-12-31"],
  ])("%o on %s", (q, day, from, to) => {
    const [a, b] = spanOn(q, on(day));
    expect([ymd(a), ymd(b)]).toEqual([from, to]);
  });

  test("words", () => {
    expect(spanWords(span({}))).toBe("the next 30 days");
    expect(spanWords(span({ period: "month" }))).toBe("the next calendar month");
    expect(spanWords(span({ period: "quarter", count: 2 }))).toBe("the next 2 calendar quarters");
    expect(spanWords(span({ period: "month", rest: true }))).toBe("the rest of this month");
    expect(spanWords(span({ period: "month", rest: true, count: 4 }))).toBe("the rest of this month and the 3 after it");
  });
});
