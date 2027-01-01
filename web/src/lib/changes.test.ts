import { expect, test } from "bun:test";
import type { DataChange } from "../api/gen/mimir/v1/model_pb";
import { inList, saysChange, toCheck } from "./changes";

const change = (c: Partial<DataChange>) => ({ column: "", summary: "", of: "", way: "", was: 0, now: 0, ...c }) as DataChange;

test("a column is said in the server's words", () => {
  expect(saysChange(change({ column: "age", summary: "Mostly 20 to 30." }))).toEqual({ title: "age", more: "Mostly 20 to 30." });
});

test("photos, sounds and answers are said in plain words", () => {
  const dark = change({ of: "photo", column: "light", way: "less", was: 60, now: 21.4 });
  expect(saysChange(dark)).toEqual({ title: "Darker than the examples", more: "21% on average, against 60%." });
  expect(toCheck(dark)).toBe("Check the light.");
  const loud = change({ of: "sound", column: "loudness", way: "more", was: -30, now: -12 });
  expect(saysChange(loud)).toEqual({ title: "Louder than the examples", more: "-12 dB on average, against -30 dB." });
  const unsure = change({ of: "answers", column: "sure", way: "less", was: 95, now: 60 });
  expect(saysChange(unsure)).toEqual({ title: "Less sure of its answers than at first", more: "60% on average in the last week, against 95% at first." });
});

test("numbers nobody can picture are left out", () => {
  expect(saysChange(change({ of: "photo", column: "warmth", way: "less", was: 19, now: 6 }))).toEqual({ title: "Bluer than the examples", more: "" });
});

test("several are named one after another", () => {
  const of = (column: string) => change({ of: "photo", column, way: "less" });
  expect(inList([of("contrast"), of("colour"), of("warmth")])).toBe("flatter, paler, and bluer");
  expect(inList([of("contrast")])).toBe("flatter");
});

test("what a newer server tells is not lost", () => {
  const noise = change({ of: "photo", column: "noise", way: "more", summary: "Noisier than the examples." });
  expect(saysChange(noise)).toEqual({ title: "noise", more: "Noisier than the examples." });
  expect(inList([noise])).toBe("noise");
});
