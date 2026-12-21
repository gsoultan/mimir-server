import { describe, expect, test } from "bun:test";

import { condProblem, kindOf, valuePair, mathColumns, mathWordsProblem, opsFor, parseNumber, renameColumn, stepsFor, stepsOf, uniqueColumns, type Column, type DecisionStep } from "./model";

describe("solution steps", () => {
  test("numbers are read as people write them", () => {
    expect(parseNumber("1,000,000")).toBe(1_000_000);
    expect(parseNumber("1.000.000")).toBe(1_000_000);
    expect(parseNumber("30%")).toBeCloseTo(0.3);
    expect(parseNumber("2 juta")).toBe(2_000_000);
    expect(parseNumber("1.5 billion")).toBe(1_500_000_000);
    expect(parseNumber("lots")).toBeUndefined();
  });

  test("a column's kind is guessed from its values", () => {
    expect(kindOf(["0.2", "0.9", ""])).toBe("chance");
    expect(kindOf(["1,000", "250"])).toBe("number");
    expect(kindOf(["2026-01-02", "2026-03-04"])).toBe("date");
    expect(kindOf(["yes", "No"])).toBe("yesno");
    expect(kindOf(["Retail", "12"])).toBe("words");
  });

  test("comparisons fit the column", () => {
    expect(opsFor("words").map((o) => o.value)).toContain("one_of");
    expect(opsFor("words").map((o) => o.value)).not.toContain("over");
    expect(opsFor("date").map((o) => o.value)).toContain("days_ago_over");
    expect(opsFor("number", false).map((o) => o.value)).not.toContain("top");
  });

  test("a condition says what is missing", () => {
    const cols: Column[] = [{ name: "debt", kind: "number", values: [], from: "list" }];
    expect(condProblem({ column: "debt", op: "over", value: "lots", value2: "", valueColumn: "" }, cols)).toContain("isn't a number");
    expect(condProblem({ column: "debt", op: "over", value: "1 billion", value2: "", valueColumn: "" }, cols)).toBe("");
  });

  test("steps save and read back the same", () => {
    const saved = stepsFor([
      { key: 1, kind: "math", name: "Value", math: "chance * amount", replace: false },
      {
        key: 2, kind: "decision", name: "Value", replace: true, layout: "if", pick: "", otherSay: "text", otherwise: "",
        branches: [{ key: 3, when: [{ column: "debt", op: "over", value: "1 billion", value2: "", valueColumn: "" }], match: "all", say: "math", label: "", math: "0" }],
      },
      {
        key: 4, kind: "decision", name: "Target", replace: false, layout: "pick", pick: "category", otherSay: "text", otherwise: "2,000,000",
        branches: [{ key: 5, when: [{ column: "category", op: "one_of", value: "Retail, Online", value2: "", valueColumn: "" }], match: "all", say: "text", label: "1,000,000", math: "" }],
      },
      { key: 6, kind: "keep", when: [{ column: "category", op: "equal", value: "Online", value2: "", valueColumn: "" }], match: "none" },
    ]);
    expect(saved[1]).toMatchObject({ name: "Value", replace: true, rules: [{ math: "0", when: [{ column: "debt", op: "over" }] }] });
    expect(saved[2]).toMatchObject({ pick: "category", otherwise: "2,000,000", rules: [{ label: "1,000,000", when: [{ column: "category", op: "one_of", value: "Retail, Online" }] }] });
    expect(saved[3]).toMatchObject({ kind: "keep", match: "none" });

    const back = stepsOf(saved.map((c: any) => ({ math: "", otherwise: "", kind: "", otherwiseMath: "", replace: false, when: [], match: "", pick: "", ...c, rules: (c.rules ?? []).map((r: any) => ({ label: "", column: "", op: "", value: "", math: "", match: "", ...r })) })));
    expect(back.map((s) => s.kind)).toEqual(["math", "decision", "decision", "keep"]);
    const pick = back[2] as DecisionStep;
    expect(pick.layout).toBe("pick");
    expect(pick.branches[0]?.when[0]?.value).toBe("Retail, Online");
  });

  test("a renamed answer is followed through steps and the result", () => {
    const steps = renameColumn([
      { key: 1, kind: "math", name: "Value", math: "[will they order?] * amount + will", replace: false },
      { key: 2, kind: "math", name: "will they order?", math: "[will they order?] * 2", replace: true },
      { key: 3, kind: "keep", when: [{ column: "will they order?", op: "is", value: "will they order?", value2: "", valueColumn: "" }], match: "all" },
    ], "will they order?", "how much?");
    expect(steps[0]).toMatchObject({ name: "Value", math: "[how much?] * amount + will" });
    expect(steps[1]).toMatchObject({ name: "how much?", math: "[how much?] * 2" });
    expect(steps[2]).toMatchObject({ when: [{ column: "how much?", value: "will they order?" }] });
    const result = renameColumn({ by: "score", keep: ["id", "score"], rules: [{ label: "score", column: "score" }] }, "score", "points");
    expect(result).toEqual({ by: "points", keep: ["id", "points"], rules: [{ label: "score", column: "points" }] });
    expect(renameColumn({ math: "score2 + score * 2" }, "score", "points")).toEqual({ math: "score2 + points * 2" });
  });
});

describe("math over an answer's words", () => {
  const cols: Column[] = [
    { name: "price", kind: "number", values: [], from: "list" },
    { name: "will they order?", kind: "chance", values: [], from: "answer" },
    { name: "will they order? why", kind: "words", values: [], from: "answer" },
  ];
  test("reads the columns math uses", () => {
    expect(mathColumns("round([will they order?] * 100) + price")).toEqual(["will they order?", "price"]);
  });
  test("points from the reasons to the answer's number", () => {
    expect(mathWordsProblem("[will they order? why] * 100", cols)).toBe("[will they order? why] holds words, not a number, so math can't use it. Use [will they order?] for the answer's number.");
    expect(mathWordsProblem("[will they order?] * 100", cols)).toBe("");
  });
});

describe("column names", () => {
  test("an answer named like a list column gives one column, so pick lists don't break", () => {
    const cols: Column[] = [
      { name: "likely", kind: "number", values: [], from: "list" },
      { name: "low", kind: "", values: [], from: "list" },
      { name: "likely", kind: "", values: [], from: "answer" },
    ];
    expect(uniqueColumns(cols).map((c) => `${c.from}:${c.name}`)).toEqual(["list:likely", "list:low"]);
  });
});

describe("value suggestion", () => {
  const ans = (name: string, kind: Column["kind"] = ""): Column => ({ name, kind, values: [], from: "answer" });
  test("an order forecast's answer is already chance × amount", () => {
    const p = valuePair([ans("Next order"), ans("Next order chance", "chance"), ans("Next order amount"), ans("Next order why", "words")]);
    expect(p.chance?.name).toBe("Next order chance");
    expect(p.amount?.name).toBe("Next order amount");
    expect(p.already?.name).toBe("Next order");
  });
  test("two questions, a chance and an amount, make a value", () => {
    const p = valuePair([ans("Will churn", "chance"), ans("Yearly revenue", "number")]);
    expect(p.chance?.name).toBe("Will churn");
    expect(p.amount?.name).toBe("Yearly revenue");
    expect(p.already).toBeUndefined();
  });
});
