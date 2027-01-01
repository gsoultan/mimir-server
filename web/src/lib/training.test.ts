import { describe, expect, test } from "bun:test";

import { JobStatus, type Job } from "../api/gen/mimir/v1/training_pb";
import { finishedWord, offBy, rightOf, timesOver, whyFailed } from "./training";

describe("timesOver", () => {
  test("goes over a few photos more often, as the server does", () => {
    const of = (n: number) => timesOver(10, n);
    expect([0, 20, 150, 200, 300, 400, 600, 30_000].map(of)).toEqual([10, 40, 40, 30, 20, 15, 10, 10]);
    expect([timesOver(3, 100), timesOver(30, 200)]).toEqual([12, 90]);
  });
});

describe("a finished run", () => {
  const run = (over: object) => ({
    status: JobStatus.SUCCEEDED, accuracy: 0.93, history: [{ accuracy: 0.9, typicalError: 4 }, { accuracy: 0.83, typicalError: 7 }], ...over,
  }) as unknown as Job;

  test("is scored by the model it made, one under way by its last pass", () => {
    expect(rightOf(run({}))).toBe(0.93);
    expect(rightOf(run({ status: JobStatus.RUNNING }))).toBe(0.83);
    expect(rightOf(run({ status: JobStatus.CANCELLED, history: [] }))).toBe(0);
  });

  test("says how many passes it took", () => {
    const of = (passes: number, epochs: number) => finishedWord(run({ history: Array(passes).fill({}), settings: { epochs } }));
    expect(of(1, 1)).toMatch(/after 1 pass\.$/);
    expect(of(10, 10)).toMatch(/after 10 passes\.$/);
    expect(of(18, 40)).toMatch(/after 18 of 40 passes, when it stopped getting better\.$/);
    // One that says how all of them went at once.
    expect(of(1, 3)).toMatch(/after 3 passes\.$/);
    expect(of(12, 10)).toMatch(/after 12 passes\.$/);
  });

  test("is off by what its report says", () => {
    expect(offBy(run({ report: { kind: "number", mae: 3 } }))).toBe(3);
    expect(offBy(run({ report: { kind: "number", mae: 0 } }))).toBe(7);
    expect(offBy(run({ report: { kind: "plan", mae: 3 } }))).toBe(7);
    expect(offBy(run({ history: [] }))).toBe(0);
  });
});

describe("whyFailed", () => {
  test("says why in a sentence", () => {
    const all: [string, string][] = [
      ["training: bad table: this kind of model takes more memory to teach than there is here", "This kind of model takes more memory to teach than there is here."],
      ["cluster: the worker couldn't do it: training: bad table: at most 30000 photos", "At most 30000 photos."],
      ["training: bad table: line 3: it has 4 cells and not 5", "Line 3: it has 4 cells and not 5."],
      // Names stay as they are.
      ["training: bad table: dog/2.png is missing from the ZIP", "dog/2.png is missing from the ZIP."],
      ['training: bad table: "price" has words in it', '"price" has words in it.'],
      ["The worker went away 3 times.", "The worker went away 3 times."],
      ["", ""],
    ];
    for (const [error, says] of all) expect(whyFailed(error)).toBe(says);
  });
});
