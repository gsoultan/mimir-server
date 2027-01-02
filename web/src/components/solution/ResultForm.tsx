import { ActionIcon, Button, Group, Input, MultiSelect, NumberInput, Select, Stack, Text, TextInput, ThemeIcon, UnstyledButton } from "@mantine/core";
import { IconCalendarEvent, IconChartDots3, IconChartLine, IconClock, IconColumns, IconFlag, IconHash, IconMapPin, IconPlus, IconSortDescending, IconSum, IconUsers, IconUsersGroup, IconX } from "@tabler/icons-react";
import { useState, type ReactNode } from "react";

import { locale, t } from "../../i18n";
import { nameFor } from "../../lib/rowlook";
import { opNames } from "../../lib/builtSteps";
import { weekdays } from "../../lib/visits";
import { periodName } from "../../lib/history";
import type { ExtraList } from "../ListSource";
import { PlanSections } from "../PlanSteps";
import { fromSimilarFor, RecommendSections } from "../RecommendFrom";
import { below, guess, idNames, itemNames, Order, People, shapes, type Result } from "../ResultShape";
import { byOrder, Col, IdFields, idSays, num } from "./fields";
import type { Column } from "./model";
import { bold, Section, Sentence, Two } from "./Section";
import { Toggle } from "./Toggle";

// A schedule runs every hour, day, week (on weekday), or month, quarter,
// half year or year (on day of the month, 0 the last, in month of the
// period, 0 the last).
export type Schedule = { every: string; at: string; weekday: number; day: number; month: number; after: string; timeZone: string };
const monthsIn: Record<string, number> = { month: 1, quarter: 3, semester: 6, year: 12 };
const monthName = (m: number) => new Date(2024, m - 1, 1).toLocaleDateString(locale, { month: "long" });
// onWords says the day a monthly to yearly schedule runs on.
function onWords(sc: Schedule): string {
  const n = monthsIn[sc.every] ?? 0;
  const day = sc.day ? t("day {n}", { n: sc.day }) : t("the last day");
  if (n === 1) return day;
  if (sc.every === "year") return t("{day} of {month}", { day, month: monthName(sc.month || 12) });
  const m = sc.month || n;
  const period = sc.every === "quarter" ? t("quarter") : t("half year");
  if (m === n && !sc.day) return t("the last day of the {period}", { period });
  return m === n ? t("{day} of the last month of the {period}", { day, period }) : t("{day} of month {m} of the {period}", { day, m, period });
}

export type FormProps = {
  r: Result; set: (p: Partial<Result>) => void;
  // info are all the columns there are; listColumns the list's own,
  // answers those that questions and steps added.
  info: Column[]; listColumns: string[]; answers: string[];
  // The extra lists: who has what, a plan's people and their days off.
  has: ExtraList; onHas: (l: ExtraList) => void;
  people: ExtraList; onPeople: (l: ExtraList) => void;
  off: ExtraList; onOff: (l: ExtraList) => void;
  canConnect: boolean; self?: string;
};

// words joins a few names the way the language does: "a, b and c".
export const words = (xs: string[]) => new Intl.ListFormat(locale, { type: "conjunction" }).format(xs);

const isNumber = (c: Column) => c.kind === "number" || c.kind === "chance";

// bestNumber is the number a result most likely goes by: the last one a
// step worked out, else the last answer that is one.
const bestNumber = (info: Column[]) => {
  const back = [...info].reverse();
  return (back.find((c) => c.from === "step" && c.kind === "number") ?? back.find((c) => c.from === "answer" && isNumber(c)) ?? back.find((c) => c.from === "answer" && !c.kind))?.name ?? "";
};

// startFor fills in what a type of result needs when it is picked, from
// what the columns hold. What was set before stays.
export function startFor(shape: string, r: Result, info: Column[], listColumns: string[]): Partial<Result> {
  const best = bestNumber(info), names = new Set(info.map((c) => c.name));
  const by = names.has(r.by) ? r.by : best;
  const id = r.key || guess(listColumns, ...idNames);
  const known = { key: id, keyName: r.key ? r.keyName : nameFor(id, listColumns) };
  switch (shape) {
    case "ranked": case "assign": case "plan": return { by };
    case "alerts": return { by, ...(r.rules.length ? {} : { rules: [{ label: "", column: best, op: "over", value: "" }] }) };
    case "summary": {
      if (r.sums.length || !best) return {};
      return { sums: [{ name: "", how: info.find((c) => c.name === best)?.kind === "chance" ? "avg" : "sum", column: best }, { name: "", how: "count", column: "" }] };
    }
    case "timeline": return { ...known, date: r.date || (info.find((c) => c.kind === "date" && c.from === "list")?.name ?? guess(listColumns, "date", "day", "week", "month")) };
    case "recommend": {
      return r.fromList || (!best && !r.item) ? fromSimilarFor(r, listColumns) : byNumberFor(r, info, listColumns);
    }
    case "groups": {
      if (r.using.length) return {};
      const added = info.filter((c) => c.from !== "list" && isNumber(c)), own = info.filter((c) => c.from === "list" && c.kind === "number" && !/(^|[ _])(id|code|no|lat|lon|lng|latitude|longitude)$/i.test(c.name));
      return { using: (added.length ? added : own).slice(-2).map((c) => c.name) };
    }
  }
  return {};
}

// byNumberFor fills in a recommendation by a number in each row.
function byNumberFor(r: Result, info: Column[], listColumns: string[]): Partial<Result> {
  const key = r.key || guess(listColumns, ...idNames);
  // An item of the list of who has what isn't one of the rows' columns.
  const kept = info.some((c) => c.name === r.item), item = kept ? r.item : guess(listColumns, ...itemNames);
  return {
    fromList: "", key, keyName: r.key ? r.keyName : nameFor(key, listColumns), by: info.some((c) => c.name === r.by) ? r.by : bestNumber(info),
    item, itemName: kept ? r.itemName : nameFor(item, listColumns),
  };
}

// ResultForm is the last step: what the result looks like, said in a
// sentence, and a section for each thing that can be set.
export function ResultForm(p: FormProps & { schedule: Schedule; onSchedule: (s: Schedule) => void; solutions: { value: string; label: string }[] }) {
  const { r, set, info, listColumns } = p;
  const mode = r.shape === "recommend" && (
    <Toggle fullWidth mt="md" aria-label={t("Recommend by")} value={r.fromList ? "similar" : "number"}
      onChange={(v) => set(v === "similar" ? fromSimilarFor(r, listColumns) : byNumberFor(r, info, listColumns))}
      data={[{ value: "similar", label: t("What similar ones have") }, { value: "number", label: t("A number in each row") }]} />
  );
  return (
    <>
      <div className="sized p-5 pb-4">
        <TypeHead shape={r.shape} onPick={(shape) => set({ shape, ...startFor(shape, r, info, listColumns) })} />
        {mode}
        <Text size="sm" mt="md" c="dimmed" lh={1.55}><Sentence>{sentence(p)}</Sentence></Text>
      </div>
      <div key={r.shape + (r.fromList ? "s" : "")} className="border-t border-[var(--mimir-line)]">
        <Sections {...p} />
        {r.shape !== "recommend" && r.shape !== "timeline" && <Details {...p} />}
        <WhenItRuns value={p.schedule} onChange={p.onSchedule} solutions={p.solutions} />
      </div>
    </>
  );
}

// TypeHead says which type of result is picked, and opens the nine there
// are.
function TypeHead({ shape, onPick }: { shape: string; onPick: (s: string) => void }) {
  const [open, setOpen] = useState(false);
  const all = shapes(), now = all.find((s) => s.id === shape) ?? all[0]!;
  return (
    <>
      <Group justify="space-between" wrap="nowrap">
        <Group gap="sm" wrap="nowrap" className="min-w-0">
          <ThemeIcon size={40} radius="md" variant="light" className="shrink-0"><now.icon size={22} /></ThemeIcon>
          <div className="min-w-0">
            <Text size="xs" c="dimmed" lh={1.3}>{t("Show the result as")}</Text>
            <Text fw={650} fz={17} lh={1.3} component="h2">{now.name}</Text>
          </div>
        </Group>
        <Button variant="default" size="xs" className="shrink-0" aria-expanded={open} onClick={() => setOpen(!open)}>{open ? t("Close") : t("Change")}</Button>
      </Group>
      {open && (
        <div className="types" role="radiogroup" aria-label={t("Show the result as")}>
          {all.map((s) => (
            <UnstyledButton key={s.id} role="radio" aria-checked={s.id === shape} className="type" data-on={s.id === shape || undefined} onClick={() => { if (s.id !== shape) onPick(s.id); setOpen(false); }}>
              <s.icon size={20} stroke={1.8} className="shrink-0" />
              <span className="min-w-0">
                <Text size="sm" fw={650} lh={1.3} component="span" className="block">{s.name}</Text>
                <Text size="xs" c="dimmed" lh={1.35} component="span" className="block">{s.hint}</Text>
              </span>
            </UnstyledButton>
          ))}
        </div>
      )}
    </>
  );
}

// sumWords is a sum the way it is named in the result.
const sumWords = (s: Result["sums"][number]) => s.name.trim() || (s.how === "count" ? t("the number of rows") : s.how === "avg" ? t("the average {name}", { name: s.column }) : s.how === "min" ? t("the lowest {name}", { name: s.column }) : s.how === "max" ? t("the highest {name}", { name: s.column }) : t("the total {name}", { name: s.column }));

// sentence says what the result will be, with what it is set to in bold.
function sentence({ r, answers }: FormProps): string {
  const by = bold(r.by), n = bold(r.top.toLocaleString(locale));
  switch (r.shape) {
    case "table": return answers.length === 0 ? t("Every row of your list comes out as it is.") : answers.length === 1 ? t("Every row of your list comes out with {name} added.", { name: bold(answers[0]!) }) : t("Every row of your list comes out with {n} added columns.", { n: bold(answers.length) });
    case "ranked": {
      if (!r.by) return t("Rows come out in order, best first. Pick the number to rank them by.");
      const g = bold(r.groupBy);
      const order = r.groupBy ? (r.ascending ? t("Each {group} gets its own ranking, lowest {by} first.", { group: g, by }) : t("Each {group} gets its own ranking, highest {by} first.", { group: g, by }))
        : r.ascending ? t("Rows come out in one ranking, lowest {by} first.", { by }) : t("Rows come out in one ranking, highest {by} first.", { by });
      return r.top ? order + " " + t("Only the top {n} stay.", { n }) : order;
    }
    case "summary": {
      const sums = r.sums.filter((s) => s.how === "count" || s.column);
      const what = bold(words((sums.length ? sums : [{ name: "", how: "count", column: "" }]).map(sumWords)));
      return r.groupBy ? t("One line for each {group}, with {what}.", { group: bold(r.groupBy), what }) : t("All rows summed up together, with {what}.", { what });
    }
    case "alerts": return t("Only rows that match a rule come out, each with why it was flagged.");
    case "assign": {
      const k = r.people.filter((x) => x.name.trim()).length;
      if (k === 0) return t("Each row goes to one person. Add the people who take them.");
      const who = k === 1 ? t("Every row goes to {name}.", { name: bold(r.people.find((x) => x.name.trim())!.name.trim()) }) : t("Each row goes to one of {n} people.", { n: bold(k) });
      return r.matchColumn ? who + " " + t("People only take rows with their own {column}.", { column: bold(r.matchColumn) }) : who;
    }
    case "plan": {
      const days = r.days === 1 ? t("Each person gets a plan for {n} working day.", { n: bold(1) }) : t("Each person gets a day by day plan for {n} working days.", { n: bold(r.days) });
      return [days, r.route ? t("Every day is the shortest drive between its stops.") : "", r.fromList ? t("Each stop says what to offer.") : ""].filter(Boolean).join(" ");
    }
    case "recommend": {
      if (!r.fromList) return r.by && r.item ? (r.top || 3) === 1 ? t("Each one gets the single best {item}, by {by}.", { item: bold(r.item), by }) : t("Each one gets the {n} best {item}, highest {by} first.", { n: bold(r.top || 3), item: bold(r.item), by }) : t("Each one gets its few best items, by a number in your rows.");
      const m = bold(r.top || 10), km = Number(r.nearKm);
      const from = !r.nearKm ? t("Each one gets up to {n} picks from what similar ones have.", { n: m })
        : Number.isFinite(km) ? t("Each one gets up to {n} picks from what similar ones within {km} have.", { n: m, km: bold(`${km.toLocaleString(locale)} km`) })
        : t("Each one gets up to {n} picks from what similar ones nearby have.", { n: m });
      return r.keepOwned ? from : from + " " + t("Only what is new to them.");
    }
    case "timeline": {
      const what = r.value || r.main || answers.at(-1);
      const v = { name: what ? bold(what) : t("number"), n: bold(r.ahead) }, one = r.ahead === 1;
      return r.every === "day" ? (one ? t("Each one gets its {name} for the coming day.", v) : t("Each one gets its {name} for the coming {n} days.", v))
        : r.every === "month" ? (one ? t("Each one gets its {name} for the coming month.", v) : t("Each one gets its {name} for the coming {n} months.", v))
        : r.every !== "week" ? (one ? t("Each one gets its {name} for the coming {period}.", { ...v, period: periodName(r.every) }) : t("Each one gets its {name} for the coming {n} {periods}.", { ...v, periods: periodName(r.every, r.ahead) }))
        : one ? t("Each one gets its {name} for the coming week.", v) : t("Each one gets its {name} for the coming {n} weeks.", v);
    }
    case "groups": return r.using.length ? t("Rows split into {n} groups that are alike in {columns}.", { n: bold(r.count), columns: bold(words(r.using)) }) : t("Rows split into {n} groups that are alike. Pick the numbers to compare.", { n: bold(r.count) });
  }
  return "";
}

function Sections(p: FormProps) {
  const { r, set, info, listColumns, answers } = p;
  const all = info.map((c) => c.name);
  const people = r.people.filter((x) => x.name.trim()).length;
  const autoMain = answers.at(-1) ?? "";
  switch (r.shape) {
    case "ranked": return (
      <>
        <Section icon={IconSortDescending} title={t("Order")} says={r.by ? byOrder(r.by, r.ascending) : t("Pick the number that puts rows in order")} need={!r.by} start>
          <Two>
            <Col label={t("Rank by")} value={r.by} data={all} onChange={(by) => set({ by })} placeholder={t("Pick a number")} required />
            <Order value={r.ascending} onChange={(ascending) => set({ ascending })} />
          </Two>
        </Section>
        <Section icon={IconUsersGroup} title={t("Rank within each")} says={r.groupBy || t("One ranking for all rows")}>
          <Col label={t("Rank within each")} hint={t("Optional: a separate ranking for each region, team…")} placeholder={t("One ranking")} value={r.groupBy} data={listColumns} onChange={(groupBy) => set({ groupBy })} />
        </Section>
        <Section icon={IconHash} title={t("How many to keep")} says={r.top ? t("The top {n}", { n: r.top.toLocaleString(locale) }) : t("Every row")}>
          <NumberInput {...below} label={t("Keep the top")} description={t("0 keeps every row.")} min={0} value={r.top} onChange={(v) => set({ top: num(v) })} />
        </Section>
      </>
    );
    case "summary": return (
      <>
        <Section icon={IconUsersGroup} title={t("Sum up for each")} says={r.groupBy || t("All rows together")} start={!r.groupBy}>
          <Col label={t("Sum up for each")} hint={t("Optional: one line of totals for each value, such as each region.")} placeholder={t("All rows together")} value={r.groupBy} data={all} onChange={(groupBy) => set({ groupBy })} />
        </Section>
        <Section icon={IconSum} title={t("Numbers to work out")} says={r.sums.length ? sumsSay(r.sums) : t("How many rows there are")} start>
          <Sums value={r.sums} columns={all} onChange={(sums) => set({ sums })} />
        </Section>
      </>
    );
    case "alerts": {
      const open = r.rules.length === 0 || r.rules.some((x) => !x.column || !x.label);
      return (
        <>
          <Section icon={IconFlag} title={t("Flag a row when")} need={open} start
            says={open ? t("Give each rule a column and why it flags") : r.rules.length === 1 ? t("1 rule: {name}", { name: r.rules[0]!.label }) : t("{n} rules: {names}", { n: r.rules.length, names: words(r.rules.map((x) => x.label)) })}>
            <Rules value={r.rules} columns={all} onChange={(rules) => set({ rules })} />
          </Section>
          <Section icon={IconSortDescending} title={t("Most urgent first")} says={byOrder(r.by, r.ascending)}>
            <Two>
              <Col label={t("By")} placeholder={t("In list order")} value={r.by} data={all} onChange={(by) => set({ by })} />
              <Order value={r.ascending} disabled={!r.by} onChange={(ascending) => set({ ascending })} />
            </Two>
          </Section>
        </>
      );
    }
    case "assign": return (
      <>
        <Section icon={IconUsers} title={t("People")} need={!people} start says={people === 0 ? t("Add the people who take the rows") : people === 1 ? t("1 person") : t("{n} people", { n: people })}>
          <People value={r.people} matching={!!r.matchColumn} onChange={(v) => set({ people: v })} />
        </Section>
        <Section icon={IconMapPin} title={t("Match people by")} says={r.matchColumn || t("Anyone takes any row")}>
          <Col label={t("Match people by")} hint={t("Optional: each person only takes rows with their value, such as their region.")} placeholder={t("Anyone takes any row")} value={r.matchColumn} data={all} onChange={(matchColumn) => set({ matchColumn })} />
        </Section>
        <Section icon={IconSortDescending} title={t("Given out first")} says={byOrder(r.by, false)}>
          <Col label={t("Put first")} hint={t("Rows with the most of this are given out first.")} placeholder={t("In list order")} value={r.by} data={all} onChange={(by) => set({ by })} />
        </Section>
      </>
    );
    case "plan": return (
      <PlanSections r={r} set={set} all={all} people={p.people} onPeople={p.onPeople} off={p.off} onOff={p.onOff} canConnect={p.canConnect} self={p.self}>
        <RecommendSections r={r} set={set} listColumns={listColumns} all={all} list={p.has} onList={p.onHas} canConnect={p.canConnect} self={p.self} forPlan />
      </PlanSections>
    );
    case "recommend": return <RecommendSections r={r} set={set} listColumns={listColumns} all={all} list={p.has} onList={p.onHas} canConnect={p.canConnect} self={p.self} />;
    case "timeline": {
      const what = r.value || r.main || autoMain;
      return (
        <>
          <Who {...p} />
          <Section icon={IconChartLine} title={t("Number to follow")} need={!r.date} says={r.date ? (what ? t("{name}, by {date}", { name: what, date: r.date }) : t("By {date}", { date: r.date })) : t("Pick the column with each row's date")}>
            <Two>
              <Col label={t("Number to follow")} placeholder={what || t("Pick a number")} value={r.value} data={all} onChange={(value) => set({ value })} />
              <Col label={t("Each row's date")} value={r.date} data={listColumns} onChange={(date) => set({ date })} required />
            </Two>
          </Section>
          <Section icon={IconCalendarEvent} title={t("How far ahead")} says={aheadSays(r)} start>
            <Two>
              <Input.Wrapper label={t("By")} labelElement="div" className="min-w-0">
                <Select allowDeselect={false} value={r.every} onChange={(every) => set({ every: every ?? "week" })} aria-label={t("By")} data={[{ value: "day", label: t("Day") }, { value: "week", label: t("Week") }, { value: "month", label: t("Month") }, { value: "quarter", label: t("Quarter") }, { value: "semester", label: t("Half year") }, { value: "year", label: t("Year") }]} />
              </Input.Wrapper>
              <NumberInput {...below} label={r.every === "day" ? t("How many days") : r.every === "month" ? t("How many months") : r.every === "week" ? t("How many weeks") : t("How many {periods}", { periods: periodName(r.every, 2) })} min={1} max={52} value={r.ahead} onChange={(v) => set({ ahead: num(v, 4) })} />
            </Two>
          </Section>
        </>
      );
    }
    case "groups": return (
      <>
        <Section icon={IconChartDots3} title={t("Alike in")} need={r.using.length === 0} start says={r.using.length ? words(r.using) : t("Pick the numbers to compare")}>
          <MultiSelect {...below} label={t("Group by these numbers")} description={t("Rows with similar numbers end up in the same group.")} placeholder={r.using.length ? undefined : t("Pick one or more")} data={all} value={r.using.filter((c) => all.includes(c))} onChange={(using) => set({ using })} searchable required />
        </Section>
        <Section icon={IconHash} title={t("How many groups")} says={String(r.count)}>
          <NumberInput {...below} label={t("How many groups")} description={t("Between 2 and 12.")} min={2} max={12} value={r.count} onChange={(v) => set({ count: num(v, 3) })} />
        </Section>
      </>
    );
  }
  return null;
}

const aheadSays = (r: Result) => r.every === "day" ? (r.ahead === 1 ? t("1 day") : t("{n} days", { n: r.ahead })) : r.every === "month" ? (r.ahead === 1 ? t("1 month") : t("{n} months", { n: r.ahead }))
  : r.every !== "week" ? t("{n} {periods}", { n: r.ahead, periods: periodName(r.every, r.ahead) }) : r.ahead === 1 ? t("1 week") : t("{n} weeks", { n: r.ahead });
const sumsSay = (sums: Result["sums"]) => { const s = words(sums.filter((x) => x.how === "count" || x.column).map(sumWords)); return s ? s.charAt(0).toUpperCase() + s.slice(1) : t("Pick what to work out"); };

// Who is the id a result is made for, and the name shown for it.
function Who({ r, set, listColumns }: FormProps) {
  return (
    <Section id="names" icon={IconUsers} title={t("Who it's for")} need={!r.key} says={r.key ? idSays(r) : t("Pick the column with each row's id")}>
      <Two><IdFields r={r} set={set} columns={listColumns} required /></Two>
    </Section>
  );
}
// Details is what apps look rows up by, which column is the answer and
// which columns stay.
function Details({ r, set, info, listColumns, answers }: FormProps) {
  const all = info.map((c) => c.name);
  const summary = r.shape === "summary";
  const autoMain = answers.at(-1) ?? "";
  const kept = r.keep.length === 0 ? t("Keeps every column.") : r.keep.length === 1 ? t("Keeps 1 column.") : t("Keeps {n} columns.", { n: r.keep.length });
  return (
    <Section id="names" icon={IconColumns} title={r.shape === "table" ? t("Columns") : t("Details")} start={r.shape === "table"}
      says={[r.key ? t("Looked up by {id}.", { id: r.key }) : "", summary ? "" : kept].filter(Boolean).join(" ") || t("The id and the answer apps get")}>
      <Two>
        <IdFields r={r} set={set} columns={listColumns} />
        <Col label={t("The answer")} hint={t("Shown first, and named for apps.")} placeholder={autoMain ? t("{name} (the last one)", { name: autoMain }) : t("Ask a question first")} value={r.main} data={answers} onChange={(main) => set({ main })} />
      </Two>
      {!summary && (
        <MultiSelect {...below} mt="md" label={t("Columns to keep")} description={t("The id and the answer always stay.")} placeholder={r.keep.length ? undefined : t("Every column")}
          data={all} value={r.keep.filter((c) => all.includes(c))} onChange={(keep) => set({ keep })} searchable clearable />
      )}
    </Section>
  );
}

const hows = () => [
  { value: "count", label: t("Count rows") },
  { value: "sum", label: t("Add up") },
  { value: "avg", label: t("Average") },
  { value: "min", label: t("Lowest") },
  { value: "max", label: t("Highest") },
];

const Remove = ({ label, onClick }: { label: string; onClick: () => void }) => <ActionIcon className="rm" variant="subtle" color="gray" aria-label={label} onClick={onClick}><IconX size={15} /></ActionIcon>;
export const AddMore = ({ children, onClick }: { children: ReactNode; onClick: () => void }) => <Button variant="subtle" size="compact-sm" className="self-start" leftSection={<IconPlus size={14} />} onClick={onClick}>{children}</Button>;

function Sums({ value, columns, onChange }: { value: Result["sums"]; columns: string[]; onChange: (v: Result["sums"]) => void }) {
  const setAt = (i: number, p: Partial<Result["sums"][number]>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  return (
    <Stack gap={8}>
      {value.map((s, i) => (
        <div key={i} className="soft calc">
          <Select size="sm" aria-label={t("How")} data={hows()} value={s.how} allowDeselect={false} onChange={(v) => setAt(i, { how: v ?? "sum" })} />
          {s.how !== "count" && <Select size="sm" aria-label={t("Column")} placeholder={t("Pick a column")} data={[...new Set(columns)]} value={s.column || null} onChange={(v) => setAt(i, { column: v ?? "" })} searchable />}
          <TextInput size="sm" aria-label={t("Name")} placeholder={t("Name it (optional)")} value={s.name} onChange={(e) => setAt(i, { name: e.currentTarget.value })} />
          <Remove label={t("Remove this")} onClick={() => onChange(value.filter((_, j) => j !== i))} />
        </div>
      ))}
      <AddMore onClick={() => onChange([...value, { name: "", how: "sum", column: "" }])}>{t("Add a number")}</AddMore>
    </Stack>
  );
}

function Rules({ value, columns, onChange }: { value: Result["rules"]; columns: string[]; onChange: (v: Result["rules"]) => void }) {
  const setAt = (i: number, p: Partial<Result["rules"][number]>) => onChange(value.map((x, j) => (j === i ? { ...x, ...p } : x)));
  return (
    <Stack gap={8}>
      {value.map((r, i) => (
        <div key={i} className="soft flag">
          <Select size="sm" aria-label={t("Column")} placeholder={t("Pick a column")} searchable data={[...new Set(columns)]} value={r.column || null} onChange={(v) => setAt(i, { column: v ?? "" })} />
          <Select size="sm" aria-label={t("Compare")} data={opNames()} value={r.op} onChange={(v) => setAt(i, { op: v ?? "over" })} allowDeselect={false} />
          <TextInput size="sm" aria-label={t("Value")} placeholder={r.op === "equal" || r.op === "not" ? t("yes") : "80%"} value={r.value} onChange={(e) => setAt(i, { value: e.currentTarget.value })} />
          <TextInput size="sm" aria-label={t("Why")} placeholder={t("Why: Likely to fail")} value={r.label} onChange={(e) => setAt(i, { label: e.currentTarget.value })} />
          <Remove label={t("Remove this rule")} onClick={() => onChange(value.filter((_, j) => j !== i))} />
        </div>
      ))}
      <AddMore onClick={() => onChange([...value, { label: "", column: "", op: "over", value: "" }])}>{t("Add a rule")}</AddMore>
    </Stack>
  );
}

// WhenItRuns says when a solution runs again on its own: on the clock,
// after another solution, or only when asked.
function WhenItRuns({ value: sc, onChange, solutions }: { value: Schedule; onChange: (s: Schedule) => void; solutions: { value: string; label: string }[] }) {
  const set = (p: Partial<Schedule>) => onChange({ ...sc, ...p });
  const after = solutions.find((s) => s.value === sc.after)?.label;
  const clock = sc.every === "hour" ? t("Every hour") : sc.every === "day" ? t("Every day at {time}", { time: sc.at }) : sc.every === "week" ? t("Every {day} at {time}", { day: weekdays[sc.weekday] ?? "", time: sc.at })
    : sc.every === "month" ? t("Every month on {on} at {time}", { on: onWords(sc), time: sc.at })
    : sc.every === "quarter" ? t("Every quarter on {on} at {time}", { on: onWords(sc), time: sc.at })
    : sc.every === "semester" ? t("Every half year on {on} at {time}", { on: onWords(sc), time: sc.at })
    : sc.every === "year" ? t("Every year on {on} at {time}", { on: onWords(sc), time: sc.at }) : "";
  const n = monthsIn[sc.every] ?? 0;
  const says = clock ? (after ? t("{when}, and after {name}", { when: clock, name: after }) : clock) : after ? t("When I ask, and after {name}", { name: after }) : t("When I ask");
  return (
    <Section icon={IconClock} title={t("When it runs")} says={says}>
      <Stack gap="md">
        <div>
          <Text size="sm" fw={500} mb={3}>{t("Run it again")}</Text>
          <Select aria-label={t("Run it again")} allowDeselect={false} value={sc.every || "ask"} onChange={(v) => set({ every: v === "ask" ? "" : v ?? "" })} data={[
            { value: "ask", label: t("When I ask") }, { value: "hour", label: t("Every hour") }, { value: "day", label: t("Every day") }, { value: "week", label: t("Every week") },
            { value: "month", label: t("Every month") }, { value: "quarter", label: t("Every quarter") }, { value: "semester", label: t("Every half year") }, { value: "year", label: t("Every year") },
          ]} />
          <Text size="xs" c="dimmed" mt={5}>{t("On its own, its result is fresh when people open it. A list from a database is read again on every run.")}</Text>
        </div>
        <Two>
          {sc.every === "week" && (
            <Select {...below} label={t("On")} allowDeselect={false} data={weekdays.map((d, i) => ({ value: String(i), label: d }))} value={String(sc.weekday)} onChange={(v) => set({ weekday: Number(v ?? 1) })} />
          )}
          {n > 1 && (
            <Select {...below} label={t("In")} allowDeselect={false} value={String(sc.month || n)} onChange={(v) => set({ month: Number(v) === n ? 0 : Number(v) })}
              description={sc.every === "quarter" ? t("Quarters start in January, April, July and October.") : sc.every === "semester" ? t("Half years start in January and July.") : undefined}
              data={Array.from({ length: n }, (_, i) => ({ value: String(i + 1), label: sc.every === "year" ? monthName(i + 1) : i + 1 === n ? t("The last month") : i === 0 ? t("The first month") : t("Month {n}", { n: i + 1 }) }))} />
          )}
          {n > 0 && (
            <Select {...below} label={t("On")} allowDeselect={false} value={String(sc.day)} onChange={(v) => set({ day: Number(v ?? 0) })}
              description={t("A shorter month runs on its last day.")}
              data={[{ value: "0", label: t("The last day") }, ...Array.from({ length: 31 }, (_, i) => ({ value: String(i + 1), label: t("Day {n}", { n: i + 1 }) }))]} />
          )}
          {(sc.every === "day" || sc.every === "week" || n > 0) && (
            <TextInput {...below} type="time" label={t("At")} description={t("In your time zone: {zone}.", { zone: sc.timeZone })} value={sc.at} onChange={(e) => set({ at: e.currentTarget.value })} />
          )}
          {sc.every === "hour" && (
            <NumberInput {...below} label={t("Minutes past the hour")} description={t("Such as 0 for on the hour.")} min={0} max={59} value={Number(sc.at.split(":")[1] ?? 0)} onChange={(v) => set({ at: `00:${String(num(v)).padStart(2, "0")}` })} />
          )}
          <Select {...below} label={t("Also run after")} description={t("Each time this other solution finishes, this one runs with its fresh result.")} placeholder={t("No other solution")} clearable searchable
            data={solutions} value={sc.after || null} onChange={(v) => set({ after: v ?? "" })} nothingFoundMessage={t("No other solutions yet.")} />
        </Two>
      </Stack>
    </Section>
  );
}
