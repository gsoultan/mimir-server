import { describe, expect, test } from "bun:test";

import { bestPass, gapSays, margin, moreSays, steadySays } from "./studypictures";

const p = (rows: number, test: number, learned: number) => ({ rows, test, learned });

describe("moreSays", () => {
  test("too few points say nothing", () => {
    expect(moreSays([])).toBeUndefined();
    expect(moreSays([p(100, 0.8, 0.9)])).toBeUndefined();
  });
  test("still rising", () => {
    expect(moreSays([p(250, 0.7, 0.9), p(500, 0.75, 0.9)])?.kind).toBe("yes");
  });
  test("rising slowly", () => {
    const got = moreSays([p(2500, 0.86, 0.98), p(5000, 0.87, 0.97)]);
    expect(got?.kind).toBe("little");
    expect(got?.gain).toBeCloseTo(0.01);
  });
  test("flat or falling says no and never a loss", () => {
    expect(moreSays([p(250, 0.9, 1), p(500, 0.9, 1)])?.kind).toBe("no");
    const down = moreSays([p(250, 0.92, 1), p(500, 0.9, 1)]);
    expect(down?.kind).toBe("no");
    expect(down?.gain).toBe(0);
  });
  test("one noisy point doesn't decide it", () => {
    // Rising overall, though the last point dipped.
    expect(moreSays([p(100, 0.7, 1), p(200, 0.76, 1), p(300, 0.82, 1), p(400, 0.81, 1)])?.kind).toBe("yes");
  });
  test("the same number of rows twice can't be read as a slope", () => {
    expect(moreSays([p(40, 0.5, 1), p(40, 0.9, 1)])?.kind).toBe("no");
  });
});

describe("gapSays", () => {
  test("cases", () => {
    expect(gapSays([])).toBeUndefined();
    expect(gapSays([p(500, 0.9, 0.95)])).toBe("narrow");
    expect(gapSays([p(100, 0.6, 1), p(500, 0.62, 1)])).toBe("wide");
    expect(gapSays([p(100, 0.5, 1), p(500, 0.8, 0.95)])).toBe("closing");
  });
});

describe("steadySays", () => {
  test("none", () => expect(steadySays([], 0.9)).toBeUndefined());
  test("steady and in line", () => {
    const got = steadySays([0.871, 0.89, 0.902, 0.88, 0.885], 0.894);
    expect(got?.kind).toBe("steady");
    expect(got?.luck).toBeUndefined();
    expect(got?.lo).toBe(0.871);
    expect(got?.hi).toBe(0.902);
  });
  test("varies, and a lucky run", () => {
    expect(steadySays([0.7, 0.75, 0.8], 0.85)).toMatchObject({ kind: "varies", luck: "lucky" });
  });
  test("shaky, and an unlucky run", () => {
    expect(steadySays([0.5, 0.7, 0.8], 0.45)).toMatchObject({ kind: "shaky", luck: "unlucky" });
  });
});

describe("bestPass", () => {
  const pass = (n: number, test: number, learned: number) => ({ pass: n, test, learned });
  test("none", () => expect(bestPass([], 3)).toBeUndefined());
  test("more passes help", () => {
    const got = bestPass([pass(1, 0.7, 0.7), pass(2, 0.75, 0.76), pass(3, 0.8, 0.82), pass(4, 0.84, 0.86)], 2);
    expect(got).toMatchObject({ best: 4, kind: "more", remembers: false });
  });
  test("fewer passes help, and it starts to remember", () => {
    const got = bestPass([pass(1, 0.8, 0.8), pass(2, 0.88, 0.9), pass(3, 0.86, 0.95), pass(4, 0.83, 0.99)], 4);
    expect(got).toMatchObject({ best: 2, kind: "fewer", remembers: true });
  });
  test("near ties pick the fewest passes and call the run right", () => {
    const got = bestPass([pass(1, 0.8, 0.8), pass(2, 0.9, 0.9), pass(3, 0.903, 0.92)], 3);
    expect(got).toMatchObject({ best: 2, kind: "right" });
  });
  test("a run past the passes studied is judged on the last", () => {
    expect(bestPass([pass(1, 0.8, 0.8), pass(2, 0.9, 0.9)], 7)?.now).toBe(0.9);
  });
});

describe("margin", () => {
  test("cases", () => {
    expect(margin(0.5, 100)).toBeCloseTo(0.098, 3);
    expect(margin(1, 100)).toBe(0);
    expect(margin(0.8, 0)).toBe(0);
  });
});
