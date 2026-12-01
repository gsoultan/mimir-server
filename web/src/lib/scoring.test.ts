import { create } from "@bufbuild/protobuf";
import { describe, expect, test } from "bun:test";

import { ArchitectureSchema, ColumnSchema, ModelSchema } from "../api/gen/mimir/v1/model_pb";
import { ScoringSchema } from "../api/gen/mimir/v1/scoring_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import { isVisitModel, progress, scores, statusText } from "./scoring";

describe("scores", () => {
  test("table models that answer with a label, number or list", () => {
    expect(scores(create(ArchitectureSchema, { input: "table", output: "class" }))).toBe(true);
    expect(scores(create(ArchitectureSchema, { input: "table", output: "" }))).toBe(true);
    expect(scores(create(ArchitectureSchema, { input: "table", output: "number" }))).toBe(true);
    expect(scores(create(ArchitectureSchema, { input: "table", output: "ranked" }))).toBe(true);
  });
  test("not photos, fixed shapes or writing", () => {
    expect(scores(create(ArchitectureSchema, { input: "image", output: "class" }))).toBe(false);
    expect(scores(create(ArchitectureSchema, { input: "table", output: "class", inputShape: [4n] }))).toBe(false);
    expect(scores(create(ArchitectureSchema, { input: "text", output: "text" }))).toBe(false);
    expect(scores(undefined)).toBe(false);
  });
});

describe("progress", () => {
  test("counts done rows, and is full once finished", () => {
    expect(progress(create(ScoringSchema, { status: JobStatus.RUNNING, rows: 200n, done: 50n }))).toBe(25);
    expect(progress(create(ScoringSchema, { status: JobStatus.RUNNING }))).toBe(0);
    expect(progress(create(ScoringSchema, { status: JobStatus.SUCCEEDED }))).toBe(100);
  });
  test("says what happened", () => {
    expect(statusText(create(ScoringSchema, { status: JobStatus.SUCCEEDED, done: 1200n, failed: 3n }))).toBe(`${(1200).toLocaleString()} rows answered, 3 couldn't be`);
    expect(statusText(create(ScoringSchema, { status: JobStatus.RUNNING }))).toBe("Reading the rows");
  });
});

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
