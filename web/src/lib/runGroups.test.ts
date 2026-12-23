import { create } from "@bufbuild/protobuf";
import { timestampFromMs } from "@bufbuild/protobuf/wkt";
import { describe, expect, test } from "bun:test";

import { JobSchema, JobStatus } from "../api/gen/mimir/v1/training_pb";
import { VisitForecastSchema, VisitPlanSchema } from "../api/gen/mimir/v1/visit_pb";
import { forecastOf, groupRuns, repeats, sameNames, taughtThrough } from "./runGroups";

const job = (id: string, at: number, more: Record<string, unknown> = {}) =>
  create(JobSchema, { id, name: "Digits", status: JobStatus.SUCCEEDED, createTime: timestampFromMs(at), ...more });

describe("groupRuns", () => {
  test("a model's keep-learning passes share one row, newest first", () => {
    const first = job("a", 1, { modelId: "m1", repeatSeconds: 604800n });
    const pass = job("b", 2, { modelId: "m1", parentId: "a" });
    const other = job("c", 3, { name: "Prices", modelId: "m2" });
    const g = groupRuns([first, pass, other], [], []);
    expect(g.map((x) => [x.name, x.runs.map((r) => r.id)])).toEqual([["Prices", ["c"]], ["Digits", ["b", "a"]]]);
    expect(repeats(g[1]!)).toBe(true);
  });

  test("runs go under the forecast that started them, even two with one name", () => {
    const f1 = create(VisitForecastSchema, { id: "f1", name: "Reorder", question: "amount", amountJobId: "j2" });
    const f2 = create(VisitForecastSchema, { id: "f2", name: "Reorder", question: "amount", amountJobId: "j3" });
    const runs = [job("j1", 1, { name: "Reorder", forecastId: "f1" }), job("j2", 2, { name: "Reorder", forecastId: "f1" }), job("j3", 3, { name: "Reorder" })];
    const g = groupRuns(runs, [f1, f2], []);
    expect(g.map((x) => [x.key, x.runs.map((r) => r.id)])).toEqual([["forecast:f2", ["j3"]], ["forecast:f1", ["j2", "j1"]]]);
    expect(sameNames(g).get("reorder")).toBe(2);
  });

  test("a run from before runs named their history is found by its name and what taught it", () => {
    const live = create(VisitForecastSchema, { id: "f1", name: "Buys again", question: "chance", chanceJobId: "j9", history: {} });
    const orders = create(VisitForecastSchema, { id: "f2", name: "Buys again", question: "chance" });
    const old = job("j1", 1, { name: "Buys again", description: "Taught from a history; a solution asks it by id." });
    expect(forecastOf(old, [orders, live])?.id).toBe("f1");
    // Its history was deleted: nothing fits, but how it was taught is known.
    expect(forecastOf(old, [orders])).toBeUndefined();
    expect(taughtThrough(old.description)).toBe("history");
    expect(taughtThrough("Sorts fruit")).toBeUndefined();
  });

  test("a plan shows only while it is made again on its own", () => {
    const on = create(VisitPlanSchema, { id: "p1", name: "Weekly visits", repeatSeconds: 604800n });
    const off = create(VisitPlanSchema, { id: "p2", name: "Once" });
    expect(groupRuns([], [], [on, off]).map((x) => x.key)).toEqual(["plan:p1"]);
  });
});
