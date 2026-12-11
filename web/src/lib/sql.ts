import type { DbTable } from "../api/gen/mimir/v1/connection_pb";
import { t } from "../i18n";

// Checks for SQL written by hand: which names stand for which tables, and
// which tables and columns it names that the connection doesn't have.

export type SqlProblem = { from: number; to: number; message: string; fix?: string };

const sqlWords = new Set(["where", "join", "left", "right", "inner", "outer", "full", "cross", "on", "group", "order", "limit", "having", "union", "as", "using", "natural", "offset", "select", "from", "and", "or", "set", "window"]);

// aliasesOf reads FROM and JOIN to learn which name or alias stands for
// which table.
export function aliasesOf(text: string, tables: DbTable[]) {
  const out = new Map<string, DbTable>();
  const re = /\b(?:from|join)\s+([\w."]+)(?:\s+(?:as\s+)?([a-z_]\w*))?/gi;
  for (const m of text.matchAll(re)) {
    const name = m[1]!.replace(/"/g, "");
    const tb = tables.find((x) => x.name.toLowerCase() === name.toLowerCase());
    if (!tb) continue;
    out.set(tb.name.toLowerCase(), tb);
    const short = tb.name.split(".").pop()!.toLowerCase();
    out.set(short, tb);
    const alias = m[2];
    if (alias && !sqlWords.has(alias.toLowerCase())) out.set(alias.toLowerCase(), tb);
  }
  return out;
}

function distance(a: string, b: string) {
  const d = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array(b.length).fill(0)] as number[]);
  for (let j = 1; j <= b.length; j++) d[0]![j] = j;
  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      d[i]![j] = Math.min(d[i - 1]![j]! + 1, d[i]![j - 1]! + 1, d[i - 1]![j - 1]! + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
  }
  return d[a.length]![b.length]!;
}

function closest(word: string, names: string[]) {
  let best = "";
  let score = Infinity;
  for (const n of names) {
    const s = distance(word.toLowerCase(), n.toLowerCase());
    if (s < score) { score = s; best = n; }
  }
  return score <= Math.max(2, Math.floor(word.length / 3)) ? best : undefined;
}

// Strings and comments are blanked out before checking, so their words
// are never taken for names.
function blank(text: string) {
  return text.replace(/'(?:[^']|'')*'|--[^\n]*|\/\*[\s\S]*?\*\//g, (m) => " ".repeat(m.length));
}

// problemsOf finds tables and columns the query names that the
// connection doesn't have.
export function problemsOf(text: string, tables: DbTable[]): SqlProblem[] {
  if (tables.length === 0) return [];
  const clean = blank(text);
  const out: SqlProblem[] = [];
  for (const m of clean.matchAll(/\b(from|join)\s+([a-z_][\w.]*)/gi)) {
    const name = m[2]!;
    if (name.includes("(")) continue;
    if (tables.some((x) => x.name.toLowerCase() === name.toLowerCase() || x.name.split(".").pop()!.toLowerCase() === name.toLowerCase())) continue;
    // A name from WITH is fine.
    if (new RegExp(`\\b${name.replace(/\./g, "\\.")}\\s+as\\s*\\(`, "i").test(clean)) continue;
    const from = m.index! + m[0].length - name.length;
    const fix = closest(name, tables.map((x) => x.name));
    out.push({ from, to: from + name.length, message: fix ? t("There's no table called {name}. Did you mean {fix}?", { name, fix }) : t("There's no table called {name}.", { name }), fix });
  }
  const aliases = aliasesOf(clean, tables);
  for (const m of clean.matchAll(/\b([a-z_]\w*)\.([a-z_]\w*)\b/gi)) {
    const tb = aliases.get(m[1]!.toLowerCase());
    if (!tb) continue;
    const col = m[2]!;
    if (tb.columns.some((c) => c.name.toLowerCase() === col.toLowerCase())) continue;
    const from = m.index! + m[1]!.length + 1;
    const fix = closest(col, tb.columns.map((c) => c.name));
    out.push({
      from, to: from + col.length,
      message: fix ? t("{table} has no column called {name}. Did you mean {fix}?", { table: tb.name, name: col, fix }) : t("{table} has no column called {name}.", { table: tb.name, name: col }),
      fix,
    });
  }
  return out;
}

