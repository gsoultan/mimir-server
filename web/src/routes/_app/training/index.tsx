import { timestampDate } from "@bufbuild/protobuf/wkt";
import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Badge, Button, Card, Checkbox, Collapse, Group, List, Menu, Modal, Progress, SegmentedControl, Stack, Switch, Text, UnstyledButton } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconArrowsDiff, IconChevronDown, IconChevronRight, IconCopy, IconDots, IconExternalLink, IconPlug, IconPlugX, IconSchool, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";

import { message } from "../../../api/client";
import { JobStatus, TrainingService, type Job } from "../../../api/gen/mimir/v1/training_pb";
import { VisitService } from "../../../api/gen/mimir/v1/visit_pb";
import { allModelQueries, allTrainingQueries, allVisitQueries, listArchitectures, listJobs, listVisitForecasts, listVisitPlans, whoAmI } from "../../../api/queries";
import { AnchorLink, ButtonLink, MenuLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { UseLink } from "../../../components/UsedBy";
import { RowList, StatusPill } from "../../../components/ui";
import { locale, t } from "../../../i18n";
import { maxCompare } from "../../../lib/compare";
import { ago, percent } from "../../../lib/format";
import { forecastState, forecastTone, fromOrders } from "../../../lib/forecasts";
import { busy, groupRuns, latestDone, repeats, sameNames, type RunGroup } from "../../../lib/runGroups";
import { active, jobTone, progress, repeatWord, score, statusWord, whyFailed } from "../../../lib/training";
import { forecastKey, useKind, useUsedBy, type Use } from "../../../lib/usedby";
import { repeatText } from "../../../lib/visits";

export const Route = createFileRoute("/_app/training/")({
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
type Show = "all" | "repeats" | "busy";

function Training() {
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

  const groups = groupRuns(data.jobs, fs.forecasts, ps.plans);
  const twins = sameNames(groups);
  const [show, setShow] = useState<Show>("all");
  const shownGroups = groups.filter((g) => show === "all" || (show === "repeats" ? repeats(g) : busy(g)));
  const [open, setOpen] = useState<string[]>([]);
  const toggle = (key: string) => setOpen((o) => (o.includes(key) ? o.filter((k) => k !== key) : [...o, key]));
  // The runs ticked to compare, in the order they were ticked.
  const [picked, setPicked] = useState<string[]>([]);
  const shown = picked.filter((id) => data.jobs.some((j) => j.id === id));
  const pick = (id: string, on: boolean) => setPicked((p) => (on ? [...p.filter((x) => x !== id), id] : p.filter((x) => x !== id)));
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

  const count = (s: Show) => groups.filter((g) => s === "all" || (s === "repeats" ? repeats(g) : busy(g))).length;

  return (
    <Page
      title={t("Training")}
      intro={t("Every model you have taught, when it learns again, and each time it has learned so far.")}
      actions={
        <Group gap="xs">
          {canCompare && (
            shown.length < 2
              ? <Button variant="default" disabled leftSection={<IconArrowsDiff size={18} />} title={t("Tick two or more runs to compare them")}>{t("Compare")}</Button>
              : <ButtonLink variant="default" to="/training/compare" search={{ ids: shown.join(",") }} leftSection={<IconArrowsDiff size={18} />}>{t("Compare {n} runs", { n: shown.length })}</ButtonLink>
          )}
          <ButtonLink to="/models/teach" leftSection={<IconSchool size={18} />}>{t("Teach a new model")}</ButtonLink>
        </Group>
      }
    >
      {groups.length === 0 ? (
        <Card withBorder radius="lg" padding="xl" className="text-center">
          <Text fw={600}>{t("Nothing has been taught yet")}</Text>
          <Text c="dimmed" mb="md">{t("Upload a table of examples or use the built-in handwritten digits, and watch a model learn.")}</Text>
          <Group justify="center"><ButtonLink to="/models/teach">{t("Teach a new model")}</ButtonLink></Group>
        </Card>
      ) : (
        <Stack gap="sm">
          <div className="max-w-full overflow-x-auto">
            <SegmentedControl value={show} onChange={(v) => setShow(v as Show)} data={[
              { value: "all", label: t("All {n}", { n: count("all") }) },
              { value: "repeats", label: t("Learns on its own {n}", { n: count("repeats") }) },
              { value: "busy", label: t("Learning now {n}", { n: count("busy") }) },
            ]} />
          </div>
          {shownGroups.length === 0 ? (
            <Card withBorder padding="lg"><Text c="dimmed" size="sm">{t("Nothing here right now.")}</Text></Card>
          ) : (
            <RowList>
              {shownGroups.map((g) => (
                <GroupRow key={g.key} g={g} uses={usesOf(g)} twin={(twins.get(g.name.trim().toLowerCase()) ?? 0) > 1} numbers={numbers}
                  open={open.includes(g.key)} onToggle={() => toggle(g.key)} canChange={canChange}
                  compare={canCompare ? { shown, pick } : undefined}
                  onStop={(j) => cancel.mutate({ id: j.id })} onResume={(j) => resume.mutate({ id: j.id })}
                  onDeleteRun={(j) => removeRun.mutate({ id: j.id }, { onSuccess: async () => { await refresh(); notifications.show({ message: t("Run deleted.") }); } })}
                  onDelete={() => setDeleting(g)}
                  repeatBusy={setRepeat.isPending || setForecastRepeat.isPending || setPlanRepeat.isPending}
                  onRepeat={(on) => {
                    const seconds = on ? week : 0n;
                    if (g.kind === "forecast") setForecastRepeat.mutate({ id: g.forecast.id, repeatSeconds: seconds });
                    else if (g.kind === "plan") setPlanRepeat.mutate({ id: g.plan.id, repeatSeconds: seconds });
                    else {
                      const j = on ? latestDone(g) : g.runs.find((r) => r.repeatSeconds > 0n);
                      if (j) setRepeat.mutate({ id: j.id, repeatSeconds: seconds });
                    }
                  }} />
              ))}
            </RowList>
          )}
          {canCompare && <Text size="xs" c="dimmed">{t("Tick two or more to compare their latest runs, or open a row to tick older runs.")}</Text>}
        </Stack>
      )}
      <DeleteDialog g={deleting} uses={deleting ? usesOf(deleting) : []} busy={removeForecast.isPending || removeRun.isPending} onClose={() => setDeleting(null)} onDelete={() => deleting && deleteGroup(deleting)} />
    </Page>
  );
}

type RowProps = {
  g: RunGroup; uses: Use[]; twin: boolean; numbers: Set<string>; open: boolean; onToggle: () => void; canChange: boolean;
  compare?: { shown: string[]; pick: (id: string, on: boolean) => void };
  onStop: (j: Job) => void; onResume: (j: Job) => void; onDeleteRun: (j: Job) => void; onDelete: () => void;
  repeatBusy: boolean; onRepeat: (on: boolean) => void;
};

function GroupRow({ g, uses, twin, numbers, open, onToggle, canChange, compare, onStop, onResume, onDeleteRun, onDelete, repeatBusy, onRepeat }: RowProps) {
  const latest = g.runs[0];
  const done = latestDone(g);
  const tick = compare && latest && (
    <Checkbox mt={4} aria-label={t("Compare {name}", { name: g.name })} checked={compare.shown.includes(latest.id)}
      disabled={!compare.shown.includes(latest.id) && compare.shown.length >= maxCompare} onChange={(e) => compare.pick(latest.id, e.currentTarget.checked)} />
  );

  return (
    <div>
      <div className="grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-3 px-4 py-4 sm:px-5 md:grid-cols-[auto_minmax(0,1fr)_220px_auto] md:items-center md:gap-x-4">
        <div className="min-w-[18px] md:self-start md:pt-0.5">{tick}</div>
        <div className="min-w-0">
          <Group gap="xs" wrap="wrap">
            <Title g={g} />
            <Badge variant="light" color="gray" radius="sm">{kindWord(g)}</Badge>
            <State g={g} />
          </Group>
          <Text size="sm" c="dimmed" mt={2}>{summary(g, numbers)}</Text>
          {latest && active(latest) && <Progress value={progress(latest)} color="violet" mt="xs" size="sm" radius="xl" animated={latest.status === JobStatus.RUNNING} aria-label={t("Progress")} />}
          {g.kind !== "plan" && <UsedLine uses={uses} />}
          {twin && (
            <Group gap={6} wrap="nowrap" mt="xs" px="sm" py={4} className="w-fit max-w-full rounded-lg" bg="var(--mantine-color-orange-light)" c="var(--mantine-color-orange-light-color)">
              <IconCopy size={15} className="shrink-0" />
              <Text size="xs" fw={500}>
                {uses.length === 0
                  ? t("Another one has the same name, and nothing uses this one, so it is safe to delete.")
                  : t("Another one has the same name. Check which one your solutions use before deleting.")}
              </Text>
            </Group>
          )}
          {g.runs.length > 0 && (
            <UnstyledButton onClick={onToggle} mt="xs" aria-expanded={open} className="text-[var(--mantine-primary-color-filled)]">
              <Group gap={4} wrap="nowrap">
                {open ? <IconChevronDown size={16} /> : <IconChevronRight size={16} />}
                <Text size="sm" fw={600} c="inherit">
                  {open ? t("Hide the runs") : g.runs.length === 1 ? t("Show its 1 run") : t("Show all {n} runs", { n: g.runs.length })}
                </Text>
              </Group>
            </UnstyledButton>
          )}
        </div>
        <div className="col-start-2 md:col-start-auto"><Schedule g={g} canChange={canChange} busy={repeatBusy} onRepeat={onRepeat} done={!!done} /></div>
        <Group gap="xs" wrap="nowrap" className="col-start-2 md:col-start-auto md:justify-end">
          <Actions g={g} onStop={onStop} onResume={onResume} />
          {g.kind !== "plan" && (
            <Menu position="bottom-end" withinPortal>
              <Menu.Target><ActionIcon variant="default" size="lg" aria-label={t("More")}><IconDots size={18} /></ActionIcon></Menu.Target>
              <Menu.Dropdown>
                {g.kind === "forecast"
                  ? <MenuLink to="/visits/forecasts/$id" params={{ id: g.forecast.id }} leftSection={<IconExternalLink size={16} />}>{t("Open details")}</MenuLink>
                  : latest && <MenuLink to="/training/$id" params={{ id: latest.id }} leftSection={<IconExternalLink size={16} />}>{t("Open the latest run")}</MenuLink>}
                {g.kind === "model" && done && <MenuLink to="/models/$id" params={{ id: done.modelId }} leftSection={<IconExternalLink size={16} />}>{t("Open the model")}</MenuLink>}
                <Menu.Divider />
                <Menu.Item color="red" leftSection={<IconTrash size={16} />} onClick={onDelete} disabled={g.kind === "model" && g.runs.every(active)}>
                  {g.kind === "forecast" ? t("Delete with its runs") : t("Delete its runs")}
                </Menu.Item>
              </Menu.Dropdown>
            </Menu>
          )}
        </Group>
      </div>
      {g.runs.length > 0 && (
        <Collapse expanded={open}>
          <div className="border-t border-[var(--mantine-color-default-border)] bg-[var(--mantine-color-default-hover)] px-4 pb-3 pt-2 sm:pl-14 sm:pr-5">
            <Text size="xs" fw={700} tt="uppercase" c="dimmed" py={6} style={{ letterSpacing: "0.05em" }}>{t("Runs, newest first")}</Text>
            {g.runs.map((j, i) => <RunLine key={j.id} j={j} first={i === 0} group={g} numbers={numbers} compare={compare} onStop={onStop} onResume={onResume} onDelete={onDeleteRun} tryable={!!j.modelId && j.status === JobStatus.SUCCEEDED && j.modelId !== done?.modelId} />)}
          </div>
        </Collapse>
      )}
    </div>
  );
}

function Title({ g }: { g: RunGroup }) {
  const p = { fw: 700, c: "inherit", truncate: true } as const;
  if (g.kind === "forecast") return <AnchorLink {...p} to="/visits/forecasts/$id" params={{ id: g.forecast.id }}>{g.name}</AnchorLink>;
  if (g.kind === "plan") return <AnchorLink {...p} to="/visits/$id" params={{ id: g.plan.id }}>{g.name}</AnchorLink>;
  return <AnchorLink {...p} to="/training/$id" params={{ id: g.runs[0]?.id ?? "" }}>{g.name}</AnchorLink>;
}

function kindWord(g: RunGroup): string {
  if (g.kind === "plan") return t("Visit plan");
  if (g.kind === "forecast") return g.forecast.history ? t("Model from a history") : fromOrders(g.forecast) ? t("Model from orders") : t("Order forecast");
  return t("Model");
}

function State({ g }: { g: RunGroup }) {
  if (g.kind === "plan") return null;
  if (g.kind === "forecast") return <StatusPill tone={forecastTone(g.forecast)}>{forecastState(g.forecast)}</StatusPill>;
  const j = g.runs[0];
  if (!j) return null;
  return <StatusPill tone={jobTone[j.status]}>{statusWord[j.status]}</StatusPill>;
}

// summary is when it last learned and how its newest model does.
function summary(g: RunGroup, numbers: Set<string>): string {
  if (g.kind === "plan") {
    const p = g.plan;
    if (p.runs > 0) return t("{visits} visits, {covered} of likely orders", { visits: Number(p.visits).toLocaleString(), covered: percent(p.covered) });
    return "";
  }
  const done = latestDone(g);
  const when = g.runs[0] ? t("Last taught {when}", { when: ago(g.runs[0].createTime) }) : t("Not taught yet");
  let how = done ? score(done.accuracy, numbers.has(done.architecture), done.architecture) : "";
  if (g.kind === "forecast" && !fromOrders(g.forecast) && g.forecast.chanceScore > 0) how = t("Order or not, right {score}", { score: percent(g.forecast.chanceScore) });
  return how ? `${when} · ${how}` : when;
}

function UsedLine({ uses }: { uses: Use[] }) {
  if (uses.length === 0) {
    return (
      <Group gap={6} mt="xs" wrap="nowrap" c="dimmed">
        <IconPlugX size={15} className="shrink-0" />
        <Text size="xs">{t("Not used by any solution or plan yet")}</Text>
      </Group>
    );
  }
  return (
    <Group gap={6} mt="xs" wrap="wrap">
      <Group gap={5} wrap="nowrap"><IconPlug size={15} /><Text size="xs" fw={650}>{t("Used by")}</Text></Group>
      {uses.map((u) => (
        <Badge key={u.kind + u.id} variant="light" color="teal" radius="xl" tt="none" fw={500} className="max-w-full" styles={{ label: { display: "flex", gap: 6, overflow: "hidden" } }}>
          <Text span size="xs" c="dimmed" className="shrink-0">{useKind(u)}</Text>
          <UseLink use={u} size="xs" c="var(--mantine-color-teal-light-color)" />
        </Badge>
      ))}
    </Group>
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
    <Group gap="sm" wrap="nowrap" align="flex-start">
      <Switch mt={2} checked={on} disabled={!canChange || busy || (!on && !!why)} onChange={(e) => onRepeat(e.currentTarget.checked)} aria-label={t("Keep running on its own")} />
      <div className="min-w-0">
        <Text size="sm" fw={650}>{title}</Text>
        <Text size="xs" c="dimmed">{detail}</Text>
      </div>
    </Group>
  );
}

function Actions({ g, onStop, onResume }: { g: RunGroup; onStop: (j: Job) => void; onResume: (j: Job) => void }) {
  if (g.kind === "plan") return <ButtonLink size="xs" variant="default" to="/visits/$id" params={{ id: g.plan.id }}>{t("Open")}</ButtonLink>;
  const latest = g.runs[0];
  const done = latestDone(g);
  const out: ReactNode[] = [];
  if (latest && active(latest)) out.push(<Button key="stop" size="xs" variant="default" onClick={() => onStop(latest)}>{t("Stop")}</Button>);
  else if (latest && (latest.status === JobStatus.CANCELLED || latest.status === JobStatus.FAILED)) out.push(<Button key="resume" size="xs" variant="default" onClick={() => onResume(latest)}>{t("Resume")}</Button>);
  if (g.kind === "forecast" && !fromOrders(g.forecast)) out.push(<ButtonLink key="open" size="xs" to="/visits/forecasts/$id" params={{ id: g.forecast.id }}>{t("Open")}</ButtonLink>);
  else if (done) out.push(<ButtonLink key="try" size="xs" to="/try" search={{ model: done.modelId }}>{t("Try it")}</ButtonLink>);
  return <>{out}</>;
}

const dateTime = new Intl.DateTimeFormat(locale, { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });

function RunLine({ j, first, group, numbers, compare, onStop, onResume, onDelete, tryable }: {
  j: Job; first: boolean; group: RunGroup; numbers: Set<string>; compare?: RowProps["compare"];
  onStop: (j: Job) => void; onResume: (j: Job) => void; onDelete: (j: Job) => void; tryable: boolean;
}) {
  const bits = [
    j.name !== group.name ? j.name : "",
    j.settings?.epochs === 1 ? t("1 pass") : t("{n} passes", { n: j.settings?.epochs ?? 0 }),
    j.status === JobStatus.SUCCEEDED ? score(j.accuracy, numbers.has(j.architecture), j.architecture) : "",
  ].filter(Boolean);
  return (
    <div className="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 gap-y-1 border-t border-dashed border-[var(--mantine-color-default-border)] py-2 first-of-type:border-t-0 sm:grid-cols-[auto_200px_minmax(0,1fr)_auto]">
      <div className="min-w-[18px]">
        {compare && <Checkbox aria-label={t("Compare {name}", { name: j.name })} checked={compare.shown.includes(j.id)}
          disabled={!compare.shown.includes(j.id) && compare.shown.length >= maxCompare} onChange={(e) => compare.pick(j.id, e.currentTarget.checked)} />}
      </div>
      <Group gap={6} wrap="nowrap">
        <AnchorLink size="sm" fw={600} c="inherit" to="/training/$id" params={{ id: j.id }} className="whitespace-nowrap">{j.createTime ? dateTime.format(timestampDate(j.createTime)) : ""}</AnchorLink>
        {first && <Badge size="xs" variant="light" color="teal">{t("Latest")}</Badge>}
      </Group>
      <Group gap={6} wrap="wrap" className="col-start-2 sm:col-start-auto">
        <Text size="sm" c="dimmed">{bits.join(" · ")}</Text>
        {j.status !== JobStatus.SUCCEEDED && <StatusPill tone={jobTone[j.status]}>{statusWord[j.status]}</StatusPill>}
        {j.status === JobStatus.FAILED && j.error && <Text size="xs" c="red" className="w-full">{whyFailed(j.error)}</Text>}
      </Group>
      <Group gap={4} wrap="nowrap" className="col-start-2 sm:col-start-auto sm:justify-end">
        {active(j) && <Button size="compact-xs" variant="default" onClick={() => onStop(j)}>{t("Stop")}</Button>}
        {(j.status === JobStatus.CANCELLED || j.status === JobStatus.FAILED) && <Button size="compact-xs" variant="default" onClick={() => onResume(j)}>{t("Resume")}</Button>}
        {tryable && <ButtonLink size="compact-xs" variant="default" to="/try" search={{ model: j.modelId }}>{t("Try this one")}</ButtonLink>}
        {!active(j) && <Button size="compact-xs" variant="subtle" color="red" onClick={() => onDelete(j)}>{t("Delete")}</Button>}
      </Group>
    </div>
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
          <Group justify="flex-end" gap="xs" mt="xs">
            <Button variant="default" onClick={onClose}>{t("Keep it")}</Button>
            <Button color="red" loading={busy} onClick={onDelete}>{forecast && uses.length > 0 ? t("Delete anyway") : t("Delete")}</Button>
          </Group>
        </Stack>
      )}
    </Modal>
  );
}
