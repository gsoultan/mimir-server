import { describe, expect, test } from "bun:test";

import type { Column } from "../api/gen/mimir/v1/model_pb";
import { exampleRow } from "./example";

const col = (name: string, kind: string, more: Partial<{ values: string[]; fill: number; min: number; max: number }> = {}) =>
  ({ name, kind, values: [], fill: 0, min: 0, max: 0, ...more }) as unknown as Column;
const columns = [
  col("age", "number", { fill: 38.4, min: 18, max: 70 }),
  col("city", "category", { values: ["Jakarta", "Bandung", "Surabaya"] }),
  col("member", "yesno"),
  col("note", "text"),
];

describe("exampleRow", () => {
  test("takes a real row's cells", () => {
    expect(exampleRow(columns, { age: "42", city: "Bandung", member: "TRUE", note: "Paid late", other: "x" }, () => 0.5))
      .toEqual({ age: 42, city: "Bandung", member: "yes", note: "Paid late" });
  });

  test("makes up what the row doesn't hold, within what the model knows", () => {
    expect(exampleRow(columns, { age: "", city: "Bandung" }, () => 0.99)).toEqual({ age: 69, city: "Bandung", member: "no" });
    expect(exampleRow(columns, {}, () => 0)).toEqual({ age: 18, city: "Jakarta", member: "yes" });
  });

  test("doesn't put a word in a number column", () => {
    expect(exampleRow([columns[0]!], { age: "unknown" }, () => 0.5)).toEqual({ age: 44 });
  });

  test("rounds to the column's range", () => {
    expect(exampleRow([col("rate", "number", { min: 0.1, max: 0.9 })], {}, () => 0.5)).toEqual({ rate: 0.5 });
    expect(exampleRow([col("score", "number", { min: 1.5, max: 4.5 })], {}, () => 0.33)).toEqual({ score: 2.5 });
  });

  test("uses the average for a column taught before ranges were kept", () => {
    expect(exampleRow([col("old", "number", { fill: 12.6 })], {}, () => 0.5)).toEqual({ old: 13 });
  });
});
