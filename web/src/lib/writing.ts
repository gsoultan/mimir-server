import type { Parsed } from "./csv";

// What a language model learns from, made from what people have: pairs of a
// question and a good answer become JSON Lines, one example a line, which the
// server reads like any file of chats.

export type Pair = { ask: string; answer: string };

// lines writes pairs as JSON Lines; one without an answer teaches nothing and
// is left out.
export const lines = (pairs: Pair[]) => pairs
  .filter((p) => p.ask.trim() && p.answer.trim())
  .map((p) => JSON.stringify({ messages: [{ role: "user", content: p.ask.trim() }, { role: "assistant", content: p.answer.trim() }] }))
  .join("\n");

// pairsOf reads the pairs from two columns of a table.
export function pairsOf({ columns, rows }: Parsed, ask: string, answer: string): Pair[] {
  const a = columns.indexOf(ask), b = columns.indexOf(answer);
  return a < 0 || b < 0 ? [] : rows.map((r) => ({ ask: r[a] ?? "", answer: r[b] ?? "" }));
}

const asks = /question|prompt|ask|input|request|message|user|customer|tanya|pertanyaan|pesan/i;
const answers = /answer|reply|response|completion|output|assistant|agent|jawab|balas/i;

// guess picks the two columns that most look like a question and its answer:
// by their names, otherwise the two with the longest texts, in their order.
export function guess({ columns, rows }: Parsed): { ask: string; answer: string } {
  const answer = columns.find((c) => answers.test(c)), ask = columns.find((c) => c !== answer && asks.test(c));
  if (ask && answer) return { ask, answer };
  const some = rows.slice(0, 200);
  const long = columns.map((c, i) => ({ c, i, n: some.reduce((n, r) => n + (r[i]?.length ?? 0), 0) })).sort((x, y) => y.n - x.n).slice(0, 2).sort((x, y) => x.i - y.i);
  if (answer) return { ask: long.find((l) => l.c !== answer)?.c ?? "", answer };
  if (ask) return { ask, answer: long.find((l) => l.c !== ask)?.c ?? "" };
  return { ask: long[0]?.c ?? "", answer: long[1]?.c ?? "" };
}

// amount says what a text file holds, roughly, for a first look; the server
// does the real reading. chats says it is JSON Lines rather than plain text.
export function amount(text: string): { chats: boolean; n: number } {
  const s = text.trimStart(), chats = s.startsWith("{");
  return { chats, n: s.split(chats ? /\r?\n/ : /\r?\n\s*\r?\n/).filter((l) => l.trim()).length };
}
