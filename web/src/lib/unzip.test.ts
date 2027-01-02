import { expect, test } from "bun:test";
import { listZip } from "./unzip";
import { zip } from "./zip";

const text = (s: string) => new TextEncoder().encode(s);

test("listZip reads back what zip packed", async () => {
  const packed = zip([{ path: "fruit/apple/1.jpg", data: text("one") }, { path: "fruit/jeruk bali/é.png", data: text("three") }]);
  const files = await listZip(new Blob([packed as BlobPart]));
  expect(files.map((f) => [f.path, f.size])).toEqual([["fruit/apple/1.jpg", 3], ["fruit/jeruk bali/é.png", 5]]);
  expect(await Promise.all(files.map(async (f) => (await f.open()).text()))).toEqual(["one", "three"]);
});

test("listZip finds the end of a ZIP with a comment", async () => {
  const packed = zip([{ path: "a.jpg", data: text("one") }]);
  const noted = new Uint8Array([...packed, ...text("made by hand")]);
  new DataView(noted.buffer).setUint16(packed.length - 2, 12, true);
  expect((await listZip(new Blob([noted]))).map((f) => f.path)).toEqual(["a.jpg"]);
});

test.skipIf(!Bun.which("zip"))("listZip reads packed files and leaves folders out", async () => {
  const dir = (await Bun.$`mktemp -d`.text()).trim();
  const long = "photos of a harbour ".repeat(1000);
  await Bun.write(`${dir}/in/harbour/1.jpg`, long);
  await Bun.write(`${dir}/in/data.csv`, "photo,price\n1.jpg,3\n");
  await Bun.$`zip -qr ../out.zip harbour data.csv`.cwd(`${dir}/in`);
  const files = await listZip(Bun.file(`${dir}/out.zip`));
  expect(files.map((f) => f.path).sort()).toEqual(["data.csv", "harbour/1.jpg"]);
  const photo = files.find((f) => f.path.endsWith("1.jpg"))!;
  expect(photo.size).toBe(long.length);
  expect(await (await photo.open()).text()).toBe(long);
});

test.skipIf(!Bun.which("python3"))("listZip reads a ZIP written for files of any size", async () => {
  const dir = (await Bun.$`mktemp -d`.text()).trim();
  // Python writes the sizes in the extra field when it is told to expect them.
  const script = `
import zipfile
with zipfile.ZipFile("${dir}/big.zip", "w") as z:
    for n in range(70000):
        i = zipfile.ZipInfo("f/%d.jpg" % n)
        if n == 69999:
            with z.open(i, "w", force_zip64=True) as f: f.write(b"last")
        else:
            z.writestr(i, b"x")
`;
  await Bun.$`python3 -I -c ${script}`;
  const files = await listZip(Bun.file(`${dir}/big.zip`));
  expect(files.length).toBe(70_000);
  expect(await (await files.at(-1)!.open()).text()).toBe("last");
});

test("listZip says so when it is no ZIP, or cut short", async () => {
  await expect(listZip(new Blob(["a photo, not a ZIP"]))).rejects.toThrow("can't be read");
  const packed = zip([{ path: "a.jpg", data: text("one") }]);
  await expect(listZip(new Blob([packed.slice(0, -4) as BlobPart]))).rejects.toThrow("can't be read");
});
