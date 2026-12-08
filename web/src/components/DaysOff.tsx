import { Alert, Group, SimpleGrid, Stack, Table, Text } from "@mantine/core";
import { IconCalendarOff, IconCircleCheck } from "@tabler/icons-react";

import { locale, t } from "../i18n";
import { StatusPill } from "./ui";

// DayOffRow is one row of a days-off list: a day, or days in a row (end
// "" for one), nobody works; or, with salesperson, that one salesperson
// doesn't. Dates are YYYY-MM-DD.
export type DayOffRow = { date: string; endDate: string; salespersonId: string; name: string };

// The column names the server reads, first match wins.
const startCols = ["date", "start_date", "off_date", "day_off", "holiday_date", "from", "from_date", "leave_date", "start"];
const endCols = ["end_date", "until", "until_date", "to", "to_date", "end"];
const whoCols = ["salesperson_id", "salesperson", "sales_id", "employee_id", "person_id", "user_id"];
const nameCols = ["name", "holiday", "reason", "description", "note", "title"];

// splitCsv splits CSV text into rows of cells, minding quotes.
function splitCsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [], cell = "", quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') { cell += '"'; i++; }
      else if (c === '"') quoted = false;
      else cell += c;
    } else if (c === '"') quoted = true;
    else if (c === ",") { row.push(cell); cell = ""; }
    else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(cell); cell = "";
      if (row.some((v) => v.trim() !== "")) rows.push(row);
      row = [];
    } else cell += c;
  }
  row.push(cell);
  if (row.some((v) => v.trim() !== "")) rows.push(row);
  return rows;
}

// isoDate reads the date part of a cell as YYYY-MM-DD, or "".
function isoDate(s: string): string {
  const m = /^(\d{4})[-/](\d{2})[-/](\d{2})/.exec(s.trim());
  return m ? `${m[1]}-${m[2]}-${m[3]}` : "";
}

// readDaysOff reads a days-off file the way the server does, so the page
// can show it before it is sent. Rows without a date are left out.
export function readDaysOff(csv: Uint8Array): { rows: DayOffRow[]; hasDate: boolean } {
  const [header, ...rest] = splitCsv(new TextDecoder().decode(csv));
  if (!header) return { rows: [], hasDate: false };
  const names = header.map((h) => h.trim().toLowerCase());
  const col = (want: string[]) => { for (const w of want) { const i = names.indexOf(w); if (i >= 0) return i; } return -1; };
  const cs = col(startCols), ce = col(endCols), cw = col(whoCols), cn = col(nameCols);
  if (cs < 0) return { rows: [], hasDate: false };
  const rows: DayOffRow[] = [];
  for (const r of rest) {
    const date = isoDate(r[cs] ?? "");
    if (!date) continue;
    const end = ce >= 0 ? isoDate(r[ce] ?? "") : "";
    rows.push({ date, endDate: end && end !== date ? end : "", salespersonId: cw >= 0 ? (r[cw] ?? "").trim() : "", name: cn >= 0 ? (r[cn] ?? "").trim() : "" });
  }
  rows.sort((a, b) => a.date.localeCompare(b.date));
  return { rows, hasDate: true };
}

const day = (d: string) => new Date(d + "T00:00:00");
const short = (d: string) => day(d).toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" });
const weekdayDay = (d: string) => day(d).toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short" });

// offDates says when a row is: "Mon, 21 Dec" or "Mon, 21 Dec – Tue, 22 Dec".
export function offDates(r: DayOffRow): string {
  return r.endDate ? t("{from} to {to}", { from: weekdayDay(r.date), to: weekdayDay(r.endDate) }) : weekdayDay(r.date);
}

// andList joins items the way the language does: "a, b and c".
export function andList(items: string[]): string {
  return new Intl.ListFormat(locale, { type: "conjunction" }).format(items);
}

// DaysOffPreview shows a days-off file as it will be read: how many rows,
// what they cover, and the first few.
export function DaysOffPreview({ csv }: { csv: Uint8Array }) {
  const { rows, hasDate } = readDaysOff(csv);
  if (!hasDate) return <Alert color="orange" icon={<IconCalendarOff />}>{t("The days off need a date column.")}</Alert>;
  if (rows.length === 0) return <Text size="sm" c="dimmed">{t("The file has no days off yet. That's fine: the forecast works as it does without them.")}</Text>;
  const everyone = rows.filter((r) => !r.salespersonId).length;
  const first = rows[0]!.date;
  const last = rows.reduce((m, r) => (r.endDate || r.date) > m ? (r.endDate || r.date) : m, first);
  const shown = rows.slice(0, 5);
  return (
    <Stack gap={6}>
      <Group gap={6}>
        <IconCircleCheck size={16} color="var(--mantine-color-teal-6)" />
        <Text size="sm" fw={600} c="teal">{rows.length === 1 ? t("1 day off read") : t("{n} days off read", { n: rows.length.toLocaleString() })}</Text>
        <Text size="xs" c="dimmed">{t("{from} to {to}", { from: short(first), to: short(last) })}</Text>
      </Group>
      <Table.ScrollContainer minWidth={420}>
        <Table fz="sm">
          <Table.Thead><Table.Tr><Table.Th>date</Table.Th><Table.Th>end_date</Table.Th><Table.Th>salesperson_id</Table.Th><Table.Th>name</Table.Th></Table.Tr></Table.Thead>
          <Table.Tbody>
            {shown.map((r, i) => (
              <Table.Tr key={i}>
                <Table.Td>{r.date}</Table.Td>
                <Table.Td c={r.endDate ? undefined : "dimmed"}>{r.endDate || t("empty")}</Table.Td>
                <Table.Td c={r.salespersonId ? undefined : "dimmed"}>{r.salespersonId || t("everyone")}</Table.Td>
                <Table.Td>{r.name}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
      <Text size="xs" c="dimmed">
        {rows.length > shown.length ? t("The first {shown} of {n} rows.", { shown: shown.length, n: rows.length.toLocaleString() }) + " " : ""}
        {t("{everyone} for everyone, {one} for one salesperson.", { everyone: everyone.toLocaleString(), one: (rows.length - everyone).toLocaleString() })}
      </Text>
    </Stack>
  );
}

// covers says whether a row covers date d.
const covers = (r: DayOffRow, d: string) => d >= r.date && d <= (r.endDate || r.date);

// addDays is the date n days after d, as YYYY-MM-DD.
function addDays(d: string, n: number): string {
  const x = new Date(d + "T00:00:00Z");
  x.setUTCDate(x.getUTCDate() + n);
  return x.toISOString().slice(0, 10);
}

// localToday is today's date where the page is, as YYYY-MM-DD.
export function localToday(): string {
  const n = new Date();
  return `${n.getFullYear()}-${String(n.getMonth() + 1).padStart(2, "0")}-${String(n.getDate()).padStart(2, "0")}`;
}

// DaysStrip shows a plan's days: which are off every week, off for
// everyone, or off for some salespeople, and how many are left to work.
// names gives salespeople's names by id, when known.
export function DaysStrip({ start, days, skipWeekdays, rows, names }: {
  start: string; days: number; skipWeekdays: number[]; rows: DayOffRow[]; names?: Map<string, string>;
}) {
  const cells = Array.from({ length: days }, (_, i) => {
    const d = addDays(start, i);
    const weekly = skipWeekdays.includes(day(d).getDay());
    const all = rows.find((r) => !r.salespersonId && covers(r, d));
    const some = weekly || all ? [] : rows.filter((r) => r.salespersonId && covers(r, d));
    return { d, weekly, all, some };
  });
  const work = cells.filter((c) => !c.weekly && !c.all).length;
  const who = (id: string) => names?.get(id) || id;
  const leave = new Map<string, number>();
  for (const c of cells) for (const r of c.some) leave.set(r.salespersonId, (leave.get(r.salespersonId) ?? 0) + 1);
  return (
    <Stack gap={6}>
      <SimpleGrid cols={{ base: 4, sm: 7 }} spacing={6}>
        {cells.map(({ d, weekly, all, some }) => {
          const off = weekly || !!all;
          const note = weekly ? t("Every week") : all ? (all.name || t("Day off")) : some.length === 1 ? t("{who} off", { who: who(some[0]!.salespersonId) }) : some.length > 1 ? t("{n} people off", { n: some.length }) : "";
          return (
            <Stack key={d} gap={0} align="center" p={6}
              style={{ borderRadius: 8, border: "1px solid var(--mantine-color-default-border)", background: off ? "var(--mantine-color-default-hover)" : some.length ? "var(--mantine-color-yellow-light)" : undefined }}>
              <Text fw={700} size="sm" td={off ? "line-through" : undefined} c={off ? "dimmed" : undefined}>{day(d).getDate()}</Text>
              <Text size="xs" c={off ? "dimmed" : undefined}>{day(d).toLocaleDateString(locale, { weekday: "short" })}</Text>
              <Text size="xs" c={some.length && !off ? "yellow.8" : "dimmed"} ta="center" lineClamp={2}>{note || " "}</Text>
            </Stack>
          );
        })}
      </SimpleGrid>
      <Text size="xs" c="dimmed">
        {work === 1 ? t("1 working day for everyone.") : t("{n} working days for everyone.", { n: work })}
        {[...leave].map(([id, n]) => " " + t("{who}: {n} of them off.", { who: who(id), n })).join("")}
      </Text>
    </Stack>
  );
}

// PlanDaysOffNote says which of a plan's days were days off for everyone,
// so they weren't planned.
export function PlanDaysOffNote({ rows, workDays }: { rows: DayOffRow[]; workDays: number }) {
  const all = rows.filter((r) => !r.salespersonId);
  if (all.length === 0) return null;
  const when = andList(all.map((r) => r.name ? t("{dates} ({name})", { dates: offDates(r), name: r.name }) : offDates(r)));
  return (
    <Alert color="yellow" icon={<IconCalendarOff />}>
      {workDays === 1
        ? t("{when}: days off for everyone, so they weren't planned. The plan has 1 working day.", { when })
        : t("{when}: days off for everyone, so they weren't planned. The plan has {n} working days.", { when, n: workDays })}
    </Alert>
  );
}

// LeavePill shows a salesperson's own days off in a plan.
export function LeavePill({ rows }: { rows: DayOffRow[] }) {
  const r = rows[0];
  if (!r) return null;
  const text = r.name ? t("Off {dates} ({name})", { dates: offDates(r), name: r.name }) : t("Off {dates}", { dates: offDates(r) });
  return <StatusPill tone="warn">{rows.length > 1 ? t("{first} and {n} more", { first: text, n: rows.length - 1 }) : text}</StatusPill>;
}
