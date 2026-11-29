import { describe, expect, test } from "bun:test";

import { closestPair, mapSays, middle, oneIn, pairSays, spreadSays } from "./datapictures";

describe("closestPair", () => {
  test("finds the closest pair either way", () => {
    const m = [1, 0.3, -0.9, 0.3, 1, 0.1, -0.9, 0.1, 1];
    expect(closestPair(["a", "b", "c"], m)).toEqual({ a: "a", b: "c", r: -0.9 });
  });
  test("needs two columns", () => {
    expect(closestPair(["a"], [1])).toBeUndefined();
    expect(closestPair([], [])).toBeUndefined();
  });
});

test("pairSays", () => {
  expect(pairSays(0.85)).toBe("same");
  expect(pairSays(-0.8)).toBe("same");
  expect(pairSays(0.6)).toBe("related");
  expect(pairSays(0.1)).toBe("apart");
});

test("mapSays", () => {
  // Two even answers: chance is a half.
  expect(mapSays(0.9, 0.5, false)).toBe("together");
  expect(mapSays(0.65, 0.5, false)).toBe("lean");
  expect(mapSays(0.52, 0.5, false)).toBe("mixed");
  // Uneven answers: agreeing 80% of the time is chance itself.
  expect(mapSays(0.8, 0.8, false)).toBe("mixed");
  expect(mapSays(1, 1, false)).toBe("mixed");
  expect(mapSays(0.7, 0, true)).toBe("together");
  expect(mapSays(0.3, 0, true)).toBe("lean");
  expect(mapSays(-0.1, 0, true)).toBe("mixed");
});

test("oneIn", () => {
  expect(oneIn(0.25)).toBe(4);
  expect(oneIn(0.6)).toBe(2);
  expect(oneIn(0.013)).toBe(77);
  expect(oneIn(0)).toBe(0);
});

test("spreadSays", () => {
  expect(spreadSays([50, 50], 100)).toEqual({ kind: "even", rarest: 0, share: 0.5 });
  expect(spreadSays([75, 25], 100)).toEqual({ kind: "uneven", rarest: 1, share: 0.25 });
  expect(spreadSays([97, 3], 100).kind).toBe("rare");
  expect(spreadSays([38, 33, 29], 100).kind).toBe("even");
  expect(spreadSays([40, 35, 25], 100).kind).toBe("uneven");
  // Answers past the 20 shown still count in the total.
  expect(spreadSays([10, 10], 100).kind).toBe("uneven");
  expect(spreadSays([], 0).kind).toBe("rare");
});

test("middle", () => {
  const bins = [0, 10, 20, 30, 40].map((from, i) => ({ from, to: from + 10, count: BigInt([5, 20, 50, 20, 5][i]!) }));
  expect(middle(bins)).toEqual([10, 40]);
  expect(middle([{ from: 3, to: 3, count: 9n }])).toEqual([3, 3]);
  expect(middle([{ from: 0, to: 1, count: 0n }])).toBeUndefined();
});
