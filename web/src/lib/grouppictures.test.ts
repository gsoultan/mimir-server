import { expect, test } from "bun:test";

import { apartness, bestFit, close, misfits, suggestion } from "./grouppictures";

const fits = [0.41, 0.62, 0.6, 0.35, 0.3, 0.28, 0.2].map((score, i) => ({ k: i + 2, score }));

test("apartness", () => {
  expect(apartness(0.7)).toBe("apart");
  expect(apartness(0.3)).toBe("clear");
  expect(apartness(0.1)).toBe("overlap");
  expect(apartness(-0.2)).toBe("overlap");
});

test("bestFit and suggestion", () => {
  expect(bestFit(fits)?.k).toBe(3);
  expect(bestFit([])).toBeUndefined();
  // Chosen is the best: offer the next best.
  expect(suggestion(fits, 3)).toBe(4);
  // Chosen by hand: offer the best.
  expect(suggestion(fits, 6)).toBe(3);
  expect(suggestion([{ k: 2, score: 0.5 }], 2)).toBeUndefined();
});

test("close", () => {
  expect(close(fits, 3)?.k).toBe(4);
  expect(close(fits, 2)).toBeUndefined();
  expect(close(fits, 9)).toBeUndefined();
});

test("misfits", () => {
  const bins = Array.from({ length: 20 }, (_, i) => BigInt(i < 10 ? 1 : 9));
  expect(misfits(bins)).toBeCloseTo(0.1);
  expect(misfits(Array(20).fill(0n))).toBe(0);
});
