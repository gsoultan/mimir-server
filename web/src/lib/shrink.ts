// Makes photos smaller in the browser before they are sent, when they are large
// together: a gigabyte of phone photos is a few hundred of them, and a model
// looks at each much smaller than that.
import type { Answer, Job } from "../workers/shrink.worker";
import { t } from "../i18n";
import { isZip, MaxZip, pathOf, zip, type Progress, type ZipEntry } from "./zip";
import { listZip, refused } from "./unzip";

// sides is how long the longer side of a photo may be, the best first. The
// shorter side of the last is still more than any model looks at.
export const sides = [1024, 640, 448];

// MaxPhotos is how many photos one dataset holds, as the server checks too.
export const MaxPhotos = 30_000;

// tried is how many photos say how large all of them will be.
const tried = 16;

// Plenty is how large photos may be together for mimir to send them as they
// are. When they come to more it makes them smaller, unless somebody says not
// to.
export const Plenty = 200 * 1024 * 1024;

// rooms is what the photos may take together at each of the sides, with a
// little left for their names. The smallest is still enough for any model, so
// only photos that are too many even for that take more of what the server has.
export const rooms = sides.map((_, i) => 0.95 * (i < sides.length - 1 ? Plenty : MaxZip));

// Source is one picked file, or a file in a picked ZIP, not read yet.
export type Source = { path: string; size: number; open: () => Promise<Blob> };

// Smaller is the ZIP that photos became, and how long their longer side is.
export type Smaller = { file: Blob; count: number; side: number };

const isPhoto = (path: string) => /\.(jpe?g|png|gif)$/i.test(path);
const isTable = (path: string) => /\.csv$/i.test(path);
const isHidden = (path: string) => path.split("/").some((p) => p.startsWith(".") || p === "__MACOSX");

// sources lists what was picked: the files of one ZIP, or the files as they
// are. Hidden files, which the server leaves out as well, aren't among them.
export async function sources(files: File[]): Promise<Source[]> {
  const all = isZip(files)
    ? await listZip(files[0]!)
    : files.map((f) => ({ path: pathOf(f), size: f.size, open: async () => f as Blob }));
  return all.filter((s) => !isHidden(s.path));
}

// bestSide is the longest side at which the photos fit, by what some of them
// took at each of the sides and the room there is at each; undefined when they
// don't at any.
export function bestSide(took: number[][], count: number, spare: number[]): number | undefined {
  return sides.find((_, i) => {
    const each = took.reduce((n, sizes) => n + (sizes[i] ?? 0), 0) / Math.max(1, took.length);
    return each * count <= spare[i]!;
  });
}

// spread picks n of a list, evenly from its start to its end.
export function spread<T>(all: T[], n: number): T[] {
  return all.length <= n ? all : Array.from({ length: n }, (_, i) => all[Math.floor((i * all.length) / n)]!);
}

// A browser of before 2023 can't draw outside the page.
const able = () => typeof Worker !== "undefined" && typeof OffscreenCanvas !== "undefined";

// smaller makes the photos among files smaller, so that they fit, and packs
// them with the tables beside them. A photo that is small already stays as it
// is. It stops when signal says so.
export async function smaller(files: File[], progress: Progress, signal: AbortSignal): Promise<Smaller> {
  if (!able()) throw refused(t("This browser can't make photos smaller. Use a newer one, or pick fewer photos."));
  const all = await sources(files);
  const photos = all.filter((s) => isPhoto(s.path));
  if (photos.length === 0) throw refused(t("There are no photos mimir can read in there. JPG, PNG and GIF files work."));
  if (photos.length > MaxPhotos) throw refused(t("Those are {count} photos. A dataset holds up to {most}.", { count: photos.length.toLocaleString(), most: MaxPhotos.toLocaleString() }));
  const entries: ZipEntry[] = [];
  for (const s of all.filter((s) => isTable(s.path))) entries.push({ path: s.path, data: await s.open() });
  const tables = entries.reduce((n, e) => n + e.data.size, 0);
  const spare = rooms.map((room) => room - tables);
  const crew = new Crew(signal);
  try {
    const took = await crew.each(spread(photos, tried), async (s, draw) => (await draw(s, sides)).map((b) => Math.min(b.size, s.size)));
    let at = sides.indexOf(bestSide(took, photos.length, spare) ?? 0);
    for (; at >= 0 && at < sides.length; at++) {
      const side = sides[at]!;
      const made = await every(crew, photos, side, spare[at]!, progress);
      if (made) return { file: await zip([...entries, ...made], undefined, signal), count: photos.length, side };
    }
  } finally {
    crew.end();
  }
  throw refused(t("Those are too many photos for one dataset, even when mimir makes them smaller. Pick fewer."));
}

// every makes all photos smaller; undefined when they don't fit after all.
async function every(crew: Crew, photos: Source[], side: number, spare: number, progress: Progress): Promise<ZipEntry[] | undefined> {
  let [total, done] = [0, 0];
  progress(0, photos.length);
  const made = await crew.each(photos, async (s, draw) => {
    if (total > spare) return undefined;
    const [drawn] = await draw(s, [side]);
    const data = drawn && drawn.size < s.size ? drawn : await s.open();
    total += data.size;
    progress(++done, photos.length);
    return { path: s.path, data };
  });
  return total > spare ? undefined : made.filter((e) => e !== undefined);
}

type Draw = (s: Source, sides: number[]) => Promise<Blob[]>;

// Crew is some workers that draw photos at other sizes, each one at a time.
class Crew {
  private readonly workers: Worker[];
  private readonly signal: AbortSignal;

  constructor(signal: AbortSignal) {
    this.signal = signal;
    // A photo of a phone takes 50 MB while it is drawn.
    const n = Math.min(4, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
    this.workers = Array.from({ length: n }, () => new Worker(new URL("../workers/shrink.worker.ts", import.meta.url), { type: "module" }));
  }

  // each does work for every one of list, and gives the results in its order.
  async each<T>(list: Source[], work: (s: Source, draw: Draw) => Promise<T>): Promise<T[]> {
    const out: T[] = new Array<T>(list.length);
    let next = 0;
    await Promise.all(this.workers.map(async (w) => {
      while (next < list.length) {
        const i = next++;
        out[i] = await work(list[i]!, (s, sides) => this.draw(w, s, sides));
      }
    }));
    return out;
  }

  // draw asks one worker for a photo at each of the sides. A photo that the
  // browser can't read has none, so it is sent as it is.
  private async draw(w: Worker, s: Source, sides: number[]): Promise<Blob[]> {
    const photo = await s.open();
    return new Promise((resolve, reject) => {
      const stop = () => reject(new DOMException("", "AbortError"));
      if (this.signal.aborted) return stop();
      this.signal.addEventListener("abort", stop, { once: true });
      const done = () => this.signal.removeEventListener("abort", stop);
      w.onmessage = (e: MessageEvent<Answer>) => { done(); resolve(e.data); };
      w.onerror = () => { done(); reject(refused(t("Your browser couldn't make these photos smaller. Pick fewer photos, or a folder with smaller ones."))); };
      w.postMessage({ photo, sides } satisfies Job);
    });
  }

  end() {
    for (const w of this.workers) w.terminate();
  }
}
