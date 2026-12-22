import { Select } from "@mantine/core";

import { t } from "../../i18n";
import { nameFor } from "../../lib/rowlook";
import { below, guess, type Result } from "../ResultShape";

// Col picks a column. names are what the column is usually called: when
// one is there but not picked, the field says it was found.
export function Col({ label, hint, value, data, onChange, placeholder, required, names }: {
  label: string; hint?: string; value: string; data: string[]; onChange: (v: string) => void; placeholder?: string; required?: boolean; names?: string[];
}) {
  const found = names ? guess(data, ...names) : "";
  return (
    <Select {...below} label={label} description={hint} withAsterisk={required} clearable={!required} searchable data={[...new Set(data)]} value={value || null}
      placeholder={found ? t("Found: {name}", { name: found }) : placeholder ?? t("Pick a column")} nothingFoundMessage={t("Nothing matches.")} onChange={(v) => onChange(v ?? "")} />
  );
}

export const num = (v: string | number, none = 0) => typeof v === "number" ? v : none;

// byOrder says what rows are put in order by.
export const byOrder = (by: string, ascending: boolean) => !by ? t("In list order") : ascending ? t("By {name}, lowest first", { name: by }) : t("By {name}, highest first", { name: by });

// idSays is the id, and the name shown for it.
export const idSays = (r: Result) => r.keyName && r.keyName !== r.key ? t("{id}, shown as {name}", { id: r.key, name: r.keyName }) : r.key;

// IdFields picks the id and the column with its names, which is filled in
// from the id's name when there is a likely one.
export function IdFields({ r, set, columns, required }: { r: Result; set: (p: Partial<Result>) => void; columns: string[]; required?: boolean }) {
  return (
    <>
      <Col label={t("Each row's id")} hint={required ? undefined : t("Apps and people look rows up by it.")} placeholder={required ? undefined : t("No id")} value={r.key} data={columns} onChange={(key) => set({ key, keyName: nameFor(key, columns) })} required={required} />
      <Col label={t("Show as")} hint={t("The column with its name.")} placeholder={t("The id itself")} value={r.keyName} data={columns.filter((c) => c !== r.key)} onChange={(keyName) => set({ keyName })} />
    </>
  );
}
