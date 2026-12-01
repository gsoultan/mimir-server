import { create } from "@bufbuild/protobuf";
import { describe, expect, test } from "bun:test";
import { ArchitectureSchema, ColumnSchema, ModelSchema } from "../api/gen/mimir/v1/model_pb";
import { isVisitModel } from "./scoring";

const yesNo = create(ArchitectureSchema, { input: "table", output: "class" });
const number = create(ArchitectureSchema, { input: "table", output: "number" });
const range = create(ArchitectureSchema, { input: "table", output: "numbers" });
const model = (labels: string[], ...names: string[]) =>
  create(ModelSchema, { labels, columns: names.map((name) => create(ColumnSchema, { name, kind: "number" })) });

describe("isVisitModel", () => {
  test("offers the visit templates", () => {
    expect(isVisitModel(model(["no", "yes"], "segment", "visit_window_days"), yesNo)).toBe(true);
    expect(isVisitModel(model(["no", "yes"], "industry", "within_days"), yesNo)).toBe(true);
    expect(isVisitModel(model([], "avg_days_between_orders", "days_since_last_visit"), number)).toBe(true);
  });
  test("leaves out models about something else", () => {
    // A shop's "Will they buy again" and next year's spend read order
    // columns, not visits.
    expect(isVisitModel(model(["no", "yes"], "days_since_last_order", "orders_last_year"), yesNo)).toBe(false);
    expect(isVisitModel(model([], "spend_last_12m", "days_since_last_order"), number)).toBe(false);
    expect(isVisitModel(model([], "age", "bmi", "smoker"), number)).toBe(false);
    expect(isVisitModel(model(["no", "yes"], "age", "bmi"), yesNo)).toBe(false);
  });
  test("needs an answer that ranks", () => {
    expect(isVisitModel(model(["small", "large"], "days_since_last_visit"), yesNo)).toBe(false);
    expect(isVisitModel(model([], "days_since_last_visit"), range)).toBe(false);
    expect(isVisitModel(undefined, yesNo)).toBe(false);
  });
});
