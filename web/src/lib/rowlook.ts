// How a row reads in a preview: which of its columns is its name, which
// says a little more under it, and which values to show beside it.

const norm = (x: string) => x.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");
const idEnd = /[ _]?(id|code|no|key|sku)$/i;

// isId says a column holds ids or codes rather than words.
export const isId = (c: string) => /(^|[ _])(id|code|no|key|sku|uuid)$/i.test(c.trim());

// longId is an id nobody reads: a UUID or a long run of hex.
export const longId = (v: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f-]{8,}$/i.test(v.trim()) || /^[0-9a-f]{20,}$/i.test(v.trim());

// shortId cuts a long id to its first part; anything else stays whole.
export const shortId = (v: string) => longId(v) ? v.trim().slice(0, 8) + "…" : v;

// nameColumn finds the column with the names of an id column's things:
// customer_name for customer_id. loose also takes a plain "name", for the
// list's own id. "" when there is none.
export function nameColumn(id: string, columns: string[], loose = false): string {
  if (!id) return "";
  const stem = id.trim().replace(idEnd, "");
  const wants = stem ? [`${stem} name`, `name ${stem}`, `nama ${stem}`, `${stem} nama`, `${stem} title`, ...(norm(stem) === norm(id) ? [] : [stem])] : [];
  if (loose) wants.push("name", "nama", "full name", "title");
  for (const w of wants) {
    const hit = columns.find((c) => norm(c) === norm(w) && norm(c) !== norm(id));
    if (hit) return hit;
  }
  return "";
}

// nameFor is the likely column with the names of a list's own id. A
// column that isn't an id needs none.
export const nameFor = (id: string, columns: string[]) => id && isId(id) ? nameColumn(id, columns, true) : "";

// label is a column's name as people write it: "customer_name" reads
// "Customer name". Names people typed themselves stay as they are.
export function label(c: string): string {
  if (!/^[a-z][a-z0-9_]*$/.test(c)) return c;
  const s = c.replace(/_+/g, " ").trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}

export type RowLook = { title: number; sub: number; values: number[] };

const skipSub = /(^|[ _])(lat|lon|lng|long|latitude|longitude|date|time|minutes|radius|km|day|month|year|phone|address|email)([ _]|$)/i;
// Where a row is says little as a number.
const place = /(^|[ _])(lat|lon|lng|latitude|longitude)$/i;
const people = /(sales|person|owner|employee|agent|rep|manager|driver)/i;

// rowLook picks what to show of a row. added are the columns steps added,
// main the answer, by what it is ranked by. words says whether a column
// holds words. The values come out with the most telling one last.
export function rowLook(columns: string[], o: { key?: string; keyName?: string; main?: string; by?: string; added: (c: string) => boolean; words: (i: number) => boolean; own?: boolean }): RowLook {
  const at = (c?: string) => c ? columns.findIndex((x) => norm(x) === norm(c)) : -1;
  const own = columns.map((_, i) => i).filter((i) => !o.added(columns[i]!));
  const key = at(o.key);
  let title = at(o.keyName);
  if (title < 0) title = at(nameColumn(o.key || columns.find((c) => isId(c) && !people.test(c)) || "", columns, true));
  if (title < 0) title = own.find((i) => /(^|[ _])(name|nama)$/i.test(columns[i]!) && !people.test(columns[i]!)) ?? -1;
  if (title < 0) title = key >= 0 ? key : own[0] ?? 0;
  // Under it: what the row is about besides, such as its product; else
  // its id; else its next words.
  const other = own.find((i) => i !== title && i !== key && isId(columns[i]!) && !people.test(columns[i]!));
  let sub = other === undefined ? -1 : at(nameColumn(columns[other]!, columns));
  if (sub < 0 || sub === title) sub = own.find((i) => i !== title && /^(product|item|produk|barang)([ _]?name)?$/i.test(columns[i]!)) ?? -1;
  if (sub < 0) sub = own.find((i) => i !== title && i !== key && o.words(i) && !isId(columns[i]!) && !skipSub.test(columns[i]!) && !people.test(columns[i]!)) ?? -1;
  if (sub < 0 && other !== undefined) sub = other;
  if (sub < 0 && key !== title) sub = key;
  const why = (i: number) => / why$/i.test(columns[i]!);
  const free = (i: number) => i !== title && i !== sub && !why(i);
  const main = at(o.main), by = at(o.by);
  let values = columns.map((_, i) => i).filter((i) => o.added(columns[i]!) && free(i));
  if (by >= 0 && free(by) && !values.includes(by)) values.push(by);
  // With nothing added yet, a few of the list's own numbers.
  if (values.length === 0 || o.own) values = [...own.filter((i) => free(i) && i !== key && !isId(columns[i]!) && !place.test(columns[i]!) && !o.words(i)).slice(0, 3), ...values].slice(-3);
  const last = main >= 0 && free(main) ? main : -1;
  values = values.filter((i) => i !== last);
  if (last >= 0) values.push(last);
  return { title, sub, values: values.slice(-3) };
}
