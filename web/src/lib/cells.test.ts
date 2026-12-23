import { describe as group, expect, test } from "bun:test";

import { amount, emptyCell, fieldText, isDay, isoDay, separator, splitLine, yesNo } from "./cells";
import { parse, profile } from "./csv";

group("amount", () => {
  const read = (v: string, comma = false) => amount(v, comma)?.value;
  test("reads numbers however people write them", () => {
    for (const [cell, want] of [["1200", 1200], ["-3", -3], ["1,250.5", 1250.5], ["1.250.000", 1250000], ["1.250,50", 1250.5], ["Rp 1.250.000", 1250000], ["$40", 40], ["(500)", -500], ["12%", 12], ["1 250 000", 1250000], ["0,75", 0.75], ["1.2e6", 1.2e6], ["500-", -500]] as const) expect([cell, read(cell)]).toEqual([cell, want]);
  });
  test("one dot before three digits follows the column", () => {
    expect(read("1.250")).toBe(1.25);
    expect(read("1.250", true)).toBe(1250);
    expect(read("1,250")).toBe(1250);
    expect(read("1,250", true)).toBe(1.25);
    expect(read("Rp15.000,-", true)).toBe(15000);
  });
  test("leaves words, codes and phone numbers alone", () => {
    for (const v of ["", "abc", "A-12", "1.2.3", "12-05", "+6281234567", "10.20.30.40", "1,2,3"]) expect(read(v)).toBeUndefined();
  });
});

test("isDay and isoDay read days the Indonesian way", () => {
  for (const [v, want] of [["2026-12-31", "2026-12-31"], ["31/12/2026", "2026-12-31"], ["5-12-2026", "2026-12-05"], ["12/31/2026", "2026-12-31"], ["31 Desember 2026", "2026-12-31"], ["1 Mei 26", "2026-05-01"], ["2026-12-31 08:30:00 +07:00", "2026-12-31"], ["Dec 5, 2026", "2026-12-05"]] as const) {
    expect(isDay(v)).toBe(true);
    expect(isoDay(v)).toBe(want);
  }
  expect(isDay("1250")).toBe(false);
  expect(isoDay("31/02/2026")).toBe("");
});

test("yesNo and emptyCell know Indonesian and what programs write", () => {
  expect([yesNo("Ya"), yesNo("TIDAK"), yesNo("mungkin")]).toEqual([true, false, undefined]);
  expect(["NULL", "N/A", " - ", "", "none", "0"].map(emptyCell)).toEqual([true, true, true, true, false, false]);
});

group("separator", () => {
  test("finds semicolons, tabs and Excel's sep line", () => {
    expect(separator("a;b;c\n1;2,5;3\n").sep).toBe(";");
    expect(separator("a\tb\n1\t2\n").sep).toBe("\t");
    expect(separator("sep=;\r\na;b\r\n1;2\r\n")).toEqual({ sep: ";", from: 7 });
    expect(separator('a,b\n"x;y;z",2\n').sep).toBe(",");
  });
  test("parse uses it and empties cells that say nothing", () => {
    expect(parse("\ufeffsep=;\nid;harga\n1;2.500\n2;NULL\n")).toEqual({ columns: ["id", "harga"], rows: [["1", "2.500"], ["2", ""]] });
  });
  test("splitLine keeps a comma inside a pasted cell", () => {
    expect(splitLine("Budi\t1,5\t3")).toEqual(["Budi", "1,5", "3"]);
    expect(splitLine("Budi; 1,5")).toEqual(["Budi", "1,5"]);
    expect(splitLine("Budi, 5")).toEqual(["Budi", "5"]);
  });
});

test("profile reads an Indonesian file the way the server does", () => {
  const cols = profile(parse("tanggal;harga;berat;lunas;catatan\n31/12/2026;1.250;0,5;Ya;none\n1/1/2027;950;1,25;ya;kirim\n2/1/2027;12.500;n/a;Tidak;kirim\n3/1/2027;tidak ada;2,5;none;ambil\n"));
  expect(cols.map((c) => c.kind)).toEqual(["date", "number", "number", "yesno", "category"]);
  expect([cols[1]!.min, cols[1]!.max, cols[1]!.filled]).toEqual([950, 12500, 3]);
  expect([cols[2]!.min, cols[2]!.max, cols[2]!.filled]).toEqual([0.5, 2.5, 3]);
  expect(cols[3]!.top).toEqual([{ value: "Ya", count: 2 }, { value: "Tidak", count: 1 }]);
  expect(cols[3]!.alike).toEqual([]);
  expect(cols[4]!.filled).toBe(4);
});

test("profile keeps plain decimals and y/t columns right", () => {
  const cols = profile(parse("x,aktif\n1.125,Y\n0.5,T\n1250.75,Y\n"));
  expect([cols[0]!.min, cols[0]!.max]).toEqual([0.5, 1250.75]);
  expect(cols[1]!.top.map((x) => x.value)).toEqual(["ya", "tidak"]);
  expect(profile(parse("a\nnone\nna\n"))[0]!.kind).toBe("category");
});

test("fieldText never sends a decimal that reads as thousands", () => {
  const c = { kind: "number", reads: "comma" };
  expect([fieldText(c, 1.125), fieldText(c, -12.5), fieldText(c, 1250), fieldText({ kind: "number", reads: "usual" }, 1.125), fieldText(c, undefined)]).toEqual(["1.1250", "-12.5", "1250", "1.125", ""]);
});
