import { Badge, Card, Group, List, Progress, Stack, Table, Text, Title } from "@mantine/core";
import { IconBulb, IconCheck, IconSparkles } from "@tabler/icons-react";

import type { Architecture } from "../api/gen/mimir/v1/model_pb";
import type { RunReport, SearchMethod } from "../api/gen/mimir/v1/training_pb";
import { familyOf, idea, isAuto, kind } from "../lib/algorithms";
import { duration } from "../lib/format";
import { number } from "../lib/report";
import { t } from "../i18n";

// HowItLearns says, on a model's page, which kind of model answers and how
// it learns, in plain words first and in a data scientist's words last.
// For "Best of several" it shows what the search tried and kept.
export function HowItLearns({ arch, report }: { arch: Architecture; report?: RunReport }) {
  const num = arch.output === "number";
  const method = report?.method;
  const fam = familyOf(arch.name);
  const k = fam ? kind(fam, num) : undefined;
  const other = idea(arch.name);
  const chip = method ? (method.kind === "stack" ? t("A mix of {n}", { n: method.parts.length }) : kind(method.kind, num)?.name) : k?.name ?? arch.title;
  return (
    <Card withBorder padding="lg">
      <Group justify="space-between" wrap="wrap" gap="xs">
        <Title order={3} fz="lg">{t("How it learns")}</Title>
        <Badge variant="light" color="gray" size="lg" radius="md" leftSection={isAuto(arch.name) ? <IconSparkles size={14} /> : undefined} className="max-w-full" styles={{ label: { whiteSpace: "normal" } }}>
          {isAuto(arch.name) ? t("Best of several (automatic)") : chip}
        </Badge>
      </Group>
      {method ? <Search m={method} num={num} />
        : (
          <Stack gap="xs" mt="xs">
            <Text size="sm" c="dimmed">{k?.idea ?? other?.idea ?? arch.description}</Text>
            {(k?.like ?? other?.like) && (
              <Group gap={6} wrap="nowrap" align="flex-start">
                <IconBulb size={16} className="mt-0.5 shrink-0 text-[var(--mantine-color-yellow-6)]" />
                <Text size="sm"><b>{t("Like this:")}</b> {k?.like ?? other?.like}</Text>
              </Group>
            )}
            {k && (
              <List size="sm" spacing={4} icon={<IconCheck size={14} className="text-[var(--mantine-color-teal-6)]" />}>
                <List.Item>{t("Good when: {when}", { when: k.good })}</List.Item>
                <List.Item>{t("Not so good when: {when}", { when: k.bad })}</List.Item>
              </List>
            )}
          </Stack>
        )}
      {arch.algorithm && <Text size="xs" c="dimmed" mt="sm"><b>{t("For data scientists:")}</b> {arch.algorithm.replace(/\.?$/, ".")}{method?.metric ? t(" Scored by {metric} on rows it didn't learn from.", { metric: method.metric }) : ""}</Text>}
    </Card>
  );
}

// took is how long a try took, in seconds under a minute.
const took = (ms: number) => (ms < 60_000 ? t("{n} s", { n: Math.max(1, Math.round(ms / 1000)) }) : duration(Math.round(ms / 1000)));

// best is each kind's best try, best first, with how many settings it
// tried and how long they took.
function best(m: SearchMethod) {
  const by = new Map<string, { kind: string; plain: number; tries: number; millis: number }>();
  for (const tr of m.trials) {
    if (tr.failed) continue;
    const b = by.get(tr.kind) ?? { kind: tr.kind, plain: -Infinity, tries: 0, millis: 0 };
    b.plain = Math.max(b.plain, tr.plain);
    b.tries++;
    b.millis += Number(tr.millis);
    by.set(tr.kind, b);
  }
  return [...by.values()].sort((a, b) => b.plain - a.plain);
}

function Search({ m, num }: { m: SearchMethod; num: boolean }) {
  const rows = best(m);
  const tries = m.trials.filter((x) => !x.failed).length;
  const mixed = new Set(m.parts.map((p) => p.kind));
  const winner = m.kind === "stack" ? undefined : kind(m.kind, num);
  const top = rows[0];
  const show = (v: number) => (num ? number(v, 2) : `${Math.round(v * 100)}`);
  return (
    <Stack gap="md" mt="xs">
      <Text size="sm" c="dimmed">
        {t("It tried {kinds} kinds of model on your rows, {tries} settings in all, and scored each on rows it hadn't learned from.", { kinds: rows.length, tries })}{" "}
        {m.kind === "stack" ? t("A mix of the best {n} did better than any one alone, so that's what answers.", { n: m.parts.length }) : winner ? t("{name} did best, so that's what answers.", { name: winner.name }) : ""}
      </Text>
      {m.kind === "stack" && m.parts.length > 0 && (
        <div>
          <Text size="sm" fw={600}>{t("What answers now: a mix of {n}", { n: m.parts.length })}</Text>
          <div className="mt-2 flex h-3 overflow-hidden rounded-full" role="img" aria-label={m.parts.map((p) => `${kind(p.kind, num)?.name ?? p.kind} ${Math.round(p.weight * 100)}%`).join(", ")}>
            {m.parts.map((p, i) => <span key={i} style={{ width: `${p.weight * 100}%`, background: kind(p.kind, num)?.color ?? "gray" }} />)}
          </div>
          <Group gap="md" mt={6} wrap="wrap">
            {m.parts.map((p, i) => (
              <Group key={i} gap={6} wrap="nowrap">
                <span className="inline-block size-2.5 rounded-sm" style={{ background: kind(p.kind, num)?.color ?? "gray" }} />
                <Text size="xs">{kind(p.kind, num)?.name ?? p.kind} {Math.round(p.weight * 100)}%</Text>
              </Group>
            ))}
          </Group>
        </div>
      )}
      {m.kind !== "stack" && m.trees > 0 && <Text size="sm">{t("It uses {n} trees.", { n: m.trees.toLocaleString() })}</Text>}
      {rows.length > 0 && (
        <Table.ScrollContainer minWidth={360}>
          <Table fz="sm" verticalSpacing={6} withTableBorder>
            <Table.Thead>
              <Table.Tr>
                <Table.Th>{t("What it tried")}</Table.Th>
                <Table.Th>{num ? t("Explains (R²)") : t("Right in 100")}</Table.Th>
                <Table.Th visibleFrom="sm">{t("Settings tried")}</Table.Th>
                <Table.Th visibleFrom="sm">{t("Time")}</Table.Th>
              </Table.Tr>
            </Table.Thead>
            <Table.Tbody>
              {rows.map((r) => {
                const kept = mixed.has(r.kind) || r.kind === m.kind;
                const width = num ? Math.max(0, r.plain) * 100 : r.plain * 100;
                return (
                  <Table.Tr key={r.kind} bg={kept ? "var(--mantine-color-teal-light)" : undefined}>
                    <Table.Td>
                      <Text size="sm" fw={600}>{kind(r.kind, num)?.name ?? r.kind}</Text>
                      {kept && <Text size="xs" c="teal" fw={600}>{m.kind === "stack" ? t("In the mix") : t("Kept")}</Text>}
                    </Table.Td>
                    <Table.Td>
                      <Group gap={8} wrap="nowrap">
                        <Progress value={width} color={kept ? "teal" : "gray"} className="min-w-16 flex-1" size="sm" />
                        <Text size="sm" fw={600} w={36} ta="right">{show(r.plain)}</Text>
                      </Group>
                    </Table.Td>
                    <Table.Td visibleFrom="sm" c="dimmed">{r.tries}</Table.Td>
                    <Table.Td visibleFrom="sm" c="dimmed" className="whitespace-nowrap">{took(r.millis)}</Table.Td>
                  </Table.Tr>
                );
              })}
            </Table.Tbody>
          </Table>
        </Table.ScrollContainer>
      )}
      {top && (
        <details>
          <summary className="cursor-pointer text-sm font-semibold">{t("What these are")}</summary>
          <Stack gap={6} mt="xs">
            {rows.map((r) => {
              const k = kind(r.kind, num);
              return k && <Text key={r.kind} size="sm"><b>{k.name}.</b> <Text span c="dimmed" inherit>{k.idea}</Text></Text>;
            })}
          </Stack>
        </details>
      )}
    </Stack>
  );
}
