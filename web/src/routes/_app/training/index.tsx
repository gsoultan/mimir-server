import { timestampDate } from "@bufbuild/protobuf/wkt";
import { useMutation } from "@connectrpc/connect-query";
import { Button, Checkbox, List, Modal, NativeSelect, NumberInput, Progress, Stack, Switch, Table, Text } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconArrowsDiff, IconChartLine, IconPlug, IconPlugX, IconPlus, IconRoute, IconSchool } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { JobStatus, TrainingService, type Job } from "../../../api/gen/mimir/v1/training_pb";
import { VisitService } from "../../../api/gen/mimir/v1/visit_pb";
import { allModelQueries, allTrainingQueries, allVisitQueries, listArchitectures, listJobs, listVisitForecasts, listVisitPlans, whoAmI } from "../../../api/queries";
import { Acts, Entry, Facts, Lines, Note, Pane, Pills, Says, Side, Small, Tag, Wide } from "../../../components/kit";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { TrainingChart } from "../../../components/TrainingChart";
import { UseLink } from "../../../components/UsedBy";
import { locale, t } from "../../../i18n";
import { maxCompare, parseIds } from "../../../lib/compare";
import { ago, percent } from "../../../lib/format";
import { forecastState, forecastTone, fromOrders } from "../../../lib/forecasts";
import { busy, groupRuns, latestDone, repeats, sameNames, type RunGroup } from "../../../lib/runGroups";
import { active, jobTone, progress, repeatChoicesFor, plainScore, repeatWord, rightOf, score, statusWord, whyFailed } from "../../../lib/training";
import { forecastKey, useKind, useUsedBy, type Use } from "../../../lib/usedby";
import { repeatText } from "../../../lib/visits";

const parts = ["one", "side", "auto"] as const;
type Part = (typeof parts)[number];
const shows = ["all", "repeats", "busy"] as const;
type Show = (typeof shows)[number];

// The Training page: every time a model learned. One by one shows the list
// on the left and the one picked on the right; Side by side compares runs;
// Learns by itself lists what learns again on its own and changes when.
// What is open is kept in the address, so Back and reload keep it.
export const Route = createFileRoute("/_app/training/")({
  validateSearch: z.object({
    part: z.enum(parts).optional(),
    show: z.enum(shows).optional(),
    pick: z.string().optional(),
    ids: z.string().optional(),
  }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listJobs),
    context.queryClient.ensureQueryData(listArchitectures),
    context.queryClient.ensureQueryData(listVisitForecasts),
    context.queryClient.ensureQueryData(listVisitPlans),
    context.queryClient.ensureQueryData(whoAmI),
  ]),
  component: Training,
});

const week = 604800n;

function Training() {
  const search = Route.useSearch();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery({ ...listJobs, refetchInterval: (q) => (q.state.data?.jobs.some(active) ? 2000 : false) });
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: fs } = useSuspenseQuery(listVisitForecasts);
  const { data: ps } = useSuspenseQuery(listVisitPlans);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canChange = me.permissions.includes("models.write");
  const numbers = new Set(archs.architectures.filter((a) => a.output === "number").map((a) => a.name));
  const usedBy = useUsedBy();
  const queryClient = useQueryClient();
  const refresh = () => Promise.all([allTrainingQueries, allVisitQueries, allModelQueries].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
  const failed = (err: unknown) => notifications.show({ color: "red", message: message(err) });
  const cancel = useMutation(TrainingService.method.cancelJob, { onSuccess: refresh, onError: failed });
  const resume = useMutation(TrainingService.method.resumeJob, { onSuccess: refresh, onError: failed });
  const removeRun = useMutation(TrainingService.method.deleteJob, { onError: failed });
  const removeForecast = useMutation(VisitService.method.deleteVisitForecast, { onError: failed });
  const setRepeat = useMutation(TrainingService.method.setRepeat, { onSuccess: refresh, onError: failed });
  const setForecastRepeat = useMutation(VisitService.method.setVisitForecastRepeat, { onSuccess: refresh, onError: failed });
  const setPlanRepeat = useMutation(VisitService.method.setVisitPlanRepeat, { onSuccess: refresh, onError: failed });

  const part: Part = search.part ?? "one";
  const show: Show = search.show ?? "all";
  const go = (s: Partial<typeof search>) => void navigate({ to: "/training", search: { ...search, ...s }, replace: true });

  const groups = groupRuns(data.jobs, fs.forecasts, ps.plans);
  const twins = sameNames(groups);
  const shownGroups = groups.filter((g) => show === "all" || (show === "repeats" ? repeats(g) : busy(g)));
  const picked = shownGroups.find((g) => g.key === search.pick) ?? shownGroups[0];
  // The runs ticked to compare, in the order they were ticked.
  const ticked = parseIds(search.ids).filter((id) => data.jobs.some((j) => j.id === id));
  const tick = (id: string, on: boolean) => go({ ids: (on ? [...ticked.filter((x) => x !== id), id] : ticked.filter((x) => x !== id)).join(",") || undefined });
  const canCompare = data.jobs.length > 1;
  const [deleting, setDeleting] = useState<RunGroup | null>(null);

  const usesOf = (g: RunGroup): Use[] => {
    const keys = g.kind === "forecast" ? [forecastKey(g.forecast.id), g.forecast.chanceModelId, g.forecast.amountModelId] : g.kind === "model" ? g.runs.map((j) => j.modelId) : [];
    const out: Use[] = [];
    for (const k of keys) {
      for (const u of (k && usedBy.get(k)) || []) {
        if (g.kind === "forecast" && u.kind === "forecast" && u.id === g.forecast.id) continue;
        if (!out.some((x) => x.kind === u.kind && x.id === u.id)) out.push(u);
      }
    }
    return out;
  };

  const deleteGroup = async (g: RunGroup) => {
    try {
      if (g.kind === "forecast") await removeForecast.mutateAsync({ id: g.forecast.id });
      for (const j of g.runs) if (!active(j)) await removeRun.mutateAsync({ id: j.id });
      notifications.show({ message: t("{name} deleted.", { name: g.name }) });
    } finally {
      setDeleting(null);
      await refresh();
    }
  };

  const repeatBusy = setRepeat.isPending || setForecastRepeat.isPending || setPlanRepeat.isPending;
  const onRepeat = (g: RunGroup, seconds: bigint, minNewRows?: bigint) => {
    if (g.kind === "forecast") setForecastRepeat.mutate({ id: g.forecast.id, repeatSeconds: seconds });
    else if (g.kind === "plan") setPlanRepeat.mutate({ id: g.plan.id, repeatSeconds: seconds });
    else {
      const j = seconds > 0n ? (g.runs.find((r) => r.repeatSeconds > 0n) ?? latestDone(g)) : g.runs.find((r) => r.repeatSeconds > 0n);
      if (j) setRepeat.mutate({ id: j.id, repeatSeconds: seconds, minNewRows: minNewRows ?? j.minNewRows });
    }
  };

  const count = (s: Show) => groups.filter((g) => s === "all" || (s === "repeats" ? repeats(g) : busy(g))).length;
  const learningNow = data.jobs.filter((j) => j.status === JobStatus.RUNNING).length;
  const waiting = data.jobs.filter((j) => j.status === JobStatus.QUEUED).length;
  const monthAgo = Date.now() / 1000 - 30 * 86400;
  const thisMonth = data.jobs.filter((j) => j.createTime && Number(j.createTime.seconds) > monthAgo).length;

  return (
    <Page
      title={t("Training")}
      intro={t("Every time a model learned: how it went, and what you chose.")}
      actions={<ButtonLink to="/models/teach" leftSection={<IconPlus size={18} />}>{t("Make a new model")}</ButtonLink>}
    >
      {groups.length === 0 ? (
        <Pane title={t("Nothing has been taught yet")} intro={t("Upload a table of examples or use the built-in handwritten digits, and watch a model learn.")}
          end={<ButtonLink to="/models/teach" leftSection={<IconSchool size={18} />}>{t("Teach a new model")}</ButtonLink>} />
      ) : (
        <>
          <Pills label={t("Show")} value={part} onChange={(v) => go({ part: v })} data={[
            { value: "one", label: t("One by one") },
            { value: "side", label: t("Side by side") },
            { value: "auto", label: t("Learns by itself") },
          ]} />
          {part === "one" && (
            <Side min={340}>
              <Pane grow={1} label={t("Every time a model learned")}>
                <NativeSelect label={t("Show")} value={show} onChange={(e) => go({ show: e.currentTarget.value as Show, pick: undefined })} data={[
                  { value: "all", label: t("All {n}", { n: count("all") }) },
                  { value: "repeats", label: t("Learns on its own {n}", { n: count("repeats") }) },
                  { value: "busy", label: t("Learning now {n}", { n: count("busy") }) },
                ]} />
                {shownGroups.length === 0 ? <Says>{t("Nothing here right now.")}</Says> : (
                  <Lines label={t("Every time a model learned")}>
                    {shownGroups.map((g) => (
                      <Entry key={g.key} on={g.key === picked?.key} onPick={() => go({ pick: g.key })} title={g.name} text={summary(g, numbers)} right={<State g={g} />} />
                    ))}
                  </Lines>
                )}
                <Facts min={110} items={[[t("Learning now"), learningNow], [t("Waiting"), waiting], [t("This month"), thisMonth]]} />
              </Pane>
              {picked && (
                <GroupPane key={picked.key} g={picked} uses={usesOf(picked)} twin={(twins.get(picked.name.trim().toLowerCase()) ?? 0) > 1} numbers={numbers} canChange={canChange}
                  compare={canCompare ? { shown: ticked, pick: tick } : undefined}
                  onStop={(j) => cancel.mutate({ id: j.id })} onResume={(j) => resume.mutate({ id: j.id })}
                  onDeleteRun={(j) => removeRun.mutate({ id: j.id }, { onSuccess: async () => { await refresh(); notifications.show({ message: t("Run deleted.") }); } })}
                  onDelete={() => setDeleting(picked)} repeatBusy={repeatBusy} onRepeat={(on) => onRepeat(picked, on ? week : 0n)} />
              )}
            </Side>
          )}
          {part === "one" && canCompare && (
            <Note tone="tip">
              {ticked.length < 2
                ? t("Tick two or more to compare their latest runs, or open a row to tick older runs.")
                : <>{t("{n} runs ticked.", { n: ticked.length })}{" "}<AnchorLink to="/training/compare" search={{ ids: ticked.join(",") }}>{t("Compare {n} runs", { n: ticked.length })}</AnchorLink></>}
            </Note>
          )}
          {part === "side" && <SideBySide jobs={data.jobs} numbers={numbers} ticked={ticked} />}
          {part === "auto" && <LearnsItself groups={groups} jobs={data.jobs} canChange={canChange} busy={repeatBusy} onRepeat={onRepeat} />}
        </>
      )}
      <DeleteDialog g={deleting} uses={deleting ? usesOf(deleting) : []} busy={removeForecast.isPending || removeRun.isPending} onClose={() => setDeleting(null)} onDelete={() => deleting && deleteGroup(deleting)} />
    </Page>
  );
}

type GroupProps = {
  g: RunGroup; uses: Use[]; twin: boolean; numbers: Set<string>; canChange: boolean;
  compare?: { shown: string[]; pick: (id: string, on: boolean) => void };
  onStop: (j: Job) => void; onResume: (j: Job) => void; onDeleteRun: (j: Job) => void; onDelete: () => void;
  repeatBusy: boolean; onRepeat: (on: boolean) => void;
};

// GroupPane is the one picked on the left: how its newest run goes, what
// uses it, when it learns again, and each of its runs.
function GroupPane({ g, uses, twin, numbers, canChange, compare, onStop, onResume, onDeleteRun, onDelete, repeatBusy, onRepeat }: GroupProps) {
  const latest = g.runs[0];
  const done = latestDone(g);
  const number = !!latest && numbers.has(latest.architecture);
  const epochs = latest?.settings?.epochs ?? 0;
  const right = latest ? rightOf(latest) : 0;
  return (
    <Pane grow={1.3} title={<Title g={g} />} intro={summary(g, numbers)} actions={<State g={g} />}
      end={
        <Acts>
          <Actions g={g} onStop={onStop} onResume={onResume} />
          {g.kind === "model" && done && <ButtonLink variant="default" to="/models/$id" params={{ id: done.modelId }}>{t("Open the model")}</ButtonLink>}
          {g.kind === "model" && latest && <ButtonLink variant="default" to="/training/$id" params={{ id: latest.id }}>{t("Open the latest run")}</ButtonLink>}
          {g.kind === "forecast" && <ButtonLink variant="default" to="/visits/forecasts/$id" params={{ id: g.forecast.id }}>{t("Open details")}</ButtonLink>}
          {g.kind !== "plan" && (
            <Button variant="default" color="red" c="red" onClick={onDelete} disabled={g.kind === "model" && g.runs.every(active)}>
              {g.kind === "forecast" ? t("Delete with its runs") : t("Delete its runs")}
            </Button>
          )}
        </Acts>
      }
    >
      {latest && active(latest) && <Progress value={progress(latest)} size="sm" radius="xl" animated={latest.status === JobStatus.RUNNING} aria-label={t("Progress")} />}
      {latest && g.kind !== "plan" && (active(latest) || latest.history.length > 1) && <TrainingChart history={latest.history} epochs={epochs} number={number} />}
      {latest && g.kind !== "plan" && (
        <Facts min={130} items={[
          epochs > 0 && [t("Round"), t("{n} of {total}", { n: Math.min(latest.epoch + (active(latest) ? 1 : 0), epochs), total: epochs })],
          right > 0 && (plainScore(latest.architecture)
            ? [active(latest) ? t("Right so far") : number ? t("Gets close") : t("Gets right"), t("{n} of 100", { n: Math.round(right * 100) })]
            : [active(latest) ? t("Right so far") : t("Score"), score(right, number, latest.architecture)]),
          latest.createTime && [t("Started"), ago(latest.createTime)],
        ]} />
      )}
      {latest?.status === JobStatus.FAILED && latest.error && <Note tone="look">{whyFailed(latest.error)}</Note>}
      {g.kind !== "plan" && <UsedLine uses={uses} />}
      {twin && (
        <Note tone="look">
          {uses.length === 0
            ? t("Another one has the same name, and nothing uses this one, so it is safe to delete.")
            : t("Another one has the same name. Check which one your solutions use before deleting.")}
        </Note>
      )}
      <Schedule g={g} canChange={canChange} busy={repeatBusy} onRepeat={onRepeat} done={!!done} />
      {g.runs.length > 0 && (
        <div>
          <Small>{g.runs.length === 1 ? t("Its 1 run") : t("All {n} runs, newest first", { n: g.runs.length })}</Small>
          <Lines>
            {g.runs.map((j, i) => <RunLine key={j.id} j={j} first={i === 0} group={g} numbers={numbers} compare={compare} onStop={onStop} onResume={onResume} onDelete={onDeleteRun} tryable={!!j.modelId && j.status === JobStatus.SUCCEEDED && j.modelId !== done?.modelId} />)}
          </Lines>
        </div>
      )}
    </Pane>
  );
}

function Title({ g }: { g: RunGroup }) {
  const p = { c: "inherit", fz: "inherit", fw: "inherit", className: "break-words" } as const;
  if (g.kind === "forecast") return <AnchorLink {...p} to="/visits/forecasts/$id" params={{ id: g.forecast.id }}>{g.name}</AnchorLink>;
  if (g.kind === "plan") return <AnchorLink {...p} to="/visits/$id" params={{ id: g.plan.id }}>{g.name}</AnchorLink>;
  return <AnchorLink {...p} to="/training/$id" params={{ id: g.runs[0]?.id ?? "" }}>{g.name}</AnchorLink>;
}

function kindWord(g: RunGroup): string {
  if (g.kind === "plan") return t("Visit plan");
  if (g.kind === "forecast") return g.forecast.history ? t("Model from a history") : fromOrders(g.forecast) ? t("Model from orders") : t("Order forecast");
  return t("Model");
}

const toneOf = { ok: "good", warn: "look", bad: "bad", busy: "busy", idle: "plain" } as const;

function State({ g }: { g: RunGroup }) {
  if (g.kind === "plan") return <Tag>{kindWord(g)}</Tag>;
  if (g.kind === "forecast") return <Tag tone={toneOf[forecastTone(g.forecast)]}>{forecastState(g.forecast)}</Tag>;
  const j = g.runs[0];
  if (!j) return null;
  return <Tag tone={toneOf[jobTone[j.status]]}>{statusWord[j.status]}</Tag>;
}

// summary is what it is, when it last learned and how its newest model does.
function summary(g: RunGroup, numbers: Set<string>): string {
  if (g.kind === "plan") {
    const p = g.plan;
    if (p.runs > 0) return t("{visits} visits, {covered} of likely orders", { visits: Number(p.visits).toLocaleString(), covered: percent(p.covered) });
    return kindWord(g);
  }
  const done = latestDone(g);
  const when = g.runs[0] ? t("Last taught {when}", { when: ago(g.runs[0].createTime) }) : t("Not taught yet");
  let how = done ? score(done.accuracy, numbers.has(done.architecture), done.architecture) : "";
  if (g.kind === "forecast" && !fromOrders(g.forecast) && g.forecast.chanceScore > 0) how = t("Order or not, right {score}", { score: percent(g.forecast.chanceScore) });
  const kind = g.kind === "forecast" ? `${kindWord(g)} · ` : "";
  return kind + (how ? `${when} · ${how}` : when);
}

function UsedLine({ uses }: { uses: Use[] }) {
  if (uses.length === 0) {
    return <div className="flex items-center gap-2"><IconPlugX size={16} className="shrink-0" aria-hidden /><Says>{t("Not used by any solution or plan yet")}</Says></div>;
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <IconPlug size={16} className="shrink-0" aria-hidden /><b>{t("Used by")}</b>
      {uses.map((u) => (
        <Tag key={u.kind + u.id} tone="good"><span className="opacity-70">{useKind(u)}</span>{" "}<UseLink use={u} size="sm" c="inherit" /></Tag>
      ))}
    </div>
  );
}

function Schedule({ g, canChange, busy, onRepeat, done }: { g: RunGroup; canChange: boolean; busy: boolean; onRepeat: (on: boolean) => void; done: boolean }) {
  const on = repeats(g);
  let when = "", next = "", why = "";
  if (g.kind === "forecast") {
    when = repeatWord(g.forecast.repeatSeconds);
    next = g.forecast.nextRunTime ? ago(g.forecast.nextRunTime) : "";
    if (!on && g.forecast.source !== "database") why = t("It reads an uploaded file.");
  } else if (g.kind === "plan") {
    when = repeatText(g.plan).toLowerCase();
    next = g.plan.nextRunTime ? ago(g.plan.nextRunTime) : "";
  } else {
    const j = g.runs.find((r) => r.repeatSeconds > 0n);
    when = j ? repeatWord(j.repeatSeconds) : "";
    next = j?.nextRunTime ? ago(j.nextRunTime) : "";
    if (!on && !done) why = t("It can learn again once a run has finished.");
  }
  const title = g.kind === "plan" ? t("Made again on its own") : on ? t("Learns again on its own") : t("Learns once");
  const detail = on ? (next ? t("Runs {when}, next {next}.", { when, next }) : t("Runs {when}.", { when })) : why || t("Turn on to learn again every week.");
  return (
    <div className="k-box">
      <Switch checked={on} disabled={!canChange || busy || (!on && !!why)} onChange={(e) => onRepeat(e.currentTarget.checked)}
        label={<b>{title}</b>} description={detail} aria-label={t("Keep running on its own")} />
    </div>
  );
}

function Actions({ g, onStop, onResume }: { g: RunGroup; onStop: (j: Job) => void; onResume: (j: Job) => void }) {
  if (g.kind === "plan") return <ButtonLink to="/visits/$id" params={{ id: g.plan.id }}>{t("Open")}</ButtonLink>;
  const latest = g.runs[0];
  const done = latestDone(g);
  const out: ReactNode[] = [];
  if (g.kind === "forecast" && !fromOrders(g.forecast)) out.push(<ButtonLink key="open" to="/visits/forecasts/$id" params={{ id: g.forecast.id }} leftSection={<IconChartLine size={18} />}>{t("Open")}</ButtonLink>);
  else if (done) out.push(<ButtonLink key="try" to="/try" search={{ model: done.modelId }}>{t("Try it")}</ButtonLink>);
  if (latest && active(latest)) out.push(<Button key="stop" variant="light" color="orange" onClick={() => onStop(latest)}>{t("Stop here")}</Button>);
  else if (latest && (latest.status === JobStatus.CANCELLED || latest.status === JobStatus.FAILED)) out.push(<Button key="resume" variant="default" onClick={() => onResume(latest)}>{t("Go on from there")}</Button>);
  return <>{out}</>;
}

const dateTime = new Intl.DateTimeFormat(locale, { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });

function RunLine({ j, first, group, numbers, compare, onStop, onResume, onDelete, tryable }: {
  j: Job; first: boolean; group: RunGroup; numbers: Set<string>; compare?: GroupProps["compare"];
  onStop: (j: Job) => void; onResume: (j: Job) => void; onDelete: (j: Job) => void; tryable: boolean;
}) {
  const bits = [
    j.name !== group.name ? j.name : "",
    j.settings?.epochs === 1 ? t("1 pass") : t("{n} passes", { n: j.settings?.epochs ?? 0 }),
    j.status === JobStatus.SUCCEEDED ? score(j.accuracy, numbers.has(j.architecture), j.architecture) : "",
  ].filter(Boolean);
  return (
    <div className="k-line">
      {compare && <Checkbox aria-label={t("Compare {name}", { name: `${j.name}, ${j.createTime ? dateTime.format(timestampDate(j.createTime)) : ""}` })} checked={compare.shown.includes(j.id)}
        disabled={!compare.shown.includes(j.id) && compare.shown.length >= maxCompare} onChange={(e) => compare.pick(j.id, e.currentTarget.checked)} />}
      <span className="k-line-text">
        <b className="k-name"><AnchorLink c="inherit" to="/training/$id" params={{ id: j.id }}>{j.createTime ? dateTime.format(timestampDate(j.createTime)) : j.name}</AnchorLink>{first && <>{" "}<Tag tone="good">{t("Latest")}</Tag></>}</b>
        <span className="k-says">{bits.join(" · ")}{j.status !== JobStatus.SUCCEEDED && <>{bits.length ? " · " : ""}{statusWord[j.status]}</>}</span>
        {j.status === JobStatus.FAILED && j.error && <Text size="sm" c="red">{whyFailed(j.error)}</Text>}
      </span>
      <span className="k-line-end">
        {active(j) && <Button size="compact-sm" variant="default" onClick={() => onStop(j)}>{t("Stop")}</Button>}
        {(j.status === JobStatus.CANCELLED || j.status === JobStatus.FAILED) && <Button size="compact-sm" variant="default" onClick={() => onResume(j)}>{t("Resume")}</Button>}
        {tryable && <ButtonLink size="compact-sm" variant="default" to="/try" search={{ model: j.modelId }}>{t("Try this one")}</ButtonLink>}
        {!active(j) && <Button size="compact-sm" variant="subtle" color="red" onClick={() => onDelete(j)}>{t("Delete")}</Button>}
      </span>
    </div>
  );
}

// SideBySide picks two runs (or the ones ticked) and opens them side by side.
function SideBySide({ jobs, numbers, ticked }: { jobs: Job[]; numbers: Set<string>; ticked: string[] }) {
  const done = jobs.filter((j) => j.status === JobStatus.SUCCEEDED || j.history.length > 0);
  // The name and the score come first, since a narrow field cuts the end.
  const label = (j: Job) => [j.name, j.status === JobStatus.SUCCEEDED && score(j.accuracy, numbers.has(j.architecture), j.architecture), j.createTime && dateTime.format(timestampDate(j.createTime))].filter(Boolean).join(" · ");
  const [first, setFirst] = useState(ticked[0] ?? done[1]?.id ?? "");
  const [second, setSecond] = useState(ticked[1] ?? done[0]?.id ?? "");
  const choices = done.map((j) => ({ value: j.id, label: label(j) }));
  const ids = [first, second, ...ticked.filter((x) => x !== first && x !== second)].filter(Boolean).slice(0, maxCompare);
  return (
    <Pane title={t("Side by side")} intro={t("Pick two. mimir shows what was different.")}
      end={
        <Acts>
          {ids.length >= 2 && first !== second
            ? <ButtonLink to="/training/compare" search={{ ids: ids.join(",") }} leftSection={<IconArrowsDiff size={18} />}>{t("Compare {n} runs", { n: ids.length })}</ButtonLink>
            : <Button disabled leftSection={<IconArrowsDiff size={18} />}>{t("Compare")}</Button>}
        </Acts>
      }>
      {choices.length < 2 ? <Says>{t("Teach at least two models first. Then you can put them side by side.")}</Says> : (
        <Side min={260}>
          <NativeSelect data-may-cut label={t("First")} value={first} onChange={(e) => setFirst(e.currentTarget.value)} data={choices} />
          <NativeSelect data-may-cut label={t("Second")} value={second} onChange={(e) => setSecond(e.currentTarget.value)} data={choices} />
        </Side>
      )}
      {ticked.length > 2 && <Says>{t("The runs you ticked come along too, up to {n} at once.", { n: maxCompare })}</Says>}
    </Pane>
  );
}

// LearnsItself lists what learns again on its own, and changes when.
function LearnsItself({ groups, jobs, canChange, busy, onRepeat }: { groups: RunGroup[]; jobs: Job[]; canChange: boolean; busy: boolean; onRepeat: (g: RunGroup, seconds: bigint, minNewRows?: bigint) => void }) {
  const can = groups.filter((g) => g.kind !== "model" || latestDone(g));
  const [key, setKey] = useState(can.find(repeats)?.key ?? can[0]?.key ?? "");
  const g = can.find((x) => x.key === key);
  const j = g?.kind === "model" ? (g.runs.find((r) => r.repeatSeconds > 0n) ?? latestDone(g)) : undefined;
  const current = g?.kind === "forecast" ? g.forecast.repeatSeconds : g?.kind === "plan" ? g.plan.repeatSeconds : j?.repeatSeconds ?? 0n;
  const [every, setEvery] = useState(String(current));
  const [rows, setRows] = useState<number | string>(Number(j?.minNewRows ?? 0n));
  const uploadOnly = g?.kind === "forecast" && g.forecast.source !== "database";
  const when = (x: RunGroup) => {
    if (x.kind === "plan") return repeatText(x.plan);
    const s = x.kind === "forecast" ? x.forecast.repeatSeconds : x.runs.find((r) => r.repeatSeconds > 0n)?.repeatSeconds ?? 0n;
    return s > 0n ? repeatWord(s) : t("Never. You do it yourself.");
  };
  const passes = jobs.filter((p) => p.parentId !== "").slice(0, 8);
  const pick = (k: string) => {
    setKey(k);
    const x = can.find((c) => c.key === k);
    const r = x?.kind === "model" ? (x.runs.find((p) => p.repeatSeconds > 0n) ?? latestDone(x)) : undefined;
    setEvery(String(x?.kind === "forecast" ? x.forecast.repeatSeconds : x?.kind === "plan" ? x.plan.repeatSeconds : r?.repeatSeconds ?? 0n));
    setRows(Number(r?.minNewRows ?? 0n));
  };
  const n = BigInt(Math.max(0, Math.floor(Number(rows) || 0)));
  const changed = BigInt(every) !== current || (!!j && n !== j.minNewRows);
  return (
    <Side min={340}>
      <Pane grow={1.3} title={t("These learn by themselves")} intro={t("mimir reads the new rows and only switches when the new one is better.")}>
        {can.length === 0 ? <Says>{t("Nothing has finished learning yet, so nothing can learn again on its own.")}</Says> : (
          <Lines label={t("These learn by themselves")}>
            {can.map((x) => (
              <Entry key={x.key} on={x.key === key} onPick={() => pick(x.key)} icon={x.kind === "plan" ? <IconRoute size={20} /> : x.kind === "forecast" ? <IconChartLine size={20} /> : <IconSchool size={20} />}
                title={x.name} text={when(x)} right={repeats(x) ? <Tag tone="good">{t("On")}</Tag> : <Tag>{t("Off")}</Tag>} />
            ))}
          </Lines>
        )}
        {passes.length > 0 && (
          <div>
            <Small>{t("The last times")}</Small>
            <Wide label={t("The last times")}>
              <Table verticalSpacing="xs">
                <Table.Thead><Table.Tr><Table.Th>{t("When")}</Table.Th><Table.Th>{t("Model")}</Table.Th><Table.Th>{t("What came of it")}</Table.Th></Table.Tr></Table.Thead>
                <Table.Tbody>
                  {passes.map((p) => (
                    <Table.Tr key={p.id}>
                      <Table.Td><AnchorLink to="/training/$id" params={{ id: p.id }}>{ago(p.createTime)}</AnchorLink></Table.Td>
                      <Table.Td>{p.name}</Table.Td>
                      <Table.Td>{p.status === JobStatus.FAILED ? whyFailed(p.error) : p.note || statusWord[p.status]}</Table.Td>
                    </Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </Wide>
          </div>
        )}
      </Pane>
      {g && (
        <Pane grow={1} title={t("Change it")}
          end={canChange && <Acts><Button loading={busy} disabled={!changed || (uploadOnly && every !== "0")} onClick={() => onRepeat(g, BigInt(every), j ? n : undefined)}>{t("Save")}</Button></Acts>}>
          <NativeSelect label={t("Model")} value={key} onChange={(e) => pick(e.currentTarget.value)} data={can.map((x) => ({ value: x.key, label: x.name }))} />
          {g.kind === "plan" ? (
            <Stack gap="xs">
              <Says>{t("A visit plan is made again on its own from its own page.")}</Says>
              <Switch checked={repeats(g)} disabled={!canChange || busy} onChange={(e) => onRepeat(g, e.currentTarget.checked ? week : 0n)} label={t("Made again on its own")} />
            </Stack>
          ) : (
            <>
              <NativeSelect label={t("When")} value={every} disabled={!canChange || uploadOnly} onChange={(e) => setEvery(e.currentTarget.value)} data={repeatChoicesFor(n, current)} />
              {j && every !== "0" && <NumberInput label={t("Wait for this many new rows")} description={t("0 learns every time, new rows or not.")} min={0} max={1_000_000_000} step={100} thousandSeparator="," value={rows} onChange={setRows} disabled={!canChange} />}
              {uploadOnly && <Note tone="info">{t("It reads an uploaded file.")}</Note>}
              {j && (
                <Facts min={130} items={[
                  j.repeatSeconds > 0n && j.nextRunTime && [t("Next time"), ago(j.nextRunTime)],
                  j.trainedRows > 0n && [t("Learned from"), t("{n} rows", { n: j.trainedRows.toLocaleString() })],
                ]} />
              )}
              {j?.checkTime && j.checkNote && <Says>{t("Looked")}{" "}{ago(j.checkTime)}: {j.checkNote}</Says>}
              <Note tone="info">{t("It goes on from what it knows, with the same choices, and replaces the model only if it scores at least as well. If a new column came in, teach it again yourself.")}</Note>
            </>
          )}
        </Pane>
      )}
    </Side>
  );
}

function DeleteDialog({ g, uses, busy, onClose, onDelete }: { g: RunGroup | null; uses: Use[]; busy: boolean; onClose: () => void; onDelete: () => void }) {
  const forecast = g?.kind === "forecast";
  return (
    <Modal opened={!!g} onClose={onClose} title={g ? t("Delete {name}?", { name: g.name }) : ""} centered>
      {g && (
        <Stack gap="sm">
          {forecast && uses.length > 0 && (
            <>
              <Text size="sm">{t("These use it and will stop getting answers until you pick another one:")}</Text>
              <List size="sm" spacing={4}>
                {uses.map((u) => <List.Item key={u.kind + u.id}><Text span fw={650} size="sm">{u.name}</Text> <Text span c="dimmed" size="sm">({useKind(u).toLowerCase()})</Text></List.Item>)}
              </List>
            </>
          )}
          {forecast && uses.length === 0 && <Text size="sm">{t("Nothing uses it, so nothing else changes.")}</Text>}
          <Text size="sm" c="dimmed">
            {forecast
              ? t("It stops learning, and its runs go too. The models it made stay on the Models page.")
              : t("Its runs go, and it stops learning on its own. The model stays on the Models page, so what uses it keeps working.")}
          </Text>
          <Acts>
            <Button variant="default" onClick={onClose}>{t("Keep it")}</Button>
            <Button color="red" loading={busy} onClick={onDelete}>{forecast && uses.length > 0 ? t("Delete anyway") : t("Delete")}</Button>
          </Acts>
        </Stack>
      )}
    </Modal>
  );
}
