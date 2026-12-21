import { describe, expect, test } from "bun:test";

import { sayFor, type SayLine } from "./SayEditor";

const lines: SayLine[] = [
  { what: "share", op: "at_least", value: 80, text: "Hampir semua ({share}) membeli {item}" },
  { what: "usual", op: "under", value: 3, text: "{have} dari {of}: sedikit, {usual}" },
  { what: "always", op: "", value: 0, text: "{have} of {of} buy {item} within {km} km" },
];

describe("sayFor", () => {
  test("takes the first line that holds, as the server does", () => {
    expect(sayFor(lines, { item: "yeast", have: 8, of: 10, usual: "6", km: "5" })).toBe("Hampir semua (80%) membeli yeast");
    expect(sayFor(lines, { item: "butter", have: 1, of: 2, usual: "2", km: "5" })).toBe("1 dari 2: sedikit, 2");
    expect(sayFor(lines, { item: "sugar", have: 7, of: 10, usual: "50", km: "5" })).toBe("7 of 10 buy sugar within 5 km");
  });
  test("skips a usual line without an amount, and says nothing when none holds", () => {
    expect(sayFor(lines.slice(1), { item: "x", have: 1, of: 2, usual: "", km: "" })).toBe("1 of 2 buy x within  km");
    expect(sayFor(lines.slice(0, 1), { item: "x", have: 1, of: 2, usual: "", km: "" })).toBe("");
  });
});
