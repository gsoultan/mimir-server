import { Card, Group, Stack, Table, Text, ThemeIcon, Title } from "@mantine/core";
import { IconAlertTriangle, IconArrowsShuffle, IconChartLine, IconCheck, IconClock, IconCpu, IconStack2, IconUsers } from "@tabler/icons-react";
import type { ReactNode } from "react";

import type { SampleCheck, SampleReport } from "../api/gen/mimir/v1/profile_pb";
import { locale, t } from "../i18n";
import { bytes, percent } from "../lib/format";
import { number, short } from "../lib/report";

const n = (v: number | bigint) => Number(v).toLocaleString(locale);

// day shows a YYYY-MM-DD date as "3 Jun 2026".
function day(s: string) {
  if (!s) return "";
  return new Date(s + "T00:00:00").toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" });
}

// sampled says a query gave more rows than a model learns from, so some
// were picked.
export function sampled(s?: SampleReport) {
  return !!s && s.method !== "" && s.method !== "all";
}

// SampleCard says which rows of a big query a model learns from, why that
// many, and whether they look like all of them.
export function SampleCard({ s }: { s: SampleReport }) {
  const Icon = s.method === "whole" ? IconUsers : s.method === "recent" ? IconClock : IconArrowsShuffle;
  return (
    <Card withBorder radius="lg" padding="lg" style={{ borderColor: "var(--mantine-color-teal-4)" }}>
      <Group align="flex-start" wrap="nowrap" gap="md">
        <ThemeIcon variant="light" color="teal" size={40} radius="md"><Icon size={22} /></ThemeIcon>
        <Stack gap="sm" className="min-w-0 flex-1">
          <div>
            <Text size="xs" fw={700} tt="uppercase" c="teal.8" style={{ letterSpacing: "0.06em" }}>{t("A big table")}</Text>
            <Title order={3} fz="lg">{title(s)}</Title>
            <Text size="sm" c="dimmed" mt={4}>{body(s)}</Text>
            {s.copies > 0n && <Text size="sm" c="dimmed" mt={4}>{s.copies === 1n
              ? t("1 row was an exact copy of another, with the same {id}, so it was left out.", { id: s.idColumn })
              : t("{n} rows were exact copies of others, with the same {id}, so they were left out.", { n: n(s.copies), id: s.idColumn })}</Text>}
            {s.capped && <Text size="sm" c="orange.8" mt={4}>{t("The query gave more rows than mimir reads, so it stopped at {n}.", { n: n(s.seen) })}</Text>}
          </div>
          <Why s={s} />
          <Verdict s={s} />
          {s.checks.length > 0 && <Checks s={s} />}
          <Text size="xs" c="var(--mimir-faint)">{t("The same rows are picked each time you teach, as long as the query gives the same rows.")}</Text>
        </Stack>
      </Group>
    </Card>
  );
}

// SampleNote says, in a few lines, that a dataset or run keeps only some
// of the rows its query gave, and how they were picked.
export function SampleNote({ s }: { s: SampleReport }) {
  return (
    <Group align="flex-start" wrap="nowrap" gap="sm" p="sm" style={{ background: "var(--mantine-color-default-hover)", borderRadius: 12 }}>
      <IconArrowsShuffle size={18} color="var(--mantine-color-teal-6)" style={{ flex: "none", marginTop: 2 }} />
      <Stack gap={4} className="min-w-0">
        <Text size="sm" fw={600}>{title(s)}</Text>
        <Text size="sm" c="dimmed">{body(s)}</Text>
        {s.capped && <Text size="sm" c="orange.8">{t("The query gave more rows than mimir reads, so it stopped at {n}.", { n: n(s.seen) })}</Text>}
        <Text size="sm" c="dimmed">{t("To learn from more of them, leave out columns the model doesn't need, or narrow the query.")}</Text>
      </Stack>
    </Group>
  );
}

function title(s: SampleReport) {
  switch (s.method) {
    case "whole":
      return t("mimir learns from the full history of {n} {who}", { n: n(s.groupsKept), who: s.who });
    case "recent":
      return t("mimir learns from the most recent {n} rows", { n: short(Number(s.kept)) });
  }
  return t("mimir learns from {kept} of your {seen} rows", { kept: short(Number(s.kept)), seen: short(Number(s.seen)) });
}

function body(s: SampleReport) {
  switch (s.method) {
    case "stratified":
      return t("Your query gives {seen} rows, more than a model learns from at once. mimir picked {kept} of them at random, and each value of {answer} kept its share.", { seen: n(s.seen), kept: n(s.kept), answer: s.answer });
    case "whole":
      return t("Your query gives {seen} rows about roughly {groups} different {who}, more than a model learns from at once. mimir picked {picked} of them at random and kept every one of their rows, {kept} in all, so no history has holes in it.", { seen: n(s.seen), groups: n(s.groups), who: s.who, picked: n(s.groupsKept), kept: n(s.kept) });
    case "recent":
      return t("Your query gives {seen} rows about only a few different {who}, so leaving any of them out would lose too much. mimir keeps every one and its most recent rows, from {from} on. Older rows are left out.", { seen: n(s.seen), who: s.who, from: day(s.from) });
  }
  return t("Your query gives {seen} rows, more than a model learns from at once. mimir picked {kept} of them at random.", { seen: n(s.seen), kept: n(s.kept) });
}

// Why says what set the number of rows: the server's memory for this
// width of row, or training's own limit.
function Why({ s }: { s: SampleReport }) {
  const rows: [typeof IconCpu, string, string][] = [];
  if (s.memoryBytes > 0n) {
    rows.push([IconCpu, t("This server has {memory} of memory for training.", { memory: bytes(s.memoryBytes) }),
      t("Rows this wide take about {size} each while a model learns, so about {fits} fit in the quarter of memory one table may use.", { size: bytes(s.rowBytes), fits: n(s.fits) })]);
  }
  rows.push([IconStack2, t("Training takes at most {max} rows at a time.", { max: n(s.max) }),
    s.limitBy === "memory" ? t("Memory is the smaller limit here, so it sets the number.") : t("That's the smaller limit, so it sets the number.")]);
  rows.push([IconChartLine, t("More rows rarely help a model like this."), t("Accuracy usually stops climbing well before this many rows. To fit more, leave out columns the model doesn't need.")]);
  return (
    <Stack gap={8} p="sm" style={{ background: "var(--mantine-color-default-hover)", borderRadius: 12 }}>
      <Text size="sm" fw={600}>{t("Why {n} rows", { n: n(s.limit) })}</Text>
      {rows.map(([I, b, r]) => (
        <Group key={b} gap="sm" wrap="nowrap" align="flex-start">
          <I size={18} color="var(--mantine-color-teal-6)" style={{ flex: "none", marginTop: 2 }} />
          <Text size="sm"><b>{b}</b> <Text span c="dimmed">{r}</Text></Text>
        </Group>
      ))}
    </Stack>
  );
}

function Verdict({ s }: { s: SampleReport }) {
  let mark: ReactNode, head: string, rest: string;
  if (s.method === "recent") {
    mark = <ThemeIcon size={22} radius="xl" variant="light" color="blue"><Text size="xs" fw={700}>i</Text></ThemeIcon>;
    head = t("Older rows are left out on purpose.");
    rest = t("Recent rows show things as they are now. Patterns that only show up once a year may be missed.");
  } else if (s.matches) {
    mark = <ThemeIcon size={22} radius="xl" variant="light" color="teal"><IconCheck size={14} /></ThemeIcon>;
    head = t("The picked rows match all {n}.", { n: short(Number(s.seen)) });
    rest = t("Every column checked is close to the full table, so the model sees the same patterns.");
  } else {
    const bad = s.checks.find((c) => !c.ok);
    mark = <ThemeIcon size={22} radius="xl" variant="light" color="orange"><IconAlertTriangle size={14} /></ThemeIcon>;
    head = bad ? t("{column} is different in the picked rows.", { column: bad.column }) : t("Some columns are different in the picked rows.");
    rest = t("The model may learn it a little wrong. A narrower query, or fewer columns so more rows fit, brings it closer.");
  }
  return (
    <Group gap="sm" wrap="nowrap" align="flex-start">
      {mark}
      <Text size="sm"><b>{head}</b> <Text span c="dimmed">{rest}</Text></Text>
    </Group>
  );
}

function label(c: SampleCheck) {
  return c.value ? `${c.column} ${c.value}` : t("{column}, average", { column: c.column });
}

function value(c: SampleCheck, v: number) {
  return c.value ? percent(v) : number(v);
}

function Checks({ s }: { s: SampleReport }) {
  return (
    <Table maw={640} verticalSpacing={6} fz="sm">
      <Table.Thead>
        <Table.Tr>
          <Table.Th>{t("Checked")}</Table.Th>
          <Table.Th ta="right">{t("All rows")}</Table.Th>
          <Table.Th ta="right">{t("Picked rows")}</Table.Th>
          <Table.Th w={32} />
        </Table.Tr>
      </Table.Thead>
      <Table.Tbody>
        {s.checks.map((c) => (
          <Table.Tr key={c.column + c.value}>
            <Table.Td>{label(c)}</Table.Td>
            <Table.Td ta="right">{value(c, c.all)}</Table.Td>
            <Table.Td ta="right">{value(c, c.kept)}</Table.Td>
            <Table.Td ta="right">{c.ok
              ? <IconCheck size={16} color="var(--mantine-color-teal-6)" aria-label={t("Close")} />
              : <IconAlertTriangle size={16} color="var(--mantine-color-orange-7)" aria-label={t("Different")} />}</Table.Td>
          </Table.Tr>
        ))}
      </Table.Tbody>
    </Table>
  );
}
