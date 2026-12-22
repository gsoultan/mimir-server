import { Badge, Card, Group, SegmentedControl, Select, SimpleGrid, Stack, Table, Text, ThemeIcon, Tooltip } from "@mantine/core";
import { IconAlertTriangle, IconArrowDownRight, IconArrowUpRight, IconMinus } from "@tabler/icons-react";
import { useMemo, useState, type ReactNode } from "react";

import type { SolutionResult, SolutionSteps } from "../api/gen/mimir/v1/solution_pb";
import { isAdded } from "../lib/builtSteps";
import { locale, t } from "../i18n";
import { longId, nameColumn, nameFor, shortId } from "../lib/rowlook";
import { fitPoints } from "../lib/visits";

// The columns a shape adds, as the server names them.
export const colRank = "Rank", colWhy = "Why", colAssigned = "Assigned to", colPerson = "Person", colDay = "Day", colStop = "Stop", colGroup = "Group";
export const colArrive = "Arrive", colLeave = "Leave", colKm = "Km";

// Colours for groups and people, in the order they are given out.
export const palette = ["teal", "indigo", "orange", "grape", "cyan", "lime", "pink", "yellow", "blue", "red", "violet", "green"];

export type Notes = {
  left_out?: number;
  people?: { name: string; rows: number; km?: number; days_off?: number; work_days?: number; lat?: number; lon?: number }[];
  days?: string[];
  // A plan by place: each person's day as a route, and rows with no place.
  routes?: { person: string; day: string; stops: number; km: number; back: string }[];
  km?: number;
  no_place?: number;
  warnings?: string[];
  periods?: string[];
  every?: string;
  value?: string;
  groups?: { name: string; rows: number; averages: Record<string, number>; about: string }[];
  // The columns with each id's and each item's name, when there are any.
  key_name?: string;
  item_name?: string;
};

export type ResultData = { columns: string[]; rows: string[][]; notes?: string };

// number reads a cell as a number: "1,250.5", "80%" and "12.3" all count.
export function number(v: string | undefined): number | undefined {
  if (v === undefined) return undefined;
  const s = v.trim().replace(/,/g, "");
  if (s === "") return undefined;
  const pct = s.endsWith("%");
  const n = Number(pct ? s.slice(0, -1) : s);
  if (!Number.isFinite(n)) return undefined;
  return pct ? n / 100 : n;
}

export const fmt = (n: number) => n.toLocaleString(locale, { maximumFractionDigits: Math.abs(n) < 10 ? 2 : 0 });

export function parseNotes(s?: string): Notes {
  if (!s) return {};
  try { return JSON.parse(s) as Notes; } catch { return {}; }
}

export const find = (cols: string[], name?: string) => name ? cols.findIndex((c) => c.toLowerCase() === name.toLowerCase()) : -1;

// shapeTitle names a result's shape for people, for its heading.
export function shapeTitle(shape?: string): string {
  switch (shape) {
    case "ranked": return t("Ranked list");
    case "summary": return t("Summary");
    case "alerts": return t("Alerts");
    case "assign": return t("Given to people");
    case "plan": return t("Plan by person and day");
    case "recommend": return t("Recommendations");
    case "timeline": return t("Timeline");
    case "groups": return t("Groups");
  }
  return t("Every row");
}

// SolutionResultView shows a result in its shape: a ranked list with bars,
// a summary, alerts with their reasons, people's plans by day, groups with
// what sets each apart, and so on. rows are the first of the result's rows.
export function SolutionResultView({ result: r, data, steps, compact }: { result?: SolutionResult; data: ResultData; steps?: SolutionSteps; compact?: boolean }) {
  const notes = useMemo(() => parseNotes(data.notes), [data.notes]);
  const props = { r, data, notes, steps, compact: !!compact };
  switch (r?.shape) {
    case "ranked": return <Ranked {...props} />;
    case "summary": return <Summary {...props} />;
    case "alerts": return <Alerts {...props} />;
    case "assign": return <Assigned {...props} />;
    case "plan": return <PlanByDay {...props} />;
    case "recommend": return <Recommended {...props} />;
    case "timeline": return <Timeline {...props} />;
    case "groups": return <Groups {...props} />;
  }
  return <RowsTable {...props} />;
}

type ShapeProps = { r?: SolutionResult; data: ResultData; notes: Notes; steps?: SolutionSteps; compact: boolean };

// Bar is a number with a bar behind it, as long as its share of the most.
function Bar({ value, most, color = "teal" }: { value: string; most: number; color?: string }) {
  const n = number(value);
  const w = n !== undefined && most > 0 ? Math.max(2, Math.min(100, (Math.abs(n) / most) * 100)) : 0;
  return (
    <div className="flex min-w-[120px] items-center gap-2">
      <div className="h-2 flex-1 overflow-hidden rounded-full bg-[var(--mantine-color-default-hover)]">
        <div className="h-full rounded-full" style={{ width: `${w}%`, background: `var(--mantine-color-${color}-6)` }} />
      </div>
      <Text size="sm" fw={600} className="min-w-16 shrink-0 text-right tabular-nums">{shown("value", value, false)}</Text>
    </div>
  );
}

// isWhy says if a column is a question's reasons: "Likely why".
const isWhy = (c?: string) => !!c && c.toLowerCase().endsWith(" why");

// whyFor finds the answer a reasons column explains: "Likely" for
// "Likely why". -1 when the column isn't one, or its answer isn't there.
function whyFor(columns: string[], i: number): number {
  const c = columns[i];
  if (!isWhy(c)) return -1;
  return find(columns, c!.slice(0, -" why".length).trim());
}

// An id, a code or a year reads as written: "10234", not "10,234".
const asWritten = (c?: string) => !c || /(^|[ _])(id|code|no|key|zip|phone|year|nik|npwp)$/i.test(c.trim());

// shown is a cell as people read it: a chance column's 0 to 1 values as
// a percent, big or long numbers with separators. Anything else, and an
// id or a code, stays as it is.
export function shown(column: string | undefined, v: string | undefined, chance: boolean): string {
  const raw = v ?? "";
  if (!raw || asWritten(column)) return raw;
  const n = number(raw);
  if (n === undefined || !/^-?[\d.,]+$/.test(raw.trim())) return raw;
  if (chance) return `${(Math.round(n * 1000) / 10).toLocaleString(locale)}%`;
  if (Math.abs(n) >= 1000 || /\.\d{3,}$/.test(raw.trim())) return n.toLocaleString(locale, { maximumFractionDigits: Math.abs(n) >= 100 ? 0 : 2 });
  return raw;
}

// chanceColumns are the columns of chances: named so, and 0 to 1 in every row.
export function chanceColumns(columns: string[], rows: string[][]): Set<number> {
  return new Set(columns.map((_, i) => i).filter((i) => / (chance|confidence)$/i.test(columns[i] ?? "")
    && rows.some((row) => row[i]) && rows.every((row) => { const n = number(row[i]); return !row[i] || (n !== undefined && n >= 0 && n <= 1); })));
}

// compactNumber is a big total in a few characters: 5.9M.
export const compactNumber = (n: number) => n.toLocaleString(locale, { notation: "compact", maximumFractionDigits: 1 });

// Long is words too long for a cell: one or two lines, all of it on
// hover. An id nobody reads shows its first part.
export function Long({ text, lines = 2 }: { text: string; lines?: number }) {
  if (longId(text)) return <Tooltip label={text} withinPortal openDelay={200}><span className="cursor-help whitespace-nowrap">{shortId(text)}</span></Tooltip>;
  if (text.length <= 60) return <>{text}</>;
  return (
    <Tooltip label={text} multiline w={320} withinPortal openDelay={200}>
      <Text inherit lineClamp={lines} className="cursor-help">{text}</Text>
    </Tooltip>
  );
}

const most = (rows: string[][], i: number) => Math.max(0, ...rows.map((row) => Math.abs(number(row[i]) ?? 0)));

// Cells is a plain table of some of a result's columns. The main answer
// is bold, a problem is red, numbers line up on the right.
function Cells({ columns, rows, show: picked, main, bars, lead }: {
  columns: string[]; rows: string[][]; show: number[]; main: number; bars?: Set<number>; lead?: (row: string[], j: number) => ReactNode;
}) {
  // A question's reasons ("Likely why") read under its answer rather than
  // in a narrow column of their own; downloads keep the column.
  const { show, whyOf } = useMemo(() => {
    const whyOf = new Map<number, number>();
    for (const i of picked) {
      const at = whyFor(columns, i);
      if (at >= 0 && picked.includes(at)) whyOf.set(at, i);
    }
    const folded = new Set(whyOf.values());
    return { show: picked.filter((i) => !folded.has(i)), whyOf };
  }, [columns, picked]);
  const tops = useMemo(() => new Map([...(bars ?? [])].map((i) => [i, most(rows, i)])), [bars, rows]);
  const numeric = useMemo(() => new Set(show.filter((i) => rows.length > 0 && rows.every((row) => !row[i] || number(row[i]) !== undefined))), [show, rows]);
  const chances = useMemo(() => chanceColumns(columns, rows), [columns, rows]);
  return (
    <Table.ScrollContainer minWidth={Math.min(220 * show.length, 720)}>
      <Table fz="sm" striped highlightOnHover verticalSpacing={8}>
        <Table.Thead>
          <Table.Tr>
            {lead && <Table.Th />}
            {show.map((i) => <Table.Th key={i} className={`whitespace-nowrap ${numeric.has(i) && !bars?.has(i) ? "text-right" : ""}`}>{columns[i]}</Table.Th>)}
          </Table.Tr>
        </Table.Thead>
        <Table.Tbody>
          {rows.map((row, j) => (
            <Table.Tr key={j}>
              {lead && <Table.Td className="whitespace-nowrap">{lead(row, j)}</Table.Td>}
              {show.map((i) => (
                <Table.Td key={i} className={[
                  numeric.has(i) && !bars?.has(i) ? "text-right tabular-nums" : "",
                  i === main ? "font-semibold" : "",
                  columns[i] === "problem" ? "text-[var(--mantine-color-red-7)]" : "",
                  whyOf.has(i) ? "min-w-[220px] max-w-[360px]" : "",
                  isWhy(columns[i]) ? "min-w-[240px]" : "",
                ].join(" ")}>
                  {bars?.has(i) ? <Bar value={row[i] ?? ""} most={tops.get(i) ?? 0} /> : numeric.has(i) ? shown(columns[i], row[i], chances.has(i)) : <Long text={row[i] ?? ""} />}
                  {whyOf.has(i) && row[whyOf.get(i)!] && <Text size="xs" c="dimmed" fw={400} mt={4} lh={1.4} component="div"><Long text={row[whyOf.get(i)!]!} lines={1} /></Text>}
                </Table.Td>
              ))}
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}

function Empty({ children }: { children: ReactNode }) {
  return <Text c="dimmed" size="sm" py="md">{children}</Text>;
}

// RowsTable is every row: with no columns picked to keep, the list's first
// two columns and every answer.
function RowsTable({ r, data, steps }: ShapeProps) {
  const { columns, rows } = data;
  const show = useMemo(() => {
    if ((r?.keep ?? []).length > 0) return columns.map((_, i) => i);
    const own = columns.map((c, i) => ({ c, i })).filter((x) => !isAdded(steps, x.c));
    const added = columns.map((c, i) => ({ c, i })).filter((x) => isAdded(steps, x.c));
    return [...own.slice(0, 2), ...added].map((x) => x.i);
  }, [columns, r, steps]);
  if (rows.length === 0) return <Empty>{t("No rows in this result.")}</Empty>;
  return <Cells columns={columns} rows={rows} show={show} main={find(columns, r?.main)} />;
}

function RankBadge({ n }: { n: string }) {
  const top = Number(n) <= 3;
  return <ThemeIcon size={28} radius="xl" variant={top ? "filled" : "light"} color={top ? "teal" : "gray"}><Text fz="xs" fw={700}>{n}</Text></ThemeIcon>;
}

// Ranked is the list in order, best first, with the number it is ranked by
// drawn as a bar.
function Ranked({ r, data }: ShapeProps) {
  const { columns, rows } = data;
  const rank = find(columns, colRank), by = find(columns, r?.by);
  const show = columns.map((_, i) => i).filter((i) => i !== rank);
  if (rows.length === 0) return <Empty>{t("No rows in this result.")}</Empty>;
  return <Cells columns={columns} rows={rows} show={show} main={find(columns, r?.main)} bars={by >= 0 ? new Set([by]) : undefined}
    lead={(row) => <RankBadge n={row[rank] ?? ""} />} />;
}

// Summary is a number or more for each group, each drawn as a bar.
function Summary({ data }: ShapeProps) {
  const { columns, rows } = data;
  const sums = columns.map((_, i) => i).slice(1);
  if (rows.length === 0) return <Empty>{t("No rows in this result.")}</Empty>;
  if (rows.length === 1 && columns[0] === "All rows") {
    return (
      <SimpleGrid cols={{ base: 2, sm: Math.min(4, sums.length) }} spacing="sm">
        {sums.map((i) => (
          <Card key={i} withBorder padding="md">
            <Text ff="var(--font-display)" fz={26} fw={700} lh={1.15}>{fmt(number(rows[0]![i]) ?? 0)}</Text>
            <Text size="sm" c="dimmed">{columns[i]}</Text>
          </Card>
        ))}
      </SimpleGrid>
    );
  }
  return <Cells columns={columns} rows={rows} show={columns.map((_, i) => i)} main={0} bars={new Set(sums)} />;
}

// Alerts lists the flagged rows, each with why it was flagged.
function Alerts({ r, data, compact }: ShapeProps) {
  const { columns, rows } = data;
  const why = find(columns, colWhy);
  const key = find(columns, r?.key);
  // Named by its name column, picked or found, rather than its id.
  const named = find(columns, r?.keyName || nameFor(r?.key ?? "", columns) || (key < 0 ? nameColumn(columns[0] ?? "", columns, true) : ""));
  const title = named >= 0 ? named : Math.max(0, key);
  const main = find(columns, r?.main);
  const rest = columns.map((_, i) => i).filter((i) => i !== why && i !== title && i !== main).slice(0, compact ? 2 : 4);
  if (rows.length === 0) return <Empty>{t("Nothing was flagged. No row matched a rule.")}</Empty>;
  return (
    <Stack gap="xs">
      {rows.map((row, j) => (
        <Card key={j} withBorder padding="sm" radius="md" className="border-l-4 border-l-[var(--mantine-color-orange-6)]">
          <Group justify="space-between" wrap="wrap" gap="xs" align="flex-start">
            <Group gap="sm" wrap="nowrap" className="min-w-0">
              <ThemeIcon variant="light" color="orange" size={30} radius="md" className="shrink-0"><IconAlertTriangle size={18} /></ThemeIcon>
              <div className="min-w-0">
                <Text fw={650} truncate>{shortId(row[title] ?? "")}</Text>
                <Text size="xs" c="dimmed" lineClamp={1}>{rest.map((i) => `${columns[i]}: ${shortId(shown(columns[i], row[i], false))}`).join(" · ")}</Text>
              </div>
            </Group>
            <Group gap={6} wrap="wrap" className="ml-auto">
              {main >= 0 && main !== title && <Badge variant="default" size="lg" className="normal-case">{columns[main]}: {row[main]}</Badge>}
              {(row[why] ?? "").split("; ").filter(Boolean).map((w) => <Badge key={w} color="orange" variant="light" size="lg" className="normal-case">{w}</Badge>)}
            </Group>
          </Group>
        </Card>
      ))}
    </Stack>
  );
}

// PeopleBars shows how many rows each person was given.
function PeopleBars({ notes }: { notes: Notes }) {
  const people = notes.people ?? [];
  const top = Math.max(1, ...people.map((p) => p.rows));
  if (people.length === 0) return null;
  return (
    <Stack gap={6}>
      {people.slice(0, 12).map((p, i) => (
        <Group key={p.name} gap="sm" wrap="nowrap">
          <Text size="sm" className="w-32 shrink-0 truncate">{p.name}</Text>
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <div className="h-2 flex-1 overflow-hidden rounded-full bg-[var(--mantine-color-default-hover)]">
              <div className="h-full rounded-full" style={{ width: `${(p.rows / top) * 100}%`, background: `var(--mantine-color-${palette[i % palette.length]}-6)` }} />
            </div>
            <Text size="sm" fw={600} className="w-14 shrink-0 text-right tabular-nums">{p.rows.toLocaleString()}</Text>
            {p.km !== undefined && <Text size="xs" c="dimmed" className="w-16 shrink-0 text-right tabular-nums">{t("{n} km", { n: fmt(p.km) })}</Text>}
          </div>
        </Group>
      ))}
      {people.length > 12 && <Text size="xs" c="dimmed">{t("And {n} more people.", { n: people.length - 12 })}</Text>}
      {(notes.left_out ?? 0) > 0 && (
        <Text size="sm" c="orange">{notes.left_out === 1 ? t("1 row went to no one: everyone who could take it was full.") : t("{n} rows went to no one: everyone who could take them was full.", { n: notes.left_out!.toLocaleString() })}</Text>
      )}
      {(notes.no_place ?? 0) > 0 && (
        <Text size="sm" c="orange">{notes.no_place === 1 ? t("1 row has no place on the map, so it isn't planned.") : t("{n} rows have no place on the map, so they aren't planned.", { n: notes.no_place!.toLocaleString() })}</Text>
      )}
      {(notes.warnings ?? []).map((w) => <Text key={w} size="sm" c="orange">{w}</Text>)}
    </Stack>
  );
}

// Assigned shows who took how many rows, then one person's rows.
function Assigned({ r, data, notes, compact }: ShapeProps) {
  const { columns, rows } = data;
  const who = find(columns, colAssigned);
  const people = notes.people?.map((p) => p.name) ?? [...new Set(rows.map((row) => row[who] ?? ""))];
  const [person, setPerson] = useState<string | null>(null);
  const shown = person ? rows.filter((row) => row[who] === person) : rows;
  const show = columns.map((_, i) => i).filter((i) => !person || i !== who);
  return (
    <Stack gap="md">
      {!compact && <PeopleBars notes={notes} />}
      <Select size="sm" w={260} label={t("Show the rows of")} placeholder={t("Everyone")} clearable searchable data={people} value={person} onChange={setPerson} />
      {shown.length === 0 ? <Empty>{t("None of the rows shown here are theirs.")}</Empty>
        : <Cells columns={columns} rows={shown} show={show} main={find(columns, r?.main)} />}
    </Stack>
  );
}

// PlanByDay shows one person's plan as a column of stops for each day;
// a plan by place also shows when each stop is reached and the km driven.
function PlanByDay({ r, data, notes, compact }: ShapeProps) {
  const { columns, rows } = data;
  const pc = find(columns, colPerson), dc = find(columns, colDay), sc = find(columns, colStop);
  const ac = find(columns, colArrive), lc = find(columns, colLeave), kc = find(columns, colKm);
  const routed = ac >= 0 && lc >= 0;
  const added = Math.max(sc, ac, lc, kc);
  const people = useMemo(() => [...new Set(rows.map((row) => row[pc] ?? ""))], [rows, pc]);
  const [person, setPerson] = useState<string | null>(null);
  const who = person && people.includes(person) ? person : people[0];
  const key = find(columns, r?.key);
  const latC = find(columns, r?.lat), lonC = find(columns, r?.lon);
  // A stop reads as the row's name, with its id beside it; then the number
  // it was planned first by and why; else a couple of its other columns,
  // leaving out the ones the plan itself reads, such as its place.
  const id = key >= 0 ? key : Math.min(added + 1, columns.length - 1);
  const nameC = columns.findIndex((c, i) => i > added && i !== id && /(^|[ _])name$/i.test(c) && !/(sales|person|owner|employee|agent|rep)/i.test(c));
  const title = nameC >= 0 ? nameC : id;
  const rank = find(columns, r?.by) >= 0 ? find(columns, r?.by) : find(columns, r?.main);
  const rankWhy = rank >= 0 ? find(columns, `${columns[rank]} why`) : -1;
  const used = new Set([id, title, rank, rankWhy, latC, lonC, ...[r?.minutesColumn, r?.opens, r?.closes, r?.matchColumn, r?.peopleName, r?.must].map((c) => find(columns, c))]);
  const extra = rank >= 0 ? [] : columns.map((_, i) => i).filter((i) => i > added && !used.has(i) && !/(^|[ _])(lat|lon|lng|latitude|longitude|minutes)$/i.test(columns[i] ?? "")).slice(0, 2);
  const rankNumeric = rank >= 0 && rows.some((row) => number(row[rank]) !== undefined);
  // What to offer at each visit, when the plan offers products too.
  const reorderC = r?.fromList ? columns.lastIndexOf("Reorder") : -1, tryC = r?.fromList ? columns.lastIndexOf("Try too") : -1;
  const chances = useMemo(() => chanceColumns(columns, rows), [columns, rows]);
  const days = (notes.days ?? [...new Set(rows.map((row) => row[dc] ?? ""))]).filter((d) => rows.some((row) => row[pc] === who && row[dc] === d));
  const mappable = routed && latC >= 0 && lonC >= 0;
  const [view, setView] = useState("days");
  if (rows.length === 0) return <Empty>{t("No one was given any rows.")}</Empty>;
  return (
    <Stack gap="md">
      {!compact && <PeopleBars notes={notes} />}
      <Group justify="space-between" align="flex-end">
        <Group gap="sm" align="flex-end">
          <Select size="sm" w={260} label={t("Plan for")} searchable allowDeselect={false} data={people} value={who ?? null} onChange={setPerson} />
          {mappable && <SegmentedControl size="sm" value={view} onChange={setView} data={[{ value: "days", label: t("Day by day") }, { value: "map", label: t("Map") }]} />}
        </Group>
        {routed && notes.km !== undefined && <Badge variant="light" color="teal" size="lg">{t("{n} km in all", { n: fmt(notes.km) })}</Badge>}
      </Group>
      {mappable && view === "map" ? (
        <PlanMap days={days} stops={(d) => rows.filter((row) => row[pc] === who && row[dc] === d).map((row) => ({ lat: number(row[latC]) ?? 0, lon: number(row[lonC]) ?? 0, name: row[title] ?? "", arrive: row[ac] ?? "" }))}
          start={notes.people?.find((p) => p.name === who)} />
      ) : <div className="grid gap-3" style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${compact ? 200 : 230}px, 1fr))` }}>
        {days.map((d) => {
          const stops = rows.filter((row) => row[pc] === who && row[dc] === d);
          const rt = notes.routes?.find((x) => x.person === who && x.day === d);
          return (
            <Card key={d} withBorder padding="sm" radius="md">
              <Group justify="space-between" mb={6} wrap="nowrap">
                <Text fw={650}>{dayName(d)}</Text>
                <Badge variant="light" color="gray">{stops.length === 1 ? t("1 stop") : t("{n} stops", { n: stops.length })}</Badge>
              </Group>
              {rt && <Text size="xs" c="dimmed" mb={rankNumeric && !chances.has(rank) ? 0 : 6}>{t("{km} km, back by {time}", { km: fmt(rt.km), time: rt.back })}</Text>}
              {rankNumeric && !chances.has(rank) && <Text size="xs" c="dimmed" mb={6}>{t("{name} in all: {total}", { name: columns[rank]!, total: compactNumber(stops.reduce((sum, row) => sum + (number(row[rank]) ?? 0), 0)) })}</Text>}
              <Stack gap={6}>
                {stops.map((row, j) => (
                  <Group key={j} gap="xs" wrap="nowrap" align="flex-start">
                    <ThemeIcon size={22} radius="xl" variant="light" className="shrink-0"><Text fz={11} fw={700}>{row[sc]}</Text></ThemeIcon>
                    <div className="min-w-0 flex-1">
                      <Group justify="space-between" gap={4} wrap="nowrap">
                        <Text size="sm" fw={600} truncate>{row[title]}{title !== id && row[id] ? <Text span size="xs" c="dimmed" fw={400} ml={6}>{shortId(row[id]!)}</Text> : null}</Text>
                        {routed && <Text size="xs" c="dimmed" className="shrink-0 tabular-nums">{row[ac]}</Text>}
                      </Group>
                      {rank >= 0 && row[rank] && <Text size="xs" truncate>{t("{name}: {value}", { name: columns[rank]!, value: shown(columns[rank], row[rank], chances.has(rank)) })}</Text>}
                      {rankWhy >= 0 && row[rankWhy] && <Text size="xs" c="dimmed" component="div"><Long text={row[rankWhy]!} lines={2} /></Text>}
                      {reorderC >= 0 && row[reorderC] && <Text size="xs" c="teal.8" component="div"><Long text={t("Reorder: {items}", { items: row[reorderC]! })} lines={2} /></Text>}
                      {tryC >= 0 && row[tryC] && <Text size="xs" c="indigo.7" component="div"><Long text={t("Try too: {items}", { items: row[tryC]! })} lines={2} /></Text>}
                      {extra.length > 0 && <Text size="xs" c="dimmed" truncate>{extra.filter((i) => row[i]).map((i) => t("{name}: {value}", { name: columns[i]!, value: shown(columns[i], row[i], chances.has(i)) })).join(" · ")}</Text>}
                    </div>
                  </Group>
                ))}
              </Stack>
            </Card>
          );
        })}
      </div>}
    </Stack>
  );
}

export type MapStop = { lat: number; lon: number; name: string; arrive: string };

// PlanMap draws one person's days as routes from where they start, north
// up, a colour for each day.
export function PlanMap({ days, stops, start }: { days: string[]; stops: (day: string) => MapStop[]; start?: { lat?: number; lon?: number } }) {
  const [hover, setHover] = useState<MapStop>();
  const w = 560, h = 360;
  const home = start?.lat || start?.lon ? { lat: start.lat ?? 0, lon: start.lon ?? 0 } : undefined;
  const byDay = days.map((d) => ({ day: d, stops: stops(d).filter((s) => s.lat || s.lon) }));
  const all = [...(home ? [home] : []), ...byDay.flatMap((d) => d.stops)];
  if (all.length === 0) return <Empty>{t("No row has a place to draw.")}</Empty>;
  const at = fitPoints(all, w, h, 24);
  return (
    <Stack gap="xs">
      <div className="relative">
        <svg viewBox={`0 0 ${w} ${h}`} className="mx-auto h-auto w-full max-w-2xl rounded-md border border-[var(--mantine-color-default-border)]" role="img" aria-label={t("Each day's route on a map")} onMouseLeave={() => setHover(undefined)}>
          {byDay.map((d, i) => {
            const pts = [...(home ? [home] : []), ...d.stops, ...(home ? [home] : [])];
            const colour = `var(--mantine-color-${palette[i % palette.length]}-6)`;
            return (
              <g key={d.day}>
                <polyline points={pts.map((p) => at(p).join(",")).join(" ")} fill="none" stroke={colour} strokeWidth={2} strokeLinejoin="round" opacity={0.7} />
                {d.stops.map((s, j) => {
                  const [x, y] = at(s);
                  return (
                    <g key={j} onMouseEnter={() => setHover(s)}>
                      <circle cx={x} cy={y} r={9} fill={colour} stroke="var(--mantine-color-body)" strokeWidth={2} />
                      <text x={x} y={y + 3.5} textAnchor="middle" fontSize={9} fontWeight={700} fill="white">{j + 1}</text>
                    </g>
                  );
                })}
              </g>
            );
          })}
          {home && (() => { const [x, y] = at(home); return <rect x={x - 7} y={y - 7} width={14} height={14} rx={3} fill="var(--mantine-color-dark-6)" stroke="var(--mantine-color-body)" strokeWidth={2} />; })()}
        </svg>
        {hover && (
          <div className="pointer-events-none absolute left-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-2 py-1 text-xs shadow-sm">
            <Text size="xs" fw={600}>{hover.name}</Text>
            {hover.arrive && <Text size="xs">{t("Arrive {time}", { time: hover.arrive })}</Text>}
          </div>
        )}
      </div>
      <Group gap="md">
        {byDay.map((d, i) => (
          <Group key={d.day} gap={6}>
            <span className="inline-block h-2.5 w-2.5 rounded-full" style={{ background: `var(--mantine-color-${palette[i % palette.length]}-6)` }} />
            <Text size="xs">{dayName(d.day)}</Text>
          </Group>
        ))}
      </Group>
      <Text size="xs" c="dimmed">{home ? t("Dark square: where the day starts and ends. Lines are straight; the km count the roads.") : t("Lines are straight; the km count the roads.")}</Text>
    </Stack>
  );
}

export function dayName(d: string): string {
  const at = new Date(`${d}T00:00:00`);
  if (Number.isNaN(at.getTime())) return d;
  return at.toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short" });
}

// Recommended shows, for each id, its best items in order.
function Recommended({ r, data, notes, compact }: ShapeProps) {
  const { columns, rows } = data;
  // Names show where the result has them; the id stays beside it. A looked
  // up id has no notes, so its settings say what the names are called.
  const nameAt = find(columns, notes.key_name ?? r?.keyName), itemAt = find(columns, notes.item_name ?? r?.itemName);
  const itemOf = (row: string[]) => (itemAt > 2 && row[itemAt]) || row[2];
  const groups = useMemo(() => {
    const m = new Map<string, string[][]>();
    for (const row of rows) m.set(row[0] ?? "", [...(m.get(row[0] ?? "") ?? []), row]);
    return [...m.entries()];
  }, [rows]);
  if (rows.length === 0) return <Empty>{t("No recommendations in this result.")}</Empty>;
  // From what similar ones have: how many of them have each item, the
  // usual amount, and whom it compared with.
  const similar = !!r?.fromList;
  const usualAt = similar ? columns.indexOf("Usual amount an order") : -1;
  const comparedAt = similar ? columns.indexOf("Compared with") : -1;
  const withinAt = similar ? columns.indexOf("Within km") : -1;
  // Says is the wording people set for each pick, when they did.
  const saysAt = similar ? columns.indexOf("Says") : -1;
  const compared = (row: string[]) => {
    const n = Number(row[comparedAt] ?? 0);
    const km = row[withinAt] ?? "";
    if (km) return n === 1 ? t("Compared with 1 similar one within {km} km.", { km }) : t("Compared with {n} similar ones within {km} km.", { n, km });
    if (r?.nearKm) return n === 1 ? t("Nobody similar that near, so compared with the 1 similar one there is.") : t("Nobody similar that near, so compared with all {n} similar ones.", { n });
    return n === 1 ? t("Compared with the 1 similar one there is.") : t("Compared with all {n} similar ones.", { n });
  };
  // For says, with reorder too, whether a pick is to reorder or new;
  // the column before it is what ranks the reorders.
  const forAt = similar ? columns.indexOf("For") : -1;
  const line = (row: string[], j: number) => (
    similar ? (
      // The item gets the whole width; how many have it goes under.
      <Group key={j} gap="xs" wrap="nowrap" align="flex-start">
        <RankBadge n={row[1] ?? ""} />
        <div className="min-w-0 flex-1">
          <Text size="sm" lh={1.3} className="break-words">{itemOf(row)}</Text>
          {forAt >= 0 && row[forAt] === "reorder"
            ? <Text size="xs" c="dimmed" className="tabular-nums">{t("{name}: {value}", { name: columns[forAt - 1] ?? "", value: shown(columns[forAt - 1], row[forAt - 1], false) })}</Text>
            : saysAt >= 0 && row[saysAt] ? <Text size="xs" c="dimmed" className="break-words">{row[saysAt]}</Text> : <Text size="xs" c="dimmed" className="tabular-nums">
              {usualAt >= 0 && row[usualAt]
                ? t("{n} of {all} have it · usually {amount} an order", { n: row[3] ?? "", all: row[comparedAt] ?? "", amount: shown(columns[usualAt], row[usualAt], false) })
                : t("{n} of {all} have it", { n: row[3] ?? "", all: row[comparedAt] ?? "" })}
            </Text>}
        </div>
      </Group>
    ) : (
      <Group key={j} gap="xs" wrap="nowrap">
        <RankBadge n={row[1] ?? ""} />
        <Text size="sm" className="min-w-0 flex-1" truncate>{itemOf(row)}</Text>
        <Tooltip label={columns[3]}><Text size="sm" c="dimmed" className="tabular-nums">{shown(columns[3], row[3], false)}</Text></Tooltip>
      </Group>
    )
  );
  return (
    // One id, as when it is looked up, takes the whole width.
    <SimpleGrid cols={groups.length === 1 ? 1 : { base: 1, sm: 2, lg: compact ? 2 : 3 }} spacing="sm">
      {groups.map(([key, items]) => (
        <Card key={key} withBorder padding="sm" radius="md">
          <Text size="xs" c="dimmed" truncate>{nameAt > 0 && items[0]![nameAt] ? t("{name}: {value}", { name: columns[0]!, value: key }) : columns[0]}</Text>
          <Text fw={650} mb={6} truncate>{(nameAt > 0 && items[0]![nameAt]) || key}</Text>
          {forAt >= 0 ? <>
            {items.some((row) => row[forAt] === "reorder") && <Text size="xs" fw={600} tt="uppercase" c="dimmed" mt={2} mb={4}>{t("Reorder")}</Text>}
            <Stack gap={4}>{items.filter((row) => row[forAt] === "reorder").map(line)}</Stack>
            {items.some((row) => row[forAt] !== "reorder") && <Text size="xs" fw={600} tt="uppercase" c="dimmed" mt="sm" mb={4}>{t("Try too")}</Text>}
            <Stack gap={4}>{items.filter((row) => row[forAt] !== "reorder").map(line)}</Stack>
          </> : <Stack gap={4}>{items.map(line)}</Stack>}
          {similar && comparedAt >= 0 && items.some((row) => forAt < 0 || row[forAt] !== "reorder") && (
            <Text size="xs" c="dimmed" mt={6}>{compared(items.find((row) => forAt < 0 || row[forAt] !== "reorder")!)}</Text>
          )}
        </Card>
      ))}
    </SimpleGrid>
  );
}

// Spark is a small line of a row's numbers over the periods.
export function Spark({ values }: { values: (number | undefined)[] }) {
  const pts = values.map((v, i) => ({ i, v: v ?? 0 }));
  const top = Math.max(...pts.map((p) => p.v), 0), low = Math.min(...pts.map((p) => p.v), 0);
  const w = 96, h = 28, span = top - low || 1;
  const x = (i: number) => (pts.length < 2 ? w / 2 : (i / (pts.length - 1)) * (w - 4) + 2);
  const y = (v: number) => h - 3 - ((v - low) / span) * (h - 6);
  const d = pts.map((p, k) => `${k ? "L" : "M"}${x(p.i).toFixed(1)},${y(p.v).toFixed(1)}`).join("");
  return (
    <svg width={w} height={h} viewBox={`0 0 ${w} ${h}`} aria-hidden className="block">
      <path d={d} fill="none" stroke="var(--mantine-color-teal-6)" strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" />
      {pts.length > 0 && <circle cx={x(pts.at(-1)!.i)} cy={y(pts.at(-1)!.v)} r={2.5} fill="var(--mantine-color-teal-6)" />}
    </svg>
  );
}

function Trend({ values }: { values: (number | undefined)[] }) {
  const first = values.find((v) => v !== undefined), last = values.findLast((v) => v !== undefined);
  if (first === undefined || last === undefined) return null;
  const change = first === 0 ? (last > 0 ? 1 : 0) : (last - first) / Math.abs(first);
  if (Math.abs(change) < 0.05) return <Tooltip label={t("About the same")}><IconMinus size={16} color="var(--mantine-color-dimmed)" aria-label={t("About the same")} /></Tooltip>;
  return change > 0
    ? <Tooltip label={t("Going up")}><IconArrowUpRight size={16} color="var(--mantine-color-teal-6)" aria-label={t("Going up")} /></Tooltip>
    : <Tooltip label={t("Going down")}><IconArrowDownRight size={16} color="var(--mantine-color-red-6)" aria-label={t("Going down")} /></Tooltip>;
}

// Timeline shows each id's number for each coming period, with a line and
// which way it goes.
function Timeline({ data, notes }: ShapeProps) {
  const { columns, rows } = data;
  // The name of each id, when there is one, comes after the periods.
  const nameAt = find(columns, notes.key_name);
  const periods = nameAt > 0 ? columns.slice(1, nameAt) : columns.slice(1);
  if (rows.length === 0) return <Empty>{t("No rows in this result.")}</Empty>;
  return (
    <Stack gap="xs">
      {notes.value && <Text size="sm" c="dimmed">{t("{value} for each {every}, for the coming {n} periods.", { value: notes.value, every: everyWord(notes.every), n: periods.length })}</Text>}
      <Table.ScrollContainer minWidth={420 + periods.length * 70}>
        <Table fz="sm" striped highlightOnHover verticalSpacing={6}>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>{columns[0]}</Table.Th>
              <Table.Th>{t("Trend")}</Table.Th>
              {periods.map((p) => <Table.Th key={p} className="whitespace-nowrap text-right">{dayName(p)}</Table.Th>)}
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {rows.map((row, j) => {
              const cells = row.slice(1, periods.length + 1), values = cells.map(number);
              return (
                <Table.Tr key={j}>
                  <Table.Td fw={600}>{(nameAt > 0 && row[nameAt]) || row[0]}{nameAt > 0 && row[nameAt] && <Text size="xs" c="dimmed">{row[0]}</Text>}</Table.Td>
                  <Table.Td><Group gap={4} wrap="nowrap"><Spark values={values} /><Trend values={values} /></Group></Table.Td>
                  {cells.map((v, i) => <Table.Td key={i} className="text-right tabular-nums">{shown(periods[i], v, false)}</Table.Td>)}
                </Table.Tr>
              );
            })}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Stack>
  );
}

const everyWord = (e?: string) => e === "day" ? t("day") : e === "month" ? t("month") : t("week");

// Groups shows what sets each group apart, then the rows with their group.
function Groups({ r, data, notes, compact }: ShapeProps) {
  const { columns, rows } = data;
  const gc = find(columns, colGroup);
  const groups = notes.groups ?? [];
  const color = (name: string) => palette[Math.max(0, groups.findIndex((g) => g.name === name)) % palette.length];
  const total = groups.reduce((n, g) => n + g.rows, 0) || 1;
  return (
    <Stack gap="md">
      {groups.length > 0 && (
        <SimpleGrid cols={{ base: 1, sm: 2, lg: compact ? 2 : Math.min(4, groups.length) }} spacing="sm">
          {groups.map((g) => (
            <Card key={g.name} withBorder padding="sm" radius="md" className="border-t-4" style={{ borderTopColor: `var(--mantine-color-${color(g.name)}-6)` }}>
              <Group justify="space-between" wrap="nowrap">
                <Text fw={700}>{g.name}</Text>
                <Badge variant="light" color={color(g.name)}>{t("{n}% of rows", { n: Math.round((g.rows / total) * 100) })}</Badge>
              </Group>
              <Text size="sm" mt={4}>{g.about}</Text>
              <Stack gap={2} mt={6}>
                {Object.entries(g.averages).slice(0, 4).map(([k, v]) => (
                  <Group key={k} justify="space-between" gap="xs" wrap="nowrap">
                    <Text size="xs" c="dimmed" truncate>{t("Average {name}", { name: k })}</Text>
                    <Text size="xs" fw={600} className="tabular-nums">{fmt(v)}</Text>
                  </Group>
                ))}
              </Stack>
            </Card>
          ))}
        </SimpleGrid>
      )}
      {rows.length > 0 && (
        <Cells columns={columns} rows={rows} show={columns.map((_, i) => i).filter((i) => i !== gc)} main={find(columns, r?.main)}
          lead={(row) => <Badge variant="light" color={color(row[gc] ?? "")} className="whitespace-nowrap normal-case">{row[gc]}</Badge>} />
      )}
    </Stack>
  );
}
