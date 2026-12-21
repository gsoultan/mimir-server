import { Accordion, ActionIcon, Alert, Button, Group, MultiSelect, NumberInput, SegmentedControl, Select, Stack, Text, TextInput, ThemeIcon, UnstyledButton } from "@mantine/core";
import {
  IconAlertTriangle, IconCalendarEvent, IconChartDots3, IconChartLine, IconListNumbers, IconPlus, IconSitemap, IconStars, IconSum, IconTable, IconTrash, IconUsers, type Icon,
} from "@tabler/icons-react";
import type { ReactNode } from "react";

import { opNames } from "../lib/builtSteps";
import { t } from "../i18n";

// Result is the result's settings as the builder keeps them; they go to
// the server as SolutionResult.
export type Result = {
  shape: string; key: string; main: string; keep: string[];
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
  shape: "table", key: "", main: "", keep: [], by: "", ascending: false, top: 0, groupBy: "",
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

type ShapeInfo = { id: string; icon: Icon; name: string; hint: string };

const shapes = (): ShapeInfo[] => [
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

// needsKey says a shape can't work without the id column.
const needsKey = (shape: string) => shape === "recommend" || shape === "timeline";

// ResultShape is step 4 of the builder: what the result looks like, which
// column is the answer, which columns to keep, and the id that apps look
// rows up by.
export function ResultShape({ value: r, onChange, listColumns, answers, all, recommendFrom }: {
  value: Result; onChange: (r: Result) => void; listColumns: string[]; answers: string[]; all: string[];
  // recommendFrom, when given, is how recommendations are set up: by a
  // number in each row, or from what similar ones have.
  recommendFrom?: ReactNode;
}) {
  const set = (patch: Partial<Result>) => onChange({ ...r, ...patch });
  const pick = (cols: string[]) => [...new Set(cols)].map((c) => ({ value: c, label: c }));
  const autoMain = answers.at(-1) ?? "";
  return (
    <Stack gap="md">
      <div role="radiogroup" aria-label={t("Show the result as")} className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        {shapes().map((s) => {
          const on = r.shape === s.id;
          return (
            <UnstyledButton key={s.id} role="radio" aria-checked={on} onClick={() => set({ shape: s.id })}
              className={`rounded-md border p-3 text-left transition-colors ${on ? "border-[var(--mantine-color-teal-6)] bg-[var(--mantine-color-teal-light)]" : "border-[var(--mantine-color-default-border)] hover:bg-[var(--mantine-color-default-hover)]"}`}>
              <Group gap="xs" wrap="nowrap" align="flex-start">
                <ThemeIcon size={30} radius="md" variant={on ? "filled" : "light"} className="hidden shrink-0 sm:flex"><s.icon size={18} /></ThemeIcon>
                <div className="min-w-0">
                  <Text size="sm" fw={650} lh={1.3} className="break-words">{s.name}</Text>
                  <Text size="xs" c="dimmed" lh={1.3}>{s.hint}</Text>
                </div>
              </Group>
            </UnstyledButton>
          );
        })}
      </div>

      <Settings>
        {r.shape === "ranked" && <>
          <Select {...below} label={t("Rank by")} description={t("The number that puts rows in order.")} placeholder={t("Pick a number")} data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable required />
          <Order value={r.ascending} onChange={(ascending) => set({ ascending })} />
          <Select {...below} label={t("Rank within each")} description={t("Optional: a separate ranking for each region, team…")} placeholder={t("One ranking")} clearable data={pick(listColumns)} value={r.groupBy || null} onChange={(v) => set({ groupBy: v ?? "" })} searchable />
          <NumberInput {...below} label={t("Keep the top")} description={t("0 keeps every row.")} min={0} value={r.top} onChange={(v) => set({ top: typeof v === "number" ? v : 0 })} />
        </>}
        {r.shape === "summary" && <>
          <Select {...below} label={t("Sum up for each")} description={t("Optional: one line of totals for each value, such as each region.")} placeholder={t("All rows together")} clearable data={pick(all)} value={r.groupBy || null} onChange={(v) => set({ groupBy: v ?? "" })} searchable />
          <div />
        </>}
        {r.shape === "alerts" && <>
          <Select {...below} label={t("Most urgent first by")} description={t("Optional")} placeholder={t("In list order")} clearable data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable />
          <Order value={r.ascending} disabled={!r.by} onChange={(ascending) => set({ ascending })} />
        </>}
        {r.shape === "assign" && <>
          <Select {...below} label={t("Put first")} description={t("Rows with the most of this are given out first.")} placeholder={t("In list order")} clearable data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable />
          <Select {...below} label={t("Match people by")} description={t("Optional: each person only takes rows with their value, such as their region.")} placeholder={t("Anyone takes any row")} clearable data={pick(all)} value={r.matchColumn || null} onChange={(v) => set({ matchColumn: v ?? "" })} searchable />
        </>}
        {r.shape === "recommend" && !recommendFrom && <>
          <Select {...below} label={t("What to recommend")} description={t("The column with each item: a product, a course…")} placeholder={t("Pick a column")} data={pick(all)} value={r.item || null} onChange={(v) => set({ item: v ?? "" })} searchable required />
          <Select {...below} label={t("Best by")} description={t("The number that says which items are best: higher is better.")} placeholder={t("Pick a number")} data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable required />
          <NumberInput {...below} label={t("How many for each")} description={t("Items to recommend for each id.")} min={1} max={100} value={r.top || 3} onChange={(v) => set({ top: typeof v === "number" ? v : 3 })} />
        </>}
        {r.shape === "timeline" && <>
          <Select {...below} label={t("Each row's date")} description={t("The column with the date each row is about.")} placeholder={t("Pick a column")} data={pick(listColumns)} value={r.date || null} onChange={(v) => set({ date: v ?? "" })} searchable required />
          <Select {...below} label={t("Number to follow")} description={t("The number shown for each period. Empty follows the answer.")} placeholder={autoMain ? t("The answer: {name}", { name: r.main || autoMain }) : t("Pick a number")} clearable data={pick(all)} value={r.value || null} onChange={(v) => set({ value: v ?? "" })} searchable />
          <Group grow gap="sm">
            <Select {...below} label={t("By")} description={t("How long each period is.")} allowDeselect={false} value={r.every} onChange={(v) => set({ every: v ?? "week" })}
              data={[{ value: "day", label: t("Day") }, { value: "week", label: t("Week") }, { value: "month", label: t("Month") }]} />
            <NumberInput {...below} label={t("How far ahead")} description={t("How many periods to show.")} min={1} max={52} value={r.ahead} onChange={(v) => set({ ahead: typeof v === "number" ? v : 4 })} />
          </Group>
        </>}
        {r.shape === "groups" && <>
          <MultiSelect {...below} label={t("Group by these numbers")} description={t("Rows with similar numbers end up in the same group.")} placeholder={r.using.length ? undefined : t("Pick one or more")} data={pick(all)} value={r.using} onChange={(v) => set({ using: v })} searchable required />
          <NumberInput {...below} label={t("How many groups")} description={t("Between 2 and 12.")} min={2} max={12} value={r.count} onChange={(v) => set({ count: typeof v === "number" ? v : 3 })} />
        </>}
      </Settings>

      {r.shape === "recommend" && recommendFrom}
      {r.shape === "summary" && <Sums value={r.sums} columns={all} onChange={(sums) => set({ sums })} />}
      {r.shape === "alerts" && <Rules value={r.rules} columns={all} onChange={(rules) => set({ rules })} />}
      {r.shape === "assign" && <People value={r.people} matching={!!r.matchColumn} onChange={(people) => set({ people })} />}
      {r.shape === "plan" && (
        <Alert variant="light" color="teal" icon={<IconCalendarEvent size={18} />}>
          {t("The next three steps set the plan up: who does the work, which days, and in what order.")}
        </Alert>
      )}
      {r.shape === "plan" && recommendFrom}

      <Accordion variant="contained" radius="md">
        <Accordion.Item value="more">
          <Accordion.Control>
            <Text size="sm" fw={600}>{t("More options")}</Text>
            <Text size="xs" c="dimmed">{t("The id apps look rows up by, the main answer and the columns to keep. Filled in for you.")}</Text>
          </Accordion.Control>
          <Accordion.Panel>
            <Settings>
        <Select {...below} label={t("Each row's id")} description={needsKey(r.shape) ? t("Needed for this result.") : t("Optional. Apps and people look rows up by it.")}
          placeholder={t("No id")} clearable={!needsKey(r.shape)} data={pick(listColumns)} value={r.key || null} onChange={(v) => set({ key: v ?? "" })} searchable required={needsKey(r.shape)} />
        <Select {...below} label={t("The answer")} description={t("Shown first, and named for apps.")} placeholder={autoMain ? t("{name} (the last one)", { name: autoMain }) : t("Ask a question first")} clearable
          data={pick(answers)} value={r.main || null} onChange={(v) => set({ main: v ?? "" })} searchable />
        {!["summary", "recommend", "timeline"].includes(r.shape) && (
          <MultiSelect {...below} className="sm:col-span-2" label={t("Columns to keep")} description={t("Empty keeps every column. The id and the answer are always kept.")}
            placeholder={r.keep.length ? undefined : t("Every column")} data={pick(all)} value={r.keep} onChange={(v) => set({ keep: v })} searchable clearable />
        )}
            </Settings>
          </Accordion.Panel>
        </Accordion.Item>
      </Accordion>
    </Stack>
  );
}

// below puts a field's explanation under it, so the fields of a row line up
// whether or not their explanations take more lines.
export const below = { inputWrapperOrder: ["label", "input", "description", "error"] as ("label" | "input" | "description" | "error")[] };

// Order picks highest or lowest first, labelled like the fields beside it.
export function Order({ value, disabled, onChange }: { value: boolean; disabled?: boolean; onChange: (ascending: boolean) => void }) {
  return (
    <Stack gap={4}>
      <Text size="sm" fw={500}>{t("Order")}</Text>
      <SegmentedControl value={value ? "low" : "high"} onChange={(v) => onChange(v === "low")} disabled={disabled}
        data={[{ value: "high", label: t("Highest first") }, { value: "low", label: t("Lowest first") }]} />
    </Stack>
  );
}

export function Settings({ title, children }: { title?: string; children: ReactNode }) {
  const items = (Array.isArray(children) ? children : [children]).flat().filter(Boolean);
  if (items.length === 0) return null;
  return (
    <Stack gap="xs">
      {title && <Text size="sm" fw={650} c="dimmed" tt="uppercase" lts={0.4}>{title}</Text>}
      <div className="grid items-start gap-3 sm:grid-cols-2">{children}</div>
    </Stack>
  );
}

const hows = () => [
  { value: "count", label: t("Count rows") },
  { value: "sum", label: t("Add up") },
  { value: "avg", label: t("Average") },
  { value: "min", label: t("Lowest") },
  { value: "max", label: t("Highest") },
];

function Sums({ value, columns, onChange }: { value: Result["sums"]; columns: string[]; onChange: (v: Result["sums"]) => void }) {
  const setAt = (i: number, p: Partial<Result["sums"][number]>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  return (
    <Stack gap={6}>
      <Text size="sm" fw={500}>{t("Numbers to work out")}</Text>
      {value.length === 0 && <Text size="sm" c="dimmed">{t("With none, it counts the rows in each group.")}</Text>}
      {value.map((s, i) => (
        <div key={i} className="grid items-end gap-2 sm:grid-cols-[1fr_1fr_1fr_auto]">
          <Select size="sm" aria-label={t("How")} data={hows()} value={s.how} allowDeselect={false} onChange={(v) => setAt(i, { how: v ?? "sum" })} />
          <Select size="sm" aria-label={t("Column")} placeholder={t("Pick a column")} disabled={s.how === "count"} data={columns} value={s.column || null} onChange={(v) => setAt(i, { column: v ?? "" })} searchable />
          <TextInput size="sm" aria-label={t("Name")} placeholder={t("Name it (optional)")} value={s.name} onChange={(e) => setAt(i, { name: e.currentTarget.value })} />
          <ActionIcon variant="subtle" color="gray" mb={4} aria-label={t("Remove this")} onClick={() => onChange(value.filter((_, j) => j !== i))}><IconTrash size={14} /></ActionIcon>
        </div>
      ))}
      <Group><Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange([...value, { name: "", how: "sum", column: "" }])}>{t("Add a number")}</Button></Group>
    </Stack>
  );
}

function Rules({ value, columns, onChange }: { value: Result["rules"]; columns: string[]; onChange: (v: Result["rules"]) => void }) {
  const setAt = (i: number, p: Partial<Result["rules"][number]>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  return (
    <Stack gap={6}>
      <Text size="sm" fw={500}>{t("Flag a row when")}</Text>
      {value.map((r, i) => (
        <div key={i} className="grid items-end gap-2 sm:grid-cols-[1fr_auto_0.8fr_0.7fr_auto]">
          <Select size="sm" aria-label={t("Column")} placeholder={t("Pick a column")} searchable data={columns} value={r.column || null} onChange={(v) => setAt(i, { column: v ?? "" })} />
          <Select size="sm" aria-label={t("Compare")} data={opNames()} value={r.op} onChange={(v) => setAt(i, { op: v ?? "over" })} allowDeselect={false} w={110} />
          <TextInput size="sm" aria-label={t("Value")} placeholder={r.op === "equal" || r.op === "not" ? t("yes") : "80%"} value={r.value} onChange={(e) => setAt(i, { value: e.currentTarget.value })} />
          <TextInput size="sm" aria-label={t("Why")} placeholder={t("Why: Likely to fail")} value={r.label} onChange={(e) => setAt(i, { label: e.currentTarget.value })} />
          <ActionIcon variant="subtle" color="gray" mb={4} aria-label={t("Remove this rule")} onClick={() => onChange(value.filter((_, j) => j !== i))}><IconTrash size={14} /></ActionIcon>
        </div>
      ))}
      <Group><Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange([...value, { label: "", column: "", op: "over", value: "" }])}>{t("Add a rule")}</Button></Group>
    </Stack>
  );
}

// People takes who rows are given to: typed one by one, or pasted one a
// line as "name, value to match, most rows". With places, each person also
// has where their day starts and their hours.
export function People({ value, matching, places, onChange }: { value: Person[]; matching: boolean; places?: boolean; onChange: (v: Person[]) => void }) {
  const setAt = (i: number, p: Partial<Person>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  const paste = (text: string) => {
    const rows = text.split(/\r?\n/).map((l) => l.split(/[,\t]/).map((x) => x.trim())).filter((p) => p[0]);
    if (rows.length < 2) return false;
    onChange([...value.filter((p) => p.name), ...rows.map(([name, match, limit, lat, lon, start, end]) => ({
      ...newPerson(), name: name!, match: match ?? "", limit: Number(limit) || 0, lat: Number(lat) || 0, lon: Number(lon) || 0, start: start ?? "", end: end ?? "",
    }))]);
    return true;
  };
  const shown = value.length ? value : [newPerson()];
  const cols = places ? "sm:grid-cols-[1.2fr_1fr_0.6fr_0.8fr_0.8fr_0.6fr_0.6fr_auto]" : "sm:grid-cols-[1.2fr_1fr_0.6fr_auto]";
  const num = (v: string | number) => typeof v === "number" ? v : 0;
  return (
    <Stack gap={6}>
      <div className={`hidden gap-2 sm:grid ${cols}`}>
        <Text size="xs" fw={600} c="dimmed">{t("Name")}</Text>
        <Text size="xs" fw={600} c="dimmed">{t("Takes rows with")}</Text>
        <Text size="xs" fw={600} c="dimmed">{t("At most")}</Text>
        {places && <>
          <Text size="xs" fw={600} c="dimmed">{t("Starts at latitude")}</Text>
          <Text size="xs" fw={600} c="dimmed">{t("Longitude")}</Text>
          <Text size="xs" fw={600} c="dimmed">{t("From")}</Text>
          <Text size="xs" fw={600} c="dimmed">{t("Until")}</Text>
        </>}
        <span />
      </div>
      {shown.map((p, i) => (
        <div key={i} className={`grid items-end gap-2 ${cols}`}>
          <TextInput size="sm" aria-label={t("Name")} placeholder={t("Name")} value={p.name}
            onChange={(e) => setAt(i, { name: e.currentTarget.value })}
            onPaste={(e) => { if (paste(e.clipboardData.getData("text"))) e.preventDefault(); }} />
          <TextInput size="sm" aria-label={t("Takes rows with")} placeholder={matching ? t("north, east") : t("Match by a column first")} disabled={!matching} value={p.match} onChange={(e) => setAt(i, { match: e.currentTarget.value })} />
          <NumberInput size="sm" aria-label={t("At most")} placeholder={t("No limit")} min={0} value={p.limit || ""} onChange={(v) => setAt(i, { limit: num(v) })} />
          {places && <>
            <NumberInput size="sm" aria-label={t("Starts at latitude")} placeholder="-6.2" decimalScale={6} min={-90} max={90} value={p.lat || ""} onChange={(v) => setAt(i, { lat: num(v) })} />
            <NumberInput size="sm" aria-label={t("Longitude")} placeholder="106.8" decimalScale={6} min={-180} max={180} value={p.lon || ""} onChange={(v) => setAt(i, { lon: num(v) })} />
            <TextInput size="sm" type="time" aria-label={t("From")} value={p.start} onChange={(e) => setAt(i, { start: e.currentTarget.value })} />
            <TextInput size="sm" type="time" aria-label={t("Until")} value={p.end} onChange={(e) => setAt(i, { end: e.currentTarget.value })} />
          </>}
          <ActionIcon variant="subtle" color="gray" mb={4} aria-label={t("Remove {name}", { name: p.name || t("this person") })} onClick={() => onChange(shown.filter((_, j) => j !== i))}><IconTrash size={14} /></ActionIcon>
        </div>
      ))}
      <Group justify="space-between">
        <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange([...shown, newPerson()])}>{t("Add a person")}</Button>
        <Text size="xs" c="dimmed">{t("Paste a list into a name: one person a line.")}</Text>
      </Group>
    </Stack>
  );
}

// resultReady says what's missing before a result can be made, or "".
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
