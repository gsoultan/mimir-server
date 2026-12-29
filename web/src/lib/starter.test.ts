import { readFileSync } from "node:fs";
import { expect, test } from "bun:test";

import { mainRs, setup } from "./starter";

test("the starting project is the example that is compiled", () => {
  const example = readFileSync(new URL("../../../rust/crates/mimir-worker/examples/starter.rs", import.meta.url), "utf8");
  expect(mainRs("my-model", "http://localhost:8080", "the question it was written for")).toBe(example);
});

test("the project is made with cargo", () => {
  expect(setup("my-model")).toBe("cargo new my-model && cd my-model\ncargo add mimir-worker --git https://github.com/gsoultan/mimir-server");
});
