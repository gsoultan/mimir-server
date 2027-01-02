import { MediaView } from "../api/gen/mimir/v1/training_pb";
import { locale } from "../i18n";

// either joins folders as people do: "cat or dog".
export const either = (folders: string[]) => new Intl.ListFormat(locale, { type: "disjunction" }).format(folders);

// both joins them so too: "cat and dog".
export const both = (folders: string[]) => new Intl.ListFormat(locale, { type: "conjunction" }).format(folders);

// To is where photos or sounds of a dataset are put. To stay is for one that
// belongs where it is, and no folder for those that are to be sorted.
export type To = { case: "folder"; value: string } | { case: "leaveOut" | "putBack" | "stay" | "noFolder"; value: true };

// Step is one move: these, to there.
export type Step = { names: string[]; to: To };

// placeOf is where one of a view is, as a move would put it there.
function placeOf(view: MediaView, folder: string): To {
  if (view === MediaView.LEFT_OUT) return { case: "leaveOut", value: true };
  if (view === MediaView.LOOSE || !folder) return { case: "noFolder", value: true };
  return { case: "folder", value: folder };
}

// undoing is the moves that take one back, which was made in a view: it puts
// each of those moved, by the name it has now, in the folder it was in.
export function undoing(view: MediaView, moved: { name: string; folder: string }[]): Step[] {
  const steps = new Map<string, Step>();
  for (const { name, folder } of moved) {
    const to = placeOf(view, folder);
    const key = `${to.case}/${to.value}`;
    const step = steps.get(key) ?? { names: [], to };
    step.names.push(name);
    steps.set(key, step);
  }
  return [...steps.values()];
}

// From this many times as many on, one folder is said to have far more than
// another, as the check of an upload does (datasets/archives.rs).
const far = 5;

// lopsided is the folders with the most and the fewest when these are far
// apart, and how many times as many the first has.
export function lopsided(folders: { name: string; count: bigint }[]) {
  const first = folders[0];
  if (!first) return undefined;
  let [most, least] = [first, first];
  for (const f of folders) {
    if (f.count > most.count) most = f;
    if (f.count < least.count) least = f;
  }
  const times = least.count > 0n ? Number(most.count / least.count) : 0;
  return times >= far ? { most: most.name, least: least.name, times } : undefined;
}

// fileName is the last part of a path.
export const fileName = (path: string) => path.slice(path.lastIndexOf("/") + 1);

// badFolder says whether a folder can't have this name, as the server does
// (mimir-training/src/archive.rs).
export const badFolder = (name: string) => name.startsWith(".") || /[\\/\p{Cc}]/u.test(name);

// likeOf is the name among these that differs from this one in its capitals
// at most, as such folders are one.
export const sameFolder = (name: string, folders: string[]) => folders.find((f) => f.toLowerCase() === name.trim().toLowerCase());
