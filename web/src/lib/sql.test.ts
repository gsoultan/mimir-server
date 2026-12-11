import { describe, expect, test } from "bun:test";

import type { DbTable } from "../api/gen/mimir/v1/connection_pb";
import { aliasesOf, problemsOf } from "./sql";

const col = (name: string, more: object = {}) => ({ name, type: "int", kind: "number", nullable: false, key: false, indexed: false, large: false, refTable: "", refColumn: "", ...more });
const tables = [
  { name: "customers", rows: 12400n, columns: [col("customer_id", { key: true }), col("last_order_days"), col("region_id", { refTable: "regions", refColumn: "id" })] },
  { name: "regions", rows: 34n, columns: [col("id", { key: true }), col("name", { kind: "text" })] },
] as unknown as DbTable[];

describe("aliasesOf", () => {
  test("reads names and aliases", () => {
    const a = aliasesOf("SELECT * FROM customers c JOIN regions AS r ON r.id = c.region_id WHERE c.active", tables);
    expect(a.get("c")?.name).toBe("customers");
    expect(a.get("r")?.name).toBe("regions");
    expect(a.get("customers")?.name).toBe("customers");
  });
  test("a keyword after the table is not an alias", () => {
    expect(aliasesOf("SELECT * FROM customers WHERE 1=1", tables).has("where")).toBe(false);
  });
});

describe("problemsOf", () => {
  test("a right query has none", () => {
    expect(problemsOf("SELECT c.customer_id, r.name FROM customers c JOIN regions r ON r.id = c.region_id", tables)).toEqual([]);
  });
  test("a misspelled column gets a fix", () => {
    const q = "SELECT c.last_order_day FROM customers c";
    const [p] = problemsOf(q, tables);
    expect(p?.fix).toBe("last_order_days");
    expect(q.slice(p!.from, p!.to)).toBe("last_order_day");
  });
  test("a misspelled table gets a fix", () => {
    const [p] = problemsOf("SELECT * FROM custmers", tables);
    expect(p?.fix).toBe("customers");
  });
  test("names inside strings and WITH are fine", () => {
    expect(problemsOf("WITH x AS (SELECT 1) SELECT 'c.nope' FROM x", tables)).toEqual([]);
  });
  test("without tables there is nothing to check", () => {
    expect(problemsOf("SELECT * FROM anything", [])).toEqual([]);
  });
});
