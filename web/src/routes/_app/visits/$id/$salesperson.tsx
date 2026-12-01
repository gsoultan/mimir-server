import { Alert, Anchor, Badge, Card, Group, Progress, SegmentedControl, SimpleGrid, Stack, Table, Text, Title } from "@mantine/core";
import { IconAlertCircle } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../../api/client";
import type { PlanDay, PlannedCustomer, SalespersonPlan } from "../../../../api/gen/mimir/v1/visit_pb";
import { salespersonPlan } from "../../../../api/queries";
import { CustomerStory } from "../../../../components/CustomerStory";
import { Page } from "../../../../components/Page";
import { StatTile, StatusPill } from "../../../../components/ui";
import { percent } from "../../../../lib/format";
import { clock, fitPoints } from "../../../../lib/visits";
import { locale, t } from "../../../../i18n";
import { count } from "../../../../lib/templates";

export const Route = createFileRoute("/_app/visits/$id/$salesperson")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(salespersonPlan(params.id, params.salesperson)),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/visits">{t("Back to visit plans")}</Link>
    </Alert>
  ),
  component: SalespersonPage,
});

const dayLabel = (d: PlanDay) => new Date(d.date + "T00:00:00").toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short" });

function SalespersonPage() {
  const { id, salesperson } = Route.useParams();
  const { data } = useSuspenseQuery(salespersonPlan(id, salesperson));
  const plan = data.plan!, sp = data.salesperson!, who = sp.salesperson!;
  const [day, setDay] = useState(String(sp.days.findIndex((d) => d.visits.length > 0) >= 0 ? sp.days.findIndex((d) => d.visits.length > 0) : 0));
  const today = sp.days[Number(day)];
  const valued = sp.days.some((d) => d.visits.some((v) => (v.customer?.orderValue ?? 0) > 0));
  // A forecast's plan says why each customer is worth a visit.
  const reasoned = sp.days.some((d) => d.visits.some((v) => !!v.customer?.reason));
  // With a forecast, a customer opens their story.
  const [story, setStory] = useState<PlannedCustomer>();
  const open = plan.forecastId ? setStory : undefined;
  const name = (c: PlannedCustomer) => open
    ? <Anchor component="button" type="button" size="sm" fw={600} onClick={() => open(c)}>{c.name || c.id}</Anchor>
    : <Text size="sm" fw={600}>{c.name || c.id}</Text>;

  return (
    <Page
      title={who.name || who.id}
      crumbs={[{ label: t("Plan visits"), to: "/visits" }, { label: plan.name, to: `/visits/${id}` }, { label: who.name || who.id }]}
      badge={who.area ? <Badge variant="light" color="gray">{who.area}</Badge> : undefined}
      intro={t("{customers} customers · {visits} visits in {days} · about {km} km", { customers: who.customers.toLocaleString(), visits: who.visits.toLocaleString(), days: count(sp.days.length, "day"), km: Math.round(who.km).toLocaleString() })}
    >
      {who.problem && <Alert color="orange" icon={<IconAlertCircle />}>{who.problem}</Alert>}
      <SimpleGrid cols={{ base: 2, sm: 4 }} spacing={{ base: "xs", sm: "md" }}>
        <StatTile value={who.visits.toLocaleString()} label={t("visits")} />
        <StatTile value={Math.round(who.km).toLocaleString()} label="km" />
        <StatTile value={who.customers > 0 ? percent(who.covered) : "–"} label={t("of likely orders visited")} />
        <StatTile value={who.likelyLeft.toLocaleString()} label={t("likely to order, not visited")} />
      </SimpleGrid>
      {sp.monthlyTarget > 0 && <Target sp={sp} />}
      {sp.days.length > 0 && (
        <SegmentedControl fullWidth value={day} onChange={setDay}
          data={sp.days.map((d, i) => ({ value: String(i), label: `${dayLabel(d)} · ${d.visits.length}` }))} />
      )}
      {today && (
        <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
          <Card withBorder padding={0}>
            <Table.ScrollContainer minWidth={360}>
              <Table fz="sm" highlightOnHover>
                <Table.Thead><Table.Tr><Table.Th>#</Table.Th><Table.Th>{t("Arrive")}</Table.Th><Table.Th>{t("Customer")}</Table.Th><Table.Th ta="right">{t("Chance")}</Table.Th>{valued && <Table.Th ta="right">{reasoned ? t("Likely amount") : t("Order value")}</Table.Th>}<Table.Th ta="right">{t("Km")}</Table.Th></Table.Tr></Table.Thead>
                <Table.Tbody>
                  {today.visits.map((v, i) => (
                    <Table.Tr key={v.customer!.id}>
                      <Table.Td>{i + 1}</Table.Td>
                      <Table.Td>{clock(v.arriveMinute)}</Table.Td>
                      <Table.Td>
                        {name(v.customer!)}
                        <Group gap={4}>{v.customer!.name && <Text size="xs" c="dimmed">{v.customer!.id}</Text>}{v.customer!.mustVisit && <StatusPill tone="busy">{t("Must visit")}</StatusPill>}</Group>
                        {v.customer!.reason && <Text size="xs" c="dimmed" mt={2}>{v.customer!.reason}</Text>}
                        {v.customer!.suggestProducts.length > 0 && (
                          <Group gap={4} mt={4}>
                            <Text size="xs" c="dimmed">{t("Offer too:")}</Text>
                            {v.customer!.suggestProducts.map((p) => <Badge key={p} size="xs" variant="light" color="teal">{p}</Badge>)}
                          </Group>
                        )}
                      </Table.Td>
                      <Table.Td ta="right">{percent(v.customer!.chance)}</Table.Td>
                      {valued && <Table.Td ta="right">{v.customer!.orderValue.toLocaleString()}</Table.Td>}
                      <Table.Td ta="right">{v.kmFromPrevious.toFixed(1)}</Table.Td>
                    </Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </Table.ScrollContainer>
            {today.visits.length === 0
              ? <Text size="sm" c="dimmed" ta="center" py="md">{t("No visits this day.")}</Text>
              : <Text size="sm" c="dimmed" p="sm">{t("Back by")}{" "}{clock(today.endMinute)} · {today.km.toFixed(1)}{" "}{t("km")}</Text>}
          </Card>
          <RouteMap sp={sp} day={today} onPick={open} />
        </SimpleGrid>
      )}
      {sp.likelyLeft.length > 0 && (
        <section>
          <Title order={2} mb={4}>{t("Likely to order, not visited")}</Title>
          <Text size="sm" c="dimmed" mb="sm">{t("They didn't fit in the days. Call them, or move a visit.")}</Text>
          <Card withBorder padding={0}>
            <Table fz="sm">
              <Table.Tbody>
                {sp.likelyLeft.map((c) => (
                  <Table.Tr key={c.id}><Table.Td>{name(c)}</Table.Td><Table.Td c="dimmed">{c.name ? c.id : ""}</Table.Td><Table.Td ta="right">{percent(c.chance)}</Table.Td></Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Card>
        </section>
      )}
      {plan.forecastId && <CustomerStory forecastId={plan.forecastId} customer={story} onClose={() => setStory(undefined)} />}
    </Page>
  );
}

// RouteMap draws a day's route from the salesperson's start, north up.
function RouteMap({ sp, day, onPick }: { sp: SalespersonPlan; day: PlanDay; onPick?: (c: PlannedCustomer) => void }) {
  const [hover, setHover] = useState<number>();
  const w = 480, h = 340;
  const start = { lat: sp.startLatitude, lon: sp.startLongitude };
  const stops = day.visits.map((v) => ({ lat: v.customer!.latitude, lon: v.customer!.longitude }));
  const at = fitPoints([start, ...stops], w, h, 24);
  const path = [start, ...stops, start].map((p) => at(p).join(",")).join(" ");
  const [sx, sy] = at(start);
  const shown = hover !== undefined ? day.visits[hover] : undefined;
  return (
    <Card withBorder padding="xs" className="self-start">
      <div className="relative">
        <svg viewBox={`0 0 ${w} ${h}`} className="h-auto w-full" role="img" aria-label={t("Route with {stops} visits", { stops: stops.length })} onMouseLeave={() => setHover(undefined)}>
          <polyline points={path} fill="none" stroke="var(--mantine-color-gray-5)" strokeWidth={2} strokeLinejoin="round" opacity={0.8} />
          {stops.map((p, i) => {
            const [x, y] = at(p);
            const c = day.visits[i]!.customer!;
            // Likelier customers are darker teal.
            const step = Math.min(9, Math.max(3, 3 + Math.round(Math.min(Math.max(c.chance, 0), 1) * 6)));
            return (
              <g key={i} onMouseEnter={() => setHover(i)} onClick={() => onPick?.(c)} className={onPick ? "cursor-pointer" : undefined}>
                <circle cx={x} cy={y} r={hover === i ? 12 : 10} fill={`var(--mantine-color-teal-${step})`} stroke="var(--mantine-color-body)" strokeWidth={2} />
                <text x={x} y={y + 3.5} textAnchor="middle" fontSize={10} fontWeight={700} fill={step >= 6 ? "white" : "var(--mantine-color-dark-9)"}>{i + 1}</text>
              </g>
            );
          })}
          <rect x={sx - 7} y={sy - 7} width={14} height={14} rx={3} fill="var(--mantine-color-violet-6)" stroke="var(--mantine-color-body)" strokeWidth={2} />
        </svg>
        {shown && (
          <div className="pointer-events-none absolute left-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-2 py-1 text-xs shadow-sm">
            <Text size="xs" fw={600}>{t("{n}. {name}", { n: hover! + 1, name: shown.customer!.name || shown.customer!.id })}</Text>
            <Text size="xs">{t("Arrive {time} · {chance} chance", { time: clock(shown.arriveMinute), chance: percent(shown.customer!.chance) })}</Text>
          </div>
        )}
      </div>
      <Text size="xs" c="dimmed" px="xs">{t("Violet square: where the day starts and ends. Darker stops are likelier to order. Lines are straight; roads add about a third.")}</Text>
    </Card>
  );
}

// Target is how a salesperson's month is going against their target.
function Target({ sp }: { sp: SalespersonPlan }) {
  const share = sp.soldThisMonth / sp.monthlyTarget;
  const vals = { sold: Math.round(sp.soldThisMonth).toLocaleString(), target: Math.round(sp.monthlyTarget).toLocaleString(), pct: percent(share) };
  return (
    <Card withBorder padding="md">
      <Stack gap={6}>
        <Group justify="space-between" gap="xs">
          <Text fw={650}>{t("This month's target")}</Text>
          {sp.behindTarget && <StatusPill tone="warn">{t("Behind the pace")}</StatusPill>}
        </Group>
        <Progress value={Math.min(share, 1) * 100} color={sp.behindTarget ? "orange" : "teal"} aria-label={t("Sold this month")} />
        <Text size="sm" c="dimmed">
          {sp.behindTarget
            ? t("{sold} sold of {target} ({pct}). Their customers with the biggest likely orders come first.", vals)
            : t("{sold} sold of {target} ({pct}).", vals)}
        </Text>
      </Stack>
    </Card>
  );
}
