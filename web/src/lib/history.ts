import type { HistorySpec, VisitForecast } from "../api/gen/mimir/v1/visit_pb";
import { t } from "../i18n";
import { isDay, yesNo } from "./cells";

// A model from a history is taught from raw records, one row per thing
// that happened, as its spec says; it is kept as a visit forecast with a
// history.
export const fromHistory = (f: VisitForecast) => !!f.history;

// The ways to start building one: each fills in what a row is called and
// what the question usually is.
export type Start = "orders" | "visits" | "readings" | "usage" | "other";
export const starts: { value: Start; label: string; rows: string; icon: string }[] = [
  { value: "orders", label: t("Orders or invoices"), rows: "invoices", icon: "receipt" },
  { value: "visits", label: t("Visits"), rows: "visits", icon: "map-pin" },
  { value: "readings", label: t("Machine readings"), rows: "readings", icon: "cpu" },
  { value: "usage", label: t("App or usage logs"), rows: "events", icon: "activity" },
  { value: "other", label: t("Something else"), rows: "rows", icon: "adjustments" },
];

// whoOf are the columns that together say what each answer of a model
// from a history is about: a customer, or a customer and a product.
export const whoOf = (spec?: HistorySpec): string[] => {
  const l = spec?.logs[0];
  return l ? [l.who, ...l.also].filter(Boolean) : [];
};

// joined names several columns in a sentence: "customer_id and product".
export function joined(names: string[]): string {
  if (names.length < 2) return names[0] ?? "";
  return t("{names} and {last}", { names: names.slice(0, -1).join(", "), last: names[names.length - 1]! });
}

// matchWho lines up another table's columns with the ones each answer is
// about, in their order: the column it was matched to before, else one
// with the same name, else "" for one the table doesn't have.
export function matchWho(who: string[], before: { who: string[]; cols: string[] }, columns: string[]): string[] {
  return who.map((w) => {
    const i = before.who.indexOf(w);
    if (i >= 0 && i < before.cols.length && (before.cols[i] === "" || columns.includes(before.cols[i]!))) return before.cols[i]!;
    return columns.find((c) => c.toLowerCase() === w.toLowerCase()) ?? "";
  });
}

const whoWords = /(customer|company|client|account|machine|member|user|outlet|store|shop|device|patient|asset|vehicle|employee|supplier|vendor|partner)/i;
const whenWords = /(date|time|_at$|^at$|^day$|timestamp|tanggal|tgl|created|period)/i;
const notNumber = /(_id$|^id$|_no$|number|code|phone|zip|postal|year)/i;

// guessWho picks the column that most likely names who a row is about.
export function guessWho(columns: string[]): string {
  return columns.find((c) => whoWords.test(c) && /(_id|id|code)$/i.test(c))
    ?? columns.find((c) => whoWords.test(c))
    ?? columns.find((c, i) => i > 0 && /_id$/i.test(c))
    ?? columns[0] ?? "";
}

// guessWhen picks the column that most likely says when a row happened.
export function guessWhen(columns: string[], rows: string[][]): string {
  const dated = columns.find((c, i) => whenWords.test(c) && rows.some((r) => isDay((r[i] ?? "").trim())));
  return dated ?? columns.find((c) => whenWords.test(c)) ?? "";
}

// numberColumns are the columns whose cells read as amounts or measures.
export function numberColumns(columns: string[], rows: string[][], skip: string[]): string[] {
  return columns.filter((c, i) => !skip.includes(c) && !notNumber.test(c) && rows.length > 0
    && rows.every((r) => (r[i] ?? "").trim() === "" || /^-?[\d,]+(\.\d+)?$/.test((r[i] ?? "").trim()))
    && rows.some((r) => (r[i] ?? "").trim() !== ""));
}

// yesNoColumn says whether a column holds yes and no.
export function yesNoColumn(columns: string[], rows: string[][], column: string): boolean {
  const i = columns.indexOf(column);
  const cells = i < 0 ? [] : rows.map((r) => (r[i] ?? "").trim()).filter((v) => v !== "");
  return cells.length > 0 && cells.every((v) => yesNo(v) !== undefined);
}

// slug makes a column name as the server does: lower case, words joined by _.
export const slug = (s: string) => s.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "") || "rows";

// one is the singular of a plural name, roughly, as the server makes it.
export function one(s: string): string {
  if (s.endsWith("ies") && s.length > 4) return s.slice(0, -3) + "y";
  if (s.endsWith("ss")) return s;
  if (s.endsWith("s") && s.length > 3) return s.slice(0, -1);
  return s;
}

// columnWords says what a column of the examples is, in a few words.
export function columnWords(column: string, spec?: HistorySpec, answer?: string): string {
  if (whoOf(spec).includes(column)) return t("who");
  if (column === "as_of_date") return t("the past date");
  if (column === answer) return t("the answer");
  let m = /_last_(\d+)d$/.exec(column);
  if (m) return t("last {n} days", { n: Number(m[1]) });
  m = /_trend_(\d+)d$/.exec(column);
  if (m) return t("change in %, last {n} days", { n: Number(m[1]) });
  if (column.startsWith("days_since_last_")) return t("days since the last");
  if (column.startsWith("avg_days_between_")) return t("usual days between");
  if (column.startsWith("days_since_first_")) return t("days known");
  return t("detail");
}

// questionWords says what a model from a history answers, as a sentence.
export function questionWords(spec: HistorySpec): string {
  const q = spec.question;
  if (!q) return "";
  const who = joined(whoOf(spec));
  const rows = (spec.logs[q.log]?.name || "rows").replaceAll("_", " ");
  const where = q.where?.column ? (q.where.not ? t(" where {column} is not {value}", { column: q.where.column, value: q.where.value }) : t(" where {column} is {value}", { column: q.where.column, value: q.where.value })) : "";
  const n = q.aheadDays || 30;
  switch (q.kind) {
    case "number": return t("How much {column} each {who}'s {rows} add up to in the next {n} days{where}.", { column: q.column, who, rows, n, where });
    case "count": return t("How many {rows} each {who} will have in the next {n} days{where}.", { rows, who, n, where });
  }
  return q.none
    ? t("Whether each {who} has no {rows} in the next {n} days{where}.", { who, rows, n, where })
    : t("Whether each {who} has any {rows} in the next {n} days{where}.", { who, rows, n, where });
}
