import { create } from "@bufbuild/protobuf";
import { describe, expect, test } from "bun:test";

import { ColumnProfileSchema, DataProfileSchema, DataShape } from "../api/gen/mimir/v1/profile_pb";
import { answerOf, handOff, handoffOf, stem, wayOf } from "./handoff";

const col = (name: string, kind: string, distinct = 0n, role = "") => create(ColumnProfileSchema, { name, kind, distinct, role });

describe("wayOf", () => {
  test("a history with a who and a when", () => {
    expect(wayOf(create(DataProfileSchema, { shape: DataShape.HISTORY, who: "machine_id", when: "read_at" }))).toBe("history");
  });
  test("a history without its columns reads as a table", () => {
    expect(wayOf(create(DataProfileSchema, { shape: DataShape.HISTORY, who: "", when: "read_at" }))).toBe("table");
  });
  test("a table", () => {
    expect(wayOf(create(DataProfileSchema, { shape: DataShape.TABLE }))).toBe("table");
  });
});

describe("answerOf", () => {
  const p = create(DataProfileSchema, { columns: [col("application_id", "id"), col("income", "number"), col("region", "category", 5n), col("approved", "category", 2n), col("loan_amount", "number")] });
  test("a yes or no answer is a column with two values", () => {
    expect(answerOf(p, "yes_no")).toBe("approved");
  });
  test("a number answer is the last number column", () => {
    expect(answerOf(p, "number")).toBe("loan_amount");
  });
  test("a who or when column is never the answer", () => {
    expect(answerOf(create(DataProfileSchema, { columns: [col("amount", "number"), col("customer_id", "number", 0n, "who")] }), "number")).toBe("amount");
  });
  test("none found", () => {
    expect(answerOf(create(DataProfileSchema, { columns: [col("name", "text")] }), "yes_no")).toBe("");
  });
});

test("a handoff is found by its token", () => {
  const token = handOff({ query: "select * from orders", connectionId: "c1" });
  expect(handoffOf(token)?.query).toBe("select * from orders");
  expect(handoffOf("nope")).toBeUndefined();
  expect(handoffOf(undefined)).toBeUndefined();
  expect(stem("machine_readings.csv")).toBe("machine_readings");
});
