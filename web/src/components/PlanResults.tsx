import { Alert, Card, Group, Loader, SimpleGrid, Stack, Table, Text, Title } from "@mantine/core";
import { IconAlertCircle, IconInfoCircle } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";

import { message } from "../api/client";
import type { VisitPlanResults } from "../api/gen/mimir/v1/visit_pb";
import { visitPlanResults } from "../api/queries";
import { percent } from "../lib/format";
import { t } from "../i18n";
import { AnchorLink } from "./links";
import { StatTile } from "./ui";

const share = (part: number, whole: number) => (whole > 0 ? part / whole : 0);

// PlanResults shows how a forecast's plan went once its days pass: who
// ordered after a visit, against what the plan expected and against the
// customers no one visited.
export function PlanResults({ planId }: { planId: string }) {
  const { data, error, isPending } = useQuery({ ...visitPlanResults(planId), staleTime: 60_000 });
  const r = data?.results;
  return (
    <Card withBorder padding="lg">
      <Stack gap="md">
        <Stack gap={2}>
          <Title order={2}>{t("How the plan went")}</Title>
          <Text size="sm" c="dimmed">{t("Once its days pass, the forecast's orders show who ordered after a visit, and who ordered without one.")}</Text>
        </Stack>
        {isPending && <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the orders since the plan was made.")}</Text></Group>}
        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        {r?.problem && <Alert color="gray" icon={<IconInfoCircle />}>{r.problem}</Alert>}
        {r && !r.problem && <Results r={r} planId={planId} />}
      </Stack>
    </Card>
  );
}

function Results({ r, planId }: { r: VisitPlanResults; planId: string }) {
  const visitedRate = share(r.visitedOrdered, r.visited), othersRate = share(r.othersOrdered, r.others);
  const missed = r.salespeople.flatMap((s) => s.missed.map((c) => ({ ...c, who: s }))).sort((a, b) => b.amount - a.amount).slice(0, 15);
  return (
    <Stack gap="lg">
      <Text size="sm">
        {t("From {from} to {through}: {ordered} of {planned} visits led to an order within {days} days, for {sales} in sales. The plan expected about {expected}.", {
          from: r.from, through: r.through, ordered: r.ordered.toLocaleString(), planned: r.planned.toLocaleString(), days: r.orderDays,
          sales: Math.round(r.sales).toLocaleString(), expected: Math.round(r.expected).toLocaleString(),
        })}
      </Text>
      <SimpleGrid cols={{ base: 2, sm: 4 }} spacing={{ base: "xs", sm: "md" }}>
        <StatTile value={percent(share(r.ordered, r.planned))} label={t("of visits led to an order")} hint={t("{n} expected", { n: Math.round(r.expected).toLocaleString() })} />
        <StatTile value={Math.round(r.sales).toLocaleString()} label={t("sales after visits")} />
        <StatTile value={percent(visitedRate)} label={t("of visited customers ordered")} hint={t("{n} customers", { n: r.visited.toLocaleString() })} />
        <StatTile value={percent(othersRate)} label={t("of customers no one visited ordered")} hint={t("{n} customers", { n: r.others.toLocaleString() })} />
      </SimpleGrid>
      {r.visited > 0 && r.others > 0 && (
        <Text size="sm" c="dimmed">
          {othersRate > 0 && visitedRate > othersRate
            ? t("Visited customers ordered {times} times as often as those no one visited. Part of that is the forecast picking well, part is the visit itself.", { times: (visitedRate / othersRate).toFixed(1) })
            : t("Visited customers didn't order more often than those no one visited in these days. Give it more days, or check the forecast's proof.")}
        </Text>
      )}
      <Table.ScrollContainer minWidth={520}>
        <Table fz="sm" highlightOnHover>
          <Table.Thead><Table.Tr><Table.Th>{t("Salesperson")}</Table.Th><Table.Th ta="right">{t("Visits")}</Table.Th><Table.Th ta="right">{t("Ordered")}</Table.Th><Table.Th ta="right">{t("Expected")}</Table.Th><Table.Th ta="right">{t("Sales")}</Table.Th><Table.Th ta="right">{t("Missed")}</Table.Th></Table.Tr></Table.Thead>
          <Table.Tbody>
            {r.salespeople.slice(0, 50).map((s) => (
              <Table.Tr key={s.id}>
                <Table.Td><AnchorLink to="/visits/$id/$salesperson" params={{ id: planId, salesperson: s.id }}>{s.name || s.id}</AnchorLink></Table.Td>
                <Table.Td ta="right">{s.planned}</Table.Td>
                <Table.Td ta="right" fw={600}>{s.ordered}</Table.Td>
                <Table.Td ta="right">{s.expected.toFixed(1)}</Table.Td>
                <Table.Td ta="right">{Math.round(s.sales).toLocaleString()}</Table.Td>
                <Table.Td ta="right">{s.missed.length || ""}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
      {missed.length > 0 && (
        <Stack gap="xs">
          <Title order={3} fz="md">{t("Likely customers left out who ordered anyway")}</Title>
          <Text size="sm" c="dimmed">{t("They didn't fit in the days. If the same names keep showing up, give those salespeople more days or fewer customers.")}</Text>
          <Table fz="sm">
            <Table.Tbody>
              {missed.map((c) => (
                <Table.Tr key={`${c.who.id}-${c.id}`}>
                  <Table.Td>{c.name || c.id}</Table.Td>
                  <Table.Td c="dimmed">{c.who.name || c.who.id}</Table.Td>
                  <Table.Td>{c.date}</Table.Td>
                  <Table.Td ta="right">{Math.round(c.amount).toLocaleString()}</Table.Td>
                  <Table.Td ta="right" c="dimmed">{t("{chance} chance", { chance: percent(c.chance) })}</Table.Td>
                </Table.Tr>
              ))}
            </Table.Tbody>
          </Table>
        </Stack>
      )}
    </Stack>
  );
}
