import { describe, expect, test } from "bun:test";

import { atCut, bestCut, catches, closeness, cutCurve, exampleBin, focus, honestVerdict, honesty, lean, pairWins, ranges, rightWhenSaid, sureness, within, worstRange } from "./pictures";

// steps builds 100 steps of counts from a few placed ones.
function steps(real: Record<number, number>, other: Record<number, number>) {
  const r = Array(100).fill(0), o = Array(100).fill(0);
  for (const [k, v] of Object.entries(real)) r[+k] = v;
  for (const [k, v] of Object.entries(other)) o[+k] = v;
  return { real: r, other: o };
}

describe("label pictures", () => {
  // 10 real ones at 80%, 30 others at 20% and 10 others at 60%.
  const c = steps({ 80: 10 }, { 20: 30, 60: 10 });

  test("a cut-off counts what it says and misses", () => {
    expect(atCut(c, 50)).toEqual({ caught: 10, falseAlarms: 10, missed: 0, rightlyLeft: 30 });
    expect(atCut(c, 70)).toEqual({ caught: 10, falseAlarms: 0, missed: 0, rightlyLeft: 40 });
    expect(atCut(c, 90)).toEqual({ caught: 0, falseAlarms: 0, missed: 10, rightlyLeft: 40 });
  });

  test("the cut-off chart and its best balance", () => {
    const curve = cutCurve(c);
    expect(curve).toHaveLength(101);
    expect(curve[50]!.precision).toBe(0.5);
    expect(curve[95]!.precision).toBeUndefined();
    expect(bestCut(c)?.f1).toBe(1);
    expect(bestCut(c)!.cut).toBeGreaterThan(60);
    expect(bestCut(steps({}, { 20: 3 }))).toBeUndefined();
  });

  test("telling apart: perfectly, not at all, and nothing to tell", () => {
    expect(pairWins(c)).toBe(1);
    expect(pairWins(steps({ 20: 5 }, { 80: 5 }))).toBe(0);
    expect(pairWins(steps({ 50: 5 }, { 50: 5 }))).toBe(0.5);
    expect(pairWins(steps({}, { 50: 5 }))).toBeUndefined();
    expect(catches(steps({ 50: 5 }, {}))).toBeUndefined();
    expect(rightWhenSaid(steps({ 50: 5 }, {}))).toBeUndefined();
    const roc = catches(c)!;
    expect(roc[0]).toEqual([0, 0]);
    expect(roc.at(-1)).toEqual([1, 1]);
  });

  test("honest chances", () => {
    // At 75% three in four really have it: honest.
    const fair = sureness(steps({ 75: 30 }, { 75: 10 }));
    expect(fair[7]!.count).toBe(40);
    expect(fair[7]!.real).toBe(0.75);
    expect(honestVerdict(honesty(fair)!)).toBe("honest");
    expect(exampleBin(fair)?.from).toBe(0.7);
    // At 55% every one has it: surer than it says.
    expect(honestVerdict(honesty(sureness(steps({ 55: 20 }, {})))!)).toBe("modest");
    // At 95% only half have it: too sure.
    expect(honestVerdict(honesty(sureness(steps({ 95: 10 }, { 95: 10 })))!)).toBe("bold");
    expect(honesty(sureness(steps({}, {})))).toBeUndefined();
    expect(exampleBin(sureness(steps({ 75: 3 }, {})))).toBeUndefined();
  });

  test("the label a two-label model is about", () => {
    expect(focus([940n, 300n])).toBe(1);
    expect(focus([100n, 400n])).toBe(0);
    expect(focus([50n, 50n])).toBe(1);
    expect(focus([5n, 6n, 7n])).toBe(0);
  });
});

describe("number pictures", () => {
  const pts = Array.from({ length: 40 }, (_, i) => ({ real: i * 10, guess: i * 10 + (i >= 30 ? -30 : i % 2 ? 2 : -2) }));

  test("how close it gets", () => {
    expect(within(pts, 0.5)).toBe(2);
    expect(within(pts, 1)).toBe(30);
    expect(within([], 0.5)).toBe(0);
    const c = closeness(pts);
    expect(c[0]![1]).toBe(1 / 40);
    expect(c.at(-1)).toEqual([30, 1]);
  });

  test("which way it leans", () => {
    expect(lean(pts)).toBeCloseTo(-7.5);
    expect(lean([])).toBe(0);
  });

  test("ranges and the one it does worst on", () => {
    const rs = ranges(pts);
    expect(rs).toHaveLength(4);
    expect(rs.reduce((a, r) => a + r.count, 0)).toBe(40);
    const worst = worstRange(rs)!;
    expect(worst.lo).toBe(300);
    expect(worst.lean).toBe(-30);
    // Even misses everywhere: none stands out.
    expect(worstRange(ranges(pts.slice(0, 28)))).toBeUndefined();
    // Too few for four ranges.
    expect(ranges(pts.slice(0, 7))).toHaveLength(1);
    expect(ranges([])).toHaveLength(0);
  });
});
