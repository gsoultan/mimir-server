import { locale, t } from "../i18n";
import { amount, emptyCell, emptyWord, isDay, separator, yesNo, type Mark } from "./cells";

// A look inside a table before it is sent anywhere: its columns, what
// each one holds, and what a model would answer if a column were the
// answer. The server does the real reading; this is enough to pick the
// answer column with open eyes and to catch the usual mistakes first.

export type Parsed = { columns: string[]; rows: string[][] };

// parse reads CSV text with a header row: commas, semicolons, tabs or bars
// between cells, quoted cells, commas and line breaks inside quotes, CRLF
// and a BOM. Cells that say nothing, such as NULL, come back empty. When the text is cut short (only
// the start of a file was read), the last, incomplete row is dropped.
export function parse(text: string, { maxRows = Infinity, cut = false } = {}): Parsed {
  if (text.charCodeAt(0) === 0xfeff) text = text.slice(1);
  const { sep, from } = separator(text);
  text = text.slice(from);
  const records: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  let i = 0;
  const n = text.length;
  let ended = true; // the last record closed with a line break
  while (i < n) {
    const ch = text[i]!;
    if (quoted) {
      if (ch === '"') {
        if (text[i + 1] === '"') { cell += '"'; i += 2; continue; }
        quoted = false; i++; continue;
      }
      cell += ch; i++; continue;
    }
    if (ch === '"') { quoted = true; i++; continue; }
    if (ch === sep) { row.push(cell); cell = ""; i++; continue; }
    if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      i++;
      row.push(cell); cell = "";
      if (row.length > 1 || row[0] !== "") records.push(row);
      row = [];
      ended = true;
      if (records.length > maxRows) break;
      continue;
    }
    cell += ch; i++;
    ended = false;
  }
  if (!ended || quoted || cell !== "" || row.length > 0) {
    row.push(cell);
    if (!(cut && records.length > 0) && !quoted) records.push(row);
  }
  const columns = (records[0] ?? []).map((c) => c.trim());
  const rows = records.slice(1, 1 + maxRows).map((r) => {
    const out = r.map((c) => (emptyCell(c) ? "" : c.trim()));
    while (out.length < columns.length) out.push("");
    return out.length > columns.length ? out.slice(0, columns.length) : out;
  });
  return { columns, rows };
}

// Kind is what a column looks like it holds, in the server's terms plus
// the ones that matter when picking an answer: a date, an ID that is
// different in every row, or nothing at all.
// uuid is a UUID, with or without dashes or braces; code is one word of
// at most 64 characters with a letter and a digit, as codes look.
// uuid is a long code such as 0191d2c5-ff2b-7659-959b-799f262dedb8.
export const uuid = /^\{?[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}\}?$/i;
const code = /^(?=[^\s]*\d)(?=[^\s]*\p{L})[^\s]{1,64}$/u;

export type Kind = "number" | "yesno" | "category" | "text" | "date" | "id" | "empty";

export type Column = {
  name: string;
  kind: Kind;
  // filled is how many cells hold something; distinct how many different
  // values they hold.
  filled: number;
  distinct: number;
  // top are the most common values, most common first, at most 5.
  top: { value: string; count: number }[];
  // For numbers.
  min?: number;
  max?: number;
  mean?: number;
  // comma is whether they have commas before their decimals, 1.250,50.
  comma?: boolean;
  // For text: words per cell.
  words?: number;
  // codes is whether that text is long codes that come back, not words.
  codes?: boolean;
  // samples are a few different values, in the order they appear.
  samples: string[];
  // alike groups values that are the same but for case or spacing, such
  // as "Yes" and "yes": each group is one answer spelled several ways.
  alike: string[][];
};

const idName = /(^|[_\s-])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\s-]|^(id|uuid|guid)$/i;
const dateName = /date|time|^day$|^week$|^month$|period|created|closed|ordered|_at$|tanggal|tgl/i;

// number reads a cell the way the server does: 1,200 and 1 200 are
// numbers too, and so are Rp 1.250.000 and 12%. comma is whether the
// column has commas before its decimals, so that 1.250 is 1250.
export const number = (v: string, comma = false): number | undefined => amount(v, comma)?.value;

export const isDate = isDay;

// moneyName is a name of a column that holds money, whose three digits
// after a dot are thousands.
const moneyName = /(^|[_\s.-])(harga|price|amount|biaya|cost|gaji|salary|omzet|omset|revenue|nominal|bayar|pembayaran|payment|rupiah|rp|idr|tagihan|pendapatan|income|subtotal|sales|penjualan|balance|saldo|fee)($|[_\s.-])/i;

// commas tells which columns of numbers have commas before their decimals,
// as in 1.250,50, the way the server does: from a column's own cells
// first, then from the rest of the file.
function commas(columns: string[], rows: string[][]): boolean[] {
  const seen = columns.map((name, j) => {
    const n: Record<Mark, number> & { big: number; small: number; rupiah: number } = { none: 0, dots: 0, commas: 0, eitherDot: 0, eitherComma: 0, big: 0, small: 0, rupiah: 0 };
    let numbers = false;
    for (const r of rows) {
      const v = r[j] ?? "";
      if (v === "" || emptyWord(v)) continue;
      const a = amount(v);
      if (!a) return undefined;
      numbers = true;
      n[a.mark]++;
      if (a.mark === "none") n[Math.abs(a.value) > 999 ? "big" : "small"]++;
      if (/^[\s(+-]*(rp|idr)|idr$/i.test(v)) n.rupiah++;
    }
    return numbers && !idName.test(name) ? n : undefined;
  });
  let dotted = 0;
  let comma = 0;
  for (const n of seen) {
    if (n && (n.dots > n.commas || (n.rupiah > 0 && n.commas === 0))) dotted++;
    else if (n && n.commas > n.dots) comma++;
  }
  const abroad = dotted > comma;
  return seen.map((n, j) => {
    if (!n) return false;
    if (n.dots !== n.commas) return n.dots > n.commas;
    if (n.dots > 0 || (n.eitherDot > 0 && n.eitherComma > 0)) return false;
    if (n.eitherComma > 0) return abroad;
    if (n.eitherDot === 0) return false;
    if (n.rupiah > 0) return true;
    return n.big === 0 && (abroad || (n.small > 0 && n.eitherDot >= 3) || moneyName.test(columns[j]!));
  });
}

// oneSpelling counts Ya, YA and ya as one answer, spelled as it is most
// often, as the server does. Beside Y, T is tidak.
function oneSpelling(count: Map<string, number>) {
  const best = new Map<string, [string, number]>();
  for (const [v, n] of count) {
    const [b, m] = best.get(v.toLowerCase()) ?? [v, 0];
    const most = count.get(b)!;
    best.set(v.toLowerCase(), [n > most || (n === most && v < b) ? v : b, m + n]);
  }
  const letters = best.size === 2 && best.has("y") && best.has("t");
  count.clear();
  for (const [low, [v, n]] of best) count.set(letters ? (low === "y" ? "ya" : "tidak") : v, n);
}

// profile describes each column from the rows given.
export function profile({ columns, rows }: Parsed): Column[] {
  const comma = commas(columns, rows);
  return columns.map((name, j) => {
    const count = new Map<string, number>();
    let filled = 0;
    let numbers = true;
    let yesno = true;
    let dates = 0;
    let sum = 0;
    let min = Infinity;
    let max = -Infinity;
    let words = 0;
    let length = 0;
    let sentences = 0;
    let uuids = 0;
    let codes = 0;
    let early = 0; // how many different values the first 2,000 cells hold
    let unknown = 0; // words such as "none", empty in all but a column of words
    const samples: string[] = [];
    for (const r of rows) {
      const v = r[j] ?? "";
      if (v === "") continue;
      filled++;
      count.set(v, (count.get(v) ?? 0) + 1);
      if (filled <= 2000) early = count.size;
      if (samples.length < 3 && !samples.includes(v)) samples.push(v);
      const f = emptyWord(v) ? undefined : number(v, comma[j]);
      if (emptyWord(v)) unknown++;
      else {
        if (f === undefined) numbers = false;
        else { sum += f; min = Math.min(min, f); max = Math.max(max, f); }
        if (yesNo(v) === undefined) yesno = false;
      }
      if (isDate(v)) dates++;
      if (uuid.test(v)) uuids++;
      else if (code.test(v)) codes++;
      const w = v.split(/[^\p{L}\p{N}]+/u).filter(Boolean).length;
      words += w;
      length += v.length;
      if (w >= 3) sentences++;
    }
    const told = filled - unknown;
    if (told > 0 && (numbers || yesno || dates * 10 >= told * 9)) {
      for (const v of [...count.keys()]) if (emptyWord(v)) count.delete(v);
      filled = told;
      if (yesno && !numbers) oneSpelling(count);
    } else if (told === 0) numbers = yesno = false;
    const distinct = count.size;
    const top = [...count.entries()].map(([value, c]) => ({ value, count: c })).sort((a, b) => b.count - a.count || a.value.localeCompare(b.value)).slice(0, 5);
    const long = filled > 0 && uuids >= 0.9 * filled;
    const few = distinct <= 200 && (length / filled <= 30 || (long && distinct * 2 <= filled));
    let kind: Kind;
    if (filled === 0) kind = "empty";
    else if (dates * 10 >= filled * 9 && !(numbers && !dateName.test(name))) kind = "date";
    // As the server finds one: nearly all different, and named like an id,
    // or one-word codes with a digit such as INV-000123; or UUIDs, half of
    // which may have come before.
    else if (filled >= 20 && distinct >= 0.98 * filled && (idName.test(name) || (!numbers && codes >= 0.9 * filled))) kind = "id";
    else if (filled >= 20 && long && early >= 0.5 * Math.min(filled, 2000)) kind = "id";
    else if (numbers) kind = "number";
    else if (yesno) kind = "yesno";
    else if (few && (long || !(sentences * 2 > filled))) kind = "category";
    else kind = "text";
    const byKey = new Map<string, string[]>();
    for (const v of count.keys()) {
      const k = v.toLowerCase().replace(/[\s_-]+/g, " ");
      byKey.set(k, [...(byKey.get(k) ?? []), v]);
    }
    const alike = [...byKey.values()].filter((g) => g.length > 1).slice(0, 5);
    const col: Column = { name, kind, filled, distinct, top, samples, alike };
    if (kind === "number" && filled > 0) { col.min = min; col.max = max; col.mean = sum / filled; col.comma = comma[j]; }
    if (kind === "text") { col.words = words / filled; col.codes = long; }
    return col;
  });
}

// Role is what the answer column is to the model type picked, as in
// Architecture.target: "" for the usual answer, item, value or action;
// watch for a value watched for unusual steps, and outcome for how each
// row turned out after an action, relevance for how good a row of a
// list turned out, and detail for a detail copied out of a text column
// (see roleOf).
export type Role = "" | "none" | "item" | "value" | "action" | "watch" | "outcome" | "relevance" | "detail";

// roleOf returns the role of the answer column to a model type.
export function roleOf(a: { name: string; target: string } | undefined): Role {
  if (a?.name === "unusual-days") return "watch";
  if (a?.name === "who-to-target") return "outcome";
  if (a?.name === "put-in-order") return "relevance";
  if (a?.name === "pull-details") return "detail";
  return (a?.target ?? "") as Role;
}

// Answer says what a model would answer with this column as the answer,
// and what's wrong with that, when something is.
export type Answer = {
  // what is a short name for the kind of answer: "yes or no".
  what: string;
  // detail follows it: "62 of 100 rows say yes".
  detail: string;
  // level is bad when the column can't be an answer, warn when it can
  // but poorly.
  level?: "warn" | "bad";
  // problem says why, in plain words, when level is set.
  problem?: string;
};

const fmt = (n: number) => n.toLocaleString(locale, { maximumFractionDigits: Math.abs(n) >= 100 ? 0 : 2 });

export function answer(c: Column, role: Role = ""): Answer {
  const share = (v: string) => Math.round(100 * (c.top.find((t) => t.value === v)?.count ?? 0) / Math.max(c.filled, 1));
  if (c.filled === 0) return { what: "nothing", detail: t("The column is empty."), level: "bad", problem: t("Every cell is empty, so there is nothing to learn. Pick another column.") };
  if (role === "item") return { what: t("a ranked list of items"), detail: t("{n1} different {name} values in these rows.", { n1: c.distinct.toLocaleString(), name: c.name }), ...(c.kind === "number" || c.distinct < 2 ? { level: "warn" as const, problem: t("An item column holds a name or code that comes up again and again, one per row.") } : {}) };
  if (role === "value") return c.kind === "number"
    ? { what: t("a number ahead in time"), detail: t("{name} runs from {n2} to {n3} here.", { name: c.name, n2: fmt(c.min!), n3: fmt(c.max!) }) }
    : { what: t("a number ahead in time"), detail: t("{name} doesn't read as numbers.", { name: c.name }), level: "bad", problem: t("The value to forecast must be a number in every row, like units sold. Pick a number column.") };
  if (role === "watch") return c.kind === "number"
    ? { what: t("how unusual each value is"), detail: t("{name} runs from {n2} to {n3} here.", { name: c.name, n2: fmt(c.min!), n3: fmt(c.max!) }) }
    : { what: t("how unusual each value is"), detail: t("{name} doesn't read as numbers.", { name: c.name }), level: "bad", problem: t("The value to watch must be a number in every row, like sign-ups a day. Pick a number column.") };
  if (role === "outcome" && c.kind !== "number" && c.kind !== "yesno") return { what: t("how much the action changes it"), detail: t("{name} isn't yes and no or a number.", { name: c.name }), level: "bad", problem: t("Pick the column of how each one turned out: yes and no, like bought, or a number, like spend.") };
  if (role === "relevance" && c.kind !== "number" && c.kind !== "yesno") return { what: t("the best order of each list"), detail: t("{name} isn't yes and no or a number.", { name: c.name }), level: "bad", problem: t("Pick the column of how good each row turned out: a number, like clicks or a grade, or yes and no, like bought.") };
  if (role === "detail") {
    if (c.kind === "text" && (c.words ?? 0) >= 6) return { what: t("a detail from the text"), detail: t("About {n1} words per row.", { n1: Math.round(c.words ?? 0) }), level: "bad", problem: t("This looks like the text itself. Pick a column that holds one detail copied from the text, like an order number.") };
    return { what: t("a detail from the text"), detail: t("{n1} rows have one; an empty cell says the text doesn't hold it.", { n1: c.filled.toLocaleString(locale) }) };
  }
  if (role === "action") return { what: t("the best action and what each one brings"), detail: t("{n1} different actions in these rows.", { n1: c.distinct.toLocaleString() }), ...(c.distinct < 2 ? { level: "bad" as const, problem: t("Only one action was tried, so there is nothing to compare. The action column holds what was tried, like the offer shown.") } : {}) };
  // Long group names read as text but are still a few answers to pick from.
  const kind = c.kind === "text" && c.distinct <= 50 ? "category" : c.kind;
  if ((kind === "category" || kind === "yesno") && c.alike.length > 0 && c.distinct >= 2) {
    const g = c.alike[0]!;
    return { what: t("one of {distinct} answers", { distinct: c.distinct }), detail: t("{n1} count as different answers.", { n1: g.map((v) => `“${v}”`).join(t(" and ")) }), level: "warn", problem: t("They look like the same answer spelled differently. Make them the same in the file, or the model learns them as separate answers.") };
  }
  switch (kind) {
    case "id":
      return { what: t("one of thousands of values"), detail: t("{name} is different in every row.", { name: c.name }), level: "bad", problem: t("It looks like an ID. Every row has its own value, so there is nothing to learn. Pick the column that holds what you want to know.") };
    case "date":
      return { what: t("a date"), detail: t("{name} holds dates.", { name: c.name }), level: "bad", problem: t("A model here doesn't answer with a date. To forecast what happens on a day, pick the value column as the answer, or choose Forecast over time.") };
    case "text":
      return { what: t("free text"), detail: t("About {n1} words per row.", { n1: Math.round(c.words ?? 0) }), level: "bad", problem: t("A model here can't write text as an answer. Pick a column that holds a yes or no, a group, or a number.") };
    case "yesno": {
      const y = c.top.find((t) => yesNo(t.value))?.value ?? c.top[0]!.value;
      return { what: t("yes or no"), detail: t("{y} of 100 rows say {y2}; a model that beats that has learned something.", { y: share(y), y2: y }), ...(c.distinct < 2 ? { level: "bad" as const, problem: t("Every row says {value}, so there is nothing to tell apart.", { value: c.top[0]!.value }) } : share(y) >= 95 || share(y) <= 5 ? { level: "warn" as const, problem: t("One answer is rare. It can still learn, but it needs many more of the rare rows to answer them well.") } : {}) };
    }
    case "number": {
      if (c.distinct === 1) return { what: t("a number"), detail: t("Every row says {value}.", { value: c.top[0]!.value }), level: "bad", problem: t("Every row holds the same number, so there is nothing to learn.") };
      const whole = c.distinct <= 10 && c.top.every((t) => Number.isInteger(number(t.value, c.comma)));
      return whole
        ? { what: t("one of {distinct} values", { distinct: c.distinct }), detail: t("{name} is {n2}{n3}. It reads as groups to pick from, not as an amount.", { name: c.name, n2: c.top.map((t) => t.value).join(", "), n3: c.distinct > 5 ? "…" : "" }) }
        : { what: t("a number"), detail: t("From {n1} to {n2}, usually about {n3}.", { n1: fmt(c.min!), n2: fmt(c.max!), n3: fmt(c.mean!) }) };
    }
    case "category": {
      const low = c.top.length >= 2 ? c.top[c.top.length - 1]! : undefined;
      const two = c.distinct === 2;
      const what = two ? `${c.top[0]!.value} or ${c.top[1]!.value}` : t("one of {distinct} groups", { distinct: c.distinct });
      const detail = two
        ? t("{value} of 100 rows say {value2}.", { value: share(c.top[0]!.value), value2: c.top[0]!.value })
        : t("Most often {n1}{n2}.", { n1: c.top.slice(0, 3).map((t) => `${t.value} (${t.count.toLocaleString()})`).join(", "), n2: c.distinct > 3 ? t(" and {n1} more", { n1: c.distinct - 3 }) : "" });
      if (c.distinct < 2) return { what, detail: t("Every row says {value}.", { value: c.top[0]!.value }), level: "bad", problem: t("Every row has the same answer, so there is nothing to tell apart.") };
      if (c.distinct > 50) return { what, detail, level: "warn", problem: t("{distinct} different answers is a lot. The model keeps the most common ones; the rest read as “something else”. If these are names or codes, pick another column.", { distinct: c.distinct }) };
      if (low && low.count < 20 && c.filled >= 100) return { what, detail, level: "warn", problem: t("Only {count} rows say {value}. Aim for 100 or more of each answer.", { count: low.count, value: low.value }) };
      return { what, detail };
    }
    default:
      return { what: "nothing", detail: "", level: "bad", problem: t("The column is empty.") };
  }
}

// Shape is what a model taught on a column as its answer says: yes or
// no, one of a few groups, or a number. It is the choice made on Build a
// model, so the answer column can be checked against it.
export type Shape = "yes_no" | "group" | "number";

// shapeOf says what a model answers with c as its answer column, the way
// the server reads it: two values are yes or no, a few values a group,
// any other numbers a number.
export function shapeOf(c: Column): Shape | undefined {
  const kind = c.kind === "text" && c.distinct <= 50 ? "category" : c.kind;
  if (kind === "yesno" || ((kind === "category" || kind === "number") && c.distinct === 2)) return "yes_no";
  if (kind === "category") return "group";
  if (kind === "number") return c.distinct <= 10 && c.top.every((x) => Number.isInteger(number(x.value, c.comma))) ? "group" : "number";
  return undefined;
}

// guess picks the answer column to start with: the one a column's role
// names, else the last column that could be an answer, one answering as
// want says when there is one.
export function guess(cols: Column[], role: Role = "", want?: Shape): string {
  const by = (re: RegExp) => cols.find((c) => re.test(c.name) && c.kind !== "id" && c.kind !== "date")?.name;
  if (role === "item") return by(/item|product|sku|title|movie|film|song|track|book|article|course|dish|recipe/i) ?? cols[cols.length - 1]?.name ?? "";
  if (role === "outcome") return by(/bought|purchased|converted|outcome|result|spend|revenue|signed|renewed|responded|clicked/i) ?? cols[cols.length - 1]?.name ?? "";
  if (role === "relevance") return by(/click|grade|relevan|bought|purchased|booked|applied|hired|rating_given|label/i) ?? cols[cols.length - 1]?.name ?? "";
  if (role === "detail") return by(/order|invoice|ref|email|phone|amount|total|_no$|number/i) ?? [...cols].reverse().find((c) => c.kind !== "text")?.name ?? cols[cols.length - 1]?.name ?? "";
  if (role === "action") return by(/offer|action|treatment|variant|choice|campaign|\barm\b|promo/i) ?? cols[cols.length - 1]?.name ?? "";
  if (role === "value" || role === "watch") return [...cols].reverse().find((c) => c.kind === "number")?.name ?? cols[cols.length - 1]?.name ?? "";
  const ok = (c: Column) => !answer(c).level || answer(c).level === "warn";
  const fine = (want ? [...cols].reverse().find((c) => ok(c) && shapeOf(c) === want) : undefined) ?? [...cols].reverse().find(ok);
  return fine?.name ?? cols[cols.length - 1]?.name ?? "";
}

// describe says what a column holds, in a few words.
export function describe(c: Column): string {
  switch (c.kind) {
    case "empty": return t("empty");
    case "id": return comesBack(c) ? t("an ID that comes back") : t("an ID, different in every row");
    case "date": return t("dates");
    case "number": return c.min !== undefined && c.max !== undefined && c.min !== c.max ? t("numbers, {min} to {max}", { min: fmt(c.min), max: fmt(c.max) }) : t("numbers");
    case "yesno": return t("yes or no");
    case "text": return c.codes ? t("one of {n1} codes", { n1: c.distinct.toLocaleString() }) : t("text, about {n1} words", { n1: Math.round(c.words ?? 0) });
    case "category": return c.distinct === 1 ? t("always {value}", { value: c.top[0]!.value }) : t("one of {n1} values", { n1: c.distinct.toLocaleString() });
  }
}

// comesBack says whether an ID is in several rows, as a customer's is who
// orders again.
const comesBack = (c: Column) => c.distinct < 0.95 * c.filled;

// tips says what to know about the columns that aren't the answer.
export function tips(cols: Column[], target: string): { column: string; text: string }[] {
  const out: { column: string; text: string }[] = [];
  for (const c of cols) {
    if (c.name === target) continue;
    if (c.kind === "empty") out.push({ column: c.name, text: t("is empty. It tells the model nothing.") });
    else if (c.kind === "id" && comesBack(c)) out.push({ column: c.name, text: t("is an ID that comes back. The model doesn't learn from the ID itself, but it knows which rows belong together.") });
    else if (c.kind === "id") out.push({ column: c.name, text: t("looks like an ID, different in every row. It tells the model nothing about a new row, so the model leaves it out.") });
    else if (c.distinct === 1 && (c.kind === "category" || c.kind === "yesno")) out.push({ column: c.name, text: t("is {value} in every row, so it tells the model nothing.", { value: c.top[0]!.value }) });
  }
  return out;
}
