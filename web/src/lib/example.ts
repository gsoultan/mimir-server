import type { Column } from "../api/gen/mimir/v1/model_pb";

// yesNo reads a yes/no cell the way the server does: yes, y, true, t or
// 1 are yes; anything else is no.
const yesNo = (s: string) => (["yes", "y", "true", "t", "1"].includes(s.trim().toLowerCase()) ? "yes" : "no");

// roundLike rounds a made-up number to a precision its column's range
// suits: whole numbers for whole ranges or wide ones, else a decimal or
// two.
function roundLike(v: number, min: number, max: number) {
  const span = max - min;
  if (span >= 10 || (Number.isInteger(min) && Number.isInteger(max) && span >= 2)) return Math.round(v);
  if (span >= 1) return Math.round(v * 10) / 10;
  return Math.round(v * 100) / 100;
}

// exampleRow fills one example for columns: each from row, a real row of
// the model's examples by column name, where it holds the column; else
// made up from what the model knows of the column: a number somewhere in
// its range, any one of a category's values, yes or no. A text column
// without a real cell stays empty. random returns a number from 0 up to
// 1, as Math.random.
export function exampleRow(columns: Column[], row: Record<string, string> = {}, random: () => number = Math.random) {
  const v: Record<string, number | string> = {};
  const any = <T,>(xs: T[]) => xs[Math.min(Math.floor(random() * xs.length), xs.length - 1)]!;
  for (const c of columns) {
    const real = row[c.name];
    if (real !== undefined && real.trim() !== "") {
      const n = Number(real);
      if (c.kind === "number" && Number.isFinite(n)) v[c.name] = n;
      else if (c.kind === "yesno") v[c.name] = yesNo(real);
      else if (c.kind !== "number") v[c.name] = real;
      if (c.name in v) continue;
    }
    if (c.kind === "number") {
      const known = c.max > c.min;
      const n = known ? c.min + random() * (c.max - c.min) : c.fill;
      v[c.name] = known ? roundLike(n, c.min, c.max) : Math.abs(n) >= 10 ? Math.round(n) : Math.round(n * 10) / 10;
    } else if (c.kind === "yesno") v[c.name] = random() < 0.5 ? "yes" : "no";
    else if (c.kind !== "text" && c.values.length > 0) v[c.name] = any(c.values);
  }
  return v;
}
