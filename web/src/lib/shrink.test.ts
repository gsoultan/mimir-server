import { expect, test } from "bun:test";
import { bestSide, Plenty, rooms, sides, sources, spread } from "./shrink";
import { MaxZip, zip } from "./zip";

test("bestSide is the longest at which all fit", () => {
  const took = [[200, 80, 40], [400, 120, 60]];
  const all = (room: number) => sides.map(() => room);
  expect(bestSide(took, 10, all(3000))).toBe(sides[0]);
  expect(bestSide(took, 10, all(2999))).toBe(sides[1]);
  expect(bestSide(took, 10, all(500))).toBe(sides[2]);
  expect(bestSide(took, 10, all(499))).toBeUndefined();
  // Only the smallest may take more than is plenty.
  expect(bestSide(took, 10, [999, 999, 500])).toBe(sides[2]);
  expect(rooms.map((room) => room > Plenty)).toEqual([false, false, true]);
  expect(Math.max(...rooms)).toBeLessThan(MaxZip);
});

test("spread picks from the start to the end", () => {
  expect(spread([1, 2, 3], 5)).toEqual([1, 2, 3]);
  expect(spread([0, 1, 2, 3, 4, 5, 6, 7, 8, 9], 5)).toEqual([0, 2, 4, 6, 8]);
});

test("sources lists the files of a ZIP, or the files picked, without hidden ones", async () => {
  const data = new Blob(["a"]);
  const packed = new File([await zip([{ path: "cat/1.jpg", data }, { path: "__MACOSX/cat/1.jpg", data }, { path: "cat/.DS_Store", data }])], "photos.zip");
  expect((await sources([packed])).map((s) => s.path)).toEqual(["cat/1.jpg"]);
  expect((await sources([new File(["a"], "1.jpg"), new File(["bc"], "2.jpg")])).map((s) => [s.path, s.size])).toEqual([["1.jpg", 1], ["2.jpg", 2]]);
});
