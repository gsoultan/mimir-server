import { describe, expect, test } from "bun:test";

import type { Column } from "../api/gen/mimir/v1/model_pb";
import { numberRange, sliderStep } from "./whatif";

const col = (fill: number, min = 0, max = 0) => ({ name: "n", kind: "number", values: [], fill, min, max }) as unknown as Column;

describe("numberRange", () => {
  test("uses the range from the examples", () => expect(numberRange(col(5, 1, 9), 4)).toEqual([1, 9]));
  test("stretches to hold the row's number", () => expect(numberRange(col(5, 1, 9), 12)).toEqual([1, 12]));
  test("guesses from zero for a positive column without one", () => expect(numberRange(col(30), 20)).toEqual([0, 60]));
  test("guesses around the average for a negative one", () => expect(numberRange(col(-2), 1)).toEqual([-4, 3]));
});

describe("sliderStep", () => {
  test("whole numbers for a wide whole range", () => expect(sliderStep(0, 100, 40)).toBe(1));
  test("whole numbers for a short whole range", () => expect(sliderStep(0, 7, 5)).toBe(1));
  test("a hundredth of a small range", () => expect(sliderStep(-1.5, 1.5, 0)).toBe(0.01));
});
