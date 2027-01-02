// Reads the list of files in a ZIP, and each of them when it is asked for. The
// ZIP stays on the disk, so one of many gigabytes takes no memory.
import { Code, ConnectError } from "@connectrpc/connect";
import { t } from "../i18n";

// Inside is a file in a ZIP, not read yet.
export type Inside = { path: string; size: number; open: () => Promise<Blob> };

// The end of a ZIP is 22 bytes and a comment of up to 65,535; before it may be
// the 20 bytes that say where the end of a large one is.
const EndLength = 22;
const LocatorLength = 20;
const Farthest = EndLength + 65_535 + LocatorLength;

// The longest list of files that is read: that of a million of them.
const MaxList = 256 << 20;

const view = async (b: Blob) => new DataView(await b.arrayBuffer());

// refused is an error whose words are for the person who picked the file.
export const refused = (words: string) => new ConnectError(words, Code.InvalidArgument);
const bad = () => refused(t("That .zip file can't be read. It may be damaged, or not have arrived whole."));

// listZip lists the files in a ZIP, without its folders.
export async function listZip(file: Blob): Promise<Inside[]> {
  const from = Math.max(0, file.size - Farthest);
  const end = await view(file.slice(from));
  let at = end.byteLength - EndLength;
  while (at >= 0 && end.getUint32(at, true) !== 0x06054b50) at--;
  if (at < 0) throw bad();
  let count = end.getUint16(at + 10, true);
  let [length, start] = [end.getUint32(at + 12, true), end.getUint32(at + 16, true)];
  const before = at - LocatorLength;
  if (before >= 0 && end.getUint32(before, true) === 0x07064b50) {
    const where = Number(end.getBigUint64(before + 8, true));
    const far = await view(file.slice(where, where + 56));
    if (far.byteLength < 56 || far.getUint32(0, true) !== 0x06064b50) throw bad();
    [count, length, start] = [32, 40, 48].map((i) => Number(far.getBigUint64(i, true))) as [number, number, number];
  }
  if (length > MaxList || start + length > file.size) throw bad();
  return entries(file, await view(file.slice(start, start + length)), count);
}

function entries(file: Blob, list: DataView, count: number): Inside[] {
  const out: Inside[] = [];
  let at = 0;
  for (let i = 0; i < count; i++) {
    if (at + 46 > list.byteLength || list.getUint32(at, true) !== 0x02014b50) throw bad();
    const [flags, packing] = [list.getUint16(at + 8, true), list.getUint16(at + 10, true)];
    const [nameLength, moreLength, noteLength] = [28, 30, 32].map((n) => list.getUint16(at + n, true)) as [number, number, number];
    const more = at + 46 + nameLength;
    const next = more + moreLength + noteLength;
    if (next > list.byteLength) throw bad();
    const big = large(list, more, moreLength, [list.getUint32(at + 24, true), list.getUint32(at + 20, true), list.getUint32(at + 42, true)]);
    const path = nameOf(new Uint8Array(list.buffer, list.byteOffset + at + 46, nameLength), (flags & 0x0800) !== 0).replaceAll("\\", "/");
    const [size, packed, offset] = big;
    if (!path.endsWith("/")) out.push({ path, size, open: () => unpacked(file, offset, packed, packing, (flags & 1) !== 0) });
    at = next;
  }
  return out;
}

// large reads the sizes and the place that don't fit in 4 bytes, which are in
// an extra field, in this order and only those that don't fit.
function large(list: DataView, from: number, length: number, small: [number, number, number]): [number, number, number] {
  if (!small.includes(0xffffffff)) return small;
  let at = from;
  const end = from + length;
  while (at + 4 <= end) {
    const [id, n] = [list.getUint16(at, true), list.getUint16(at + 2, true)];
    if (id === 1) {
      let p = at + 4;
      return small.map((v) => {
        if (v !== 0xffffffff) return v;
        if (p + 8 > Math.min(end, at + 4 + n)) throw bad();
        p += 8;
        return Number(list.getBigUint64(p - 8, true));
      }) as [number, number, number];
    }
    at += 4 + n;
  }
  throw bad();
}

// nameOf reads a name. One that doesn't say it is UTF-8 mostly is all the same;
// if not, any reading tells the files and folders apart.
function nameOf(b: Uint8Array, says: boolean): string {
  try { return new TextDecoder("utf-8", { fatal: !says }).decode(b); } catch { return new TextDecoder("windows-1252").decode(b); }
}

// unpacked is what a file in the ZIP holds.
async function unpacked(file: Blob, offset: number, length: number, packing: number, secret: boolean): Promise<Blob> {
  if (secret) throw refused(t("That .zip file needs a password. Pack the photos again without one."));
  const head = await view(file.slice(offset, offset + 30));
  if (head.byteLength < 30 || head.getUint32(0, true) !== 0x04034b50) throw bad();
  const start = offset + 30 + head.getUint16(26, true) + head.getUint16(28, true);
  const held = file.slice(start, start + length);
  if (held.size !== length) throw bad();
  if (packing === 0) return held;
  if (packing !== 8) throw bad();
  try { return await new Response(held.stream().pipeThrough(new DecompressionStream("deflate-raw"))).blob(); } catch { throw bad(); }
}
