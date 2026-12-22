import { locale, t } from "../i18n";

// The standard API of a solution: every key camelCase, as protobuf's JSON
// and the rest of mimir's APIs write them, values typed, the
// rows under data, what each key is under fields. The person picks, per
// solution, which columns it gives, under what key and as what type;
// Mimir only suggests.

export type FieldType = "text" | "integer" | "number" | "boolean" | "date" | "datetime";

export const fieldTypes: FieldType[] = ["text", "integer", "number", "boolean", "date", "datetime"];

// APIField is one field as the API gives it.
export type APIField = { key: string; label: string; from: string; question?: string; type: FieldType; main?: boolean };

// Suggestion is what Mimir suggests for a field: turning it off, as it
// repeats column, or giving it as type.
export type Suggestion = { kind: "repeats" | "type"; column?: string; type?: FieldType; reason?: "only_yes_no" | "only_0_1" };

// FieldSetting is a field as the person sets it.
export type FieldSetting = {
  column: string; key: string; defaultKey: string; label: string; from: string; question?: string;
  type: FieldType; detectedType: FieldType; on: boolean; main?: boolean; values: string[]; suggestion?: Suggestion;
  // kept: the person saw the suggestion and kept the field as it is.
  kept?: boolean;
};

export type APIRows = { data: Record<string, unknown>[]; fields: APIField[]; meta?: Record<string, unknown> };

export const v2 = (id: string) => `/api/v2/solutions/${id}`;

// typeName names a type for people.
export function typeName(t0: FieldType): string {
  switch (t0) {
    case "text": return t("Text");
    case "integer": return t("Whole number");
    case "number": return t("Number");
    case "boolean": return t("Yes or no");
    case "date": return t("Date");
    case "datetime": return t("Date and time");
  }
}

// fromName says where a field comes from.
export function fromName(f: { from: string; question?: string }): string {
  switch (f.from) {
    case "question": return f.question ? t("Question: {name}", { name: f.question }) : t("Question");
    case "combined": return t("Worked out");
    case "result": return t("Result");
    case "mimir": return t("Mimir");
  }
  return t("Your list");
}

const keyPattern = /^[a-z][A-Za-z0-9]{0,63}$/;

// keyProblem says what is wrong with a key, or "" when it can be one.
export function keyProblem(key: string, others: string[]): string {
  if (!keyPattern.test(key)) return t("Use letters and digits in camelCase, starting with a lowercase letter, such as nextOrderAmount.");
  if (others.includes(key)) return t("Another field already uses this key.");
  return "";
}

// suggestionText says what Mimir suggests, in a sentence.
export function suggestionText(s: Suggestion): string {
  if (s.kind === "repeats") return t("Repeats {column} in every row.", { column: s.column ?? "" });
  if (s.reason === "only_0_1") return t("Looks like yes or no: only 0 and 1, and the name reads like a flag.");
  return t("Looks like yes or no: only yes and no in this column.");
}

// pending are the suggestions the person hasn't settled yet.
export function pending(fields: FieldSetting[]): FieldSetting[] {
  return fields.filter((f) => f.suggestion && !f.kept && !(f.suggestion.kind === "repeats" && !f.on) && !(f.suggestion.kind === "type" && f.type === f.suggestion.type));
}

const dateOnly = /^\d{4}-\d{2}-\d{2}$/;

// shownValue is a value of the API as people read it: numbers with
// separators, yes or no, dates as dates; null as a dash.
export function shownValue(v: unknown, type?: FieldType): string {
  if (v === null || v === undefined || v === "") return "–";
  if (typeof v === "boolean") return v ? t("Yes") : t("No");
  if (typeof v === "number") {
    if (type === "integer" || Number.isInteger(v)) return v.toLocaleString(locale, { maximumFractionDigits: 0 });
    return v.toLocaleString(locale, { minimumFractionDigits: Math.abs(v) < 1000 ? 2 : 0, maximumFractionDigits: 2 });
  }
  if (typeof v === "string") {
    if (type === "date" && dateOnly.test(v)) {
      const d = new Date(`${v}T00:00:00`);
      if (!Number.isNaN(d.getTime())) return d.toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" });
    }
    if (type === "datetime") {
      const d = new Date(v);
      if (!Number.isNaN(d.getTime())) return d.toLocaleString(locale, { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
    }
    return v;
  }
  return JSON.stringify(v);
}

// numeric says whether a field's values line up on the right.
export const numeric = (type?: FieldType) => type === "integer" || type === "number";

// saveBody is what PUT fields takes.
export function saveBody(fields: FieldSetting[]): string {
  return JSON.stringify({
    fields: fields.map((f) => ({
      column: f.column,
      key: f.key === f.defaultKey ? "" : f.key,
      type: f.type === f.detectedType ? "" : f.type,
      on: f.on,
      kept: !!f.kept,
    })),
  });
}
