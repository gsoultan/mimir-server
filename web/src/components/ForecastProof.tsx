import { timestampDate } from "@bufbuild/protobuf/wkt";
import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Loader, SegmentedControl, SimpleGrid, Stack, Table, Text, Title } from "@mantine/core";
import { IconAlertCircle, IconRefresh } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import { VisitService, type ProofBin, type ProofGain, type VisitForecastProof, type VisitForecastTeaching } from "../api/gen/mimir/v1/visit_pb";
import { getVisitForecastProof } from "../api/queries";
import { percent } from "../lib/format";
import { leanWords } from "../lib/forecasts";
import { t } from "../i18n";

// Colors: the forecast in the brand teal, the overdue rule in violet,
// guessing as a grey dashed line. Text stays in text inks.
const forecastInk = "var(--mantine-color-teal-7)";
const ruleInk = "var(--mantine-color-violet-6)";
const guessInk = "var(--mantine-color-gray-5)";
const gridInk = "var(--mantine-color-default-border)";
const dimInk = "var(--mantine-color-dimmed)";

const money = (v: number) => Math.round(v).toLocaleString();
const short = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });

// ForecastProof shows how a taught forecast did on the latest weeks its
// models never learned from, in orders and money.
export function ForecastProof({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const { data, error, isPending } = useQuery({ ...getVisitForecastProof(id), retry: false, staleTime: 60_000 });
  const again = useMutation(VisitService.method.getVisitForecastProof, {
    onSuccess: (res) => queryClient.setQueryData(getVisitForecastProof(id).queryKey, res),
  });
  const p = again.data?.proof ?? data?.proof;
  return (
    <Card withBorder padding="lg">
      <Stack gap="lg">
        <Group justify="space-between" align="flex-start" gap="sm">
          <Stack gap={2} className="min-w-0 flex-1 basis-72">
            <Title order={2}>{t("Would it have worked?")}</Title>
            <Text size="sm" c="dimmed">{t("Checked on the latest weeks it never learned from: each week, who it said would order in the next 7 days, against who really did.")}</Text>
          </Stack>
          {p && !p.problem && <Button variant="default" size="xs" leftSection={<IconRefresh size={14} />} loading={again.isPending} onClick={() => again.mutate({ id, again: true })}>{t("Check again")}</Button>}
        </Group>
        {isPending && <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Checking it on recent weeks. This takes a few seconds the first time.")}</Text></Group>}
        {(error ?? again.error) && <Alert color="red" icon={<IconAlertCircle />}>{message((again.error ?? error)!)}</Alert>}
        {p?.problem && <Alert color="orange" icon={<IconAlertCircle />}>{p.problem}</Alert>}
        {p && !p.problem && p.gain.length === 10 && <Proof p={p} />}
      </Stack>
    </Card>
  );
}

function Proof({ p }: { p: VisitForecastProof }) {
  const top = p.gain[1]!;
  const lift = p.rate > 0 ? top.orders / 0.2 : 0;
  return (
    <Stack gap="xl">
      <Alert color="teal" title={t("Visiting its top 20% would have reached {orders} of the orders and {sales} of the sales.", { orders: percent(top.orders), sales: percent(top.sales) })}>
        {t("Picking 20% at random reaches about 20%; visiting the most overdue first reached {overdue}. Its top customers ordered {lift} times as often as customers picked at random. Checked on {rows} customer-weeks from {from} to {to}.", { overdue: percent(top.overdue), lift: lift.toFixed(1), rows: p.rows.toLocaleString(), from: p.from, to: p.to })}
      </Alert>
      <Gain gain={p.gain} />
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="xl">
        <Calibration bins={p.calibration} />
        <Leans p={p} />
      </SimpleGrid>
      <Amounts p={p} />
      <Teachings teachings={p.teachings} />
    </Stack>
  );
}

// Gain: the share of orders (or sales) reached by visiting the top share
// of customers, for the forecast, the overdue rule and guessing.
function Gain({ gain }: { gain: ProofGain[] }) {
  const [what, setWhat] = useState<"orders" | "sales">("orders");
  const [hover, setHover] = useState<number>();
  const w = 600, h = 260, pl = 44, pr = 16, pt = 12, pb = 36;
  const x = (v: number) => pl + v * (w - pl - pr);
  const y = (v: number) => pt + (1 - v) * (h - pt - pb);
  const pts = [{ share: 0, f: 0, r: 0 }, ...gain.map((g) => ({ share: g.share, f: what === "orders" ? g.orders : g.sales, r: what === "orders" ? g.overdue : g.overdueSales }))];
  const path = (k: "f" | "r") => pts.map((q, i) => `${i ? "L" : "M"}${x(q.share).toFixed(1)},${y(q[k]).toFixed(1)}`).join(" ");
  const at = hover !== undefined ? pts[hover] : undefined;
  return (
    <Stack gap="xs">
      <Group justify="space-between" gap="sm">
        <Title order={3} fz="md">{what === "orders" ? t("Orders reached by visiting its top customers") : t("Sales reached by visiting its top customers")}</Title>
        <SegmentedControl size="xs" value={what} onChange={(v) => setWhat(v as "orders" | "sales")} data={[{ value: "orders", label: t("Orders") }, { value: "sales", label: t("Sales") }]} />
      </Group>
      <div className="relative max-w-3xl">
        <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Share of orders reached by how many customers are visited")}
          onMouseLeave={() => setHover(undefined)}
          onMouseMove={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            const v = ((e.clientX - r.left) / r.width * w - pl) / (w - pl - pr);
            setHover(Math.min(10, Math.max(1, Math.round(v * 10))));
          }}>
          {[0, 0.25, 0.5, 0.75, 1].map((v) => (
            <g key={v}>
              <line x1={pl} x2={w - pr} y1={y(v)} y2={y(v)} stroke={gridInk} strokeWidth="1" />
              <text x={pl - 6} y={y(v) + 4} fontSize="11" textAnchor="end" fill={dimInk}>{percent(v)}</text>
            </g>
          ))}
          {[0, 0.2, 0.4, 0.6, 0.8, 1].map((v) => <text key={v} x={x(v)} y={h - 18} fontSize="11" textAnchor="middle" fill={dimInk}>{percent(v)}</text>)}
          <text x={(pl + w - pr) / 2} y={h - 2} fontSize="11" textAnchor="middle" fill={dimInk}>{t("customers visited, best first")}</text>
          <line x1={x(0)} y1={y(0)} x2={x(1)} y2={y(1)} stroke={guessInk} strokeWidth="2" strokeDasharray="5 4" />
          <path d={path("r")} fill="none" stroke={ruleInk} strokeWidth="2" strokeLinejoin="round" />
          <path d={path("f")} fill="none" stroke={forecastInk} strokeWidth="2.5" strokeLinejoin="round" />
          {at && <line x1={x(at.share)} x2={x(at.share)} y1={pt} y2={h - pb} stroke={dimInk} strokeWidth="1" />}
          {pts.slice(1).map((q, i) => (
            <g key={q.share}>
              <circle cx={x(q.share)} cy={y(q.r)} r={hover === i + 1 ? 5 : 3.5} fill={ruleInk} stroke="var(--mantine-color-body)" strokeWidth="2" />
              <circle cx={x(q.share)} cy={y(q.f)} r={hover === i + 1 ? 5 : 4} fill={forecastInk} stroke="var(--mantine-color-body)" strokeWidth="2" />
            </g>
          ))}
        </svg>
        {at && (
          <div className="pointer-events-none absolute right-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-3 py-2 text-xs shadow-sm">
            <Text size="xs" fw={600}>{t("Visiting the top {share}", { share: percent(at.share) })}</Text>
            <Text size="xs">{t("The forecast: {v}", { v: percent(at.f) })}</Text>
            <Text size="xs">{t("Most overdue first: {v}", { v: percent(at.r) })}</Text>
            <Text size="xs">{t("At random: {v}", { v: percent(at.share) })}</Text>
          </div>
        )}
      </div>
      <Group gap="lg">
        <Key ink={forecastInk} label={t("The forecast")} />
        <Key ink={ruleInk} label={t("Most overdue first")} />
        <Key ink={guessInk} dashed label={t("At random")} />
      </Group>
      <Table fz="sm" verticalSpacing={4} className="max-w-xl">
        <Table.Thead><Table.Tr><Table.Th>{t("Visit the top")}</Table.Th><Table.Th>{t("The forecast")}</Table.Th><Table.Th>{t("Most overdue first")}</Table.Th><Table.Th>{t("At random")}</Table.Th></Table.Tr></Table.Thead>
        <Table.Tbody>
          {[0, 1, 2, 4].map((i) => {
            const g = gain[i]!;
            return (
              <Table.Tr key={i}>
                <Table.Td>{percent(g.share)}</Table.Td>
                <Table.Td fw={600}>{percent(what === "orders" ? g.orders : g.sales)}</Table.Td>
                <Table.Td>{percent(what === "orders" ? g.overdue : g.overdueSales)}</Table.Td>
                <Table.Td>{percent(g.share)}</Table.Td>
              </Table.Tr>
            );
          })}
        </Table.Tbody>
      </Table>
    </Stack>
  );
}

function Key({ ink, label, dashed }: { ink: string; label: string; dashed?: boolean }) {
  return (
    <Group gap={6}>
      <span className="inline-block w-5" style={dashed ? { borderTop: `2px dashed ${ink}` } : { height: 3, background: ink, borderRadius: 2 }} />
      <Text size="xs" c="dimmed">{label}</Text>
    </Group>
  );
}

// Calibration: for each band of chance given, how many really ordered.
function Calibration({ bins }: { bins: ProofBin[] }) {
  const [hover, setHover] = useState<number>();
  const w = 320, h = 220, pl = 40, pr = 20, pt = 10, pb = 34;
  const bw = (w - pl - pr) / 10;
  const y = (v: number) => pt + (1 - v) * (h - pt - pb);
  const at = hover !== undefined ? bins[hover] : undefined;
  return (
    <Stack gap="xs">
      <Title order={3} fz="md">{t("When it says 70%, is it 70%?")}</Title>
      <Text size="sm" c="dimmed">{t("Customers grouped by the chance it gave. Bars are how many of them really ordered; the line is what it said.")}</Text>
      <div className="relative">
        <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Chance given against how often customers ordered")} onMouseLeave={() => setHover(undefined)}>
          {[0, 0.5, 1].map((v) => (
            <g key={v}>
              <line x1={pl} x2={w - pr} y1={y(v)} y2={y(v)} stroke={gridInk} />
              <text x={pl - 6} y={y(v) + 4} fontSize="11" textAnchor="end" fill={dimInk}>{percent(v)}</text>
            </g>
          ))}
          <line x1={pl} y1={y(0)} x2={w - pr} y2={y(1)} stroke={guessInk} strokeWidth="1.5" strokeDasharray="4 3" />
          {bins.map((b, i) => {
            const bx = pl + b.from * 10 * bw + 1;
            const top = y(b.ordered);
            return (
              <g key={b.from} onMouseEnter={() => setHover(i)}>
                <rect x={pl + b.from * 10 * bw} y={pt} width={bw} height={h - pt - pb} fill="transparent" />
                <path d={`M${bx},${y(0)} V${top + 4} Q${bx},${top} ${bx + 4},${top} H${bx + bw - 6} Q${bx + bw - 2},${top} ${bx + bw - 2},${top + 4} V${y(0)} Z`} fill={forecastInk} opacity={hover === undefined || hover === i ? 0.85 : 0.4} />
                <line x1={bx} x2={bx + bw - 2} y1={y(b.given)} y2={y(b.given)} stroke="var(--mantine-color-text)" strokeWidth="2" />
              </g>
            );
          })}
          {[0, 0.5, 1].map((v) => <text key={v} x={pl + v * 10 * bw} y={h - 18} fontSize="11" textAnchor="middle" fill={dimInk}>{percent(v)}</text>)}
          <text x={(pl + w - pr) / 2} y={h - 2} fontSize="11" textAnchor="middle" fill={dimInk}>{t("chance it gave")}</text>
        </svg>
        {at && (
          <div className="pointer-events-none absolute right-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-3 py-2 text-xs shadow-sm">
            <Text size="xs" fw={600}>{t("Given {from} to {to}", { from: percent(at.from), to: percent(at.to) })}</Text>
            <Text size="xs">{t("{n} customer-weeks", { n: at.customers.toLocaleString() })}</Text>
            <Text size="xs">{t("It said {given}; {ordered} ordered", { given: percent(at.given), ordered: percent(at.ordered) })}</Text>
          </div>
        )}
      </div>
    </Stack>
  );
}

// Leans: the columns its chance leans on most, in plain words.
function Leans({ p }: { p: VisitForecastProof }) {
  const leans = [...p.leans].filter((l) => l.drop > 0).sort((a, b) => b.drop - a.drop).slice(0, 6);
  const most = leans[0]?.drop ?? 0;
  return (
    <Stack gap="xs">
      <Title order={3} fz="md">{t("What it looks at most")}</Title>
      <Text size="sm" c="dimmed">{t("How much worse it ranks customers when one thing is hidden from it. The longer the bar, the more it relies on it.")}</Text>
      {p.promos && (
        <Text size="sm">
          {p.promoDrop > 0.005
            ? t("Promos help: hiding the promo list makes its ranking {pct} worse.", { pct: percent(p.promoDrop / Math.max(p.auc, 0.01)) })
            : t("The promo list doesn't help the ranking yet. It may once there are more promos to learn from.")}
        </Text>
      )}
      {p.daysOff && (
        <Text size="sm">
          {p.daysOffDrop > 0.005
            ? t("Days off help: hiding them makes its ranking {pct} worse.", { pct: percent(p.daysOffDrop / Math.max(p.auc, 0.01)) })
            : t("The days off don't help the ranking yet. They may once the history has more of them.")}
        </Text>
      )}
      {leans.length === 0 ? <Text size="sm" c="dimmed">{t("No single thing stands out; it weighs them together.")}</Text> : (
        <Stack gap={8} mt={4}>
          {leans.map((l) => (
            <div key={l.column}>
              <Group justify="space-between" gap="xs" wrap="nowrap">
                <Text size="sm">{leanWords(l.column)}</Text>
                <Text size="xs" c="dimmed">{percent(l.drop / most)}</Text>
              </Group>
              <div className="mt-1 h-2 rounded-full bg-[var(--mantine-color-default-hover)]">
                <div className="h-2 rounded-full" style={{ width: `${Math.max(3, (l.drop / most) * 100)}%`, background: forecastInk }} />
              </div>
            </div>
          ))}
        </Stack>
      )}
    </Stack>
  );
}

// Amounts: the amount guessed against the real order, and how far off by
// size of order.
function Amounts({ p }: { p: VisitForecastProof }) {
  const [hover, setHover] = useState<number>();
  if (p.points.length === 0) return null;
  const w = 320, h = 240, pl = 52, pr = 22, pt = 10, pb = 34;
  const top = Math.max(...p.points.map((q) => Math.max(q.guess, q.real)), 1);
  const x = (v: number) => pl + (v / top) * (w - pl - pr);
  const y = (v: number) => pt + (1 - v / top) * (h - pt - pb);
  const at = hover !== undefined ? p.points[hover] : undefined;
  const words: Record<string, string> = { small: t("Small orders"), medium: t("Medium orders"), large: t("Large orders") };
  return (
    <SimpleGrid cols={{ base: 1, md: 2 }} spacing="xl">
      <Stack gap="xs">
        <Title order={3} fz="md">{t("Amount guessed against the real order")}</Title>
        <Text size="sm" c="dimmed">{t("Each dot is an order it never learned from. On the dashed line the guess was exactly right.")}</Text>
        <div className="relative">
          <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Guessed amount against real amount")} onMouseLeave={() => setHover(undefined)}>
            {[0, 0.5, 1].map((v) => (
              <g key={v}>
                <line x1={pl} x2={w - pr} y1={y(v * top)} y2={y(v * top)} stroke={gridInk} />
                <text x={pl - 6} y={y(v * top) + 4} fontSize="10" textAnchor="end" fill={dimInk}>{short.format(v * top)}</text>
                <text x={x(v * top)} y={h - 18} fontSize="10" textAnchor="middle" fill={dimInk}>{short.format(v * top)}</text>
              </g>
            ))}
            <line x1={x(0)} y1={y(0)} x2={x(top)} y2={y(top)} stroke={guessInk} strokeWidth="1.5" strokeDasharray="4 3" />
            {p.points.map((q, i) => (
              <circle key={i} cx={x(q.real)} cy={y(q.guess)} r={hover === i ? 6 : 4} fill={forecastInk} fillOpacity={0.55} stroke="var(--mantine-color-body)" strokeWidth="1"
                onMouseEnter={() => setHover(i)} />
            ))}
            <text x={(pl + w - pr) / 2} y={h - 2} fontSize="11" textAnchor="middle" fill={dimInk}>{t("real order")}</text>
            <text x={10} y={(pt + h - pb) / 2} fontSize="11" textAnchor="middle" fill={dimInk} transform={`rotate(-90 12 ${(pt + h - pb) / 2})`}>{t("guessed")}</text>
          </svg>
          {at && (
            <div className="pointer-events-none absolute right-2 top-2 rounded-md border border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-body)] px-3 py-2 text-xs shadow-sm">
              <Text size="xs">{t("Real {real}, guessed {guess}", { real: money(at.real), guess: money(at.guess) })}</Text>
            </div>
          )}
        </div>
      </Stack>
      <Stack gap="xs">
        <Title order={3} fz="md">{t("How far off, by size of order")}</Title>
        <Table fz="sm" verticalSpacing={6}>
          <Table.Thead><Table.Tr><Table.Th /><Table.Th>{t("Typical order")}</Table.Th><Table.Th>{t("Off by, on average")}</Table.Th></Table.Tr></Table.Thead>
          <Table.Tbody>
            {p.sizes.map((z) => (
              <Table.Tr key={z.name}>
                <Table.Td>{words[z.name] ?? z.name}</Table.Td>
                <Table.Td>{money(z.real)}</Table.Td>
                <Table.Td>{money(z.off)}{z.real > 0 && <Text span size="xs" c="dimmed">{" "}{t("({pct} of a typical order)", { pct: percent(z.off / z.real) })}</Text>}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
        <Text size="sm" c="dimmed">{t("Plans rank by chance times amount, so the amount matters most on large orders.")}</Text>
      </Stack>
    </SimpleGrid>
  );
}

// Teachings: each teaching's score, so a drop shows at once.
function Teachings({ teachings }: { teachings: VisitForecastTeaching[] }) {
  if (teachings.length < 2) {
    return <Text size="sm" c="dimmed">{t("Each time it learns again, its score is added here, so you can see whether it holds up.")}</Text>;
  }
  const w = 600, h = 140, pl = 40, pr = 12, pt = 10, pb = 26;
  const n = teachings.length;
  const x = (i: number) => pl + (i / Math.max(n - 1, 1)) * (w - pl - pr);
  const y = (v: number) => pt + (1 - v) * (h - pt - pb);
  const line = (k: "chanceScore" | "chanceBaseline") => teachings.map((q, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(q[k]).toFixed(1)}`).join(" ");
  return (
    <Stack gap="xs">
      <Title order={3} fz="md">{t("Its score at each teaching")}</Title>
      <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Right answers at each teaching")}>
        {[0, 0.5, 1].map((v) => (
          <g key={v}>
            <line x1={pl} x2={w - pr} y1={y(v)} y2={y(v)} stroke={gridInk} />
            <text x={pl - 6} y={y(v) + 4} fontSize="11" textAnchor="end" fill={dimInk}>{percent(v)}</text>
          </g>
        ))}
        <path d={line("chanceBaseline")} fill="none" stroke={guessInk} strokeWidth="2" strokeDasharray="5 4" />
        <path d={line("chanceScore")} fill="none" stroke={forecastInk} strokeWidth="2.5" />
        {teachings.map((q, i) => (
          <circle key={i} cx={x(i)} cy={y(q.chanceScore)} r="4" fill={forecastInk} stroke="var(--mantine-color-body)" strokeWidth="2">
            <title>{t("{date}: {score} right", { date: q.time ? timestampDate(q.time).toLocaleDateString() : "", score: percent(q.chanceScore) })}</title>
          </circle>
        ))}
      </svg>
      <Group gap="lg">
        <Key ink={forecastInk} label={t("Order or not, right")} />
        <Key ink={guessInk} dashed label={t("Always giving the most common answer")} />
      </Group>
    </Stack>
  );
}
