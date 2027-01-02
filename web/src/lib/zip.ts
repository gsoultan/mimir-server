// Packs picked files into one ZIP before they are sent. Photos are compressed
// already, so they are stored as they are. The files stay on the disk: what is
// made here only says where each of them goes, so a gigabyte of photos takes no
// memory.
import { t } from "../i18n";
import { bytes } from "./format";
import { refused } from "./unzip";

const table = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

// crc32 is the checksum of data, which goes on from what came before it.
export function crc32(data: Uint8Array, before = 0): number {
  let c = ~before;
  for (let i = 0; i < data.length; i++) c = table[(c ^ data[i]!) & 0xff]! ^ (c >>> 8);
  return ~c >>> 0;
}

// ZipEntry is a file to pack, and where it goes.
export type ZipEntry = { path: string; data: Blob };

// Progress hears how many files are done, of all.
export type Progress = (done: number, all: number) => void;

// MaxFiles is how many files a ZIP of this kind can hold.
const MaxFiles = 0xffff;

// PieceSize is how much of a file is read at once.
const PieceSize = 8 * 1024 * 1024;

// zip packs entries into one ZIP file, without compression. It reads each of
// them once, for its checksum, and stops when signal says so.
export async function zip(entries: ZipEntry[], progress?: Progress, signal?: AbortSignal): Promise<Blob> {
  if (entries.length > MaxFiles) throw refused(t("Those are {count} files. A .zip file holds up to {most} here.", { count: entries.length.toLocaleString(), most: MaxFiles.toLocaleString() }));
  const enc = new TextEncoder();
  const parts: BlobPart[] = [];
  const central: BlobPart[] = [];
  let [offset, size] = [0, 0];
  for (const [i, e] of entries.entries()) {
    signal?.throwIfAborted();
    progress?.(i, entries.length);
    const name = enc.encode(e.path);
    const crc = await checksum(e.data);
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true);
    local.setUint16(6, 0x0800, true); // names are UTF-8
    local.setUint32(14, crc, true);
    local.setUint32(18, e.data.size, true);
    local.setUint32(22, e.data.size, true);
    local.setUint16(26, name.length, true);
    parts.push(local, name, e.data);

    const dir = new DataView(new ArrayBuffer(46));
    dir.setUint32(0, 0x02014b50, true);
    dir.setUint16(4, 20, true);
    dir.setUint16(6, 20, true);
    dir.setUint16(8, 0x0800, true);
    dir.setUint32(16, crc, true);
    dir.setUint32(20, e.data.size, true);
    dir.setUint32(24, e.data.size, true);
    dir.setUint16(28, name.length, true);
    dir.setUint32(42, offset, true);
    central.push(dir, name);
    offset += 30 + name.length + e.data.size;
    size += 46 + name.length;
  }
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, entries.length, true);
  end.setUint16(10, entries.length, true);
  end.setUint32(12, size, true);
  end.setUint32(16, offset, true);
  return new Blob([...parts, ...central, end]);
}

async function checksum(data: Blob): Promise<number> {
  let crc = 0;
  for (let at = 0; at < data.size; at += PieceSize) {
    crc = crc32(new Uint8Array(await data.slice(at, at + PieceSize).arrayBuffer()), crc);
  }
  return crc;
}

// pathOf is where a picked or dropped file sits in its folder: the
// folder-relative path a browser gives, or else its name.
export function pathOf(f: File): string {
  const p = (f as File & { path?: string }).path || f.webkitRelativePath || f.name;
  return p.replace(/^\.?\//, "");
}

// MaxZip is how large a ZIP can be, as the server checks too, and MaxZipWords
// is that for people: a file that any system shows as 1 GB fits.
export const MaxZip = 1024 * 1024 * 1024;
export const MaxZipWords = "1 GB";

// isZip says whether what was picked is one ZIP already.
export const isZip = (files: File[]) => files.length === 1 && /\.zip$/i.test(files[0]!.name);

// packed is the one ZIP that files and folders make, or the one that was
// picked as it is.
export async function packed(files: File[], progress?: Progress, signal?: AbortSignal): Promise<Blob> {
  const size = files.reduce((n, f) => n + f.size, 0);
  const of = { MaxZip: MaxZipWords };
  if (size > MaxZip) throw refused(isZip(files) ? t("That file is {size}. The limit is {MaxZip}.", { size: bytes(size), ...of }) : t("Those files come to {total}. The limit is {MaxZip}.", { total: bytes(size), ...of }));
  return isZip(files) ? files[0]! : zip(files.map((f) => ({ path: pathOf(f), data: f })), progress, signal);
}
