import type { Column } from "../api/gen/mimir/v1/model_pb";

// numberRange is the range a number column's slider runs over: its
// smallest and largest numbers in the examples, or for a model taught
// before those were kept, a guess around its average. Either way it holds
// the row's own number v. The server's `number_range` in flips.rs
// guesses the same.
export function numberRange(c: Column, v: number): [number, number] {
  let lo = c.min;
  let hi = c.max;
  if (hi <= lo) {
    const span = Math.max(Math.abs(c.fill), Math.abs(v), 1);
    if (c.fill >= 0 && v >= 0) [lo, hi] = [0, Math.max(2 * c.fill, 2 * v, 1)];
    else [lo, hi] = [Math.min(c.fill, v) - span, Math.max(c.fill, v) + span];
  }
  return [Math.min(lo, v), Math.max(hi, v)];
}

// sliderStep is a round step for a slider from lo to hi: whole numbers
// when the range and the row's number v are whole and it spans at least 5
// (as the server's wholeRange reads it), else about a hundredth of it.
export function sliderStep(lo: number, hi: number, v: number): number {
  if (Number.isInteger(lo) && Number.isInteger(hi) && Number.isInteger(v) && hi - lo >= 5) return Math.max(1, 10 ** Math.floor(Math.log10((hi - lo) / 100)));
  const raw = (hi - lo) / 100 || 0.01;
  return 10 ** Math.floor(Math.log10(raw));
}

// movable says whether a what-if can move a column: numbers, categories
// and yes/no. Free text and keys stay as they were asked.
export const movable = (c: Column) => c.kind === "number" || c.kind === "category" || c.kind === "yesno";

// columnLabel turns a column name like air_temp_c into "Air temp c".
export function columnLabel(name: string) {
  const s = name.replace(/[_-]+/g, " ").trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}
