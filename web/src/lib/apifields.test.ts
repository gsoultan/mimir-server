import { describe, expect, test } from "bun:test";

import { keyProblem, pending, saveBody, shownValue, type FieldSetting } from "./apifields";

const field = (over: Partial<FieldSetting>): FieldSetting => ({
  column: "Person", key: "person", default_key: "person", label: "Person", from: "result", type: "text", detected_type: "text", on: true, values: [], ...over,
});

describe("api fields", () => {
  test("numbers read with separators, yes or no as words, empty as a dash", () => {
    expect(shownValue(96170512, "integer")).toBe("96,170,512");
    expect(shownValue(77.56, "number")).toBe("77.56");
    expect(shownValue(true, "boolean")).toBe("Yes");
    expect(shownValue(false, "boolean")).toBe("No");
    expect(shownValue(null)).toBe("–");
    expect(shownValue("2026-12-22", "date")).toBe("Dec 22, 2026");
    expect(shownValue("4bad4ce9", "text")).toBe("4bad4ce9");
  });

  test("keys are snake_case and each its own", () => {
    expect(keyProblem("next_order", [])).toBe("");
    expect(keyProblem("Next Order", [])).not.toBe("");
    expect(keyProblem("2nd", [])).not.toBe("");
    expect(keyProblem("day", ["day"])).not.toBe("");
  });

  test("a suggestion is settled by turning off, switching or keeping", () => {
    const repeats = field({ suggestion: { kind: "repeats", column: "sales_person_name" } });
    expect(pending([repeats])).toHaveLength(1);
    expect(pending([{ ...repeats, on: false }])).toHaveLength(0);
    expect(pending([{ ...repeats, kept: true }])).toHaveLength(0);
    const flag = field({ column: "has_lid", type: "integer", detected_type: "integer", suggestion: { kind: "type", type: "boolean", reason: "only_0_1" } });
    expect(pending([{ ...flag, type: "boolean" }])).toHaveLength(0);
  });

  test("only what the person changed is saved", () => {
    const body = JSON.parse(saveBody([field({ key: "salesperson", on: false }), field({ column: "Day", key: "day", default_key: "day", type: "date", detected_type: "date" })]));
    expect(body.fields).toEqual([
      { column: "Person", key: "salesperson", type: "", on: false, kept: false },
      { column: "Day", key: "", type: "", on: true, kept: false },
    ]);
  });
});
