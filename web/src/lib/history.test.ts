import { describe, expect, test } from "bun:test";

import { create } from "@bufbuild/protobuf";

import { HistorySpecSchema } from "../api/gen/mimir/v1/visit_pb";
import { columnWords, guessWhen, guessWho, joined, matchWho, numberColumns, one, questionWords, slug, whoOf } from "./history";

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
