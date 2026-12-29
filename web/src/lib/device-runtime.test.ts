import { expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";

import { Runtime } from "./device-runtime";

// The built runtime; scripts/wasm.sh makes it.
const built = new URL("../../dist/wasm/", import.meta.url).pathname;
const wasm = existsSync(built) ? readdirSync(built).find((f) => f.endsWith(".wasm")) : undefined;
// Models the server taught, and what it answered.
const models = new URL("../../../rust/crates/mimir-arch/testdata/models/", import.meta.url).pathname;

type Kept = { arch: string; shape: number[]; labels: string[]; features: string[]; columns: unknown[]; asked: { fields: Record<string, string>; output: number[] }[] };

test.if(!!wasm)("a model answers in the browser as it does on the server", async () => {
  const r = await Runtime.start(readFileSync(built + wasm));
  const kept = JSON.parse(gunzipSync(readFileSync(`${models}number-boost.json.gz`)).toString()) as Kept;
  const weights = gunzipSync(readFileSync(`${models}number-boost.mim.gz`));
  const model = { id: "m1", version: "v1", architecture: kept.arch, inputShape: kept.shape, labels: kept.labels, features: kept.features, columns: kept.columns };

  const ask = (fields: Record<string, string>) => r.predict("m1", { fields, topK: 3 });
  expect(() => ask({})).toThrow("Load the model first.");
  expect(() => r.load(JSON.stringify(model), new Uint8Array([1, 2, 3]))).toThrow();
  r.load(JSON.stringify(model), weights);
  expect(kept.asked.length).toBeGreaterThan(0);
  for (const q of kept.asked) {
    const a = ask(q.fields);
    expect(a.number).toBe(true);
    expect(a.value).toBeCloseTo(q.output[0]!, 2);
  }
  expect(() => ask({ "no such column": "1" })).toThrow("no column");
  r.unload("m1");
  expect(() => ask({})).toThrow("Load the model first.");
});
