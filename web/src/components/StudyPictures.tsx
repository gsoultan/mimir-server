import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Progress, SimpleGrid, Stack, Text, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconInfoCircle, IconTestPipe } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";

import { message } from "../api/client";
import { JobStatus, TrainingService, type Job, type StudyReport } from "../api/gen/mimir/v1/training_pb";
import { allTrainingQueries, getStudy } from "../api/queries";
import { locale, t } from "../i18n";
import { ago } from "../lib/format";
import { bestPass, gapSays, margin, moreSays, steadySays } from "../lib/studypictures";
import { active } from "../lib/training";
import { axes, Frame, Key, Picture } from "./LookCloser";

const pct = (v: number) => `${(v * 100).toLocaleString(locale, { maximumFractionDigits: 1 })}%`;
const points = (v: number) => Math.round(v * 100).toLocaleString(locale);
const n = (v: number | bigint) => Number(v).toLocaleString(locale);
const blue = "var(--run-1)", orange = "var(--run-4)";

// StudyCard finds out, on request, whether more examples would help a
// finished run: in the background it teaches the run's model again on
// parts of its examples, then shows what that found. The run's model
// doesn't change. canWrite says this person may start one; run is the
// run's own score.
export function StudyCard({ job, canWrite, number, run }: { job: Job; canWrite: boolean; number: boolean; run: number }) {
  const queryClient = useQueryClient();
  const { data } = useQuery({ ...getStudy(job.id), refetchInterval: (q) => (q.state.data?.study && active(q.state.data.study) ? 2000 : false) });
  const refresh = () => queryClient.invalidateQueries({ queryKey: allTrainingQueries });
  const start = useMutation(TrainingService.method.startStudy, { onSuccess: refresh });
  const stop = useMutation(TrainingService.method.cancelJob, { onSuccess: refresh });
  if (!data || (!data.canStudy && !data.study)) return null;
  const s = data.study;
  const found = s?.status === JobStatus.SUCCEEDED ? s.report?.study : undefined;
  const error = start.error ?? stop.error;
  const ask = canWrite && data.canStudy && (
    <Button variant={found ? "default" : "filled"} size={found ? "xs" : "sm"} leftSection={<IconTestPipe size={16} />} loading={start.isPending} onClick={() => start.mutate({ jobId: job.id })}>
      {found ? t("Find out again") : t("Find out")}
    </Button>
  );
  return (
    <Card withBorder radius="lg" padding="lg">
      <Stack gap="md">
        <Group justify="space-between" wrap="wrap" gap="xs">
          <Title order={3} fz="lg">{t("Would more examples help?")}</Title>
          {s && !active(s) && ask}
        </Group>
        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        {!s && (
          <Stack gap="sm" align="flex-start">
            <Text size="sm">{t("Find out by teaching it {fits} more times, in the background, on parts of its examples. You'll see whether more examples would raise the score, how steady the score is, and, for a network, how many passes do best. The model you use doesn't change.", { fits: data.fits })}</Text>
            {ask}
            {!canWrite && <Text size="sm" c="dimmed">{t("Someone who may teach models can start it.")}</Text>}
          </Stack>
        )}
        {s && active(s) && (
          <Stack gap="xs">
            <Group justify="space-between" wrap="wrap" gap="xs">
              <Text size="sm" c="dimmed">{s.status === JobStatus.QUEUED ? t("Waiting for room to start. Other runs go first.") : t("Teaching it {fits} more times on parts of its examples. You can leave this page.", { fits: data.fits })}</Text>
              {canWrite && <Button size="xs" variant="default" loading={stop.isPending} onClick={() => stop.mutate({ id: s.id })}>{t("Stop")}</Button>}
            </Group>
            <Progress value={s.stepsPerEpoch > 0 ? (s.step / s.stepsPerEpoch) * 100 : 0} size="lg" radius="xl" animated={s.status === JobStatus.RUNNING} aria-label={t("Progress")} />
          </Stack>
        )}
        {s?.status === JobStatus.FAILED && <Alert color="red" icon={<IconAlertCircle />}>{t("It couldn't finish: {error}", { error: s.error })}</Alert>}
        {s?.status === JobStatus.CANCELLED && <Text size="sm" c="dimmed">{t("Stopped before it finished.")}</Text>}
        {s?.status === JobStatus.SUCCEEDED && !found && <Text size="sm" c="dimmed">{t("It finished without anything to show. Try again.")}</Text>}
        {found && s && (
          <>
            <Alert color="blue" variant="light" icon={<IconInfoCircle />}>
              {t("Worked out {when} by teaching it {fits} more times on parts of the examples. The model you use didn't change.", { when: ago(s.endTime), fits: found.fits })}
              {found.unbalanced && <>{" "}{t("The run also learned from made-up rows of the rarer answers; these were taught on the real rows alone.")}</>}
            </Alert>
            <StudyPictures r={found} job={job} number={number} run={run} canWrite={canWrite} kept={Number(s.report?.examples ?? 0)} />
          </>
        )}
      </Stack>
    </Card>
  );
}

// StudyPictures shows what a study found: the learning curve, how steady
// the score is and, for a network, how many passes do best.
export function StudyPictures({ r, job, number, run, canWrite, kept }: { r: StudyReport; job: Job; number: boolean; run: number; canWrite: boolean; kept: number }) {
  return (
    <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
      <Curve r={r} number={number} kept={kept} />
      <Steady r={r} run={run} number={number} wide={r.passes.length === 0} />
      {r.passes.length > 0 && <Passes r={r} job={job} number={number} canWrite={canWrite} />}
    </SimpleGrid>
  );
}

// range is a score axis from a little under the lowest score to 100%,
// in steps of 10 points, or 5 when the scores sit close together.
function range(values: number[]) {
  const lo = Math.min(...values);
  const step = 1 - lo < 0.15 ? 0.05 : 0.1;
  const from = Math.max(0, Math.floor((lo - 0.02) / step) * step);
  const ticks: number[] = [];
  for (let v = from; v <= 1.0001; v += step) ticks.push(Math.round(v * 100) / 100);
  return { from, ticks };
}

function Curve({ r, number, kept }: { r: StudyReport; number: boolean; kept: number }) {
  const title = t("The score as it learns from more");
  const c = r.curve.map((p) => ({ rows: Number(p.rows), test: p.test, learned: p.learned }));
  if (c.length === 0) return null;
  const last = c[c.length - 1]!, first = c[0]!;
  const more = moreSays(c);
  const gap = gapSays(c);
  const yl = number ? t("Close answers") : t("Right answers");
  const say = (
    <>
      {more?.kind === "yes" && <><b>{t("Yes, likely.")}</b>{" "}{t("The score on new examples is still rising as it learns from more, by about {gain} points each time the examples double. With all {n2} it scored {b}, so doubling them would likely add about {gain} more.", { b: pct(last.test), n2: n(last.rows), gain: points(more.gain) })}</>}
      {more?.kind === "little" && <><b>{t("Probably a little.")}</b>{" "}{t("The score on new examples is still rising as it learns from more, but slowly: by under 2 points each time the examples double. With all {n2} it scored {b}, so doubling them would likely add a point or two.", { b: pct(last.test), n2: n(last.rows) })}</>}
      {more?.kind === "no" && <><b>{t("Probably not.")}</b>{" "}{t("The score on new examples has levelled off at about {b}. Better columns, or another kind of model, would help more than more rows.", { b: pct(last.test) })}</>}
      {!more && t("With all {n1} examples it scored {b} on examples it never saw. There were too few to teach it on less.", { n1: n(last.rows), b: pct(last.test) })}
    </>
  );
  // The band is how far each score on the examples kept aside could be
  // from the score on all new ones: wide when few were kept aside.
  const band = c.map((p) => ({ rows: p.rows, lo: Math.max(0, p.test - margin(p.test, kept)), hi: Math.min(1, p.test + margin(p.test, kept)) }));
  const { from, ticks } = range([...c.flatMap((p) => [p.test, p.learned]), ...band.map((b) => b.lo)]);
  const xt = [0, ...[0.25, 0.5, 0.75, 1].map((s) => Math.round(last.rows * s))];
  const a = axes({ x: [0, last.rows * 1.02], y: [from, 1], xt, yt: ticks, fx: (v) => n(v), fy: (v) => `${Math.round(v * 100)}%`, xl: t("Examples it learned from"), yl, w: 480, h: 260 });
  const line = (k: "test" | "learned", color: string) => (
    <g>
      <polyline points={a.path(c.map((p) => [p.rows, p[k]]))} fill="none" stroke={color} strokeWidth={2.5} strokeLinejoin="round" />
      {c.map((p) => (
        <circle key={p.rows} cx={a.X(p.rows)} cy={a.Y(p[k])} r={4} fill={color}>
          <title>{t("{n1} examples: {score}", { n1: n(p.rows), score: pct(p[k]) })}</title>
        </circle>
      ))}
    </g>
  );
  return (
    <Picture title={title} say={say} wide>
      <Frame a={a} label={title}>
        {kept > 0 && <polygon points={a.path([...band.map((b): [number, number] => [b.rows, b.hi]), ...band.slice().reverse().map((b): [number, number] => [b.rows, b.lo])])} fill={blue} fillOpacity={0.12} />}
        {line("learned", orange)}
        {line("test", blue)}
      </Frame>
      <Key items={[[blue, t("On examples it never saw")], [orange, t("On examples it learned from")]]} />
      <Text size="xs" c="dimmed">
        {gap === "wide" && t("It does {gap} points better on what it learned from, and the gap isn't closing: it remembers more than it understands. A simpler model may do as well.", { gap: points(last.learned - last.test) })}
        {gap === "closing" && t("The gap between the lines is closing as it learns from more, which is what more examples do: it remembers less and understands more.")}
        {gap === "narrow" && t("The lines are close, so it isn't just remembering what it learned from.")}
        {" "}{first.rows < last.rows && kept > 0 && t("Each point is a new model taught on part of the same examples and scored on the same {n1} kept aside. The shaded band is how far each score could be from the score on all new examples.", { n1: n(kept) })}
        {kept > 0 && kept < 200 && <>{" "}{t("With only {n1} kept aside, the points could each be several points off, so read the line's direction rather than single points.", { n1: n(kept) })}</>}
      </Text>
    </Picture>
  );
}

function Steady({ r, run, number, wide }: { r: StudyReport; run: number; number: boolean; wide: boolean }) {
  const title = t("Is the score steady?");
  const st = steadySays(r.splits, run);
  if (!st) return null;
  const between = { lo: pct(st.lo), hi: pct(st.hi) };
  const intro = t("Taught {k} times, each time keeping a different fifth aside, it scored between {lo} and {hi}.", { k: r.splits.length, ...between });
  const say = (
    <>
      {intro}{" "}
      {st.luck === "lucky"
        ? t("This run's {run} is above all of them, so it was likely lucky in which examples it was scored on. Expect about {lo} to {hi} on new ones.", { run: pct(run), ...between })
        : st.luck === "unlucky"
          ? t("This run's {run} is below all of them, so it was likely scored on harder examples than most. Expect about {lo} to {hi} on new ones.", { run: pct(run), ...between })
          : st.kind === "steady"
            ? t("That's steady: the {run} of this run wasn't luck.", { run: pct(run) })
            : st.kind === "varies"
              ? t("That varies a little with which examples it learns from, so read the {run} of this run as give or take a few points.", { run: pct(run) })
              : t("That varies a lot with which examples it learns from, so the {run} of this run is a rough guide. More examples would make it steadier.", { run: pct(run) })}
    </>
  );
  const lo = Math.min(st.lo, run), hi = Math.max(st.hi, run);
  const pad = Math.max(0.02, (hi - lo) * 0.25);
  const x0 = Math.max(0, lo - pad), x1 = Math.min(1, hi + pad);
  const step = x1 - x0 > 0.3 ? 0.1 : x1 - x0 > 0.12 ? 0.05 : 0.02;
  const xt: number[] = [];
  for (let v = Math.ceil(x0 / step) * step; v <= x1 + 1e-9; v += step) xt.push(Math.round(v * 1000) / 1000);
  const a = axes({ x: [x0, x1], y: [0, 1], xt, fx: (v) => `${Math.round(v * 1000) / 10}%`, xl: number ? t("Close answers on each split") : t("Right answers on each split"), w: wide ? 560 : 360, h: 150, pl: 14, pr: 14 });
  const y = a.Y(0.5);
  // Splits that land on the same spot share one label: "1, 5".
  const labels = new Map<number, number[]>();
  r.splits.forEach((v, i) => { const k = Math.round(a.X(v) / 12); labels.set(k, [...(labels.get(k) ?? []), i + 1]); });
  return (
    <Picture title={title} say={say} wide={wide}>
      <Frame a={a} label={title}>
        <rect x={a.X(st.lo) - 8} y={y - 14} width={a.X(st.hi) - a.X(st.lo) + 16} height={28} rx={14} fill={blue} fillOpacity={0.12} />
        {r.splits.map((v, i) => (
          <g key={i}>
            <circle cx={a.X(v)} cy={y} r={7} fill={blue}><title>{t("Split {k}: {score}", { k: i + 1, score: pct(v) })}</title></circle>
            {labels.get(Math.round(a.X(v) / 12))?.[0] === i + 1 && <text x={a.X(v)} y={y - 18} fontSize="10" textAnchor="middle" fill="var(--mantine-color-dimmed)">{labels.get(Math.round(a.X(v) / 12))!.join(", ")}</text>}
          </g>
        ))}
        <line x1={a.X(run)} x2={a.X(run)} y1={a.pt} y2={a.h - a.pb} stroke={orange} strokeWidth={2} strokeDasharray="4 3" />
      </Frame>
      <Key items={[[blue, t("One split")], [orange, t("This run"), true]]} />
      {r.byDate && <Text size="xs" c="dimmed">{t("This run kept its latest examples aside by {column}; the splits are picked at random, so they also mix old and new.", { column: r.byDate })}</Text>}
    </Picture>
  );
}

function Passes({ r, job, number, canWrite }: { r: StudyReport; job: Job; number: boolean; canWrite: boolean }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const create = useMutation(TrainingService.method.createJob, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      notifications.show({ message: t("Teaching {name} again with {k} passes.", { name: res.job?.name ?? "", k: res.job?.settings?.epochs ?? 0 }) });
      if (res.job) await navigate({ to: "/training/$id", params: { id: res.job.id } });
    },
  });
  const title = t("Which setting works best");
  const ps = r.passes.map((p) => ({ pass: p.pass, test: p.test, learned: p.learned }));
  const b = bestPass(ps, r.ran);
  if (!b) return null;
  const say = (
    <>
      {b.kind === "more" && t("{k} passes do best on new examples, {best} against {now} after the {ran} this run made. Teaching it longer would help.", { k: b.best, best: pct(b.test), now: pct(b.now), ran: r.ran })}
      {b.kind === "fewer" && t("{k} passes do best on new examples, {best} against {now} after the {ran} this run made. It learned for too long.", { k: b.best, best: pct(b.test), now: pct(b.now), ran: r.ran })}
      {b.kind === "right" && t("The {ran} passes this run made are about right: more don't do better on new examples.", { ran: r.ran })}
      {b.remembers && <>{" "}{t("After {k}, it keeps getting better at the examples it learned from but worse at new ones.", { k: b.best })}</>}
    </>
  );
  const last = ps[ps.length - 1]!.pass;
  // About right: mark the passes the run made, not a best that's no
  // better.
  const mark = b.kind === "right" ? { pass: Math.min(r.ran, last), test: b.now } : { pass: b.best, test: b.test };
  const { from, ticks } = range(ps.flatMap((p) => [p.test, p.learned]));
  const every = Math.max(1, Math.ceil(last / 6));
  const xt = ps.map((p) => p.pass).filter((v) => v === 1 || v % every === 0);
  const a = axes({ x: [0.5, last + 0.5], y: [from, 1], xt, yt: ticks, fy: (v) => `${Math.round(v * 100)}%`, xl: t("Passes over the examples"), yl: number ? t("Close answers") : t("Right answers"), w: 360, h: 260 });
  const name = job.name.replace(/, \d+ passes$/, "");
  return (
    <Picture title={title} say={say}>
      <Frame a={a} label={title}>
        <line x1={a.X(r.ran)} x2={a.X(r.ran)} y1={a.pt} y2={a.h - a.pb} stroke="var(--mantine-color-default-border)" strokeWidth={1.5} />
        <text x={a.X(r.ran)} y={a.pt + 10} fontSize="10" textAnchor="middle" fill="var(--mantine-color-dimmed)">{t("this run")}</text>
        {b.kind !== "right" && <line x1={a.X(b.best)} x2={a.X(b.best)} y1={a.pt} y2={a.h - a.pb} stroke="var(--mantine-color-teal-7)" strokeWidth={1.5} strokeDasharray="4 3" />}
        <polyline points={a.path(ps.map((p) => [p.pass, p.learned]))} fill="none" stroke={orange} strokeWidth={2.5} strokeLinejoin="round" />
        <polyline points={a.path(ps.map((p) => [p.pass, p.test]))} fill="none" stroke={blue} strokeWidth={2.5} strokeLinejoin="round" />
        <circle cx={a.X(mark.pass)} cy={a.Y(mark.test)} r={5} fill="var(--mantine-color-teal-7)"><title>{t("{k} passes: {score}", { k: mark.pass, score: pct(mark.test) })}</title></circle>
      </Frame>
      <Key items={[[blue, t("On examples it never saw")], [orange, t("On examples it learned from")]]} />
      {canWrite && b.kind !== "right" && (
        <Group>
          <Button size="xs" variant="light" loading={create.isPending} onClick={() => create.mutate({
            name: t("{name}, {k} passes", { name, k: b.best }), description: job.description, architecture: job.architecture, datasetId: job.datasetId, workerId: job.runOn,
            settings: { epochs: b.best, batchSize: job.settings?.batchSize, learningRate: job.settings?.learningRate, holdOut: job.settings?.holdOut, layers: job.settings?.layers, balance: job.settings?.balance, rules: job.settings?.rules },
          })}>{t("Teach again with {k} passes", { k: b.best })}</Button>
        </Group>
      )}
      {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
      <Text size="xs" c="dimmed">{t("Taught once for {k} passes and scored after each.", { k: last })}{canWrite && b.kind !== "right" && <>{" "}{t("The button teaches a new model next to this one.")}</>}</Text>
    </Picture>
  );
}
