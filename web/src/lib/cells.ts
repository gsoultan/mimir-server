// How people write the cells of a table: numbers with dots or commas
// between thousands, money and percent signs, days the Indonesian way,
// and the words programs write when nothing is known. The server does the
// real reading (rust/crates/mimir-data/src/plain.rs); this reads the same for the previews.

const empties = new Set(["", "-", "--", "---", "—", "–", "null", "(null)", "<null>", "\\n", "n/a", "#n/a", "<na>", "nan", "nat", "#null!", "#value!", "#ref!", "#div/0!", "#num!", "#name?"]);

// emptyCell says whether a cell says that nothing is known, like NULL.
export const emptyCell = (v: string) => empties.has(v.trim().toLowerCase());

const emptyWords = new Set(["none", "na", "nil", "n.a.", "kosong", "tidak ada", "unknown", "?"]);

// emptyWord says whether a cell is a word that says nothing is known in a
// column of numbers, dates or yes and no, but may be a value of its own in
// a column of words.
export const emptyWord = (v: string) => emptyWords.has(v.trim().toLowerCase());

const yes = new Set(["yes", "y", "true", "t", "1", "ya", "iya", "benar"]);
const no = new Set(["no", "n", "false", "f", "0", "tidak", "tdk", "nggak", "salah"]);

// yesNo reads a yes or no cell in English or Indonesian, or undefined.
export function yesNo(v: string): boolean | undefined {
  const low = v.trim().toLowerCase();
  return yes.has(low) ? true : no.has(low) ? false : undefined;
}

// Mark is what a number cell shows of how its column is written: dots
// between thousands (1.250.000 or 0,75), commas (1,250.5), or either, for
// 1.250 and 1,250.
export type Mark = "none" | "dots" | "commas" | "eitherDot" | "eitherComma";

const money = /^(us\$|s\$|a\$|idr|usd|eur|gbp|jpy|sgd|myr|aud|rp\.?|rm|[$€£¥₹])\s*|\s*(idr|usd|eur|gbp|jpy|sgd|myr|aud|[$€£¥₹])$/i;
const grouped = (v: string, sep: string) => new RegExp(`^[1-9]\\d{0,2}(\\${sep}\\d{2,3})*\\${sep}\\d{3}$`).test(v);

// amount reads a number cell. comma is whether its column has commas
// before the decimals.
export function amount(cell: string, comma = false): { value: number; mark: Mark } | undefined {
  let v = cell.replace(/[\u00a0\u202f]/g, " ").replace(/\u2212/g, "-").replace(/’/g, "'").trim();
  if (v === "") return undefined;
  if (/^[+-]?(\d+|\d+e[+-]?\d+|\d*\.\d+e[+-]?\d+)$/i.test(v) && !/^\+(0|\d{8})/.test(v)) return { value: Number(v), mark: "none" };
  let neg = false;
  if (/^\(.+\)$/.test(v)) { neg = true; v = v.slice(1, -1).trim(); }
  const sign = () => {
    if (!neg && v.startsWith("-")) { neg = true; v = v.slice(1).trim(); }
    else if (/^\+[1-9.]/.test(v) && v.length < 9) v = v.slice(1);
  };
  sign();
  const bare = v.replace(money, "");
  if (bare !== v) v = bare.replace(/[,.]-$/, "").trim();
  sign();
  v = v.replace(/\s*%$/, "");
  if (!neg && /\d-$/.test(v)) { neg = true; v = v.slice(0, -1); }
  // Thousands apart by spaces, as in 1 250 000.
  const gap = /^([1-9]\d{0,2})(([ '_])\d{3})(\3\d{3})*([.,]\d+)?$/.exec(v);
  if (gap) v = v.replace(/[ '_]/g, "").replace(",", ".");
  if (!/^[\d.,]*\d[\d.,]*$/.test(v)) return undefined;
  const dots = v.split(".").length - 1;
  const commas = v.split(",").length - 1;
  let mark: Mark = "none";
  if (gap) { /* read already */ }
  else if (dots > 0 && commas > 0) {
    const last = v.lastIndexOf(",") > v.lastIndexOf(".") ? "," : ".";
    const other = last === "," ? "." : ",";
    const [whole, rest, more] = v.split(last);
    if (more !== undefined || !grouped(whole!, other)) return undefined;
    v = `${whole!.replaceAll(other, "")}.${rest}`;
    mark = last === "," ? "dots" : "commas";
  } else if (dots > 1 || commas > 1) {
    const sep = dots > 1 ? "." : ",";
    if (!grouped(v, sep)) return undefined;
    v = v.replaceAll(sep, "");
    mark = sep === "." ? "dots" : "commas";
  } else if (dots === 1) {
    mark = grouped(v, ".") ? "eitherDot" : "commas";
    if (mark === "eitherDot" && comma) v = v.replace(".", "");
  } else if (commas === 1) {
    mark = grouped(v, ",") ? "eitherComma" : "dots";
    v = v.replace(",", mark === "eitherComma" && !comma ? "" : ".");
  }
  const value = Number(v);
  return Number.isFinite(value) ? { value: neg ? -value : value, mark } : undefined;
}

const clock = String.raw`([ T,]+\d{1,2}[:.]\d{2}([:.]\d{2})?(\.\d+)?( ?[ap]m)?( ?(Z|UTC|WIB|WITA|WIT|[+-]\d{2}:?(\d{2})?))?)?$`;
const month = "jan|feb|peb|mar|apr|may|mei|jun|jul|aug|agu|ags|agt|sep|oct|okt|nov|nop|dec|des";
const numbered = new RegExp(String.raw`^(\d{4}-\d{1,2}-\d{1,2}|\d{4}[/.]\d{1,2}[/.]\d{1,2}|\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4})` + clock, "i");
const named = new RegExp(String.raw`^(\p{L}+'?\p{L}*,? )?(\d{1,2}[ -](${month})\p{L}*[ ,-]+\d{2,4}|(${month})\p{L}* \d{1,2},? \d{4})` + clock, "iu");

// isDay says whether a cell is a day, with a time or without: 2026-12-31,
// 31/12/2026 or 31 Desember 2026.
export const isDay = (v: string) => numbered.test(v) || named.test(v);

// separator finds what stands between the cells of CSV text and where the
// table starts, after the line sep=; that Excel may write first.
export function separator(text: string): { sep: string; from: number } {
  const told = /^sep=([;,|\t])\r?\n/i.exec(text);
  if (told) return { sep: told[1]!, from: told[0].length };
  const seps = [",", ";", "\t", "|"];
  const lines: Record<string, number>[] = [];
  let n: Record<string, number> = {};
  let quoted = false;
  let blank = true;
  for (let i = 0; i <= text.length && lines.length < 20; i++) {
    const ch = text[i];
    if (ch === undefined || (ch === "\n" && !quoted)) {
      if (!blank) lines.push(n);
      n = {};
      blank = true;
      continue;
    }
    if (ch === '"') quoted = !quoted;
    else if (!quoted && seps.includes(ch)) n[ch] = (n[ch] ?? 0) + 1;
    if (ch !== "\r" && ch !== " ") blank = false;
  }
  let sep = ",";
  const [head, ...rest] = lines;
  for (const s of seps.slice(1)) {
    const k = head?.[s] ?? 0;
    // The rows must have it as often as the header.
    if (k > (head?.[sep] ?? 0) && rest.filter((l) => l[s] === k).length * 2 >= rest.length) sep = s;
  }
  return { sep, from: 0 };
}

// splitLine splits a line pasted from a spreadsheet or typed: at tabs when
// it has them, else at semicolons, else at commas.
export const splitLine = (line: string): string[] => line.split(line.includes("\t") ? "\t" : line.includes(";") ? ";" : ",").map((c) => c.trim());

// fieldText is what to send for a column a person filled in as v. The
// number box gives 1.125, which a column with commas before its decimals
// would read as 1125; 1.1250 reads one way only.
export function fieldText(c: { kind: string; reads?: string }, v: string | number | undefined): string {
  const s = String(v ?? "");
  return c.kind === "number" && c.reads === "comma" && grouped(s.replace(/^-/, ""), ".") ? `${s}0` : s;
}

const monthOf: Record<string, number> = { jan: 1, feb: 2, peb: 2, mar: 3, apr: 4, may: 5, mei: 5, jun: 6, jul: 7, aug: 8, agu: 8, ags: 8, agt: 8, sep: 9, oct: 10, okt: 10, nov: 11, nop: 11, dec: 12, des: 12 };

// isoDay reads the day in a cell as 2026-12-31, or "": the day comes
// before the month unless only the other way round makes a day.
export function isoDay(v: string): string {
  const s = v.trim();
  if (!isDay(s)) return "";
  let y = 0, m = 0, d = 0;
  let p = /^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})/.exec(s);
  if (p) [y, m, d] = [Number(p[1]), Number(p[2]), Number(p[3])];
  else if ((p = /^(\d{1,2})[-/.](\d{1,2})[-/.](\d{2,4})/.exec(s))) {
    [d, m, y] = [Number(p[1]), Number(p[2]), Number(p[3])];
    if (m > 12) [d, m] = [m, d];
  } else if ((p = /(?:^| )(\d{1,2})[ -](\p{L}{3})\p{L}*[ ,-]+(\d{2,4})/u.exec(s))) [d, m, y] = [Number(p[1]), monthOf[p[2]!.toLowerCase()] ?? 0, Number(p[3])];
  else if ((p = /(?:^| )(\p{L}{3})\p{L}* (\d{1,2}),? (\d{4})/u.exec(s))) [m, d, y] = [monthOf[p[1]!.toLowerCase()] ?? 0, Number(p[2]), Number(p[3])];
  if (y < 100) y += y < 70 ? 2000 : 1900;
  const at = new Date(Date.UTC(y, m - 1, d));
  return at.getUTCMonth() === m - 1 && at.getUTCDate() === d ? at.toISOString().slice(0, 10) : "";
}
