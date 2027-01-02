import { expect, test } from "bun:test";
import { bestSide, sides, sources, spread } from "./shrink";
import { zip } from "./zip";

test("bestSide is the longest at which all fit", () => {
  const took = [[200, 80, 40], [400, 120, 60]];
  expect(bestSide(took, 10, 3000)).toBe(sides[0]);
  expect(bestSide(took, 10, 2999)).toBe(sides[1]);
  expect(bestSide(took, 10, 500)).toBe(sides[2]);
  expect(bestSide(took, 10, 499)).toBeUndefined();
});

test("spread picks from the start to the end", () => {
  expect(spread([1, 2, 3], 5)).toEqual([1, 2, 3]);
  expect(spread([0, 1, 2, 3, 4, 5, 6, 7, 8, 9], 5)).toEqual([0, 2, 4, 6, 8]);
});

test("sources lists the files of a ZIP, or the files picked, without hidden ones", async () => {
  const data = new Uint8Array([1]);
  const packed = new File([zip([{ path: "cat/1.jpg", data }, { path: "__MACOSX/cat/1.jpg", data }, { path: "cat/.DS_Store", data }]) as BlobPart], "photos.zip");
  expect((await sources([packed])).map((s) => s.path)).toEqual(["cat/1.jpg"]);
  expect((await sources([new File(["a"], "1.jpg"), new File(["bc"], "2.jpg")])).map((s) => [s.path, s.size])).toEqual([["1.jpg", 1], ["2.jpg", 2]]);
});
