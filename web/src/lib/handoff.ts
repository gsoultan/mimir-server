import { DataShape, type DataProfile } from "../api/gen/mimir/v1/profile_pb";
import type { CsvFile } from "../components/CsvDrop";

// A Handoff carries a table picked on one page to the steps of another,
// so it isn't picked twice: a file, or a query on a connection, and what
// mimir already read in it.
export type Handoff = {
  file?: CsvFile;
  connectionId?: string;
  connectionKind?: string;
  query?: string;
  // who and when name the columns a history is about; answer the answer
  // column of a table.
  who?: string;
  // also are more columns that, together with who, say what each answer
  // is about.
  also?: string[];
  when?: string;
  answer?: string;
};

// Handoffs live while the page is open, by a token in the next page's
// address; a reload loses them and the next page starts empty.
const handoffs = new Map<string, Handoff>();

export function handOff(h: Handoff): string {
  const token = Math.random().toString(36).slice(2, 10);
  handoffs.set(token, h);
  return token;
}

export const handoffOf = (token?: string): Handoff | undefined => (token ? handoffs.get(token) : undefined);

// stem is a file's name without its extension, as a name for its rows.
export const stem = (name: string) => name.replace(/\.[^.]+$/, "");

export type Way = "history" | "table";

// answerOf guesses the answer column of a table for the kind of answer
// wanted: a yes-or-no column, or else the last number column.
export function answerOf(p: DataProfile, kind: "yes_no" | "number"): string {
  const cols = p.columns.filter((c) => c.role !== "who" && c.role !== "when");
  if (kind === "yes_no") {
    return cols.find((c) => c.kind === "yesno")?.name
      ?? cols.find((c) => c.kind === "category" && c.distinct === 2n)?.name ?? "";
  }
  return cols.filter((c) => c.kind === "number").at(-1)?.name ?? "";
}

// wayOf is how mimir reads a profile: a history when it has a who and a
// when column, else a table.
export const wayOf = (p: DataProfile): Way => (p.shape === DataShape.HISTORY && p.who && p.when ? "history" : "table");

