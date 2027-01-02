import { expect, test } from "bun:test";

import { MediaView } from "../api/gen/mimir/v1/training_pb";
import { badFolder, fileName, lopsided, sameFolder, undoing } from "./folders";

const at = (...folders: string[]) => folders.map((folder, i) => ({ name: `new/${i}.jpg`, folder }));

test("a move from one folder is taken back in one step", () => {
  expect(undoing(MediaView.FOLDER, at("cat", "cat"))).toEqual([
    { names: ["new/0.jpg", "new/1.jpg"], to: { case: "folder", value: "cat" } },
  ]);
});

test("those of several folders each go back to their own", () => {
  expect(undoing(MediaView.MOVED, at("cat", "dog", "cat"))).toEqual([
    { names: ["new/0.jpg", "new/2.jpg"], to: { case: "folder", value: "cat" } },
    { names: ["new/1.jpg"], to: { case: "folder", value: "dog" } },
  ]);
});

test("one left out is left out again, and one in no folder goes back to none", () => {
  expect(undoing(MediaView.LEFT_OUT, at(""))[0]?.to).toEqual({ case: "leaveOut", value: true });
  expect(undoing(MediaView.LOOSE, at(""))[0]?.to).toEqual({ case: "noFolder", value: true });
});

test("folders are lopsided from five times as many on", () => {
  const of = (...counts: number[]) => lopsided(counts.map((n, i) => ({ name: `f${i}`, count: BigInt(n) })));
  expect(of(20, 100, 50)).toEqual({ most: "f1", least: "f0", times: 5 });
  expect(of(21, 100)).toBeUndefined();
  expect(of(3)).toBeUndefined();
  expect(of()).toBeUndefined();
});

test("a file's name is the end of its path", () => {
  expect(fileName("cat/old/1.jpg")).toBe("1.jpg");
  expect(fileName("1.jpg")).toBe("1.jpg");
});

test("a folder's name has no slash in it and starts with no dot", () => {
  expect(["cat", "red cat", "v1.2"].some(badFolder)).toBe(false);
  expect(["a/b", "a\\b", ".hidden", "a\tb"].every(badFolder)).toBe(true);
});

test("folders that differ in their capitals are one", () => {
  expect(sameFolder(" Cat ", ["dog", "cat"])).toBe("cat");
  expect(sameFolder("bird", ["dog", "cat"])).toBeUndefined();
});
