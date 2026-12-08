import { Alert, Badge, Drawer, Group, Loader, SimpleGrid, Stack, Text } from "@mantine/core";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import type { ForecastCustomer, PlannedCustomer } from "../api/gen/mimir/v1/visit_pb";
import { forecastCustomer } from "../api/queries";
import { percent } from "../lib/format";
import { reasonText } from "../lib/reasons";
import { locale, t } from "../i18n";
import { OfferToo } from "./OfferToo";
import { StatTile } from "./ui";

const orderInk = "var(--mantine-color-teal-7)";
const promoInk = "var(--mantine-color-yellow-6)";
const visitInk = "var(--mantine-color-violet-6)";
const dimInk = "var(--mantine-color-dimmed)";
const gridInk = "var(--mantine-color-default-border)";

const dayOf = (d: string) => Math.round(new Date(d + "T00:00:00Z").getTime() / 86_400_000);
const shortDate = (d: string) => new Date(d + "T00:00:00").toLocaleDateString(locale, { day: "numeric", month: "short" });
const monthName = (day: number) => new Date(day * 86_400_000).toLocaleDateString(locale, { month: "short", timeZone: "UTC" });

// CustomerStory opens one customer's last year beside a plan: their
// orders, the visits, when the next order is due, and why they are worth
// a visit now.
export function CustomerStory({ forecastId, customer, onClose }: { forecastId: string; customer?: PlannedCustomer; onClose: () => void }) {
  const { data, error, isPending } = useQuery({ ...forecastCustomer(forecastId, customer?.id ?? ""), enabled: !!customer, staleTime: 60_000 });
  const c = data?.customer;
  return (
    <Drawer opened={!!customer} onClose={onClose} position="right" size="xl" title={<Group gap="xs"><Text fw={700}>{customer?.name || customer?.id}</Text>{customer?.kind && <Badge size="sm" variant="outline" color="gray">{customer.kind}</Badge>}</Group>}>
      {customer && (
        <Stack gap="lg">
          {isPending && <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading their orders and visits.")}</Text></Group>}
          {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
          {c && !c.found && <Text size="sm" c="dimmed">{t("The forecast has no orders or visits of theirs, so it treats them as a new customer.")}</Text>}
          {c && c.found && <Story c={c} planned={customer} />}
        </Stack>
      )}
    </Drawer>
  );
}

function Story({ c, planned }: { c: ForecastCustomer; planned: PlannedCustomer }) {
  return (
    <>
      {c.reason && <Alert color="teal" variant="light">{reasonText(c.reasonParts, c.reason)}</Alert>}
      <SimpleGrid cols={{ base: 2, sm: 4 }} spacing="xs">
        <StatTile value={percent(planned.chance)} label={t("chance they order")} />
        <StatTile value={planned.orderValue > 0 ? Math.round(planned.orderValue).toLocaleString() : "–"} label={t("likely amount")} />
        <StatTile value={c.usualGapDays > 0 ? t("{n} days", { n: Math.round(c.usualGapDays) }) : "–"} label={t("between orders, usually")} />
        <StatTile value={c.nextDue ? shortDate(c.nextDue) : "–"} label={c.nextDue && c.nextDue <= c.to ? t("next order was due, overdue now") : t("next order due")} />
      </SimpleGrid>
      <Timeline c={c} />
      <Text size="sm" c="dimmed">
        {c.orders.length === 1 ? t("1 order and {visits} visits in the last year.", { visits: c.visits.length }) : t("{orders} orders and {visits} visits in the last year.", { orders: c.orders.length, visits: c.visits.length })}
        {" "}{c.avgAmount > 0 ? t("Their orders are usually about {amount}.", { amount: c.avgAmount.toLocaleString() }) : ""}
      </Text>
      <OfferToo c={planned} size="sm" />
    </>
  );
}

// Timeline draws the year: orders as bars by amount, visits as marks
// below (filled when an order was taken), and the next order's due day.
function Timeline({ c }: { c: ForecastCustomer }) {
  const [hover, setHover] = useState<string>();
  const from = dayOf(c.from), to = dayOf(c.to) + 1;
  const due = c.nextDue ? dayOf(c.nextDue) : undefined;
  const end = Math.max(to, due !== undefined ? Math.min(due + 3, to + 60) : to);
  const w = 640, h = 190, pl = 10, pr = 10, top = 14, base = 120, visitY = 146;
  const x = (d: number) => pl + ((d - from) / (end - from)) * (w - pl - pr);
  const most = Math.max(...c.orders.map((o) => o.amount), 1);
  const months: number[] = [];
  for (let d = from; d < end; d++) {
    if (new Date(d * 86_400_000).getUTCDate() === 1) months.push(d);
  }
  return (
    <Stack gap={4}>
      <div className="relative">
        <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Orders and visits in the last year")} onMouseLeave={() => setHover(undefined)}>
          {months.map((d) => (
            <g key={d}>
              <line x1={x(d)} x2={x(d)} y1={top} y2={visitY + 10} stroke={gridInk} />
              <text x={x(d) + 3} y={h - 8} fontSize="11" fill={dimInk}>{monthName(d)}</text>
            </g>
          ))}
          <line x1={pl} x2={w - pr} y1={base} y2={base} stroke={dimInk} strokeWidth="1" />
          {to < end && <rect x={x(to)} y={top} width={x(end) - x(to)} height={visitY + 10 - top} fill="var(--mantine-color-default-hover)" />}
          {c.orders.map((o, i) => {
            const bx = x(dayOf(o.date)), bh = Math.max(3, ((base - top) * o.amount) / most);
            return (
              <g key={`o${i}`} onMouseEnter={() => setHover(o.promo ? t("Ordered {amount} on {date}, in {promo}", { amount: Math.round(o.amount).toLocaleString(), date: shortDate(o.date), promo: o.promo }) : t("Ordered {amount} on {date}", { amount: Math.round(o.amount).toLocaleString(), date: shortDate(o.date) }))}>
                <rect x={bx - 5} y={top} width={10} height={base - top} fill="transparent" />
                <rect x={bx - 2} y={base - bh} width={4} height={bh} rx={2} fill={o.promo ? promoInk : orderInk} />
              </g>
            );
          })}
          {c.visits.map((v, i) => {
            const vx = x(dayOf(v.date));
            return (
              <g key={`v${i}`} onMouseEnter={() => setHover(v.known ? (v.ordered ? t("Visited on {date}, and they ordered", { date: shortDate(v.date) }) : t("Visited on {date}, no order", { date: shortDate(v.date) })) : t("Visited on {date}", { date: shortDate(v.date) }))}>
                <rect x={vx - 5} y={visitY - 9} width={10} height={18} fill="transparent" />
                <circle cx={vx} cy={visitY} r={4} fill={v.ordered ? visitInk : "var(--mantine-color-body)"} stroke={visitInk} strokeWidth={1.5} />
              </g>
            );
          })}
          {due !== undefined && due >= from && (
            <g onMouseEnter={() => setHover(t("Next order due about {date}", { date: shortDate(c.nextDue) }))}>
              <line x1={x(due)} x2={x(due)} y1={top} y2={base} stroke="var(--mantine-color-text)" strokeWidth={1.5} strokeDasharray="4 3" />
              <text x={Math.min(x(due), w - pr - 2)} y={top - 3} fontSize="11" textAnchor={x(due) > w - 80 ? "end" : "middle"} fill="var(--mantine-color-text)">{t("due")}</text>
            </g>
          )}
        </svg>
        {hover && <div className="pointer-events-none absolute left-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-2 py-1 text-xs shadow-sm">{hover}</div>}
      </div>
      <Group gap="lg">
        <Group gap={6}><span className="inline-block h-3 w-1 rounded" style={{ background: orderInk }} /><Text size="xs" c="dimmed">{t("Orders, taller when bigger")}</Text></Group>
        {c.orders.some((o) => o.promo) && <Group gap={6}><span className="inline-block h-3 w-1 rounded" style={{ background: promoInk }} /><Text size="xs" c="dimmed">{t("Orders in a promo")}</Text></Group>}
        <Group gap={6}><span className="inline-block h-2 w-2 rounded-full" style={{ background: visitInk }} /><Text size="xs" c="dimmed">{t("Visit with an order")}</Text></Group>
        <Group gap={6}><span className="inline-block h-2 w-2 rounded-full border" style={{ borderColor: visitInk }} /><Text size="xs" c="dimmed">{t("Visit without one")}</Text></Group>
      </Group>
    </Stack>
  );
}
