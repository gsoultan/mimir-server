import { Alert, Badge, Card, Drawer, Group, Loader, Paper, SegmentedControl, SimpleGrid, Stack, Text, Title, UnstyledButton } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";

import { message } from "../api/client";
import { DataShape, type AnswerLink, type ColumnProfile, type DataProfile as Profile, type ProfileFinding, type TimeProfile } from "../api/gen/mimir/v1/profile_pb";
import { profileDataset } from "../api/queries";
import { locale, t } from "../i18n";
import { percent } from "../lib/format";
import { number, short } from "../lib/report";
import { count } from "../lib/templates";
import { SampleCard, sampled } from "./SampleCard";
import { StatTile } from "./ui";

const n = (v: number | bigint) => Number(v).toLocaleString(locale);
const brand = "var(--mantine-color-teal-6)";
const warm = "var(--mantine-color-orange-6)";

// day shows a YYYY-MM-DD date as "3 Jun 2026".
function day(s: string) {
  if (!s) return "";
  const d = new Date(s + "T00:00:00");
  return d.toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" });
}

// gap says a time between rows in the unit that reads best.
function gap(days: number) {
  if (days < 1) {
    const h = Math.max(1, Math.round(days * 24));
    return h === 1 ? t("1 hour") : t("{n} hours", { n: h });
  }
  const d = Math.round(days);
  return d === 1 ? t("1 day") : t("{n} days", { n: d });
}

// span says how long a history covers.
function span(days: number) {
  if (days < 60) return days === 1 ? t("1 day") : t("{n} days", { n: days });
  const months = Math.round(days / 30.4);
  if (months < 24) return t("{n} months", { n: months });
  return t("{n} years", { n: number(days / 365, 1) });
}

const kindLabel: Record<string, { label: string; color: string }> = {
  number: { label: t("Number"), color: "blue" },
  category: { label: t("Category"), color: "grape" },
  yesno: { label: t("Yes or no"), color: "grape" },
  date: { label: t("Date"), color: "orange" },
  text: { label: t("Text"), color: "gray" },
  id: { label: t("ID"), color: "gray" },
  same: { label: t("Always the same"), color: "gray" },
};
const roleLabel: Record<string, string> = { who: t("Who"), when: t("When"), answer: t("Answer") };
const weekdays = () => [0, 1, 2, 3, 4, 5, 6].map((i) => new Date(2024, 0, 1 + i).toLocaleDateString(locale, { weekday: "short" }));
const weekdayLong = (i: number) => new Date(2024, 0, 1 + i).toLocaleDateString(locale, { weekday: "long" });

// DataProfile shows what is in a table dataset: a few numbers, what's
// worth a look, how its rows move over time, what goes with its answer
// and each column.
export function DataProfile({ datasetId }: { datasetId: string }) {
  const q = useQuery(profileDataset(datasetId));
  if (q.error) return <Alert color="red" icon={<IconAlertCircle />}>{message(q.error)}</Alert>;
  if (!q.data) {
    return <Card withBorder radius="lg" padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Looking through every row…")}</Text></Group></Card>;
  }
  return <ProfileView p={q.data.profile} />;
}

// ProfileView shows a profile worked out already, such as one of a table
// that isn't saved yet; intro replaces the line saying how mimir read it.
export function ProfileView({ p, intro }: { p?: Profile; intro?: ReactNode }) {
  if (!p || p.rows === 0n) return <Card withBorder radius="lg" padding="lg"><Text size="sm" c="dimmed">{t("It has no rows to describe.")}</Text></Card>;
  return (
    <Stack gap="md">
      {intro ?? <Text size="sm" c="dimmed">{readAs(p)}</Text>}
      {p.sample && sampled(p.sample) && <SampleCard s={p.sample} />}
      <Tiles p={p} />
      <Findings p={p} />
      {p.time && <OverTime p={p} tp={p.time} />}
      {p.answer && p.answer.links.length > 0 && <WithAnswer p={p} />}
      <Columns p={p} />
    </Stack>
  );
}

function readAs(p: Profile) {
  const base = p.shape === DataShape.HISTORY
    ? t("mimir reads this as a history: rows about each {who} over time, by {when}.", { who: p.who, when: p.when })
    : t("mimir reads this as a table: one row per thing.");
  return p.read < p.rows ? `${base} ${t("The details come from the first {n} rows.", { n: n(p.read) })}` : base;
}

function Tiles({ p }: { p: Profile }) {
  const tp = p.time;
  const s = p.sample;
  const tiles: ReactNode[] = [
    s && sampled(s)
      ? <StatTile key="rows" value={short(Number(s.seen))} label={t("rows in the query")} hint={t("{n} picked", { n: n(s.kept) })} />
      : <StatTile key="rows" value={n(p.rows)} label={p.rows === 1n ? t("row") : t("rows")} hint={count(p.columns.length, "column")} />,
  ];
  if (p.shape === DataShape.HISTORY && tp) {
    tiles.push(<StatTile key="things" value={n(tp.things)} label={t("different {who}", { who: p.who })} />);
  }
  if (tp) tiles.push(<StatTile key="span" value={span(tp.days)} label={t("of history")} hint={`${day(tp.from)} – ${day(tp.to)}`} />);
  if (p.shape === DataShape.HISTORY && tp && tp.gapDays > 0) {
    tiles.push(<StatTile key="gap" value={gap(tp.gapDays)} label={t("between rows, usually")} hint={tp.gapHigh > tp.gapLow ? t("half are every {low} to {high}", { low: gap(tp.gapLow), high: gap(tp.gapHigh) }) : undefined} />);
  }
  tiles.push(<StatTile key="filled" value={percent(p.filled)} label={t("of cells filled")} />);
  if (p.shape !== DataShape.HISTORY) tiles.push(<StatTile key="dups" value={n(p.duplicates)} label={p.duplicates === 1n ? t("repeated row") : t("repeated rows")} hint={t("exact copies")} />);
  const a = p.answer;
  if (a && !a.number && a.focus) {
    const total = a.values.reduce((s, v) => s + Number(v.count), 0);
    const focus = a.values.find((v) => v.value === a.focus);
    if (focus && total > 0) tiles.push(<StatTile key="answer" value={`${percent(Number(focus.count) / total)} ${a.focus}`} label={t("in {column}", { column: a.column })} />);
  }
  return <SimpleGrid cols={{ base: 2, sm: 3, lg: Math.min(tiles.length, 5) }} spacing="sm">{tiles.slice(0, 5)}</SimpleGrid>;
}

const marks = {
  ok: { sign: "✓", cls: "bg-[var(--mantine-color-teal-light)] text-[var(--mantine-color-teal-8)]" },
  warn: { sign: "!", cls: "bg-[var(--mantine-color-orange-light)] text-[var(--mantine-color-orange-9)]" },
  bad: { sign: "×", cls: "bg-[var(--mantine-color-red-light)] text-[var(--mantine-color-red-9)]" },
  info: { sign: "i", cls: "bg-[var(--mantine-color-blue-light)] text-[var(--mantine-color-blue-9)]" },
};

function Findings({ p }: { p: Profile }) {
  const looks = p.findings.filter((f) => f.level === "warn" || f.level === "bad").length;
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group justify="space-between" mb="sm">
        <Title order={3} fz="lg">{t("Worth a look")}</Title>
        {looks > 0
          ? <Badge variant="light" color="orange" radius="xl">{looks === 1 ? t("1 to look at") : t("{n} to look at", { n: looks })}</Badge>
          : <Badge variant="light" color="teal" radius="xl">{t("Nothing odd")}</Badge>}
      </Group>
      <Stack gap="sm">
        {p.findings.map((f, i) => {
          const m = marks[f.level as keyof typeof marks] ?? marks.info;
          const [title, body] = says(f, p);
          return (
            <Group key={i} wrap="nowrap" align="flex-start" gap="sm">
              <span aria-hidden="true" className={`flex size-6 shrink-0 items-center justify-center rounded-full text-sm font-extrabold ${m.cls}`}>{m.sign}</span>
              <Text size="sm" className="min-w-0 flex-1"><b>{title}</b> <Text span c="dimmed" size="sm">{body}</Text></Text>
            </Group>
          );
        })}
      </Stack>
    </Card>
  );
}

// says puts a finding into a title and a sentence.
export function says(f: ProfileFinding, p: Profile): [string, string] {
  const month = p.time?.bucketDays === 30;
  switch (f.code) {
    case "gives_away":
      return [t("{column} gives the answer away.", { column: f.column }), t("It matches {answer} in nearly every row, so a model would just copy it. Leave it out when {answer} is the answer.", { answer: p.answer?.column ?? "" })];
    case "duplicates":
      return [f.count === 1n ? t("1 row is an exact copy of another.") : t("{n} rows are exact copies of others.", { n: n(f.count) }), t("Check whether they were added twice.")];
    case "gap":
      return [t("Nothing from {from} to {to}.", { from: day(f.values[0] ?? ""), to: day(f.values[1] ?? "") }), t("{n} days with no rows at all, so it looks like missing data rather than a quiet time.", { n: n(f.count) })];
    case "quiet":
      return [f.count === 1n ? t("1 {who} has gone quiet.", { who: f.column }) : t("{n} {who} have gone quiet.", { n: n(f.count), who: f.column }),
        t("No rows for more than twice their usual gap, and at least a week, such as {names}. If they stopped on purpose, that's fine.", { names: f.values.join(", ") })];
    case "trend": {
      const down = f.b < f.a;
      const title = down ? t("Rows are slowing down.") : t("Rows are picking up.");
      return [title, month
        ? t("About {a} a month at the start and about {b} a month at the end. Check nothing is missing.", { a: n(Math.round(f.a)), b: n(Math.round(f.b)) })
        : t("About {a} a week at the start and about {b} a week at the end. Check nothing is missing.", { a: n(Math.round(f.a)), b: n(Math.round(f.b)) })];
    }
    case "short_last":
      return month
        ? [t("The last month looks short."), t("It has {n} rows, where a usual month has about {a}. It may not be complete yet.", { n: n(f.count), a: n(Math.round(f.a)) })]
        : [t("The last week looks short."), t("It has {n} rows, where a usual week has about {a}. It may not be complete yet.", { n: n(f.count), a: n(Math.round(f.a)) })];
    case "code":
      return [t("{n} values in {column} are exactly {value}.", { n: n(f.count), column: f.column, value: f.values.join(", ") }),
        t("That's far from every other value ({a} to {b}), so it looks like a code for “no value”. It's left out of the numbers below.", { a: number(f.a), b: number(f.b) })];
    case "empty":
      return [t("{column} is empty in {n} rows ({pct}).", { column: f.column, n: n(f.count), pct: percent(Number(f.count) / Math.max(1, Number(f.total))) }), t("Check whether it's missing on purpose.")];
    case "variants":
      return [t("{column} writes {count} values {total} ways.", { column: f.column, count: n(f.count), total: n(f.total) }), t("For example {examples}. Upper and lower case count as different values.", { examples: f.values.map((v) => `“${v}”`).join(", ") })];
    case "same":
      return [t("{column} is {value} in every row,", { column: f.column, value: f.values[0] ?? "" }), t("so it can't tell rows apart.")];
    case "no_day":
      return [t("No rows on {day}.", { day: weekdayLong(Number(f.count)) }), t("Not once, so it looks like a day off.")];
    case "future":
      return [f.count === 1n ? t("1 row is dated in the future.") : t("{n} rows are dated in the future.", { n: n(f.count) }), t("Check the dates in {column}.", { column: f.column })];
    case "ok":
      return [t("Nothing odd came up."), t("No repeated rows, no gaps and no values that look out of place.")];
  }
  return [f.code, ""];
}

// Bars draws counts as bars, with labels under some of them.
function Bars({ values, labels, fadeLast, color = brand, w = 640, h = 140, label }: { values: number[]; labels?: [number, string][]; fadeLast?: boolean; color?: string; w?: number; h?: number; label: string }) {
  const top = Math.max(1, ...values) * 1.08;
  const bw = w / Math.max(1, values.length);
  const y = (v: number) => h - (v / top) * h;
  return (
    <svg viewBox={`0 -14 ${w} ${h + 34}`} className="w-full" role="img" aria-label={label}>
      <line x1={0} x2={w} y1={y(top / 1.08)} y2={y(top / 1.08)} stroke="var(--mantine-color-default-border)" />
      <text x={0} y={y(top / 1.08) - 4} fontSize="11" fill="var(--mantine-color-dimmed)">{short(top / 1.08)}</text>
      {values.map((v, i) => (
        <rect key={i} x={i * bw + bw * 0.12} y={y(v)} width={Math.max(1, bw * 0.76)} height={h - y(v)} rx={Math.min(3, bw / 4)} fill={color} opacity={fadeLast && i === values.length - 1 ? 0.35 : 0.85}>
          <title>{n(v)}</title>
        </rect>
      ))}
      {(labels ?? []).map(([i, s]) => {
        // The first label starts at its bar and the last ends at it, so
        // neither runs off the picture.
        const end = i >= values.length - 1 && i > 0;
        return <text key={i} x={end ? w : i * bw + (i === 0 ? 0 : bw / 2)} y={h + 16} fontSize="11" textAnchor={end ? "end" : i === 0 ? "start" : "middle"} fill="var(--mantine-color-dimmed)">{s}</text>;
      })}
    </svg>
  );
}

// Share is one labelled bar of a list, with its figure on the right.
function Share({ label, value, of, figure, color = brand }: { label: string; value: number; of: number; figure: string; color?: string }) {
  return (
    <>
      <Text size="sm" truncate title={label}>{label}</Text>
      <div className="h-2 overflow-hidden rounded-full bg-[var(--mantine-color-default-hover)]">
        <span className="block h-full rounded-full" style={{ width: `${of > 0 ? Math.max(1, (value / of) * 100) : 0}%`, background: color }} />
      </div>
      <Text size="sm" c="dimmed" ta="right" className="tabular-nums">{figure}</Text>
    </>
  );
}

function Shares({ children }: { children: ReactNode }) {
  return <div className="grid grid-cols-[minmax(0,9rem)_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1.5">{children}</div>;
}

function Panel({ title, say, children }: { title: string; say?: ReactNode; children: ReactNode }) {
  return (
    <Paper withBorder radius="md" p="md">
      <Text fw={650} size="sm" mb={6}>{title}</Text>
      {children}
      {say && <Text size="sm" c="dimmed" mt={8}>{say}</Text>}
    </Paper>
  );
}

function OverTime({ p, tp }: { p: Profile; tp: TimeProfile }) {
  const narrow = useMediaQuery("(max-width: 36em)");
  const buckets = tp.buckets.map(Number);
  const start = new Date(tp.bucketStart + "T00:00:00");
  const labels: [number, string][] = [];
  let last = -1;
  buckets.forEach((_, i) => {
    const d = new Date(start.getTime() + i * tp.bucketDays * 864e5);
    const m = d.getFullYear() * 12 + d.getMonth();
    const every = narrow ? 3 : buckets.length > 80 ? 2 : 1;
    const room = labels.length === 0 || i - labels[labels.length - 1]![0] >= (narrow ? 6 : 3);
    if (m !== last && d.getMonth() % every === 0 && room) labels.push([i, d.toLocaleDateString(locale, { month: "short", ...(d.getMonth() === 0 || labels.length === 0 ? { year: "numeric" } : {}) })]);
    last = m;
  });
  const days = weekdays();
  const history = p.shape === DataShape.HISTORY;
  const busiest = tp.busiest.slice(0, 6);
  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={3} fz="lg">{t("Over time")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{tp.bucketDays === 30 ? t("Each bar is 30 days of {when}.", { when: p.when }) : t("Each bar is one week of {when}.", { when: p.when })}{tp.lastPartial ? ` ${t("The pale bar isn't a full one.")}` : ""}</Text>
      <Paper withBorder radius="md" p="md">
        <Bars values={buckets} labels={labels} fadeLast={tp.lastPartial} w={narrow ? 340 : 900} h={narrow ? 120 : 160} label={t("Rows over time")} />
      </Paper>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md" mt="md">
        <Panel title={t("Day of the week")}>
          <Bars values={tp.weekdays.map(Number)} labels={days.map((d, i) => [i, d])} w={420} h={100} label={t("Rows by day of the week")} />
        </Panel>
        {tp.hours.length === 24 ? (
          <Panel title={t("Hour of the day")}>
            <Bars values={tp.hours.map(Number)} labels={[[0, "0:00"], [6, "6:00"], [12, "12:00"], [18, "18:00"]]} w={420} h={100} label={t("Rows by hour of the day")} />
          </Panel>
        ) : history && busiest.length > 0 ? (
          <Panel title={t("Most rows")} say={t("The {who} with the most rows.", { who: p.who })}>
            <Shares>{busiest.map((b) => <Share key={b.id} label={b.id} value={Number(b.rows)} of={Number(busiest[0]!.rows)} figure={n(b.rows)} />)}</Shares>
          </Panel>
        ) : null}
        {history && tp.hours.length === 24 && busiest.length > 0 && (
          <Panel title={t("Most rows")} say={t("The {who} with the most rows.", { who: p.who })}>
            <Shares>{busiest.map((b) => <Share key={b.id} label={b.id} value={Number(b.rows)} of={Number(busiest[0]!.rows)} figure={n(b.rows)} />)}</Shares>
          </Panel>
        )}
        {history && tp.quiet.length > 0 && (
          <Panel title={t("Gone quiet")} say={t("Last row, longest ago first. Each has gone more than twice its usual gap without one.")}>
            <Shares>{tp.quiet.slice(0, 6).map((b) => <Share key={b.id} label={b.id} value={1} of={1} figure={day(b.last)} color={warm} />)}</Shares>
          </Panel>
        )}
      </SimpleGrid>
    </Card>
  );
}

function linkLabel(l: AnswerLink, g: AnswerLink["groups"][number]) {
  return l.range ? `${short(g.from)} – ${short(g.to)}` : g.label;
}

function WithAnswer({ p }: { p: Profile }) {
  const a = p.answer!;
  const links = a.links.slice(0, 4);
  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={3} fz="lg">{t("What goes with {answer}", { answer: a.column })}</Title>
      <Text size="sm" c="dimmed" mb="sm">{a.number
        ? t("Each column on its own against the average {answer}, strongest first.", { answer: a.column })
        : t("Each column on its own against how often {answer} is {focus}, strongest first.", { answer: a.column, focus: a.focus })}</Text>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        {links.map((l) => {
          const top = Math.max(...l.groups.map((g) => g.value), 1e-9);
          const hi = l.groups.reduce((x, g) => (g.value > x.value ? g : x));
          const lo = l.groups.reduce((x, g) => (g.value < x.value ? g : x));
          const fig = (v: number) => (a.number ? number(v) : `${percent(v)} ${a.focus}`);
          return (
            <Panel key={l.column} title={l.range ? t("{column}, in five groups of about the same size", { column: l.column }) : l.column}
              say={t("From {high} for {top} to {low} for {bottom}.", { high: fig(hi.value), top: linkLabel(l, hi), low: fig(lo.value), bottom: linkLabel(l, lo) })}>
              <Shares>{l.groups.map((g, i) => <Share key={i} label={linkLabel(l, g)} value={g.value} of={top} figure={fig(g.value)} />)}</Shares>
            </Panel>
          );
        })}
      </SimpleGrid>
    </Card>
  );
}

function Columns({ p }: { p: Profile }) {
  const [open, setOpen] = useState<ColumnProfile>();
  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={3} fz="lg">{t("Column by column")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{t("How mimir reads each column, and what's in it. Pick one for more.")}</Text>
      <SimpleGrid cols={{ base: 1, sm: 2, lg: 3 }} spacing="sm">
        {p.columns.map((c) => (
          <UnstyledButton key={c.name} onClick={() => setOpen(c)} className="rounded-lg border border-[var(--mantine-color-default-border)] p-3 text-left hover:bg-[var(--mantine-color-default-hover)]">
            <ColumnHead c={c} />
            <Facts c={c} rows={p.read} />
            <div className="mt-2"><Small c={c} /></div>
          </UnstyledButton>
        ))}
      </SimpleGrid>
      <Drawer opened={!!open} onClose={() => setOpen(undefined)} position="right" size="md" title={open && <ColumnHead c={open} />}>
        {open && <ColumnDetail c={open} rows={p.read} />}
      </Drawer>
    </Card>
  );
}

function ColumnHead({ c }: { c: ColumnProfile }) {
  const k = kindLabel[c.kind];
  return (
    <Group gap={6} wrap="nowrap">
      <Text ff="monospace" size="sm" fw={600} truncate>{c.name}</Text>
      {k && <Badge size="xs" variant="light" color={k.color}>{k.label}</Badge>}
      {c.role && <Badge size="xs" variant="light" color="teal">{roleLabel[c.role] ?? c.role}</Badge>}
    </Group>
  );
}

function Facts({ c, rows }: { c: ColumnProfile; rows: bigint }) {
  const filled = rows > 0n ? Number(c.filled) / Number(rows) : 0;
  const distinct = c.kind === "id" ? t("different in every row") : c.distinctMore ? t("over {n} different", { n: n(c.distinct) }) : t("{n} different", { n: n(c.distinct) });
  return (
    <Group gap="md" mt={4}>
      <Text size="xs" c={filled < 0.95 ? "orange.8" : "dimmed"}>{t("{pct} filled", { pct: percent(filled) })}</Text>
      <Text size="xs" c="dimmed">{c.kind === "number" ? `${number(c.min)} – ${number(c.max)}` : c.kind === "date" ? `${day(c.first)} – ${day(c.last)}` : distinct}</Text>
    </Group>
  );
}

// Small is a column's little picture: a spread for numbers, the most
// common values for categories, a sentence for the rest.
function Small({ c }: { c: ColumnProfile }) {
  if (c.kind === "number" && c.bins.length > 0) {
    return <Bars values={c.bins.map(Number)} labels={[[0, short(c.binsFrom)], [19, short(c.binsTo) + (c.binsClipped ? "+" : "")]]} w={300} h={50} label={t("How the values spread")} />;
  }
  if ((c.kind === "category" || c.kind === "yesno" || c.kind === "same") && c.top.length > 0) {
    const top = c.top.slice(0, 3);
    return <Shares>{top.map((v) => <Share key={v.value} label={v.value} value={Number(v.count)} of={Number(top[0]!.count)} figure={n(v.count)} />)}</Shares>;
  }
  if (c.kind === "text") return <Text size="xs" c="dimmed">{t("About {n} words each.", { n: c.words })}</Text>;
  if (c.kind === "id") return <Text size="xs" c="dimmed">{t("An ID, so models don't learn from it.")}</Text>;
  if (c.kind === "date") return <Text size="xs" c="dimmed">{c.hasTime ? t("Dates with times of day.") : t("Dates.")}</Text>;
  return null;
}

function ColumnDetail({ c, rows }: { c: ColumnProfile; rows: bigint }) {
  const stats: [string, string][] = c.kind === "number"
    ? [[t("Smallest"), number(c.min)], [t("Middle"), number(c.median)], [t("Largest"), number(c.max)], [t("Average"), number(c.mean)], [t("95 in 100 are under"), number(c.p95)], [t("Different values"), c.distinctMore ? `${n(c.distinct)}+` : n(c.distinct)]]
    : [[t("Filled"), `${n(c.filled)} / ${n(rows)}`], [t("Different values"), c.distinctMore ? `${n(c.distinct)}+` : n(c.distinct)], ...(c.kind === "date" ? [[t("First"), day(c.first)], [t("Last"), day(c.last)]] as [string, string][] : [])];
  return (
    <Stack gap="md">
      <SimpleGrid cols={3} spacing="xs">
        {stats.map(([k, v]) => (
          <Paper key={k} withBorder radius="md" px="sm" py={6}>
            <Text fw={650} size="sm" className="tabular-nums">{v}</Text>
            <Text size="xs" c="dimmed">{k}</Text>
          </Paper>
        ))}
      </SimpleGrid>
      {c.kind === "number" && c.bins.length > 0 && (
        <Panel title={t("How the values spread")} say={c.binsClipped ? t("The last bar also holds the few values above {n}.", { n: number(c.binsTo) }) : undefined}>
          <Bars values={c.bins.map(Number)} labels={[[0, short(c.binsFrom)], [9.5, short((c.binsFrom + c.binsTo) / 2)], [19, short(c.binsTo)]]} w={380} h={110} label={t("How the values spread")} />
        </Panel>
      )}
      {c.kind !== "id" && c.top.length > 0 && (
        <Panel title={t("Most common values")}>
          <Shares>{c.top.map((v) => <Share key={v.value} label={v.value} value={Number(v.count)} of={Number(c.top[0]!.count)} figure={n(v.count)} />)}</Shares>
        </Panel>
      )}
      {c.kind === "text" && <Text size="sm" c="dimmed">{t("About {n} words each.", { n: c.words })}</Text>}
    </Stack>
  );
}

// ProfileTabs lets a page switch between a dataset's rows and its profile.
export function ProfileTabs({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  return <SegmentedControl size="sm" radius="md" value={value} onChange={onChange} data={[{ value: "rows", label: t("Rows") }, { value: "profile", label: t("Profile") }]} />;
}
