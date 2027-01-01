import { describe, expect, test } from "bun:test";

import { timesOver } from "./training";

describe("timesOver", () => {
  test("goes over a few photos more often, as the server does", () => {
    const of = (n: number) => timesOver(10, n);
    expect([0, 20, 150, 200, 300, 400, 600, 30_000].map(of)).toEqual([10, 40, 40, 30, 20, 15, 10, 10]);
    expect([timesOver(3, 100), timesOver(30, 200)]).toEqual([12, 90]);
  });
});
