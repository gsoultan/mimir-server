import { expect, test } from "bun:test";
import { crc32, MaxZip, packed, pathOf, zip } from "./zip";

test("crc32 matches the known value", () => {
  const text = (s: string) => new TextEncoder().encode(s);
  expect(crc32(text("123456789"))).toBe(0xcbf43926);
  expect(crc32(text("6789"), crc32(text("12345")))).toBe(0xcbf43926);
});

test.skipIf(!Bun.which("unzip"))("zip stores files that unzip back", async () => {
  // The second is read in more than one piece.
  const large = new Uint8Array(9 << 20).map((_, i) => i % 251);
  const seen: number[] = [];
  const out = await zip([
    { path: "fruit/apple/1.jpg", data: new Blob([new Uint8Array([1, 2, 3])]) },
    { path: "fruit/pear/2.jpg", data: new Blob([large]) },
  ], (done) => seen.push(done));
  expect(seen).toEqual([0, 1]);
  const dir = await Bun.$`mktemp -d`.text();
  const file = `${dir.trim()}/x.zip`;
  await Bun.write(file, out);
  const list = await Bun.$`unzip -l ${file}`.text();
  expect(list).toContain("fruit/apple/1.jpg");
  expect(list).toContain("fruit/pear/2.jpg");
  const test = await Bun.$`unzip -t ${file}`.text();
  expect(test).toContain("No errors detected");
});

test("zip stops when it is told to", async () => {
  const files = ["1", "2"].map((n) => ({ path: `${n}.jpg`, data: new Blob([n]) }));
  const ctl = new AbortController();
  await expect(zip(files, () => ctl.abort(), ctl.signal)).rejects.toThrow();
});

test("packed takes one ZIP as it is, and nothing that is too large", async () => {
  const one = new File(["zip"], "photos.ZIP");
  expect(await packed([one])).toBe(one);
  const large = (name: string) => Object.defineProperty(new File([""], name), "size", { value: MaxZip + 1 });
  await expect(packed([large("photos.zip")])).rejects.toThrow("The limit is 1 GB.");
  await expect(packed([large("1.jpg")])).rejects.toThrow("Those files come to");
});

test("pathOf prefers the folder path", () => {
  const f = new File([""], "1.jpg");
  Object.defineProperty(f, "path", { value: "./fruit/apple/1.jpg" });
  expect(pathOf(f)).toBe("fruit/apple/1.jpg");
  expect(pathOf(new File([""], "2.jpg"))).toBe("2.jpg");
});
