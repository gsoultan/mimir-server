import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Group, NumberInput, Progress, SegmentedControl, SimpleGrid, Stack, Table, Text, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconChartLine, IconPlayerPlay, IconRefresh } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useState } from "react";

import { message } from "../../../api/client";
import { TrainingService, JobStatus, type Job } from "../../../api/gen/mimir/v1/training_pb";
import { allModelQueries, allTrainingQueries, exampleFiles, getDataset, getJob, getModel, listArchitectures, listJobs, listVisitForecasts, whoAmI } from "../../../api/queries";
import { RunNewerFile } from "../../../components/NewerFile";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { StatusPill } from "../../../components/ui";
import { useWorkerChoices } from "../../../components/Placement";
import { useAnswering } from "../../../components/Cutoff";
import { leftOut, RunReport } from "../../../components/RunReport";
import { useRegroup } from "../../../components/GroupPictures";
import { StudyCard } from "../../../components/StudyPictures";
import { TrainingChart } from "../../../components/TrainingChart";
import { WhatsHappening } from "../../../components/WhatsHappening";
import { familyOf, isAuto, isEither } from "../../../lib/algorithms";
import { maxCompare } from "../../../lib/compare";
import { ago } from "../../../lib/format";
import { active, finishedWord, jobTone, keepWord, offBy, progress, rankScored, repeatChoicesFor, repeatWord, rightOf, score, statusColor, statusWord, whyFailed } from "../../../lib/training";
import { locale, t } from "../../../i18n";
import { andList, offDates } from "../../../components/DaysOff";

export const Route = createFileRoute("/_app/training/$id")({
  loader: ({ context, params }) => Promise.all([
    context.queryClient.ensureQueryData(getJob(params.id)),
    context.queryClient.ensureQueryData(listArchitectures),
  ]),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/training">{t("Back to training")}</Link>
    </Alert>
  ),
  component: Run,
});

const round = (n: number) => n.toLocaleString(locale, { maximumFractionDigits: 2 });

function Run() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery({ ...getJob(id), refetchInterval: (q) => (q.state.data?.job && active(q.state.data.job) ? 1500 : false) });
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const j = data.job!;
  const arch = archs.architectures.find((a) => a.name === j.architecture);
  const refresh = async () => {
    await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
    await queryClient.invalidateQueries({ queryKey: allModelQueries });
  };
  const cancel = useMutation(TrainingService.method.cancelJob, { onSuccess: refresh });
  const resume = useMutation(TrainingService.method.resumeJob, { onSuccess: refresh });
  const setRepeat = useMutation(TrainingService.method.setRepeat, {
    onSuccess: async (res) => { await refresh(); notifications.show({ message: res.job && res.job.repeatSeconds > 0n ? `It ${keepWord(res.job)}.` : t("It won't learn again on its own.") }); },
  });
  const remove = useMutation(TrainingService.method.deleteJob, {
    onSuccess: async () => { await navigate({ to: "/training" }); await refresh(); notifications.show({ message: t("Run deleted.") }); },
  });
  const epochs = j.settings?.epochs ?? 0;
  const right = rightOf(j);
  const off = offBy(j);
  // A finished run made a model: make sure the model lists pick it up.
  useEffect(() => {
    if (j.status === JobStatus.SUCCEEDED) void queryClient.invalidateQueries({ queryKey: allModelQueries });
  }, [j.status, queryClient]);
  const error = cancel.error ?? resume.error ?? remove.error ?? setRepeat.error;
  const chain = j.parentId !== "" || j.repeatSeconds > 0n;
  const workers = useWorkerChoices(j.runOn !== "" && j.status === JobStatus.QUEUED);
  // Several numbers at once is scored as a number is: close answers,
  // and how far its first number is off.
  const several = j.architecture === "several-numbers";
  // Unusual days is scored by how far its usual value is off.
  const usualOff = j.architecture === "unusual-days" && off > 0;
  const number = arch?.output === "number" || several;
  const waitingFor = workers.find((w) => w.id === j.runOn);
  // A run taught from an uploaded file can't keep learning on a schedule:
  // the file only changes when someone uploads a newer one.
  const { data: ds } = useQuery({ ...getDataset(j.datasetId), enabled: j.datasetId !== "" });
  const upload = !!ds?.dataset && !ds.dataset.driver && !ds.dataset.storage;
  const modelId = j.modelId || j.baseModelId;
  const { data: files } = useQuery({ ...exampleFiles(modelId), enabled: upload && modelId !== "" });
  const { data: model } = useQuery({ ...getModel(modelId), enabled: !!files?.renewable });
  const { data: me } = useQuery(whoAmI);
  const canWrite = !!me?.permissions.includes("models.write");
  const renewable = !!files?.renewable && (j.status === JobStatus.SUCCEEDED || !!j.file);
  // Why no GPU is rented for it, say. The cards of a model that keeps
  // learning show its note themselves.
  const waitsWhy = chain || renewable ? "" : j.note;
  // A yes/no run's pictures can set when its model says each answer.
  const answering = useAnswering(j.status === JobStatus.SUCCEEDED && arch?.output === "class" ? j.modelId : "", j.id);
  const regroup = useRegroup(j);
  // An order forecast's runs learn again through the forecast, not here.
  const ownOrders = j.description === "Taught from orders; a solution asks it by customer_id.";
  const taughtByForecast = j.description.startsWith("Taught by the visit forecast ") || ownOrders;
  const { data: forecasts } = useQuery({ ...listVisitForecasts, enabled: taughtByForecast });
  const forecast = forecasts?.forecasts.find((f) => [f.chanceJobId, f.amountJobId].includes(j.id) || (j.modelId !== "" && [f.chanceModelId, f.amountModelId].includes(j.modelId)));

  return (
    <Page
      title={j.name}
      crumbs={[{ label: t("Training"), to: "/training" }, { label: j.name }]}
      badge={<StatusPill tone={jobTone[j.status]}>{statusWord[j.status]}</StatusPill>}
      intro={<>{arch?.title ?? j.architecture}{" "}{t("learning from")}{" "}{j.datasetName || t("deleted examples")}{j.worker && (j.worker.includes(", ") ? t(" on workers {workers}", { workers: j.worker }) : t(" on worker {worker}", { worker: j.worker }))}{" "}{t("· started by")}{" "}{j.createdBy} {ago(j.createTime)}</>}
      actions={
        <Group gap="xs">
          {active(j) && <Button variant="default" loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop")}</Button>}
          {(j.status === JobStatus.CANCELLED || j.status === JobStatus.FAILED) && <Button loading={resume.isPending} onClick={() => resume.mutate({ id })}>{t("Resume")}</Button>}
          {j.status === JobStatus.SUCCEEDED && <ButtonLink to="/try" search={{ model: j.modelId }} leftSection={<IconPlayerPlay size={18} />}>{t("Try it")}</ButtonLink>}
          {!active(j) && <Button variant="subtle" color="red" loading={remove.isPending} onClick={() => remove.mutate({ id })}>{t("Delete")}</Button>}
        </Group>
      }
    >
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      {chain && !renewable && (
        <Card withBorder radius="lg" padding="lg">
          <Group justify="space-between" align="flex-start" wrap="wrap" gap="md">
            <Group gap="sm" wrap="nowrap" align="flex-start">
              <IconRefresh size={22} className="mt-0.5 shrink-0" />
              <div>
                <Text fw={600}>{j.repeatSeconds > 0n ? t("Keeps learning {repeatSeconds}", { repeatSeconds: repeatWord(j.repeatSeconds) }) : t("Keep learning is off for this run")}</Text>
                <Text size="sm" c="dimmed">
                  {j.repeatSeconds > 0n
                    ? j.minNewRows > 0n
                      ? <>{t("Next look")}{" "}{ago(j.nextRunTime)}{t(": it fetches the examples again, and once there are")}{" "}{j.minNewRows.toLocaleString()}{" "}{t("more rows than the")}{" "}{j.trainedRows.toLocaleString()}{" "}{t("this pass learned from, it continues from the model, replacing it only if it scores at least as well.")}</>
                      : <>{t("Next pass")}{" "}{ago(j.nextRunTime)}{t(": it fetches the examples again and continues from the model, replacing it only if it scores at least as well.")}</>
                    : j.parentId ? <>{t("This was one pass of a model that keeps learning.")}{" "}<Link to="/training/$id" params={{ id: j.parentId }}>{t("See the first run")}</Link>.</> : null}
                </Text>
                {j.note && <Text size="sm" mt={4}>{j.note}</Text>}
                {j.repeatSeconds > 0n && j.checkTime && j.checkNote && <Text size="sm" mt={4}>{t("Looked")}{" "}{ago(j.checkTime)}: {j.checkNote}</Text>}
              </div>
            </Group>
            {!upload && <Stack gap="xs" align="flex-start" className="max-w-full">
              <div className="max-w-full overflow-x-auto">
              <SegmentedControl size="xs" value={String(j.repeatSeconds)} onChange={(v) => setRepeat.mutate({ id, repeatSeconds: BigInt(v), minNewRows: j.minNewRows })} data={repeatChoicesFor(j.minNewRows, j.repeatSeconds)} disabled={setRepeat.isPending} />
              </div>
              {j.repeatSeconds > 0n && <WaitForRows key={String(j.minNewRows)} job={j} pending={setRepeat.isPending} onSave={(n) => setRepeat.mutate({ id, repeatSeconds: n === 0n && j.repeatSeconds < 3600n ? 3600n : j.repeatSeconds, minNewRows: n })} />}
            </Stack>}
          </Group>
        </Card>
      )}
      {taughtByForecast && (
        <Card withBorder radius="lg" padding="lg">
          <Group gap="sm" wrap="nowrap" align="flex-start">
            <IconChartLine size={22} className="mt-0.5 shrink-0" />
            <div>
              <Text fw={600}>{ownOrders ? t("This model learns from orders") : t("An order forecast taught this model")}</Text>
              <Text size="sm" c="dimmed">{ownOrders
                ? t("It learns again from newer orders and visits on its own page: give it newer files, or let it read them from its database every week.")
                : t("It learns again through its forecast, from newer orders and visits: give the forecast newer files, or let it read them from its database every week.")}</Text>
              {forecast
                ? <Link to="/visits/forecasts/$id" params={{ id: forecast.id }}>{t("Open {name}", { name: forecast.name })}</Link>
                : forecasts && <Text size="sm" mt={4}>{t("This run is from an earlier teaching; the forecast now uses newer models.")}</Text>}
            </div>
          </Group>
        </Card>
      )}
      {!taughtByForecast && renewable && files && <RunNewerFile model={model?.model} file={j.file} kind={files.kind} canWrite={canWrite} note={j.note} firstRun={j.parentId} />}
      {chain && <Passes job={j} number={number} />}
      {(familyOf(j.architecture) || isAuto(j.architecture) || (isEither(j.architecture) && (active(j) || j.report?.story))) && j.status !== JobStatus.FAILED && j.status !== JobStatus.CANCELLED && (
        <WhatsHappening story={j.report?.story} report={j.report} running={active(j)} progress={progress(j)} family={familyOf(j.architecture)} number={number}
          onTry={j.status === JobStatus.SUCCEEDED ? () => void navigate({ to: "/try", search: { model: j.modelId } }) : undefined}
          onModel={j.status === JobStatus.SUCCEEDED ? () => void navigate({ to: "/models/$id", params: { id: j.modelId } }) : undefined} />
      )}
      <Card withBorder radius="lg" padding="lg" aria-live="polite">
        <Group justify="space-between" mb="xs">
          <Group gap="xs">
            <StatusPill tone={jobTone[j.status]}>{statusWord[j.status]}</StatusPill>
            {j.status === JobStatus.RUNNING && <Text size="sm" c="dimmed">{t("Pass")}{" "}{Math.min(j.epoch + 1, epochs)}{" "}{t("of")}{" "}{epochs}{j.stepsPerEpoch > 0 && t(", step {step} of {stepsPerEpoch}", { step: j.step, stepsPerEpoch: j.stepsPerEpoch })}</Text>}
            {j.status === JobStatus.QUEUED && <Text size="sm" c="dimmed">{waitingFor ? (waitingFor.online ? t("It starts on {name} when that worker has room.", { name: waitingFor.name }) : t("It waits for {name}, which is offline. It starts as soon as that worker connects.", { name: waitingFor.name })) : waitsWhy || t("Another run is ahead of it, or it's about to begin.")}</Text>}
            {j.status === JobStatus.CANCELLED && <Text size="sm" c="dimmed">{t("Stopped after")}{" "}{j.epoch}{" "}{t("of")}{" "}{epochs}{" "}{t("passes. Resume to carry on from there.")}</Text>}
            {j.status === JobStatus.SUCCEEDED && <Text size="sm" c="dimmed">{finishedWord(j)}</Text>}
          </Group>
          {right > 0 && <Title order={3} fz="lg">{score(right, number, j.architecture)}</Title>}
        </Group>
        {active(j) && <Progress value={progress(j)} size="lg" radius="xl" animated={j.status === JobStatus.RUNNING} aria-label={t("Progress")} mb="md" />}
        {j.status === JobStatus.FAILED && <Alert color="red" icon={<IconAlertCircle />} mb="md">{whyFailed(j.error)}</Alert>}
        {j.status === JobStatus.SUCCEEDED && j.architecture === "language-model" && (
          <Alert color="teal" mb="md">{t("The fine-tune is ready. It writes")}{" "}{Math.round(j.accuracy * 100)}{" "}{t("of 100 word pieces of")}{" "}{j.settings && j.settings.holdOut > 0 ? t("examples it never saw while learning") : t("your examples")}{" "}{t("the way they go on.")}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>{t(", or chat with it under Try.")}</Alert>
        )}
        {j.status === JobStatus.SUCCEEDED && j.report?.kind === "plan" && (
          <Alert color="teal" mb="md">{t("The model is ready. How it did shows what following it would likely have brought on journeys it never saw while learning, against what was done.")}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>.
          </Alert>
        )}
        {j.status === JobStatus.SUCCEEDED && j.report?.groups && (
          <Alert color="teal" mb="md">{t("The model is ready. It sorts rows into {k} groups; see how they came out below.", { k: j.report.groups.chosen })}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>.
          </Alert>
        )}
        {j.status === JobStatus.SUCCEEDED && usualOff && !j.report?.groups && (
          <Alert color="teal" mb="md">{t("The model is ready. What it takes as usual is off by about {typicalError} on a typical step, and steps much further off than that are the unusual ones.", { typicalError: round(off) })}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>.
          </Alert>
        )}
        {j.status === JobStatus.SUCCEEDED && j.architecture === "map-rows" && (
          <Alert color="teal" mb="md">{t("The model is ready. Its map shows {n} of 100 parts of how your rows differ; the map is below.", { n: Math.round(j.accuracy * 100) })}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>.
          </Alert>
        )}
        {j.status === JobStatus.SUCCEEDED && j.architecture !== "language-model" && j.architecture !== "map-rows" && !usualOff && j.report?.kind !== "plan" && !j.report?.groups && (
          <Alert color="teal" mb="md">{t("The model is ready. It")}{" "}{score(j.accuracy, number, j.architecture)}{" "}{t("on")}{" "}{j.settings && j.settings.holdOut > 0 ? t("examples it never saw while learning") : t("the examples it learned from")}{number && off > 0 ? several && ds?.dataset ? t(", and its {answer} is usually off by about {typicalError}", { answer: ds.dataset.target, typicalError: round(off) }) : t(", and is usually off by about {typicalError}", { typicalError: round(off) }) : ""}.{number && (several ? t(" It answers {columns} together; close means within a tenth of the real number.", { columns: [ds?.dataset?.target ?? "", ...(j.settings?.also ?? [])].filter(Boolean).join(", ") }) : t(" Close means within a tenth of the real answer."))}{rankScored.has(j.architecture) && t(" 50 would be guessing, and 100 always right.")}{j.architecture === "put-in-order" && t(" It is scored on whole lists, over the first ten rows of each, and 100 would be the best order.")}{j.architecture === "text-topics" && t(" The topics it found are listed on the model's page, each named by its commonest words.")}{" "}
            <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link>.
          </Alert>
        )}
        {j.leftRows > 0n && (!j.report || j.report.kind === "groups" || j.report.kind === "map") && <Text size="sm" c="dimmed" mb="md">{leftOut(j.leftRows, arch?.input)}</Text>}
        {j.report?.kind !== "plan" && (active(j) || j.history.length > 1) && <TrainingChart history={j.history} epochs={epochs} number={number} />}
      </Card>

      {j.report && (
        <Card withBorder radius="lg" padding="lg">
          <Title order={3} fz="lg" mb="sm">{j.report.kind === "groups" ? t("How the groups came out") : t("How it did")}</Title>
          <RunReport report={j.report} input={arch?.input} answering={answering} regroup={regroup} />
        </Card>
      )}

      {j.status === JobStatus.SUCCEEDED && j.report?.kind !== "groups" && <StudyCard job={j} canWrite={canWrite} number={number} run={j.accuracy} />}

      <SimpleGrid cols={{ base: 1, md: 2 }}>
        <Card withBorder radius="lg" padding="lg">
          <Title order={3} fz="lg" mb="sm">{t("Each pass")}</Title>
          {j.history.length === 0 ? <Text c="dimmed" size="sm">{t("Nothing yet.")}</Text> : (
            <Table verticalSpacing="xs" fz="sm">
              <Table.Thead><Table.Tr><Table.Th>{t("Pass")}</Table.Th><Table.Th>{number ? t("Close answers") : t("Right answers")}</Table.Th>{number && <Table.Th>{t("Usually off by")}</Table.Th>}<Table.Th>{t("Loss")}</Table.Th><Table.Th>{t("Took")}</Table.Th></Table.Tr></Table.Thead>
              <Table.Tbody>
                {j.history.map((e) => (
                  <Table.Tr key={e.epoch}>
                    <Table.Td>{e.epoch}</Table.Td>
                    <Table.Td>{e.accuracy > 0 ? `${(e.accuracy * 100).toFixed(1)}%` : "–"}</Table.Td>
                    {number && <Table.Td>{e.typicalError > 0 ? round(e.typicalError) : "–"}</Table.Td>}
                    <Table.Td>{e.loss.toFixed(4)}</Table.Td>
                    <Table.Td>{(Number(e.durationMillis) / 1000).toFixed(1)} s</Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          )}
        </Card>
        <Card withBorder radius="lg" padding="lg">
          <Title order={3} fz="lg" mb="sm">{t("Settings")}</Title>
          <Stack gap={6}>
            <Fact label={t("Passes over the examples")} value={String(epochs)} />
            <Fact label={t("Examples per step")} value={String(j.settings?.batchSize)} />
            <Fact label={t("Learning rate")} value={String(j.settings?.learningRate)} />
            <Fact label={t("Kept aside for scoring")} value={`${Math.round((j.settings?.holdOut ?? 0) * 100)}%`} />
            {j.settings?.keepTogether && <Fact label={t("Rows kept together by")} value={j.settings.keepTogether} />}
            {j.settings?.balance && arch?.countsRarer && <Fact label={t("Rarer answers")} value={t("Each example counts for more")} />}
            {j.settings?.learnAll && <Fact label={t("At the end")} value={t("Learns from every row")} />}
            {(j.settings?.lookClosely ?? 0) > 0 && <Fact label={t("Looks closely")} value={t("In pieces of {n} pixels", { n: j.settings!.lookClosely })} />}
            {(j.settings?.workers ?? 0) > 0 && <Fact label={t("Workers for this run")} value={j.settings!.workers === 1 ? t("One worker") : t("{k} workers", { k: j.settings!.workers })} />}
            {(j.settings?.also.length ?? 0) > 0 && <Fact label={t("Also answers")} value={j.settings!.also.join(", ")} />}
            {(j.settings?.daysOff.length ?? 0) > 0 && <Fact label={t("Days off")} value={daysOffText(j.settings!.daysOff)} />}
            {(j.settings?.layers.length ?? 0) > 0 && (
              <Fact label={t("Shape, designed")} value={j.settings!.layers.map((l) => (l.kind === "dense" ? `${l.units} units` : `forget ${Math.round(l.rate * 100)}%`)).join(" → ")} />
            )}
            {j.description && <Fact label={t("Description")} value={j.description} />}
          </Stack>
        </Card>
      </SimpleGrid>
    </Page>
  );
}

// WaitForRows sets how many new rows a pass waits for; 0 learns on every
// schedule.
function WaitForRows({ job, pending, onSave }: { job: Job; pending: boolean; onSave: (n: bigint) => void }) {
  const [rows, setRows] = useState<number | string>(Number(job.minNewRows));
  const n = BigInt(Math.max(0, Math.floor(Number(rows) || 0)));
  return (
    <Group gap="xs" align="flex-end" wrap="nowrap">
      <NumberInput size="xs" w={170} label={t("Wait for new rows")} min={0} max={1_000_000_000} step={100} thousandSeparator="," value={rows} onChange={setRows} />
      <Button size="xs" variant="default" disabled={n === job.minNewRows} loading={pending} onClick={() => onSave(n)}>{t("Save")}</Button>
    </Group>
  );
}

// Passes lists every pass of a model that keeps learning, newest first.
function Passes({ job, number }: { job: Job; number: boolean }) {
  const { data, refetch } = useQuery({ ...listJobs, refetchInterval: 10_000 });
  // The list follows this pass as soon as it finishes, not 10 seconds on.
  useEffect(() => { void refetch(); }, [job.status, refetch]);
  const root = job.parentId || job.id;
  const passes = (data?.jobs ?? []).filter((p) => p.id === root || p.parentId === root);
  if (passes.length < 2) return null;
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group justify="space-between" mb="sm">
        <Title order={3} fz="lg">{t("Every pass")}</Title>
        <ButtonLink size="xs" variant="default" to="/training/compare" search={{ ids: passes.slice(0, maxCompare).map((p) => p.id).join(",") }}>{t("Compare the latest")}{" "}{Math.min(passes.length, maxCompare)}
        </ButtonLink>
      </Group>
      <Table.ScrollContainer minWidth={560}>
        <Table verticalSpacing="xs" fz="sm">
          <Table.Thead><Table.Tr><Table.Th>{t("Started")}</Table.Th><Table.Th>{t("Status")}</Table.Th><Table.Th>{t("Rows")}</Table.Th><Table.Th>{number ? t("Close answers") : t("Right answers")}</Table.Th><Table.Th>{t("What happened")}</Table.Th></Table.Tr></Table.Thead>
          <Table.Tbody>
            {passes.map((p) => (
              <Table.Tr key={p.id}>
                <Table.Td>{p.id === job.id ? ago(p.createTime) : <Link to="/training/$id" params={{ id: p.id }}>{ago(p.createTime)}</Link>}</Table.Td>
                <Table.Td><Badge color={statusColor[p.status]} variant="light">{statusWord[p.status]}</Badge></Table.Td>
                <Table.Td>{p.trainedRows > 0n ? p.trainedRows.toLocaleString() : "–"}</Table.Td>
                <Table.Td>{p.accuracy > 0 ? `${(p.accuracy * 100).toFixed(1)}%` : "–"}</Table.Td>
                <Table.Td>{p.status === JobStatus.FAILED ? p.error : p.note || (p.id === root ? t("The first run.") : "")}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Card>
  );
}

function Fact({ label, value }: { label: string; value: string }) {
  return (
    <Group justify="space-between" wrap="nowrap" gap="md">
      <Text size="sm" c="dimmed">{label}</Text>
      <Text size="sm" fw={600} ta="right">{value}</Text>
    </Group>
  );
}

// daysOffText says a run's days off: the first few, then how many more.
function daysOffText(ds: { date: string; endDate: string; name: string }[]): string {
  const shown = ds.slice(0, 3).map((d) => {
    const when = offDates({ date: d.date, endDate: d.endDate, salespersonId: "", name: d.name });
    return d.name ? t("{dates} ({name})", { dates: when, name: d.name }) : when;
  });
  return ds.length > shown.length ? t("{first} and {n} more", { first: shown.join(", "), n: ds.length - shown.length }) : andList(shown);
}
