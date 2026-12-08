import { create } from "@bufbuild/protobuf";
import { describe, expect, test } from "bun:test";

import { ClassScoreSchema, ConfusionRowSchema, RunReportSchema, TaughtScoresSchema } from "../api/gen/mimir/v1/training_pb";
import { fromAUC, fromShare, overall, positive } from "./grade";
import { scores, tiles } from "./testscores";

describe("grades", () => {
  test("share removed", () => {
    expect([-0.2, 0.1, 0.45, 0.7, 0.91].map(fromShare)).toEqual([0, 1, 2, 3, 4]);
  });
  test("AUC", () => {
    expect([0.5, 0.62, 0.75, 0.85, 0.95].map(fromAUC)).toEqual([0, 1, 2, 3, 4]);
  });
});

// The yes/no mockup: 962 customers, 120 of whom left.
const churn = create(RunReportSchema, {
  kind: "class", examples: 962n, accuracy: 887 / 962, balancedAccuracy: 0.83, auc: 0.89, logLoss: 0.24, baseLogLoss: 0.38,
  baseline: 842 / 962, baselineLabel: "stays",
  classes: [
    create(ClassScoreSchema, { label: "stays", precision: 803 / 839, recall: 803 / 842, f1: 0.96, support: 842n }),
    create(ClassScoreSchema, { label: "leaves", precision: 84 / 123, recall: 0.7, f1: 0.69, support: 120n }),
  ],
  confusion: [create(ConfusionRowSchema, { counts: [803n, 39n] }), create(ConfusionRowSchema, { counts: [36n, 84n] })],
  taught: create(TaughtScoresSchema, { examples: 3000n, accuracy: 0.95 }),
});

describe("a yes/no model", () => {
  test("is about the rarer answer", () => expect(positive(churn)).toBe(1));
  test("is graded by AUC", () => expect(overall(churn)).toEqual({ grade: 3, few: false, gap: undefined }));
  test("warns that accuracy flatters it", () => {
    const acc = scores(churn).find((s) => s.id === "accuracy");
    expect(acc?.warn).toBeDefined();
  });
  test("shows accuracy, recall and AUC big", () => expect(tiles(scores(churn)).map((s) => s.id)).toEqual(["accuracy", "recall", "auc"]));
  test("a model that only says the usual answer is worse than guessing", () => {
    const lazy = create(RunReportSchema, { ...churn, accuracy: 842 / 962, balancedAccuracy: 0.5, auc: 0.7 });
    expect(overall(lazy)?.grade).toBe(0);
  });
  test("learning by heart is a warning", () => {
    const heart = create(RunReportSchema, { ...churn, accuracy: 0.85, taught: create(TaughtScoresSchema, { examples: 3000n, accuracy: 1 }) });
    expect(overall(heart)?.gap).toBeCloseTo(0.15);
    expect(overall(churn)?.gap).toBeUndefined();
  });
});

describe("a number model", () => {
  const house = create(RunReportSchema, { kind: "number", examples: 412n, mae: 18.4, rmse: 24.7, r2: 0.91, within10: 0.74, baseMae: 61.2, baseRmse: 82.5, baseWithin10: 0.21, mape: 0.086, baseMape: 0.31 });
  test("is graded by R²", () => expect(overall(house)?.grade).toBe(4));
  test("MSE is only for comparing", () => expect(scores(house).find((s) => s.id === "mse")?.grade).toBeUndefined());
  test("few examples make it unsure", () => expect(overall(create(RunReportSchema, { ...house, examples: 38n }))?.few).toBe(true));
  test("shows MAE, R² and close answers big", () => expect(tiles(scores(house)).map((s) => s.id)).toEqual(["mae", "r2", "within10"]));
});
