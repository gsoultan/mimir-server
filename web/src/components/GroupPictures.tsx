import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, SimpleGrid, Stack, Text } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconArrowDownRight, IconArrowUpRight } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { TrainingService, type GroupReport, type GroupTrait, type Job } from "../api/gen/mimir/v1/training_pb";
import { allTrainingQueries, whoAmI } from "../api/queries";
import { locale, t } from "../i18n";
import { apartness, bestFit, close, misfits, suggestion } from "../lib/grouppictures";
import { short } from "../lib/report";
import { axes, Bar, Frame, Key, Picture } from "./LookCloser";

const colors = ["var(--run-1)", "var(--run-4)", "var(--run-2)", "var(--run-3)", "var(--run-5)", "var(--run-6)", "var(--mantine-color-grape-6)", "var(--mantine-color-cyan-7)"];
const color = (g: number) => colors[g] ?? "var(--mantine-color-gray-5)";
const n = (v: number | bigint) => Number(v).toLocaleString(locale);
const pct = (v: number) => `${Math.round(v * 100).toLocaleString(locale)}%`;
const fit = (v: number) => v.toLocaleString(locale, { minimumFractionDigits: 2, maximumFractionDigits: 2 });

// Regroup is what the pictures need to teach a grouping again with
// another number of groups: whether this person may, and how.
export type Regroup = { can: boolean; busy: boolean; error?: string; make: (k: number) => void };

// useRegroup teaches job's grouping again with k groups, as a new run
// next to it, and opens that run.
export function useRegroup(job: Job): Regroup {
  const me = useQuery(whoAmI);
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const create = useMutation(TrainingService.method.createJob, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      notifications.show({ message: t("Teaching {name} again with {k} groups.", { name: res.job?.name ?? "", k: res.job?.settings?.groups ?? 0 }) });
      if (res.job) await navigate({ to: "/training/$id", params: { id: res.job.id } });
    },
  });
  return {
    can: !!me.data?.permissions.includes("models.write"),
    busy: create.isPending,
    error: create.error ? message(create.error) : undefined,
    make: (k) => create.mutate({
      name: t("{name}, {k} groups", { name: job.name.replace(/, \d+ groups$/, ""), k }),
      description: job.description, architecture: job.architecture, datasetId: job.datasetId, workerId: job.runOn,
      settings: { epochs: job.settings?.epochs, holdOut: job.settings?.holdOut, groups: k },
    }),
  };
}

// GroupPictures shows how a grouping came out: its rows on a map, why
// this many groups, how well rows fit their group and what sets each
// group apart. With regroup, someone who may can teach it again with
// another number of groups.
export function GroupPictures({ g, regroup }: { g: GroupReport; regroup?: Regroup }) {
  return (
    <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
      <RowMap g={g} />
      <WhyK g={g} regroup={regroup} />
      <Fits g={g} />
      <Apart g={g} />
    </SimpleGrid>
  );
}

// overall is the mean fit of every row, from each group's mean.
function overall(g: GroupReport) {
  const rows = g.groups.reduce((s, x) => s + Number(x.rows), 0);
  return rows === 0 ? 0 : g.groups.reduce((s, x) => s + x.fit * Number(x.rows), 0) / rows;
}

function RowMap({ g }: { g: GroupReport }) {
  const title = t("A map of the rows");
  const pts = g.points;
  if (pts.length === 0) return null;
  const xs = pts.map((p) => p.x), ys = pts.map((p) => p.y);
  const pad = (lo: number, hi: number): [number, number] => { const d = (hi - lo) * 0.04 || 1; return [lo - d, hi + d]; };
  const a = axes({ x: pad(Math.min(...xs), Math.max(...xs)), y: pad(Math.min(...ys), Math.max(...ys)), pl: 10, pr: 10, h: 280 });
  const how = apartness(overall(g));
  const say = (
    <>
      {how === "apart" && t("The groups stand well apart: most rows are much nearer their own group than any other.")}
      {how === "clear" && t("The groups are clear, with some rows in between that could go either way.")}
      {how === "overlap" && t("The groups overlap a lot, so the rows don't fall into clear kinds. Treat the groups as rough.")}{" "}
      {t("These two sides keep {pct} of how the rows differ, so groups that touch here may still be apart in the columns.", { pct: pct(g.kept) })}
    </>
  );
  return (
    <Picture title={title} say={say}>
      <Frame a={a} label={title}>
        {pts.map((p, i) => <circle key={i} cx={a.X(p.x)} cy={a.Y(p.y)} r={3} fill={color(p.group)} fillOpacity={0.75} />)}
      </Frame>
      <Key items={g.groups.map((x, i): [string, string] => [color(i), x.name])} />
      {BigInt(pts.length) < g.rows && <Text size="xs" c="dimmed">{t("{n1} of the {n2} rows, picked at random with a few of every group.", { n1: n(pts.length), n2: n(g.rows) })}</Text>}
    </Picture>
  );
}

function WhyK({ g, regroup }: { g: GroupReport; regroup?: Regroup }) {
  const fits = g.fits.map((f) => ({ k: f.k, score: f.score }));
  const best = bestFit(fits);
  const offer = suggestion(fits, g.chosen);
  const [pick, setPick] = useState<number | undefined>(undefined);
  const k = pick ?? offer;
  if (!best) return null;
  const now = fits.find((f) => f.k === g.chosen);
  const near = close(fits, g.chosen);
  const title = t("Why {k} groups", { k: g.chosen });
  const say = g.forced
    ? (best.k === g.chosen
      ? t("You asked for {k} groups, which is also the number that fits best.", { k: g.chosen })
      : t("You asked for {k} groups. {best} groups would fit better ({a} against {b}).", { k: g.chosen, best: best.k, a: fit(best.score), b: fit(now?.score ?? 0) }))
    : (near
      ? t("{k} groups fit best, but {other} fit almost as well ({a} against {b}), so either is a fair way to split the rows.", { k: g.chosen, other: near.k, a: fit(now?.score ?? 0), b: fit(near.score) })
      : t("{k} groups fit best: with this many, rows sit most clearly in their own group.", { k: g.chosen }));
  const lo = Math.min(0, ...fits.map((f) => f.score)), hi = Math.max(0.1, ...fits.map((f) => f.score));
  const a = axes({ x: [1.5, 8.5], y: [lo, hi], xt: fits.map((f) => f.k), yt: [lo, (lo + hi) / 2, hi].filter((v, i, all) => all.indexOf(v) === i), fy: (v) => fit(v), xl: t("Number of groups"), yl: t("Fit"), h: 240 });
  return (
    <Picture title={title} say={say}>
      <Frame a={a} label={title}>
        {fits.map((f) => {
          const x = a.X(f.k), w = 26, top = a.Y(Math.max(f.score, 0)), bottom = a.Y(Math.min(f.score, 0));
          const chosen = f.k === g.chosen, picked = f.k === k && !chosen;
          return (
            <g key={f.k} onClick={() => setPick(f.k)} style={{ cursor: regroup?.can && !chosen ? "pointer" : undefined }}>
              <rect x={x - w / 2} y={top} width={w} height={Math.max(bottom - top, 1)} rx={3}
                fill={chosen ? "var(--mantine-color-teal-7)" : picked ? "var(--run-1)" : "var(--mantine-color-gray-4)"}>
                <title>{t("{k} groups: fit {score}", { k: f.k, score: fit(f.score) })}</title>
              </rect>
              {chosen && <text x={x} y={top - 5} fontSize="10" textAnchor="middle" fill="var(--mantine-color-text)">{t("now")}</text>}
            </g>
          );
        })}
      </Frame>
      <Text size="xs" c="dimmed">{t("Fit is each row's silhouette, averaged: how much nearer a row is to its own group than to the next nearest, from -1 to 1. Above 0.5 the groups are clearly apart; under 0.25 they overlap.")}</Text>
      {regroup?.can && k !== undefined && (
        <Group justify="space-between" wrap="wrap" gap="xs">
          <Text size="xs" c="dimmed">{t("Tap a bar to pick another number. It teaches a new model next to this one.")}</Text>
          <Button size="xs" variant="light" loading={regroup.busy} onClick={() => regroup.make(k)}>{t("Make {k} groups instead", { k })}</Button>
        </Group>
      )}
      {regroup?.error && <Alert color="red" icon={<IconAlertCircle />}>{regroup.error}</Alert>}
    </Picture>
  );
}

function Fits({ g }: { g: GroupReport }) {
  const title = t("How well rows fit their group");
  if (g.groups.length === 0) return null;
  const worst = g.groups.reduce((w, x) => (x.fit < w.fit ? x : w));
  const off = misfits(worst.fitBins);
  const say = off >= 0.05
    ? t("Rows of {name} fit least well: {pct} of them sit nearer another group. Answers for rows like these are the least certain.", { name: worst.name, pct: pct(off) })
    : t("Almost every row sits nearer its own group than any other.");
  return (
    <Picture title={title} say={say}>
      <Stack gap={10}>
        {g.groups.map((x, i) => {
          const most = Math.max(1, ...x.fitBins.map(Number));
          const steps = x.fitBins.length || 1;
          return (
            <div key={x.name}>
              <Group justify="space-between" gap="xs" wrap="nowrap">
                <Text size="sm" fw={600} truncate title={x.name}><span aria-hidden="true" style={{ display: "inline-block", width: 9, height: 9, borderRadius: 3, background: color(i), marginRight: 6 }} />{x.name}</Text>
                <Text size="xs" c="dimmed" className="shrink-0">{t("fit {score}", { score: fit(x.fit) })}</Text>
              </Group>
              <svg viewBox={`0 0 ${steps * 10} 24`} className="mt-1 h-6 w-full" preserveAspectRatio="none" role="img" aria-label={t("How {name}'s rows fit, from -1 to 1", { name: x.name })}>
                <line x1={steps * 5} x2={steps * 5} y1={0} y2={24} stroke="var(--mantine-color-default-border)" />
                {x.fitBins.map((b, j) => {
                  const h = (Number(b) / most) * 22;
                  return <rect key={j} x={j * 10 + 1} y={24 - h} width={8} height={h} fill={j < steps / 2 ? "var(--run-4)" : color(i)} />;
                })}
              </svg>
            </div>
          );
        })}
      </Stack>
      <Group justify="space-between"><Text size="xs" c="dimmed">{t("-1: nearer another group")}</Text><Text size="xs" c="dimmed">{t("1: right in its own")}</Text></Group>
    </Picture>
  );
}

// trait says what one trait means for a group, in a sentence.
function trait(x: GroupTrait) {
  switch (x.kind) {
    case "number": return t("{column} is about {group}, against {all} for all rows.", { column: x.column, group: short(x.group), all: short(x.all) });
    case "yesno": return t("{column} is yes in {group} of rows, against {all} for all rows.", { column: x.column, group: pct(x.group), all: pct(x.all) });
    default: return t("{column} is {value} in {group} of rows, against {all} for all rows.", { column: x.column, value: x.value, group: pct(x.group), all: pct(x.all) });
  }
}

function Apart({ g }: { g: GroupReport }) {
  const title = t("What sets each group apart");
  const total = Number(g.rows) || 1;
  return (
    <Picture title={title} say={t("Each group's rows compared with all of them. Only differences of at least a quarter of the usual spread are listed.")}>
      <Stack gap="md">
        {g.groups.map((x, i) => (
          <div key={x.name}>
            <Group justify="space-between" gap="xs" wrap="nowrap">
              <Text size="sm" fw={700} truncate title={x.name}><span aria-hidden="true" style={{ display: "inline-block", width: 9, height: 9, borderRadius: 3, background: color(i), marginRight: 6 }} />{x.name}</Text>
              <Text size="xs" c="dimmed" className="shrink-0">{t("{count} rows · {pct}", { count: n(x.rows), pct: pct(Number(x.rows) / total) })}</Text>
            </Group>
            <div className="mt-1"><Bar share={Number(x.rows) / total} color={color(i)} /></div>
            {x.traits.length === 0
              ? <Text size="sm" c="dimmed" mt={4}>{t("Nothing sets it apart much: it's like the rows overall.")}</Text>
              : (
                <Stack gap={2} mt={4}>
                  {x.traits.map((tr) => (
                    <Group key={tr.column + tr.value} gap={6} wrap="nowrap" align="flex-start">
                      {tr.z > 0
                        ? <IconArrowUpRight size={16} className="mt-0.5 shrink-0" color="var(--mantine-color-teal-7)" aria-label={t("more")} />
                        : <IconArrowDownRight size={16} className="mt-0.5 shrink-0" color="var(--run-4)" aria-label={t("less")} />}
                      <Text size="sm">{trait(tr)}</Text>
                    </Group>
                  ))}
                </Stack>
              )}
          </div>
        ))}
      </Stack>
      <Text size="xs" c="dimmed">{t("Averages of number columns read empty cells as the column's average.")}</Text>
    </Picture>
  );
}
