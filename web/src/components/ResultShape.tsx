import { ActionIcon, Button, Group, Input, NumberInput, SegmentedControl, Stack, Text, TextInput } from "@mantine/core";
import {
  IconAlertTriangle, IconCalendarEvent, IconChartDots3, IconChartLine, IconListNumbers, IconPlus, IconSitemap, IconStars, IconSum, IconTable, IconUsers, IconX, type Icon,
} from "@tabler/icons-react";

import { t } from "../i18n";
import { splitLine } from "../lib/cells";

// Result is the result's settings as the builder keeps them; they go to
// the server as SolutionResult.
export type Result = {
  shape: string; key: string; main: string; keep: string[];
  // keyName is the column with each id's name and itemName the one with
  // each recommended item's, shown instead of the ids.
  keyName: string; itemName: string;
  by: string; ascending: boolean; top: number; groupBy: string;
  sums: { name: string; how: string; column: string }[];
  rules: { label: string; column: string; op: string; value: string }[];
  people: Person[];
  matchColumn: string; start: string; days: number; weekdays: number[]; perDay: number;
  item: string; date: string; every: string; ahead: number; value: string; count: number; using: string[];
  // A plan's people from the rows themselves, one for each value of
  // matchColumn, named by the rows' peopleName column.
  peopleFromRows: boolean;
  // A plan's people from a list, and the columns of it to read.
  peopleList: string; peopleName: string; peopleMatch: string; peopleLat: string; peopleLon: string; peopleStart: string; peopleEnd: string; peopleLimit: string;
  // Days off from a list: a person (empty: everyone), the first day and
  // the last.
  daysOffList: string; daysOffPerson: string; daysOffDate: string; daysOffEnd: string;
  // ignoreCompanyDaysOff leaves out the company's days off from Settings.
  ignoreCompanyDaysOff: boolean;
  // must is a column whose "yes" rows go in first.
  must: string;
  // route plans each day as the shortest drive between the rows' places.
  route: boolean; lat: string; lon: string; minutes: number; minutesColumn: string; opens: string; closes: string; speedKmh: number; roadFactor: number;
  // At most capPerDay rows a day where capColumn is capValue.
  capColumn: string; capValue: string; capPerDay: number;
  // Recommendations from what similar ids have, instead of by: the list
  // of who has what (fromList; its fromKey, item and fromAmount columns),
  // the row column they share (same), how far to look (nearKm: km, or a
  // column of them; empty for any distance) and whether to offer what
  // they already have (keepOwned).
  fromList: string; fromKey: string; fromAmount: string; same: string; nearKm: string; keepOwned: boolean; minShare: number;
  // say words each pick: the first line that holds.
  say: { what: string; op: string; value: number; text: string }[];
  // Reorder too: each row is an item it takes (reorderItem), ranked by
  // reorderBy, such as a forecast; the top reorderTop.
  reorderItem: string; reorderBy: string; reorderTop: number;
};

export type Person = { name: string; match: string; limit: number; lat: number; lon: number; start: string; end: string };
export const newPerson = (): Person => ({ name: "", match: "", limit: 0, lat: 0, lon: 0, start: "", end: "" });

export const emptyResult = (): Result => ({
  shape: "table", key: "", main: "", keep: [], keyName: "", itemName: "", by: "", ascending: false, top: 0, groupBy: "",
  sums: [], rules: [], people: [], matchColumn: "", start: "", days: 5, weekdays: [1, 2, 3, 4, 5], perDay: 8,
  item: "", date: "", every: "week", ahead: 4, value: "", count: 3, using: [],
  peopleFromRows: false, peopleList: "", peopleName: "", peopleMatch: "", peopleLat: "", peopleLon: "", peopleStart: "", peopleEnd: "", peopleLimit: "",
  daysOffList: "", daysOffPerson: "", daysOffDate: "", daysOffEnd: "", ignoreCompanyDaysOff: false,
  must: "", route: false, lat: "", lon: "", minutes: 30, minutesColumn: "", opens: "", closes: "", speedKmh: 0, roadFactor: 0,
  capColumn: "", capValue: "", capPerDay: 0,
  fromList: "", fromKey: "", fromAmount: "", same: "", nearKm: "", keepOwned: false, minShare: 0, say: [], reorderItem: "", reorderBy: "", reorderTop: 0,
});

// guess finds the column most likely meant by one of names, as the
// server does, so people pick less.
export function guess(columns: string[], ...names: string[]): string {
  const norm = (x: string) => x.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");
  for (const n of names) {
    const hit = columns.find((c) => norm(c) === norm(n));
    if (hit) return hit;
  }
  return "";
}

// The columns that usually hold an id, and what can be recommended.
export const idNames = ["customer_id", "customer", "client_id", "account_id", "outlet_id", "store_id", "id"];
export const itemNames = ["product", "product_name", "product_id", "item", "sku", "item_name", "article", "material"];

type ShapeInfo = { id: string; icon: Icon; name: string; hint: string };

export const shapes = (): ShapeInfo[] => [
  { id: "table", icon: IconTable, name: t("Every row"), hint: t("Each row with its answers") },
  { id: "ranked", icon: IconListNumbers, name: t("Ranked list"), hint: t("Best first, or the top few") },
  { id: "summary", icon: IconSum, name: t("Summary"), hint: t("Totals and averages by group") },
  { id: "alerts", icon: IconAlertTriangle, name: t("Alerts"), hint: t("Only the rows that need action") },
  { id: "assign", icon: IconUsers, name: t("Give to people"), hint: t("Each row to one person") },
  { id: "plan", icon: IconCalendarEvent, name: t("Plan by day"), hint: t("Each person's rows, day by day") },
  { id: "recommend", icon: IconStars, name: t("Recommendations"), hint: t("The best few items for each id") },
  { id: "timeline", icon: IconChartLine, name: t("Timeline"), hint: t("A number over the coming weeks") },
  { id: "groups", icon: IconChartDots3, name: t("Groups"), hint: t("Rows sorted by what they share") },
];

// below puts a field's explanation under it, so the fields of a row line up
// whether or not their explanations take more lines.
export const below = { inputWrapperOrder: ["label", "input", "description", "error"] as ("label" | "input" | "description" | "error")[] };

// Order picks highest or lowest first, labelled like the fields beside it.
export function Order({ value, disabled, onChange }: { value: boolean; disabled?: boolean; onChange: (ascending: boolean) => void }) {
  return (
    <Input.Wrapper label={t("Order")} labelElement="div" className="min-w-0">
      <SegmentedControl fullWidth value={value ? "low" : "high"} onChange={(v) => onChange(v === "low")} disabled={disabled}
        data={[{ value: "high", label: t("Highest") }, { value: "low", label: t("Lowest") }]} />
    </Input.Wrapper>
  );
}

// People takes who rows are given to: typed one by one, or pasted one a
// line as "name, value to match, most rows". With places, each person also
// has where their day starts and their hours.
export function People({ value, matching, places, onChange }: { value: Person[]; matching: boolean; places?: boolean; onChange: (v: Person[]) => void }) {
  const setAt = (i: number, p: Partial<Person>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  const paste = (text: string) => {
    const rows = text.split(/\r?\n/).map(splitLine).filter((p) => p[0]);
    if (rows.length < 2) return false;
    onChange([...value.filter((p) => p.name), ...rows.map(([name, match, limit, lat, lon, start, end]) => ({
      ...newPerson(), name: name!, match: match ?? "", limit: Number(limit) || 0, lat: Number(lat) || 0, lon: Number(lon) || 0, start: start ?? "", end: end ?? "",
    }))]);
    return true;
  };
  const shown = value.length ? value : [newPerson()];
  const num = (v: string | number) => typeof v === "number" ? v : 0;
  // With places each person has seven fields, so each says what it is;
  // without, the placeholder is enough.
  const say = (label: string) => places ? { label } : { "aria-label": label };
  return (
    <Stack gap={8}>
      {shown.map((p, i) => (
        <div key={i} className="soft ppl">
          <TextInput size="sm" {...say(t("Name"))} placeholder={t("Name")} value={p.name}
            onChange={(e) => setAt(i, { name: e.currentTarget.value })}
            onPaste={(e) => { if (paste(e.clipboardData.getData("text"))) e.preventDefault(); }} />
          {matching && <TextInput size="sm" {...say(t("Takes rows with"))} placeholder={t("Takes, such as north")} value={p.match} onChange={(e) => setAt(i, { match: e.currentTarget.value })} />}
          <NumberInput size="sm" {...say(t("At most"))} placeholder={t("No limit")} min={0} value={p.limit || ""} onChange={(v) => setAt(i, { limit: num(v) })} />
          {places && <>
            <NumberInput size="sm" label={t("Starts at latitude")} placeholder="-6.2" decimalScale={6} min={-90} max={90} value={p.lat || ""} onChange={(v) => setAt(i, { lat: num(v) })} />
            <NumberInput size="sm" label={t("Longitude")} placeholder="106.8" decimalScale={6} min={-180} max={180} value={p.lon || ""} onChange={(v) => setAt(i, { lon: num(v) })} />
            <TextInput size="sm" type="time" label={t("From")} value={p.start} onChange={(e) => setAt(i, { start: e.currentTarget.value })} />
            <TextInput size="sm" type="time" label={t("Until")} value={p.end} onChange={(e) => setAt(i, { end: e.currentTarget.value })} />
          </>}
          <ActionIcon className="rm" variant="subtle" color="gray" aria-label={t("Remove {name}", { name: p.name || t("this person") })} onClick={() => onChange(shown.filter((_, j) => j !== i))}><IconX size={15} /></ActionIcon>
        </div>
      ))}
      <Group justify="space-between" gap="xs">
        <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange([...shown, newPerson()])}>{t("Add a person")}</Button>
        <Text size="xs" c="dimmed">{t("Paste a list into a name: one person a line.")}</Text>
      </Group>
    </Stack>
  );
}

// resultMissing says what's missing before a result can be made, or "".
export function resultMissing(r: Result): string {
  switch (r.shape) {
    case "ranked": if (!r.by) return t("Pick what to rank by."); break;
    case "alerts": if (r.rules.length === 0) return t("Add a rule that flags rows."); if (r.rules.some((x) => !x.column || !x.label)) return t("Give each rule a column and why it flags."); break;
    case "assign": if (r.people.filter((p) => p.name.trim()).length === 0) return t("Add the people who take the rows."); break;
    case "plan":
      if (r.peopleFromRows && !r.matchColumn) return t("Pick the column that says whose each row is, such as salesperson_id.");
      if (!r.peopleFromRows && !r.peopleList && r.people.filter((p) => p.name.trim()).length === 0) return t("Add the people who do the work.");
      if (r.route && (!r.lat || !r.lon)) return t("Pick the columns with each row's latitude and longitude.");
      if (r.capPerDay > 0 && (!r.capColumn || !r.capValue)) return t("Say which rows the daily cap counts.");
      if (r.fromList && !r.key) return t("Pick the column with each row's id, such as customer_id.");
      if (r.fromList && !r.item) return t("Pick the column of what each one has to recommend, such as product.");
      break;
    case "recommend":
      if (r.fromList) {
        if (!r.key) return t("Pick the column with each row's id, such as customer_id.");
        if (!r.item) return t("Pick the column of what each one has to recommend, such as product.");
        break;
      }
      if (!r.key || !r.item || !r.by) return t("Pick the id, what to recommend and what's best.");
      break;
    case "timeline": if (!r.key || !r.date) return t("Pick the id and each row's date."); break;
    case "groups": if (r.using.length === 0) return t("Pick the numbers to group by."); break;
  }
  return "";
}

export const shapeIcon = (shape: string): Icon => shapes().find((s) => s.id === shape)?.icon ?? IconSitemap;
