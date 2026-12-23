import { create } from "@bufbuild/protobuf";
import { expect, test } from "bun:test";

import { ColumnSchema, CutoffSchema, ModelSchema } from "../api/gen/mimir/v1/model_pb";
import { current, device } from "./device-shared";

// device sends the worker what internal/device.Model reads, by its JSON
// names; a mismatch would make every column read as empty.
test("device describes a model the way the browser runtime reads it", () => {
  const m = create(ModelSchema, {
    id: "m1",
    version: "abc",
    name: "Who renews",
    architecture: "table-mlp",
    inputShape: [3n],
    labels: ["no", "yes"],
    columns: [create(ColumnSchema, { name: "plan", kind: "category", values: ["basic", "pro"] }), create(ColumnSchema, { name: "seats", kind: "number", fill: 12, reads: "comma", blank: true })],
  });
  expect(device(m)).toEqual({
    id: "m1",
    version: "abc",
    architecture: "table-mlp",
    inputShape: [3],
    labels: ["no", "yes"],
    features: [],
    columns: [{ name: "plan", kind: "category", values: ["basic", "pro"], fill: 0, reads: "", blank: false }, { name: "seats", kind: "number", values: [], fill: 12, reads: "comma", blank: true }],
  });
});

// A yes/no model's cut-off goes with it, in the JSON internal/device.Cutoff
// reads, and a saved copy with another cut-off needs saving again even
// with the same weights.
test("a saved model answers by the cut-off the server has", () => {
  const plain = create(ModelSchema, { id: "m1", version: "abc", architecture: "table-mlp", labels: ["no", "yes"] });
  const cut = create(ModelSchema, { ...plain, cutoff: create(CutoffSchema, { label: "yes", percent: 30 }) });
  expect(device(plain)).not.toHaveProperty("cutoff");
  expect(device(cut).cutoff).toEqual({ label: "yes", percent: 30 });
  expect(current(plain, plain)).toBe(true);
  expect(current(cut, create(ModelSchema, { ...cut, cutoff: create(CutoffSchema, { label: "yes", percent: 30 }) }))).toBe(true);
  expect(current(plain, cut)).toBe(false);
  expect(current(cut, plain)).toBe(false);
  expect(current(cut, create(ModelSchema, { ...cut, cutoff: create(CutoffSchema, { label: "yes", percent: 31 }) }))).toBe(false);
  expect(current(cut, create(ModelSchema, { ...cut, cutoff: create(CutoffSchema, { label: "no", percent: 30 }) }))).toBe(false);
  expect(current(plain, create(ModelSchema, { ...plain, version: "def" }))).toBe(false);
});
