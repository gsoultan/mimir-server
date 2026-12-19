import { expect, test } from "bun:test";

import { roughly } from "./estimate";

test("roughly", () => {
  expect(roughly(20)).toBe("about 20 seconds");
  expect(roughly(2)).toBe("a few seconds");
  expect(roughly(40 * 60 + 10)).toBe("about 40 minutes");
  expect(roughly(60)).toBe("about 1 minute");
  expect(roughly(3 * 3600 + 600)).toBe("about 3 hours");
  expect(roughly(5 * 86400)).toBe("about 5 days");
});
