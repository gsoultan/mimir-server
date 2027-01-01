import type { TextExample } from "../api/gen/mimir/v1/training_pb";

// Question is a question with its answer, or answers.
export type Question = { answers: TextExample[] };

// asked puts examples that ask the same together, where they follow each
// other as those picked for having different answers do.
export function asked(examples: TextExample[], together: boolean): Question[] {
  const out: Question[] = [];
  for (const e of examples) {
    const last = out[out.length - 1];
    if (together && last && same(last.answers[0]!.question) === same(e.question)) last.answers.push(e);
    else out.push({ answers: [e] });
  }
  return out;
}

// same is a question without what it may be written differently in.
const same = (q: string) => q.toLowerCase().replace(/[^\p{L}\p{N}+=#%$-]+/gu, " ").trim();

// How many letters are shown around what was found in a text.
const around = 320;

// near cuts a long text down to what stands around the first of these in it,
// or to its end.
export function near(text: string, words: string[], end = false) {
  const letters = Array.from(text);
  if (letters.length <= around * 1.25) return text;
  const at = words.map((w) => text.indexOf(w)).filter((i) => i >= 0).sort((a, b) => a - b)[0];
  const before = at === undefined ? 0 : Array.from(text.slice(0, at)).length;
  const from = end ? letters.length - around : Math.max(0, Math.min(before - around / 3, letters.length - around));
  const start = Math.floor(from);
  return `${start > 0 ? "…" : ""}${letters.slice(start, start + around).join("").trim()}${start + around < letters.length ? "…" : ""}`;
}
