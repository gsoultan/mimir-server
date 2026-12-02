import { describe, expect, test } from "bun:test";

import { fieldsOf, filled, noFields, settingsOf, suggestName } from "./connections";

describe("connections", () => {
  test("a database needs its address, name and user", () => {
    expect(filled("postgres", noFields, "", false)).toBe(false);
    const f = { ...noFields, host: "db.example.com", database: "shop", user: "reader" };
    expect(filled("postgres", f, "", false)).toBe(true);
    // A pasted string kept whole needs only the string.
    expect(filled("mysql", { ...noFields, raw: true }, "", false)).toBe(false);
    expect(filled("mysql", { ...noFields, raw: true }, "", true)).toBe(true);
  });

  test("storage and web APIs", () => {
    const b = { ...noFields, bucket: "data", accessKeyId: "AK" };
    expect(filled("s3", b, "secret", false)).toBe(true);
    expect(filled("r2", b, "secret", false)).toBe(false);
    expect(filled("webapi", { ...noFields, address: "ftp://x" }, "", false)).toBe(false);
    expect(filled("webapi", { ...noFields, address: "https://api.example.com" }, "", false)).toBe(true);
    expect(filled("webapi", { ...noFields, address: "https://api.example.com", auth: "bearer" }, "", false)).toBe(false);
  });

  test("headers round trip and blank ones drop", () => {
    const s = settingsOf({ ...noFields, headers: [{ name: " Accept ", value: "text/csv" }, { name: "", value: "x" }], port: "" });
    expect(s.headers).toEqual({ Accept: "text/csv" });
    expect(s.port).toBe(0);
    expect(fieldsOf(s as never).headers).toEqual([{ name: "Accept", value: "text/csv" }]);
  });

  test("names suggest themselves", () => {
    expect(suggestName("postgres", { ...noFields, host: "db", database: "shop" })).toContain("shop");
    expect(suggestName("webapi", { ...noFields, address: "https://api.example.com/v1" })).toBe("api.example.com");
    expect(suggestName("sqlite", { ...noFields, path: "/srv/data/sales.db" })).toBe("sales.db");
  });
});
