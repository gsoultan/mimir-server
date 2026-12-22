import type { SolutionColumn, SolutionCombine, SolutionCondition, SolutionStepCheck } from "../../api/gen/mimir/v1/solution_pb";
import { t } from "../../i18n";
import type { ExtraList } from "../ListSource";

// The builder's steps that put the answers together, as people edit
// them, and how they turn into the saved steps and back.

// Kind is what a column holds. Each kind offers only the comparisons
// that fit it, and a value picker that fits too: chips of real values
// for words, a slider for chances, a date for dates.
export type Kind = "number" | "chance" | "date" | "yesno" | "words" | "";

// Column is a column a step can read, with what it holds.
// expected marks a number answer that already counts the rows with
// nothing ahead as 0, such as how much a model from a history says a
// customer will buy: it is the expected amount, chance and all.
export type Column = { name: string; kind: Kind; values: string[]; min?: number; max?: number; from: "list" | "answer" | "step" | "join"; expected?: boolean };

export type Cond = { column: string; op: string; value: string; value2: string; valueColumn: string };
export type Match = "all" | "any" | "none";

// Branch is one "if" of a decision: when its conditions hold, the
// answer is label, or math worked out.
export type Branch = { key: number; when: Cond[]; match: Match; say: "text" | "math"; label: string; math: string };

export type MathStep = { key: number; kind: "math"; name: string; math: string; replace: boolean };
export type DecisionStep = {
  key: number; kind: "decision"; name: string; replace: boolean;
  // layout is how the decision shows: checks from the top, or one
  // column's values each with an answer.
  layout: "if" | "pick"; pick: string;
  branches: Branch[]; otherSay: "text" | "math"; otherwise: string;
};
export type KeepStep = { key: number; kind: "keep"; when: Cond[]; match: Match };
export type Step = MathStep | DecisionStep | KeepStep;

// Join brings columns of another list, named list, into each row; src is
// where that list's rows come from.
export type Join = { key: number; list: string; column: string; listColumn: string; bring: string[]; several: string; none: string; src: ExtraList };

let next = 1;
export const newKey = () => next++;

export const emptyCond = (column = ""): Cond => ({ column, op: "", value: "", value2: "", valueColumn: "" });
export const newBranch = (cond?: Cond): Branch => ({ key: newKey(), when: [cond ?? emptyCond()], match: "all", say: "text", label: "", math: "" });
export const newMath = (name = "", math = ""): MathStep => ({ key: newKey(), kind: "math", name, math, replace: false });
export const newDecision = (name = ""): DecisionStep => ({ key: newKey(), kind: "decision", name, replace: false, layout: "if", pick: "", branches: [newBranch()], otherSay: "text", otherwise: "" });
export const newKeep = (match: Match = "all"): KeepStep => ({ key: newKey(), kind: "keep", when: [emptyCond()], match });

const asMatch = (m: string): Match => m === "any" || m === "none" ? m : "all";
const condFrom = (c: SolutionCondition): Cond => ({ column: c.column, op: c.op, value: c.value, value2: c.value2, valueColumn: c.valueColumn });
const condTo = (c: Cond) => ({ column: c.column, op: c.op, value: c.value, value2: c.value2, valueColumn: c.valueColumn });

// condsOf reads saved conditions.
export const condsOf = (cs: SolutionCondition[]): Cond[] => cs.map(condFrom);
// condsFor is conditions to save: those with a column and a comparison.
export const condsFor = (cs: Cond[]) => cs.filter((c) => c.column && c.op).map(condTo);

// stepsOf reads saved steps.
export function stepsOf(cs: SolutionCombine[]): Step[] {
  return cs.map((c): Step => {
    if (c.kind === "keep") return { key: newKey(), kind: "keep", when: condsOf(c.when), match: asMatch(c.match) };
    if (c.math) return { key: newKey(), kind: "math", name: c.name, math: c.math, replace: c.replace };
    return {
      key: newKey(), kind: "decision", name: c.name, replace: c.replace, layout: c.pick ? "pick" : "if", pick: c.pick,
      branches: c.rules.map((r) => ({
        key: newKey(), match: asMatch(r.match), say: r.math ? "math" : "text", label: r.label, math: r.math,
        when: r.when.length ? condsOf(r.when) : r.column ? [{ ...emptyCond(r.column), op: r.op, value: r.value }] : [],
      })),
      otherSay: c.otherwiseMath ? "math" : "text", otherwise: c.otherwiseMath || c.otherwise,
    };
  });
}

// stepsFor is the steps to save. A pick-by-one-column decision is
// rules too, each "column is one of these values".
export function stepsFor(steps: Step[]) {
  return steps.map((s) => {
    if (s.kind === "keep") return { kind: "keep", name: "", when: condsFor(s.when), match: s.match, rules: [] };
    if (s.kind === "math") return { name: s.name.trim(), math: s.math, replace: s.replace, rules: [] };
    const rules = s.branches.map((b) => {
      const when = s.layout === "pick" ? [{ ...emptyCond(s.pick), op: "one_of", value: b.when[0]?.value ?? "" }] : condsFor(b.when);
      return b.say === "math" ? { label: "", math: b.math, when, match: b.match } : { label: b.label, math: "", when, match: b.match };
    });
    return {
      name: s.name.trim(), replace: s.replace, rules, pick: s.layout === "pick" ? s.pick : "",
      otherwise: s.otherSay === "text" ? s.otherwise : "", otherwiseMath: s.otherSay === "math" ? s.otherwise : "",
    };
  });
}

// stepName is the column a step adds, or "" for one that adds none.
export const stepName = (s: Step) => s.kind === "keep" ? "" : s.name.trim();

// ref is a column as math writes it: brackets around a name with spaces.
// valuePair is the chance and the amount to multiply for a value, and
// already the answer that is that value when a question gives it itself:
// an order forecast answers X (chance × amount), X chance and X amount.
export function valuePair(cols: Column[]): { chance?: Column; amount?: Column; already?: Column } {
  const answers = cols.filter((c) => c.from === "answer");
  const isChance = (c: Column) => c.kind === "chance" || / (chance|confidence)$/i.test(c.name);
  const chance = answers.find(isChance);
  if (!chance) return {};
  const base = chance.name.replace(/ (chance|confidence)$/i, "");
  const amount = answers.find((c) => c !== chance && c.name.toLowerCase() === `${base} amount`.toLowerCase())
    ?? answers.find((c) => c !== chance && !isChance(c) && / amount$/i.test(c.name))
    ?? answers.find((c) => c !== chance && !isChance(c) && (c.kind === "number" || !c.kind));
  const already = base !== chance.name && amount?.name.toLowerCase() === `${base} amount`.toLowerCase() ? answers.find((c) => c.name.toLowerCase() === base.toLowerCase()) : undefined;
  return { chance, amount, already };
}

export const ref = (col: string) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(col) ? col : `[${col}]`;

// renameColumn follows a column's new name through steps or a result:
// every setting that is exactly the old name, and every mention of it in
// math. Other text, such as a decision's answers, stays as it is.
export function renameColumn<T>(value: T, from: string, to: string): T {
  if (!from || !to || from === to) return value;
  const esc = (x: string) => x.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const inMath = new RegExp(/^[A-Za-z_][A-Za-z0-9_]*$/.test(from) ? `(?<![\\w\\]])${esc(from)}(?![\\w\\[])` : esc(`[${from}]`), "g");
  const walk = (v: unknown, key: string): unknown => {
    if (typeof v === "string") return v === from && !texts.has(key) ? to : maths.has(key) ? v.replace(inMath, () => ref(to)) : v;
    if (Array.isArray(v)) return v.map((x) => walk(x, key));
    if (v && typeof v === "object" && !ArrayBuffer.isView(v)) {
      const o: Record<string, unknown> = Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x, k)]));
      // A step that changes a column names the column it changes.
      if (o.replace === true && o.name === from) o.name = to;
      return o;
    }
    return v;
  };
  return walk(value, "") as T;
}
// Settings that hold math, and those that hold words people wrote.
const maths = new Set(["math", "otherwise"]);
const texts = new Set(["label", "value", "value2", "otherwise", "name", "capValue", "start", "end"]);

// mathColumns are the columns math reads: [any name] or a plain name
// that isn't a function.
export function mathColumns(math: string): string[] {
  const out: string[] = [];
  for (const m of math.matchAll(/\[([^\]]*)\]|([A-Za-z_][A-Za-z0-9_]*)(\s*\()?/g)) {
    if (m[1] !== undefined) out.push(m[1].trim());
    else if (m[2] && !m[3]) out.push(m[2]);
  }
  return out;
}

// mathWordsProblem says when math reads an answer's column of words,
// such as its reasons, which can never be a number, and which column
// holds the answer's number instead.
export function mathWordsProblem(math: string, cols: Column[]): string {
  for (const name of mathColumns(math)) {
    const c = cols.find((x) => x.name.toLowerCase() === name.toLowerCase());
    if (!c || c.from !== "answer" || c.kind !== "words") continue;
    const answer = cols.find((x) => x.from === "answer" && x.kind !== "words" && c.name.startsWith(x.name + " "));
    return answer
      ? t("{column} holds words, not a number, so math can't use it. Use {answer} for the answer's number.", { column: ref(c.name), answer: ref(answer.name) })
      : t("{column} holds words, not a number, so math can't use it.", { column: ref(c.name) });
  }
  return "";
}

// What each comparison needs besides its column.
export type Needs = "none" | "value" | "values" | "two" | "days" | "percent" | "weekday" | "month" | "group";
export type Op = { value: string; label: string; sign?: string; needs: Needs; list?: boolean };

const allOps = (): Record<string, Op> => ({
  over: { value: "over", label: t("is over"), sign: ">", needs: "value" },
  at_least: { value: "at_least", label: t("is at least"), sign: "≥", needs: "value" },
  under: { value: "under", label: t("is under"), sign: "<", needs: "value" },
  at_most: { value: "at_most", label: t("is at most"), sign: "≤", needs: "value" },
  between: { value: "between", label: t("is between"), needs: "two" },
  equal: { value: "equal", label: t("is"), sign: "=", needs: "value" },
  not: { value: "not", label: t("isn't"), sign: "≠", needs: "value" },
  one_of: { value: "one_of", label: t("is one of"), needs: "values" },
  not_one_of: { value: "not_one_of", label: t("is none of"), needs: "values" },
  contains: { value: "contains", label: t("contains"), needs: "value" },
  not_contains: { value: "not_contains", label: t("doesn't contain"), needs: "value" },
  starts: { value: "starts", label: t("starts with"), needs: "value" },
  ends: { value: "ends", label: t("ends with"), needs: "value" },
  empty: { value: "empty", label: t("is empty"), needs: "none" },
  not_empty: { value: "not_empty", label: t("isn't empty"), needs: "none" },
  yes: { value: "yes", label: t("is yes"), needs: "none" },
  no: { value: "no", label: t("is no"), needs: "none" },
  before: { value: "before", label: t("is before"), needs: "value" },
  after: { value: "after", label: t("is after"), needs: "value" },
  days_ago_over: { value: "days_ago_over", label: t("is more than … days ago"), needs: "days" },
  within_last: { value: "within_last", label: t("is within the last … days"), needs: "days" },
  within_next: { value: "within_next", label: t("is within the next … days"), needs: "days" },
  weekday: { value: "weekday", label: t("falls on"), needs: "weekday" },
  month: { value: "month", label: t("is in the month"), needs: "month" },
  top: { value: "top", label: t("is in the top …%"), needs: "percent", list: true },
  bottom: { value: "bottom", label: t("is in the bottom …%"), needs: "percent", list: true },
  above_avg: { value: "above_avg", label: t("is above average"), needs: "group", list: true },
  below_avg: { value: "below_avg", label: t("is below average"), needs: "group", list: true },
});

const kindOps: Record<Exclude<Kind, "">, string[]> = {
  number: ["over", "at_least", "under", "at_most", "between", "equal", "not", "top", "bottom", "above_avg", "below_avg", "empty", "not_empty"],
  chance: ["over", "at_least", "under", "at_most", "between", "top", "bottom", "above_avg", "below_avg", "empty", "not_empty"],
  words: ["equal", "not", "one_of", "not_one_of", "contains", "not_contains", "starts", "ends", "empty", "not_empty"],
  date: ["before", "after", "days_ago_over", "within_last", "within_next", "weekday", "month", "empty", "not_empty"],
  yesno: ["yes", "no", "empty", "not_empty"],
};

// opsFor are the comparisons that fit a kind of column; a column whose
// kind isn't known yet gets them all, words first. listWide false leaves
// out those that look at the whole list.
export function opsFor(kind: Kind, listWide = true): Op[] {
  const all = allOps();
  const names = kind ? kindOps[kind] : [...kindOps.words, ...kindOps.number.filter((o) => !kindOps.words.includes(o)), ...kindOps.date.filter((o) => !["empty", "not_empty"].includes(o)), "yes", "no"];
  return names.flatMap((n) => all[n] ?? []).filter((o) => listWide || !o.list);
}
export const opOf = (op: string): Op | undefined => allOps()[op];
export const defaultOp = (kind: Kind) => kind === "words" ? "equal" : kind === "date" ? "before" : kind === "yesno" ? "yes" : kind ? "over" : "equal";

// isListWide tells a condition that looks at the whole list, which a
// question's only-ask-when can't use.
export const isListWide = (c: Cond) => !!opOf(c.op)?.list;

// parseNumber reads a number as people write it, as the server does:
// 1,000,000, 1.000.000, 30%, 2 juta, 1.5 billion.
const words: Record<string, number> = { k: 1e3, thousand: 1e3, ribu: 1e3, rb: 1e3, m: 1e6, mn: 1e6, million: 1e6, juta: 1e6, jt: 1e6, b: 1e9, bn: 1e9, billion: 1e9, miliar: 1e9, milyar: 1e9, t: 1e12, trillion: 1e12, triliun: 1e12 };
export function parseNumber(raw: string): number | undefined {
  let s = raw.trim();
  if (!s) return undefined;
  if (/^-?\d+(\.\d+)?(e-?\d+)?$/i.test(s)) return Number(s);
  let div = 1, mul = 1;
  if (s.endsWith("%")) { s = s.slice(0, -1).trim(); div = 100; }
  const m = /^(.*?)\s*([a-zA-Z]+\.?)$/.exec(s);
  if (m) {
    const w = words[(m[2] ?? "").replace(".", "").toLowerCase()];
    if (w === undefined) return undefined;
    mul = w; s = (m[1] ?? "").trim();
  }
  s = s.replace(/[\s_]/g, "");
  const dots = (s.match(/\./g) ?? []).length, commas = (s.match(/,/g) ?? []).length;
  if (dots && commas) s = s.lastIndexOf(",") > s.lastIndexOf(".") ? s.replace(/\./g, "").replace(",", ".") : s.replace(/,/g, "");
  else if (commas > 1 || (commas === 1 && s.length - s.indexOf(",") === 4)) s = s.replace(/,/g, "");
  else if (commas === 1) s = s.replace(",", ".");
  else if (dots > 1) s = s.replace(/\./g, "");
  if (!/^-?\d+(\.\d+)?$/.test(s)) return undefined;
  return Number(s) * mul / div;
}

const isDate = (s: string) => /^\d{4}-\d{2}-\d{2}([ T].*)?$/.test(s.trim()) || /^\d{4}\/\d{2}\/\d{2}$/.test(s.trim());
const truthy = new Set(["yes", "y", "true", "ya", "benar", "no", "n", "false", "tidak", "salah"]);

// kindOf guesses what a column holds from some of its values, as the
// server does for the list's own columns.
export function kindOf(values: string[]): Kind {
  const filled = values.map((v) => v.trim()).filter(Boolean);
  if (!filled.length) return "";
  if (filled.every((v) => truthy.has(v.toLowerCase()))) return "yesno";
  if (filled.every(isDate)) return "date";
  const nums = filled.map(parseNumber);
  if (nums.every((n) => n !== undefined)) {
    const ns = nums as number[];
    const chance = ns.every((n) => n >= 0 && n <= 1) && (ns.some((n) => !Number.isInteger(n)) || filled.some((v) => v.endsWith("%")));
    return chance ? "chance" : "number";
  }
  return "words";
}

// columnsOf is the list's columns as the check found them.
export const columnsOf = (kinds: SolutionColumn[]): Column[] =>
  kinds.map((k) => ({ name: k.name, kind: k.kind as Kind, values: [...k.values], min: k.kind === "number" || k.kind === "chance" ? k.min : undefined, max: k.kind === "number" || k.kind === "chance" ? k.max : undefined, from: "list" }));

// fromTry fills in what a try showed about columns whose kind isn't
// known yet: the answers and steps.
// uniqueColumns keeps the first column of each name.
export function uniqueColumns(cols: Column[]): Column[] {
  const seen = new Set<string>();
  return cols.filter((c) => !seen.has(c.name) && !!seen.add(c.name));
}

export function fromTry(cols: Column[], tried?: { columns: string[]; rows: { values: string[] }[] }): Column[] {
  if (!tried) return cols;
  return cols.map((c) => {
    if (c.kind && c.values.length) return c;
    const i = tried.columns.indexOf(c.name);
    if (i < 0) return c;
    const vals = tried.rows.map((r) => r.values[i] ?? "");
    const kind = c.kind || kindOf(vals);
    const values = kind === "words" || kind === "yesno" ? [...new Set(vals.filter((v) => v.trim()))].slice(0, 30) : c.values;
    return { ...c, kind, values };
  });
}

// condProblem says, in a few words, what is wrong with a condition, or
// "" when it can be saved.
export function condProblem(c: Cond, cols: Column[]): string {
  if (!c.column) return t("Pick a column.");
  const op = opOf(c.op);
  if (!op) return t("Pick how to compare.");
  if (!cols.some((x) => x.name === c.column)) return t("{name} isn't a column here any more.", { name: c.column });
  if (c.valueColumn && op.needs !== "group") return cols.some((x) => x.name === c.valueColumn) ? "" : t("{name} isn't a column here any more.", { name: c.valueColumn });
  const kind = cols.find((x) => x.name === c.column)?.kind ?? "";
  switch (op.needs) {
    case "value":
      if (!c.value.trim()) return t("Fill in a value.");
      if ((kind === "number" || kind === "chance") && ["over", "at_least", "under", "at_most"].includes(c.op) && parseNumber(c.value) === undefined) return t("{value} isn't a number.", { value: c.value });
      if ((c.op === "before" || c.op === "after") && !isDate(c.value) && c.value.trim().toLowerCase() !== "today") return t("Pick a date.");
      return "";
    case "two":
      if (parseNumber(c.value) === undefined || parseNumber(c.value2) === undefined) return t("Fill in both numbers.");
      return "";
    case "values": return c.value.trim() ? "" : t("Pick at least one value.");
    case "days": case "percent": case "weekday": case "month": return parseNumber(c.value) === undefined ? t("Fill in a number.") : "";
  }
  return "";
}

// stepProblem says what is wrong with a step, or "".
export function stepProblem(s: Step, cols: Column[], names: string[]): string {
  if (s.kind === "keep") {
    if (!s.when.length) return t("Add a condition.");
    return s.when.map((c) => condProblem(c, cols)).find(Boolean) ?? "";
  }
  if (!s.name.trim()) return s.kind === "math" ? t("Name the number.") : t("Name the decision.");
  if (s.replace ? !cols.some((c) => c.name === s.name.trim()) : names.includes(s.name.trim())) return s.replace ? t("There's no column called {name} to change.", { name: s.name }) : t("There's already a column called {name}.", { name: s.name });
  if (s.kind === "math") return s.math.trim() ? mathWordsProblem(s.math, cols) : t("Fill in the math.");
  if (s.layout === "pick") {
    if (!s.pick) return t("Pick the column to look at.");
    return s.branches.some((b) => !b.when[0]?.value.trim()) ? t("Fill in the values for each answer.") : "";
  }
  for (const b of s.branches) {
    if (!b.when.length) return t("Each check needs a condition.");
    const p = b.when.map((c) => condProblem(c, cols)).find(Boolean);
    if (p) return p;
    if (b.say === "math" && !b.math.trim()) return t("Fill in the math.");
    if (b.say === "math") { const w = mathWordsProblem(b.math, cols); if (w) return w; }
  }
  return "";
}

// checkWords says what a step did in the last try: rules that never
// held, or always did, and empty math.
export function checkWords(s: Step, c?: SolutionStepCheck): { text: string; warn: boolean } | undefined {
  if (!c || !c.rows) return undefined;
  const rows = c.rows;
  if (s.kind === "keep") {
    if (c.kept === 0) return { text: t("In the last try, this kept none of {n} rows. Check the conditions.", { n: rows }), warn: true };
    if (c.kept === rows) return { text: t("In the last try, this kept all {n} rows, so it changes nothing yet.", { n: rows }), warn: false };
    return { text: t("In the last try, this kept {kept} of {n} rows.", { kept: c.kept, n: rows }), warn: false };
  }
  if (s.kind === "math") {
    if (c.empty === rows) return { text: t("In the last try, this came out empty for every row. Check the columns it reads hold numbers."), warn: true };
    if (c.empty) return { text: t("In the last try, this came out empty for {empty} of {n} rows.", { empty: c.empty, n: rows }), warn: false };
    return { text: t("Worked out for all {n} rows in the last try.", { n: rows }), warn: false };
  }
  const never = s.branches.map((b, i) => ({ b, i, n: c.rules[i] ?? 0 })).filter((x) => x.n === 0);
  if (never.length) return { text: s.layout === "pick" ? t("In the last try, no row that reached this step had {values}. Check the spelling, or an earlier step that leaves rows out.", { values: never.map((x) => x.b.when[0]?.value || "…").join("; ") }) : never.length === 1 ? t("In the last try, check {n} held for no row.", { n: (never[0]?.i ?? 0) + 1 }) : t("In the last try, checks {list} held for no row.", { list: never.map((x) => x.i + 1).join(", ") }), warn: true };
  const parts = s.branches.map((b, i) => `${b.say === "math" || !b.label.trim() ? t("check {n}", { n: i + 1 }) : b.label}: ${c.rules[i] ?? 0}`);
  parts.push(`${t("Otherwise")}: ${c.rules[s.branches.length] ?? 0}`);
  return { text: t("In the last try, of {n} rows: {parts}.", { n: rows, parts: parts.join(", ") }), warn: false };
}

// The weekdays and months a condition can pick.
export const weekdays = () => [t("Sunday"), t("Monday"), t("Tuesday"), t("Wednesday"), t("Thursday"), t("Friday"), t("Saturday")].map((label, i) => ({ value: String(i), label }));
export const months = () => [t("January"), t("February"), t("March"), t("April"), t("May"), t("June"), t("July"), t("August"), t("September"), t("October"), t("November"), t("December")].map((label, i) => ({ value: String(i + 1), label }));

// The math functions people can click into math.
export const mathFuncs = () => [
  { fn: "max(", label: t("larger of"), hint: t("max(a, b): the larger of two numbers") },
  { fn: "min(", label: t("smaller of"), hint: t("min(a, b): the smaller of two numbers") },
  { fn: "round(", label: t("round"), hint: t("round(a) or round(a, 2) for 2 decimals") },
  { fn: "roundup(", label: t("round up"), hint: t("roundup(a): up to a whole number") },
  { fn: "rounddown(", label: t("round down"), hint: t("rounddown(a): down to a whole number") },
  { fn: "abs(", label: t("without the minus"), hint: t("abs(a): a without its minus sign") },
  { fn: "days(", label: t("days between"), hint: t("days(a, b): days from date a to date b") },
  { fn: "adddays(", label: t("add days"), hint: t("adddays(date, n): n days after a date") },
  { fn: "today()", label: t("today"), hint: t("today(): the day the solution runs") },
  { fn: "rank(", label: t("rank"), hint: t("rank(a): 1 for the largest a in the list, 2 for the next…") },
  { fn: "percentrank(", label: t("percent rank"), hint: t("percentrank(a): where a stands in the list, from 0 to 1") },
  { fn: "mean(", label: t("average"), hint: t("mean(a) or mean(a, group): the average over the list, or over rows with the same group") },
  { fn: "total(", label: t("total"), hint: t("total(a) or total(a, group): the sum over the list, or over rows with the same group") },
  { fn: "highest(", label: t("highest"), hint: t("highest(a): the largest a in the list") },
  { fn: "lowest(", label: t("lowest"), hint: t("lowest(a): the smallest a in the list") },
];
