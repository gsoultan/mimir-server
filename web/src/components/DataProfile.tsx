import { Alert, Badge, Button, Card, Drawer, Group, Loader, Paper, SegmentedControl, SimpleGrid, Stack, Text, Title, UnstyledButton } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconAlertCircle, IconChevronRight } from "@tabler/icons-react";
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
    return <Card padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Looking through every row…")}</Text></Group></Card>;
  }
  return <ProfileView p={q.data.profile} />;
}

// ProfileView shows a profile worked out already, such as one of a table
// that isn't saved yet; intro replaces the line saying how mimir read it.
export function ProfileView({ p, intro }: { p?: Profile; intro?: ReactNode }) {
  if (!p || p.rows === 0n) return <Card padding="lg"><Text size="sm" c="dimmed">{t("It has no rows to describe.")}</Text></Card>;
  return (
    <Stack gap="md">
      {intro ?? <Text size="sm" c="dimmed">{readAs(p)}</Text>}
      {p.sample && sampled(p.sample) && <SampleCard s={p.sample} />}
      <Facts p={p} />
      <Findings p={p} />
      {p.shape === DataShape.HISTORY && p.time && p.time.gapDays > 0 && <Rhythm p={p} tp={p.time} />}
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

// Fact is one of the figures along the top.
function Fact({ value, label, hint }: { value: ReactNode; label: ReactNode; hint?: ReactNode }) {
  return (
    <div className="min-w-0">
      <Text ff="var(--font-display)" fz={26} fw={700} lh={1.15} style={{ letterSpacing: "-0.02em" }}>{value}</Text>
      <Text size="sm" c="dimmed">{label}</Text>
      {hint && <Text size="xs" c="var(--mimir-faint)" mt={2}>{hint}</Text>}
    </div>
  );
}

function Facts({ p }: { p: Profile }) {
  const tp = p.time;
  const s = p.sample;
  const tiles: ReactNode[] = [
    s && sampled(s)
      ? <Fact key="rows" value={short(Number(s.seen))} label={t("rows in the query")} hint={t("{n} picked", { n: n(s.kept) })} />
      : <Fact key="rows" value={n(p.rows)} label={p.rows === 1n ? t("row") : t("rows")} hint={count(p.columns.length, "column")} />,
  ];
  if (p.shape === DataShape.HISTORY && tp) {
    tiles.push(<Fact key="things" value={n(tp.things)} label={t("different {who}", { who: p.who })} />);
  }
  if (tp) tiles.push(<Fact key="span" value={span(tp.days)} label={t("of history")} hint={`${day(tp.from)} – ${day(tp.to)}`} />);
  tiles.push(<Fact key="filled" value={percent(p.filled)} label={t("of cells filled")} />);
  if (p.shape !== DataShape.HISTORY) tiles.push(<Fact key="dups" value={n(p.duplicates)} label={p.duplicates === 1n ? t("repeated row") : t("repeated rows")} hint={t("exact copies")} />);
  const a = p.answer;
  if (a && !a.number && a.focus) {
    const total = a.values.reduce((s, v) => s + Number(v.count), 0);
    const focus = a.values.find((v) => v.value === a.focus);
    if (focus && total > 0) tiles.push(<Fact key="answer" value={`${percent(Number(focus.count) / total)} ${a.focus}`} label={t("in {column}", { column: a.column })} />);
  }
  const shown = tiles.slice(0, 4);
  return <Card padding="lg"><SimpleGrid cols={{ base: 2, md: shown.length }} spacing="lg">{shown}</SimpleGrid></Card>;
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
    <Card padding="lg">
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
        // On narrow bars the first label starts at its bar and the last
        // ends at it, so neither runs off the picture.
        const end = bw < 36 && i >= values.length - 1 && i > 0;
        const first = bw < 36 && i === labels![0]![0];
        return <text key={i} x={end ? w : i * bw + (first ? bw * 0.12 : bw / 2)} y={h + 16} fontSize="11" textAnchor={end ? "end" : first ? "start" : "middle"} fill="var(--mantine-color-dimmed)">{s}</text>;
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
    const room = labels.length === 0 || (i - labels[labels.length - 1]![0]) * ((narrow ? 340 : 960) / buckets.length) >= 60;
    if (m !== last && d.getMonth() % every === 0 && room) labels.push([i, d.toLocaleDateString(locale, { month: "short", ...(d.getMonth() === 0 || labels.length === 0 ? { year: "numeric" } : {}) })]);
    last = m;
  });
  const days = weekdays();
  const history = p.shape === DataShape.HISTORY;
  const busiest = tp.busiest.slice(0, 5);
  // The pictures scale to their panel, so each is drawn about as wide as
  // it shows and their text keeps one size.
  const others = (tp.hours.length === 24 ? 1 : 0) + (history && busiest.length > 0 ? 1 : 0);
  const w = narrow ? 300 : [930, 440, 280][others]!;
  const panels = [
    <Panel key="days" title={t("Day of the week")}>
      <Bars values={tp.weekdays.map(Number)} labels={days.map((d, i) => [i, d])} w={w} h={100} label={t("Rows by day of the week")} />
    </Panel>,
  ];
  if (tp.hours.length === 24) {
    panels.push(
      <Panel key="hours" title={t("Hour of the day")}>
        <Bars values={tp.hours.map(Number)} labels={[[0, "0:00"], [6, "6:00"], [12, "12:00"], [18, "18:00"]]} w={w} h={100} label={t("Rows by hour of the day")} />
      </Panel>,
    );
  }
  if (history && busiest.length > 0) {
    panels.push(
      <Panel key="most" title={t("Most rows")} say={t("The {who} with the most rows.", { who: p.who })}>
        <Shares>{busiest.map((b) => <Share key={b.id} label={b.id} value={Number(b.rows)} of={Number(busiest[0]!.rows)} figure={n(b.rows)} />)}</Shares>
      </Panel>,
    );
  }
  return (
    <Card padding="lg">
      <Title order={3} fz="lg">{t("Over time")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{tp.bucketDays === 30 ? t("Each bar is 30 days of {when}.", { when: p.when }) : t("Each bar is one week of {when}.", { when: p.when })}{tp.lastPartial ? ` ${t("The pale bar isn't a full one.")}` : ""}</Text>
      <Bars values={buckets} labels={labels} fadeLast={tp.lastPartial} w={narrow ? 340 : 960} h={120} label={t("Rows over time")} />
      <SimpleGrid cols={{ base: 1, md: panels.length }} spacing="md" mt="md">{panels}</SimpleGrid>
    </Card>
  );
}

// Rhythm says how often each thing of a history comes back, and which
// have gone quiet: past twice their own usual gap without a row.
function Rhythm({ p, tp }: { p: Profile; tp: TimeProfile }) {
  const quiet = tp.quiet.slice(0, 5);
  const more = Number(tp.quietCount) - quiet.length;
  const band = tp.gapHigh > tp.gapLow;
  // Nothing counts as quiet within a week, so with quick rows the line at
  // twice the usual time would mark nothing.
  const line = tp.gapDays * 2 >= 7;
  const top = Math.max(tp.gapHigh, tp.gapDays * 2) * 1.15;
  const at = (v: number) => `${Math.min(100, (v / top) * 100)}%`;
  return (
    <Card padding="lg">
      <Title order={3} fz="lg">{t("How often each {who} comes back", { who: p.who })}</Title>
      <Text size="sm" c="dimmed" mb="sm">{t("The time between two rows of the same {who}, by {when}.", { who: p.who, when: p.when })}</Text>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        <Paper withBorder radius="md" p="md">
          <Text size="sm" c="dimmed">{t("Usually every")}</Text>
          <Text ff="var(--font-display)" fz={30} fw={700} lh={1.15} style={{ letterSpacing: "-0.02em" }}>{gap(tp.gapDays)}</Text>
          <div className="relative mt-6 h-2 rounded-full bg-[var(--mantine-color-default-border)]" aria-hidden="true">
            {band && <span className="absolute inset-y-0 rounded-full bg-[var(--mantine-color-teal-3)]" style={{ left: at(tp.gapLow), width: `calc(${at(tp.gapHigh)} - ${at(tp.gapLow)})` }} />}
            <span className="absolute top-1/2 size-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-[var(--mantine-color-body)]" style={{ left: at(tp.gapDays), background: brand }} />
            {line && <span className="absolute top-1/2 h-4 w-0.5 -translate-x-1/2 -translate-y-1/2 rounded" style={{ left: at(tp.gapDays * 2), background: warm }} />}
          </div>
          <div className="relative mt-2 mb-3 h-4" aria-hidden="true">
            <Text size="xs" c="dimmed" className="absolute -translate-x-1/2 whitespace-nowrap" style={{ left: at(tp.gapDays) }}>{gap(tp.gapDays)}</Text>
            {line && <Text size="xs" c="dimmed" className="absolute -translate-x-1/2 whitespace-nowrap" style={{ left: at(tp.gapDays * 2) }}>{gap(tp.gapDays * 2)}</Text>}
          </div>
          <Text size="sm" c="dimmed">
            {band
              ? t("Half of the {who} usually come back every {low} to {high}.", { who: p.who, low: gap(tp.gapLow), high: gap(tp.gapHigh) })
              : t("Most {who} come back at about the same pace.", { who: p.who })}
            {" "}{line
              ? t("Past the orange line, twice the usual time, a typical {who} counts as gone quiet.", { who: p.who })
              : t("A {who} counts as gone quiet after a week without a row, or twice its usual time if that is longer.", { who: p.who })}
          </Text>
        </Paper>
        <Paper withBorder radius="md" p="md">
          <Group justify="space-between" mb={6}>
            <Text fw={650} size="sm">{t("Gone quiet")}</Text>
            {tp.quietCount > 0n && <Badge variant="light" color="orange" radius="xl">{n(tp.quietCount)}</Badge>}
          </Group>
          {quiet.length === 0
            ? <Text size="sm" c="dimmed">{t("None. Every {who} still has rows about as often as usual.", { who: p.who })}</Text>
            : (
              <Stack gap={0}>
                {quiet.map((b) => (
                  <Group key={b.id} justify="space-between" wrap="nowrap" py={6} className="border-b border-[var(--mantine-color-default-border)] last:border-b-0">
                    <Text size="sm" truncate title={b.id}>{b.id}</Text>
                    <Text size="sm" c="dimmed" className="shrink-0 tabular-nums">{t("last on {date}", { date: day(b.last) })}</Text>
                  </Group>
                ))}
              </Stack>
            )}
          {quiet.length > 0 && (
            <Text size="sm" c="dimmed" mt={8}>
              {more > 0 ? t("Longest ago first, and {n} more.", { n: n(more) }) : t("Longest ago first.")}
              {" "}{t("Each has gone more than twice its own usual time, and at least a week, without a row.")}
            </Text>
          )}
        </Paper>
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
    <Card padding="lg">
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

// manyColumns is how many columns show before "Show all".
const manyColumns = 12;

function Columns({ p }: { p: Profile }) {
  const [open, setOpen] = useState<ColumnProfile>();
  const [all, setAll] = useState(false);
  const shown = all ? p.columns : p.columns.slice(0, manyColumns);
  return (
    <Card padding="lg">
      <Title order={3} fz="lg">{t("Column by column")}</Title>
      <Text size="sm" c="dimmed" mb="xs">{t("How mimir reads each column, and what's in it. Pick one for more.")}</Text>
      <div className="row-list">
        {shown.map((c) => (
          <UnstyledButton key={c.name} onClick={() => setOpen(c)} className="grid w-full grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-1 py-3 text-left hover:bg-[var(--mantine-color-default-hover)] md:grid-cols-[minmax(0,16rem)_minmax(0,1fr)_9rem_auto]">
            <ColumnHead c={c} />
            <div className="order-last col-span-2 min-w-0 md:order-none md:col-span-1">
              <Text size="sm" c="dimmed" truncate>{sums(c)}</Text>
              <Missing c={c} rows={p.read} />
            </div>
            <div className="hidden md:block" aria-hidden="true"><Small c={c} /></div>
            <IconChevronRight size={16} color="var(--mimir-faint)" aria-hidden="true" />
          </UnstyledButton>
        ))}
      </div>
      {p.columns.length > manyColumns && !all && (
        <Button variant="subtle" size="sm" mt="xs" onClick={() => setAll(true)}>{t("Show all {n} columns", { n: p.columns.length })}</Button>
      )}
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

// few says whether a column has so few values that top holds them all.
const few = (c: ColumnProfile) => !c.distinctMore && Number(c.distinct) <= c.top.length;

// sums puts what is in a column into one line.
function sums(c: ColumnProfile) {
  const share = (v: ColumnProfile["top"][number]) => percent(Number(v.count) / Math.max(1, Number(c.filled)));
  switch (c.kind) {
    case "number":
      return t("{min} to {max}, half are under {median}", { min: number(c.min), max: number(c.max), median: number(c.median) });
    case "date":
      return `${day(c.first)} – ${day(c.last)}`;
    case "text":
      return t("About {n} words each.", { n: c.words });
    case "id":
      return t("An ID, so models don't learn from it.");
    case "same":
      return c.top[0]?.value ?? "";
  }
  if (few(c)) return c.top.slice(0, 4).map((v) => `${v.value} ${share(v)}`).join(", ") + (c.top.length > 4 ? "…" : "");
  return c.distinctMore ? t("over {n} different", { n: n(c.distinct) }) : t("{n} different", { n: n(c.distinct) });
}

// Missing says how much of a column is empty, and nothing when none is.
function Missing({ c, rows }: { c: ColumnProfile; rows: bigint }) {
  const empty = Number(rows) - Number(c.filled);
  if (empty <= 0) return null;
  return <Text size="xs" c="orange.8">{t("empty in {n} rows", { n: n(empty) })}</Text>;
}

// Small is a column's little picture: a spread for numbers, and how the
// rows split for a few categories.
function Small({ c }: { c: ColumnProfile }) {
  if (c.kind === "number" && c.bins.length > 0) {
    const bins = c.bins.map(Number);
    const top = Math.max(1, ...bins);
    return <div className="flex h-7 items-end gap-px">{bins.map((b, i) => <span key={i} className="flex-1 rounded-t-[1px]" style={{ height: `${b > 0 ? Math.max(6, (b / top) * 100) : 0}%`, background: brand, opacity: 0.85 }} />)}</div>;
  }
  if ((c.kind === "category" || c.kind === "yesno") && few(c)) {
    return <div className="flex h-2 gap-0.5 overflow-hidden rounded-full">{c.top.map((v, i) => <span key={v.value} style={{ flexGrow: Number(v.count), flexBasis: 0, background: brand, opacity: Math.max(0.2, 0.9 - i * 0.25) }} />)}</div>;
  }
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
