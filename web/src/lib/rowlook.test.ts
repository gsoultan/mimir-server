import { expect, test } from "bun:test";

import { isId, label, longId, nameColumn, rowLook, shortId } from "./rowlook";

test("a name column is found for an id", () => {
  const cols = ["customer_id", "customer_name", "product_id", "product", "salesperson_name"];
  expect(nameColumn("customer_id", cols)).toBe("customer_name");
  expect(nameColumn("product_id", cols)).toBe("product");
  expect(nameColumn("outlet_id", [...cols, "name"])).toBe("");
  expect(nameColumn("outlet_id", [...cols, "name"], true)).toBe("name");
  expect(nameColumn("customer", ["customer"])).toBe("");
  expect(nameColumn("kode_toko", ["nama_toko"], true)).toBe("");
});

test("long ids are cut and others stay", () => {
  expect(shortId("9e993cb9-1a2b-4c3d-8e4f-0123456789ab")).toBe("9e993cb9…");
  expect(shortId("C-1024")).toBe("C-1024");
  expect(longId("Toko Maju")).toBe(false);
  expect(isId("customer_id")).toBe(true);
  expect(isId("paid")).toBe(false);
});

test("columns read as words", () => {
  expect(label("customer_name")).toBe("Customer name");
  expect(label("Next Reorder")).toBe("Next Reorder");
});

test("a row shows its name, what it is about and its answers", () => {
  const cols = ["customer_id", "customer_name", "product_id", "product_name", "latitude", "Next Reorder", "Next Reorder why", "Likely", "Value", "Action"];
  const added = (c: string) => ["Next Reorder", "Next Reorder why", "Likely", "Value", "Action"].includes(c);
  const words = (i: number) => [0, 1, 2, 3, 6, 9].includes(i);
  const at = (l: { title: number; sub: number; values: number[] }) => [cols[l.title], cols[l.sub], ...l.values.map((i) => cols[i])];
  expect(at(rowLook(cols, { key: "customer_id", added, words }))).toEqual(["customer_name", "product_name", "Likely", "Value", "Action"]);
  // The answer picked goes last.
  expect(at(rowLook(cols, { key: "customer_id", main: "Value", added, words }))).toEqual(["customer_name", "product_name", "Likely", "Action", "Value"]);
  // Before anything is asked, the list's own numbers show, not its place.
  expect(rowLook([...cols.slice(0, 5), "amount"], { added, words: (i) => i < 4 }).values).toEqual([5]);
});

test("a list with only ids still reads", () => {
  expect(rowLook(["id"], { added: () => false, words: () => true })).toEqual({ title: 0, sub: -1, values: [] });
  expect(rowLook(["customer_id", "product_id", "units"], { key: "customer_id", added: (c) => c === "units", words: (i) => i < 2 })).toEqual({ title: 0, sub: 1, values: [2] });
});
