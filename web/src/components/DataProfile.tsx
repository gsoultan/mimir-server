import { Alert, Badge, Button, Card, Drawer, Group, Loader, Menu, Paper, SegmentedControl, SimpleGrid, Stack, Text, Title, UnstyledButton } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconAlertCircle, IconArrowBackUp, IconChevronDown, IconChevronRight, IconListSearch, IconWand } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";

import { message } from "../api/client";
import { DataShape, type AnswerLink, type ColumnProfile, type DataProfile as Profile, type ProfileFinding, type TextProfile, type TimeProfile } from "../api/gen/mimir/v1/profile_pb";
import type { DatasetFix, RowMatch } from "../api/gen/mimir/v1/training_pb";
import { profileDataset } from "../api/queries";
import { locale, t } from "../i18n";
import { uuid } from "../lib/csv";
import { percent } from "../lib/format";
import { number, short, span as spanOf } from "../lib/report";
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
// and each column. Of a text dataset it has the numbers and what's worth a look.
export function DataProfile({ datasetId, tools }: { datasetId: string; tools?: FixTools }) {
  const q = useQuery(profileDataset(datasetId));
  if (q.error) return <Alert color="red" icon={<IconAlertCircle />}>{message(q.error)}</Alert>;
  if (!q.data) {
    return <Card padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Looking through every row…")}</Text></Group></Card>;
  }
  return <ProfileView p={q.data.profile} tools={tools} />;
}

// NewFix is a fix to add to a dataset's list.
export type NewFix = Pick<DatasetFix, "kind" | "column" | "values">;

// FixTools let a saved dataset's profile fix what it finds and show the
// rows behind it.
export type FixTools = {
  // fixes are the dataset's fixes now, in order.
  fixes: DatasetFix[];
  // answer is the answer column, which can't be left out.
  answer: string;
  busy: boolean;
  onFix: (fixes: NewFix[]) => void;
  onShow: (match: Pick<RowMatch, "finding" | "column" | "values">, title: string) => void;
};

// ProfileView shows a profile worked out already, such as one of a table
// that isn't saved yet; intro replaces the line saying how mimir read it.
export function ProfileView({ p, intro, tools }: { p?: Profile; intro?: ReactNode; tools?: FixTools }) {
  if (!p || p.rows === 0n) return <Card padding="lg"><Text size="sm" c="dimmed">{t("It has no rows to describe.")}</Text></Card>;
  if (p.text) {
    return (
      <Stack gap="md">
        {tools && tools.fixes.length > 0 && <Fixes tools={tools} p={p} />}
        <TextFacts p={p} tx={p.text} />
        <Findings p={p} tools={tools} />
      </Stack>
    );
  }
  return (
    <Stack gap="md">
      {intro ?? <Text size="sm" c="dimmed">{readAs(p)}</Text>}
      {p.sample && sampled(p.sample) && <SampleCard s={p.sample} />}
      {tools && tools.fixes.length > 0 && <Fixes tools={tools} p={p} />}
      <Facts p={p} />
      <Findings p={p} tools={tools} />
      {p.shape === DataShape.HISTORY && p.time && p.time.gapDays > 0 && <Cycle p={p} tp={p.time} />}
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

// TextFacts are the figures of a text dataset.
function TextFacts({ p, tx }: { p: Profile; tx: TextProfile }) {
  const one = p.rows === 1n;
  const what = tx.plain ? (one ? t("paragraph") : t("paragraphs"))
    : tx.chats === p.rows ? (one ? t("chat") : t("chats"))
    : tx.prompts === p.rows ? (one ? t("question with its answer") : t("questions with an answer"))
    : one ? t("example") : t("examples");
  const passages = tx.passages === p.rows;
  return (
    <Card padding="lg">
      <SimpleGrid cols={{ base: 2, md: 4 }} spacing="lg">
        <Fact value={n(p.rows)} label={what} />
        <Fact value={short(Number(tx.words))} label={t("words in all")} />
        <Fact value={n(tx.usualWords)} label={tx.plain ? t("words in a usual paragraph") : passages ? t("words in a usual one") : t("words in a usual answer")} />
        <Fact value={n(tx.longestWords)} label={t("words in the longest")} />
      </SimpleGrid>
    </Card>
  );
}

const marks = {
  ok: { sign: "✓", cls: "bg-[var(--mantine-color-teal-light)] text-[var(--mantine-color-teal-8)]" },
  warn: { sign: "!", cls: "bg-[var(--mantine-color-orange-light)] text-[var(--mantine-color-orange-9)]" },
  bad: { sign: "×", cls: "bg-[var(--mantine-color-red-light)] text-[var(--mantine-color-red-9)]" },
  info: { sign: "i", cls: "bg-[var(--mantine-color-blue-light)] text-[var(--mantine-color-blue-9)]" },
};

function Findings({ p, tools }: { p: Profile; tools?: FixTools }) {
  const odd = p.findings.filter((f) => f.level === "warn" || f.level === "bad");
  const looks = odd.length;
  // Each thing wrong with a text has one fix, so all of them can be made at once.
  const fixes = tools && p.text ? odd.flatMap((f) => openFixes(f, tools)).map((o) => o.fix) : [];
  return (
    <Card padding="lg">
      <Group justify="space-between" mb="sm">
        <Group gap="xs">
          <Title order={3} fz="lg">{t("Worth a look")}</Title>
          {looks > 0
            ? <Badge variant="light" color="orange" radius="xl">{looks === 1 ? t("1 to look at") : t("{n} to look at", { n: looks })}</Badge>
            : <Badge variant="light" color="teal" radius="xl">{t("Nothing odd")}</Badge>}
        </Group>
        {fixes.length > 1 && <Button size="compact-sm" leftSection={<IconWand size={15} />} loading={tools!.busy} onClick={() => tools!.onFix([...tools!.fixes, ...fixes])}>{t("Fix them all")}</Button>}
      </Group>
      <Stack gap="sm">
        {p.findings.map((f, i) => {
          const m = marks[f.level as keyof typeof marks] ?? marks.info;
          const [title, body] = says(f, p);
          return (
            <Group key={i} wrap="nowrap" align="flex-start" gap="sm">
              <span aria-hidden="true" className={`flex size-6 shrink-0 items-center justify-center rounded-full text-sm font-extrabold ${m.cls}`}>{m.sign}</span>
              <div className="min-w-0 flex-1">
                <Text size="sm"><b>{title}</b> <Text span c="dimmed" size="sm">{body}</Text></Text>
                {tools && <FindingActions f={f} title={title} tools={tools} />}
              </div>
            </Group>
          );
        })}
      </Stack>
    </Card>
  );
}

// shows are the findings whose rows can be shown, and ofText those of a text
// dataset, which have no column.
const ofText = new Set(["private", "clashes", "repeats", "blank", "cut", "own"]);
const shows = new Set(["duplicates", "empty", "code", "variants", "future", ...ofText]);

// textFix says what the button that fixes a finding in a text does.
const textFix = {
  private: t("Hide them"),
  clashes: t("Keep one answer each"),
  repeats: t("Keep one of each"),
  blank: t("Leave them out"),
  cut: t("Leave them out"),
  own: t("Hide them too"),
};

// fixesFor are the fixes that deal with a finding, with what their
// button says; the first is the one to suggest.
function fixesFor(f: ProfileFinding, answer: string): { fix: NewFix; label: string }[] {
  const drop = { fix: { kind: "drop", column: f.column, values: [] }, label: t("Leave {column} out", { column: f.column }) };
  switch (f.code) {
    case "variants":
      return [{ fix: { kind: "spellings", column: f.column, values: [] }, label: t("Read them as one") }];
    case "code":
      return [{ fix: { kind: "code", column: f.column, values: f.values }, label: t("Read them as empty") }];
    case "duplicates":
      return [{ fix: { kind: "duplicates", column: "", values: [] }, label: t("Leave the copies out") }];
    case "empty":
      return [{ fix: { kind: "fill", column: f.column, values: [] }, label: t("Fill in the usual value") }, ...(f.column === answer ? [] : [drop])];
    case "gives_away":
    case "same":
      return f.column === answer ? [] : [drop];
    case "private":
    case "clashes":
    case "repeats":
    case "blank":
    case "cut":
    case "own":
      return [{ fix: { kind: f.code, column: "", values: [] }, label: textFix[f.code] }];
  }
  return [];
}

// openFixes are those that aren't made yet.
const openFixes = (f: ProfileFinding, tools: FixTools) =>
  fixesFor(f, tools.answer).filter((o) => !tools.fixes.some((x) => x.kind === o.fix.kind && x.column === o.fix.column));

function FindingActions({ f, title, tools }: { f: ProfileFinding; title: string; tools: FixTools }) {
  const options = openFixes(f, tools);
  const show = shows.has(f.code) && (f.code === "duplicates" || ofText.has(f.code) || f.column !== "");
  if (!show && options.length === 0) return null;
  const add = (fix: NewFix) => tools.onFix([...tools.fixes, fix]);
  return (
    <Group gap={6} mt={6}>
      {options.length === 1 && (
        <Button size="compact-xs" variant="light" leftSection={<IconWand size={13} />} loading={tools.busy} onClick={() => add(options[0]!.fix)}>{options[0]!.label}</Button>
      )}
      {options.length > 1 && (
        <Menu position="bottom-start" withinPortal>
          <Menu.Target>
            <Button size="compact-xs" variant="light" leftSection={<IconWand size={13} />} rightSection={<IconChevronDown size={13} />} loading={tools.busy}>{t("Fix it")}</Button>
          </Menu.Target>
          <Menu.Dropdown>
            {options.map((o) => <Menu.Item key={o.fix.kind} onClick={() => add(o.fix)}>{o.label}</Menu.Item>)}
          </Menu.Dropdown>
        </Menu>
      )}
      {show && (
        <Button size="compact-xs" variant="subtle" color="gray" leftSection={<IconListSearch size={13} />} onClick={() => tools.onShow({ finding: f.code, column: f.code === "duplicates" ? "" : f.column, values: f.code === "code" ? f.values : [] }, title)}>
          {ofText.has(f.code) ? t("Show them") : t("Show the rows")}
        </Button>
      )}
    </Group>
  );
}

// some names the first few things of a list.
const some = (values: string[]) => values.length > 3 ? t("{names} and {n} more", { names: values.slice(0, 3).join(", "), n: n(values.length - 3) }) : values.join(", ");

// fixSays puts a fix that was made into a title and what it changed.
function fixSays(f: DatasetFix, all: DatasetFix[], p: Profile): [string, string] {
  const c = Number(f.changed);
  const leftOut = t("{n} left out.", { n: pieces(p, c) }), changed = t("{n} changed.", { n: pieces(p, c) });
  switch (f.kind) {
    case "spellings":
      return [t("{column}: each value is written one way.", { column: f.column }), c === 1 ? t("1 cell changed.") : t("{n} cells changed.", { n: n(c) })];
    case "code":
      return [t("{column}: {values} reads as empty.", { column: f.column, values: f.values.join(", ") }), c === 1 ? t("1 cell changed.") : t("{n} cells changed.", { n: n(c) })];
    case "duplicates":
      return [t("Exact copies of a row are left out."), c === 1 ? t("1 row left out.") : t("{n} rows left out.", { n: n(c) })];
    case "fill":
      return [t("{column}: empty cells get the usual value.", { column: f.column }), c === 1 ? t("1 cell filled in.") : t("{n} cells filled in.", { n: n(c) })];
    case "drop":
      return [t("{column} is left out.", { column: f.column }), t("Models don't learn from it.")];
    case "private": {
      const stays = f.values.length > 0 && !all.some((o) => o.kind === "own");
      return [t("Private details are hidden."), stays ? `${changed} ${t("What looks like your own stays: {details}.", { details: some(f.values) })}` : changed];
    }
    case "own":
      return [t("Your own details are hidden: {details}.", { details: some(f.values) }), changed];
    case "clashes":
      return [t("Each question has one answer."), leftOut];
    case "repeats":
      return [t("Repeats are left out."), leftOut];
    case "blank":
      return [t("Answers with nothing in them are left out."), leftOut];
    case "cut":
      return [t("Answers that stop halfway are left out."), leftOut];
  }
  return [f.kind, ""];
}

// Fixes lists the fixes made on a dataset's rows, or its text, each with a
// way to take it back.
function Fixes({ tools, p }: { tools: FixTools; p: Profile }) {
  return (
    <Card padding="lg">
      <Group justify="space-between" mb={4}>
        <Title order={3} fz="lg">{t("Fixes made")}</Title>
        {tools.fixes.length > 1 && <Button size="compact-xs" variant="subtle" color="gray" loading={tools.busy} onClick={() => tools.onFix([])}>{t("Take them all back")}</Button>}
      </Group>
      <Text size="sm" c="dimmed" mb="sm">{p.text ? t("Models learn from it with these fixes. It is also kept as it came, so you can take a fix back.") : t("mimir makes these again each time the rows are read anew, so refreshed or newer rows come out the same. The rows as they came are kept, so you can take a fix back.")}</Text>
      <Stack gap="xs">
        {tools.fixes.map((f, i) => {
          const [title, body] = fixSays(f, tools.fixes, p);
          return (
            <Group key={`${f.kind}-${f.column}`} wrap="nowrap" align="flex-start" gap="sm">
              <span aria-hidden="true" className={`flex size-6 shrink-0 items-center justify-center rounded-full text-sm font-extrabold ${marks.ok.cls}`}>{marks.ok.sign}</span>
              <Text size="sm" className="min-w-0 flex-1"><b>{title}</b> <Text span c="dimmed" size="sm">{body}</Text></Text>
              <Button size="compact-xs" variant="subtle" color="gray" leftSection={<IconArrowBackUp size={13} />} loading={tools.busy}
                onClick={() => tools.onFix(tools.fixes.filter((_, j) => j !== i))}>{t("Take back")}</Button>
            </Group>
          );
        })}
      </Stack>
    </Card>
  );
}

// pieces says how many examples of a text there are, or paragraphs.
const pieces = (p: Profile, n: number | bigint) => count(n, p.text?.plain ? "paragraph" : "example");

// details names the kinds of private details.
const details: Record<string, string> = { email: t("email addresses"), phone: t("phone numbers"), card: t("card numbers"), id: t("identity numbers") };

const list = (names: string[]) => new Intl.ListFormat(locale, { type: "conjunction" }).format(names);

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
    case "read_thousands":
      return [t("{column} is read as thousands.", { column: f.column }), t("{cell} counts as {value}. If the dot stands before decimals, write a comma there instead and bring the file again.", { cell: f.values[0] ?? "", value: number(Number(f.values[1])) })];
    case "read_decimals":
      return [t("Check how {column} is read.", { column: f.column }), t("{cell} counts as {value}, with decimals. If it means thousands, take the dots out and bring the file again.", { cell: f.values[0] ?? "", value: f.values[1] ?? "" })];
    case "read_day_first":
      return [t("Check the dates in {column}.", { column: f.column }), t("{cell} is read as {day}, with the day before the month. If the month comes first, write dates like 2026-12-31 and bring the file again.", { cell: f.values[0] ?? "", day: day(f.values[1] ?? "") })];
    case "same":
      return [t("{column} is {value} in every row,", { column: f.column, value: f.values[0] ?? "" }), t("so it can't tell rows apart.")];
    case "no_day":
      return [t("No rows on {day}.", { day: weekdayLong(Number(f.count)) }), t("Not once, so it looks like a day off.")];
    case "future":
      return [f.count === 1n ? t("1 row is dated in the future.") : t("{n} rows are dated in the future.", { n: n(f.count) }), t("Check the dates in {column}.", { column: f.column })];
    case "private":
      return [f.count === 1n ? t("{n} has private details.", { n: pieces(p, 1) }) : t("{n} have private details.", { n: pieces(p, f.count) }),
        t("There are {kinds}. A language model can repeat what it learned to anyone who asks.", { kinds: list(f.values.map((v) => details[v] ?? v)) })];
    case "clashes":
      return [f.count === 1n ? t("1 question has different answers.") : t("{n} questions have different answers.", { n: n(f.count) }),
        t("The model would learn all of them and could give any. Keeping one picks the answer most examples give, or else the last in the file, and leaves out {n}.", { n: count(f.a, "example") })];
    case "repeats":
      return [f.count === 1n ? t("{n} is the same as an earlier one.", { n: pieces(p, 1) }) : t("{n} are the same as an earlier one.", { n: pieces(p, f.count) }),
        t("What comes more often weighs more when the model learns, so one of each is enough.")];
    case "blank":
      return [f.count === 1n ? t("1 answer has nothing in it.") : t("{n} answers have nothing in them.", { n: n(f.count) }), t("They would teach the model not to answer.")];
    case "cut":
      return [f.count === 1n ? t("1 answer stops halfway.") : t("{n} answers stop halfway.", { n: n(f.count) }), t("They end in the middle of a sentence, and the model would learn to stop there too.")];
    case "own":
      return [t("Probably your own: {details}.", { details: some(f.values) }), t("In {n}. This stays when private details are hidden.", { n: pieces(p, f.count) })];
    case "ok":
      if (p.text) {
        return [t("Nothing odd came up."), p.text.plain ? t("Nothing is there twice, and there are no private details.") : t("No repeats, no question with different answers, no answer cut off and no private details.")];
      }
      return [t("Nothing odd came up."), t("No repeated rows, no gaps and no values that look out of place.")];
  }
  return [f.code, ""];
}

// Bars draws counts as bars, with labels under some of them.
function Bars({ values, labels, fadeLast, mark, color = brand, w = 640, h = 140, label }: { values: number[]; labels?: [number, string][]; fadeLast?: boolean; mark?: number; color?: string; w?: number; h?: number; label: string }) {
  const top = Math.max(1, ...values) * 1.08;
  const bw = w / Math.max(1, values.length);
  const y = (v: number) => h - (v / top) * h;
  return (
    <svg viewBox={`0 -14 ${w} ${h + 34}`} className="w-full" role="img" aria-label={label}>
      <line x1={0} x2={w} y1={y(top / 1.08)} y2={y(top / 1.08)} stroke="var(--mantine-color-default-border)" />
      <text x={0} y={y(top / 1.08) - 4} fontSize="11" fill="var(--mantine-color-dimmed)">{short(top / 1.08)}</text>
      {values.map((v, i) => (
        <rect key={i} x={i * bw + bw * 0.12} y={y(v)} width={Math.max(1, bw * 0.76)} height={h - y(v)} rx={Math.min(3, bw / 4)} fill={color} opacity={fadeLast && i === values.length - 1 ? 0.35 : mark === undefined ? 0.85 : i === mark ? 1 : 0.4}>
          <title>{n(v)}</title>
        </rect>
      ))}
      {(labels ?? []).map(([i, s]) => {
        // On bars narrower than it, the first label starts at its bar and the last
        // ends at it, so neither runs off the picture.
        const end = s.length * 6 > bw && i >= values.length - 1 && i > 0;
        const first = s.length * 6 > bw && i === labels![0]![0];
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
  // The cycle shows who has the most rows when there is one.
  const most = p.shape === DataShape.HISTORY && tp.gapDays <= 0 && tp.busiest.length > 0;
  // The pictures scale to their panel, so each is drawn about as wide as
  // it shows and their text keeps one size.
  const others = (tp.hours.length === 24 ? 1 : 0) + (most ? 1 : 0) + (tp.months.length === 12 ? 1 : 0);
  const w = narrow ? 300 : [930, 440, 280, 440][others]!;
  const panels = [
    ...(tp.months.length === 12 ? [<Seasons key="months" tp={tp} w={w} />] : []),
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
  if (most) panels.push(<MostRows key="most" p={p} tp={tp} />);
  return (
    <Card padding="lg">
      <Title order={3} fz="lg">{t("Over time")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{tp.bucketDays === 30 ? t("Each bar is 30 days of {when}.", { when: p.when }) : t("Each bar is one week of {when}.", { when: p.when })}{tp.lastPartial ? ` ${t("The pale bar isn't a full one.")}` : ""}</Text>
      <Bars values={buckets} labels={labels} fadeLast={tp.lastPartial} w={narrow ? 340 : 960} h={120} label={t("Rows over time")} />
      <SimpleGrid cols={{ base: 1, md: panels.length === 4 ? 2 : panels.length }} spacing="md" mt="md">{panels}</SimpleGrid>
    </Card>
  );
}

// Cycle shows how the things of a history come back: how long they take,
// where each is now, who is active month by month, and who went quiet.
function Cycle({ p, tp }: { p: Profile; tp: TimeProfile }) {
  const who = p.who;
  const quiet = tp.quiet.slice(0, 5);
  return (
    <Card padding="lg">
      <Title order={3} fz="lg">{t("The cycle of each {who}", { who })}</Title>
      <Text size="sm" c="dimmed" mb="sm">{t("How often the same {who} comes back, and which ones are late.", { who })}</Text>
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        <ComeBack tp={tp} />
        <WhereNow p={p} tp={tp} />
      </SimpleGrid>
      {tp.active.length > 0 && <div className="mt-4"><Active tp={tp} /></div>}
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md" mt="md">
        <Panel title={t("Gone quiet the longest")} say={quiet.length > 0 ? t("No row for more than twice their own usual time, and at least a week.") : undefined}>
          {quiet.length === 0
            ? <Text size="sm" c="dimmed">{t("None. Every {who} still has rows about as often as usual.", { who })}</Text>
            : quiet.map((b) => (
              <Group key={b.id} justify="space-between" wrap="nowrap" py={3}>
                <Text size="sm" truncate title={b.id}>{b.id}</Text>
                <Text size="sm" c="dimmed" className="shrink-0 tabular-nums">{t("last on {date}", { date: day(b.last) })}</Text>
              </Group>
            ))}
        </Panel>
        <MostRows p={p} tp={tp} />
      </SimpleGrid>
    </Card>
  );
}

function MostRows({ p, tp }: { p: Profile; tp: TimeProfile }) {
  const busiest = tp.busiest.slice(0, 5);
  return (
    <Panel title={t("Most rows")} say={t("The {who} with the most rows.", { who: p.who })}>
      <Shares>{busiest.map((b) => <Share key={b.id} label={b.id} value={Number(b.rows)} of={Number(busiest[0]!.rows)} figure={n(b.rows)} />)}</Shares>
    </Panel>
  );
}

// ComeBack is how long things take between two rows.
function ComeBack({ tp }: { tp: TimeProfile }) {
  const narrow = useMediaQuery("(max-width: 36em)");
  const steps = tp.returns;
  const ends: [number, string][] = [];
  const every = Math.max(1, Math.ceil(steps.length / 5));
  steps.forEach((r, i) => {
    if (i === steps.length - 1) ends.push([i, t("{n}+", { n: gap(r.fromDays) })]);
    else if (i % every === 0 && steps.length - 1 - i >= every) ends.push([i, i === 0 ? "0" : gap(r.fromDays)]);
  });
  const at = steps.findIndex((r) => tp.gapDays >= r.fromDays && (tp.gapDays < r.toDays || r.toDays === 0));
  return (
    <Paper withBorder radius="md" p="md">
      <Text fw={650} size="sm">{t("How long until they come back")}</Text>
      <Text ff="var(--font-display)" fz={26} fw={700} lh={1.3} style={{ letterSpacing: "-0.02em" }}>{t("Usually {time}", { time: gap(tp.gapDays) })}</Text>
      <Bars values={steps.map((r) => Number(r.count))} labels={ends} mark={at} w={narrow ? 300 : 440} h={90} label={t("How long until they come back")} />
      <Text size="sm" c="dimmed" mt={4}>{t("The bar that stands out is the usual time. 8 in 10 returns happen within {time}.", { time: gap(tp.returnMost) })}</Text>
    </Paper>
  );
}

// WhereNow counts the things by where they are in their own cycle.
function WhereNow({ p, tp }: { p: Profile; tp: TimeProfile }) {
  const s = tp.stages;
  if (!s) return null;
  const all = [
    { key: "early", label: t("On time"), say: t("came back lately"), v: Number(s.early), color: "var(--mantine-color-teal-3)" },
    { key: "due", label: t("Due about now"), say: t("near their usual time"), v: Number(s.due), color: brand },
    { key: "late", label: t("Late"), say: t("past their usual time"), v: Number(s.late), color: "var(--mantine-color-orange-3)" },
    { key: "quiet", label: t("Gone quiet"), say: t("more than twice their usual time"), v: Number(s.quiet), color: warm },
    { key: "unknown", label: t("Too new to tell"), say: t("fewer than 3 rows"), v: Number(s.unknown), color: "var(--mantine-color-gray-4)" },
  ].filter((x) => x.v > 0 || x.key !== "unknown");
  return (
    <Paper withBorder radius="md" p="md">
      <Text fw={650} size="sm">{t("Where each one is now")}</Text>
      <Text size="sm" c="dimmed" mb="sm">{t("Each {who} against its own usual time, on {date}.", { who: p.who, date: day(tp.to) })}</Text>
      <div className="mb-3 flex h-3 gap-0.5 overflow-hidden rounded-full" aria-hidden="true">
        {all.filter((x) => x.v > 0).map((x) => <span key={x.key} className="min-w-1" style={{ flexGrow: x.v, flexBasis: 0, background: x.color }} />)}
      </div>
      <Stack gap={6}>
        {all.map((x) => (
          <Group key={x.key} gap="xs" wrap="nowrap">
            <span aria-hidden="true" className="size-2.5 shrink-0 rounded-full" style={{ background: x.color }} />
            <Text size="sm" className="min-w-0 flex-1">{x.label} <Text span size="sm" c="dimmed">{x.say}</Text></Text>
            <Text size="sm" fw={600} className="shrink-0 tabular-nums">{n(x.v)}</Text>
          </Group>
        ))}
      </Stack>
    </Paper>
  );
}

const yearBefore = (m: string) => `${Number(m.slice(0, 4)) - 1}${m.slice(4)}`;
const monthDate = (m: string) => new Date(m + "-01T00:00:00");

// Active is how many things had a row each month, those new to it, and
// those who went quiet after it.
function Active({ tp }: { tp: TimeProfile }) {
  const narrow = useMediaQuery("(max-width: 36em)");
  const list = tp.active;
  const whole = list.filter((m) => !m.partial);
  // The last whole month against the same one a year before, so a season
  // doesn't read as growth or loss, or the first when there's no such one.
  const z = whole[whole.length - 1];
  const a = whole.find((m) => m.month === yearBefore(z!.month)) ?? whole[0];
  const name = (m: string) => monthDate(m).toLocaleDateString(locale, { month: "long", year: "numeric" });
  const w = narrow ? 300 : 930, h = 110, low = list.some((m) => m.quiet > 0) ? 34 : 4;
  const top = Math.max(1, ...list.map((m) => Number(m.active))) * 1.08;
  const lost = Math.max(1, ...list.map((m) => Number(m.quiet)));
  const bw = w / list.length;
  const y = (v: number) => (v / top) * h;
  const say = a && z && a !== z
    ? Number(z.active) < Number(a.active) * 0.95
      ? t("Fewer than before: {n} were active in {month}, down from {was} in {before}.", { n: n(z.active), month: name(z.month), was: n(a.active), before: name(a.month) })
      : Number(z.active) > Number(a.active) * 1.05
        ? t("More than before: {n} were active in {month}, up from {was} in {before}.", { n: n(z.active), month: name(z.month), was: n(a.active), before: name(a.month) })
        : t("About as many as before: {n} were active in {month}, and {was} in {before}.", { n: n(z.active), month: name(z.month), was: n(a.active), before: name(a.month) })
    : undefined;
  const every = Math.ceil(list.length / (narrow ? 4 : 12));
  const legend = [[t("Active"), brand, 0.85], [t("of them new"), "var(--mantine-color-teal-3)", 1], [t("Went quiet after it"), warm, 1]] as const;
  return (
    <Paper withBorder radius="md" p="md">
      <Group justify="space-between" gap="xs" mb={6}>
        <Text fw={650} size="sm">{t("How many are active each month")}</Text>
        <Group gap="md">
          {legend.map(([l, c, o]) => <Group key={l} gap={6} wrap="nowrap"><span aria-hidden="true" className="size-2.5 rounded-full" style={{ background: c, opacity: o }} /><Text size="xs" c="dimmed">{l}</Text></Group>)}
        </Group>
      </Group>
      <svg viewBox={`0 -14 ${w} ${h + low + 34}`} className="w-full" role="img" aria-label={t("How many are active each month")}>
        <line x1={0} x2={w} y1={h - y(top / 1.08)} y2={h - y(top / 1.08)} stroke="var(--mantine-color-default-border)" />
        <text x={0} y={h - y(top / 1.08) - 4} fontSize="11" fill="var(--mantine-color-dimmed)">{short(top / 1.08)}</text>
        {list.map((m, i) => {
          const act = Number(m.active), fresh = Math.min(act, Number(m.fresh)), q = Number(m.quiet);
          const x = i * bw + bw * 0.14, bar = bw * 0.72;
          return (
            <g key={m.month} opacity={m.partial ? 0.45 : 1}>
              <title>{t("{month}: {n} active, {fresh} new, {quiet} went quiet", { month: name(m.month), n: n(act), fresh: n(fresh), quiet: n(q) })}</title>
              <rect x={x} width={bar} y={h - y(act)} height={y(act)} rx={3} fill={brand} opacity={0.85} />
              {fresh > 0 && <rect x={x} width={bar} y={h - y(act)} height={Math.max(2, y(fresh))} rx={2} fill="var(--mantine-color-teal-3)" />}
              {q > 0 && <rect x={x} width={bar} y={h + 3} height={Math.max(2, (q / lost) * (low - 14))} rx={2} fill={warm} />}
              {q > 0 && bw > 22 && <text x={x + bar / 2} y={h + 3 + Math.max(2, (q / lost) * (low - 14)) + 11} fontSize="10" textAnchor="middle" fill="var(--mantine-color-dimmed)">{n(q)}</text>}
              {i % every === 0 && <text x={i === 0 && bw < 30 ? 0 : x + bar / 2} y={h + low + 14} fontSize="11" textAnchor={i === 0 && bw < 30 ? "start" : "middle"} fill="var(--mantine-color-dimmed)">{monthDate(m.month).toLocaleDateString(locale, monthDate(m.month).getMonth() === 0 ? { year: "numeric" } : { month: "short" })}</text>}
            </g>
          );
        })}
      </svg>
      <Text size="sm" c="dimmed" mt={4}>{say}{list.some((m) => m.partial) ? ` ${t("Pale months aren't whole.")}` : ""}</Text>
    </Paper>
  );
}

// Seasons compares the months of the year with a usual one.
function Seasons({ tp, w }: { tp: TimeProfile; w: number }) {
  const ms = tp.months;
  const name = (i: number, how: "short" | "long") => new Date(2024, i, 1).toLocaleDateString(locale, { month: how });
  const hi = ms.indexOf(Math.max(...ms)), lo = ms.indexOf(Math.min(...ms));
  const off = Math.max(0.1, ...ms.map((v) => Math.abs(v - 1)));
  const flat = ms.every((v) => Math.abs(v - 1) < 0.1);
  const h = 100, bw = w / 12, mid = h / 2;
  const say = flat
    ? t("Every month is about the same.")
    : t("{high} is the busiest, {up} above a usual month. {low} is the slowest, {down} below.", { high: name(hi, "long"), up: percent(ms[hi]! - 1), low: name(lo, "long"), down: percent(1 - ms[lo]!) });
  return (
    <Panel title={t("Time of year")} say={<>{say}{tp.monthsSeen < 2 ? ` ${t("It has seen some months only once, so this may be chance.")}` : ""}</>}>
      <svg viewBox={`0 -14 ${w} ${h + 34}`} className="w-full" role="img" aria-label={t("Time of year")}>
        {ms.map((v, i) => {
          const tall = Math.max(1.5, (Math.abs(v - 1) / off) * (mid - 2));
          return (
            <g key={i}>
              <title>{`${name(i, "long")}: ${v >= 1 ? "+" : "−"}${percent(Math.abs(v - 1))}`}</title>
              <rect x={i * bw + bw * 0.14} width={bw * 0.72} y={v >= 1 ? mid - tall : mid} height={tall} rx={2} fill={v >= 1 ? brand : "var(--mantine-color-teal-3)"} opacity={0.9} />
              <text x={i * bw + bw / 2} y={h + 16} fontSize="11" textAnchor="middle" fill="var(--mantine-color-dimmed)">{bw < 30 ? name(i, "short").slice(0, 1) : name(i, "short")}</text>
            </g>
          );
        })}
        <line x1={0} x2={w} y1={mid} y2={mid} stroke="var(--mantine-color-dimmed)" strokeOpacity={0.5} />
      </svg>
    </Panel>
  );
}

function linkLabel(l: AnswerLink, g: AnswerLink["groups"][number]) {
  return l.range ? spanOf(g.from, g.to) : g.label;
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
          <UnstyledButton key={c.name} onClick={() => setOpen(c)} className="grid w-full grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-1 py-3 text-left hover:bg-[var(--mantine-color-default-hover)] lg:grid-cols-[minmax(0,16rem)_minmax(0,1fr)_9rem_auto]">
            <ColumnHead c={c} />
            <div className="order-last col-span-2 min-w-0 lg:order-none lg:col-span-1">
              <Text size="sm" c="dimmed" className="break-words">{sums(c)}</Text>
              <Missing c={c} rows={p.read} />
            </div>
            <div className="hidden lg:block" aria-hidden="true"><Small c={c} /></div>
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
    <Group gap={6} wrap="wrap">
      <Text ff="monospace" size="sm" fw={600} className="min-w-0 break-all">{c.name}</Text>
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
      if (c.top.length > 0 && c.top.every((v) => uuid.test(v.value))) return c.distinctMore ? t("over {n} different codes", { n: n(c.distinct) }) : t("{n} different codes", { n: n(c.distinct) });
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
