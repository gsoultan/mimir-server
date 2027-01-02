import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Group, NativeSelect, NumberInput, Progress, Table } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconChartLine, IconCheck, IconPlayerPlay } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, linkOptions, useNavigate } from "@tanstack/react-router";
import { useEffect, useState } from "react";

import { message } from "../../../api/client";
import { TrainingService, JobStatus, type Job } from "../../../api/gen/mimir/v1/training_pb";
import { allModelQueries, allTrainingQueries, exampleFiles, getDataset, getJob, getModel, listArchitectures, listJobs, listVisitForecasts, whoAmI } from "../../../api/queries";
import { RunNewerFile } from "../../../components/NewerFile";
import { ButtonLink } from "../../../components/links";
import { Acts, Facts, Fold, Note, Pane, Says, Side, StepPage, Tag, Wide } from "../../../components/kit";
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

const toneOf = { ok: "good", warn: "look", bad: "bad", busy: "busy", idle: "plain" } as const;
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

  const title = j.status === JobStatus.RUNNING ? t("mimir is studying now.")
    : j.status === JobStatus.QUEUED ? t("It is waiting its turn.")
    : j.status === JobStatus.FAILED ? t("It could not finish.")
    : j.status === JobStatus.CANCELLED ? t("You stopped it.")
    : t("It has finished studying.");
  const ready = j.status === JobStatus.SUCCEEDED && j.modelId !== "";
  // While its model is still there, the model's Evaluate step shows the
  // whole test, so this page keeps only the headline and Look closer.
  const { data: made } = useQuery({ ...getModel(j.modelId), enabled: ready });
  const brief = ready && !!made?.model && j.report?.kind !== "groups";
  const seeModel = ready ? <Link to="/models/$id" params={{ id: j.modelId }}>{t("See the model")}</Link> : null;
  const phase = j.status === JobStatus.QUEUED ? 0 : j.status === JobStatus.RUNNING ? 1 : j.status === JobStatus.SUCCEEDED ? 4 : 1;
  const phases = [
    { name: t("Read and clean"), says: phase > 0 ? t("Done") : t("Next") },
    { name: t("Study, round by round"), says: epochs > 0 ? t("Round {n} of {total}", { n: Math.min(j.epoch + (active(j) ? 1 : 0), epochs), total: epochs }) : "" },
    { name: t("Take the real test"), says: t("With rows it has never seen") },
    { name: t("Ready"), says: t("You can ask it questions") },
  ];
  const stepTo = (s: string) => {
    if ((s === "evaluate" || s === "serve" || s === "monitor") && ready) return linkOptions({ to: "/models/$id", params: { id: j.modelId }, search: { step: s } });
    return undefined;
  };

  return (
    <StepPage step="train" goTo={stepTo}
      about={<><Link to="/training">{t("Training")}</Link> · {j.name}</>}
      aside={<Tag tone={toneOf[jobTone[j.status]]}>{statusWord[j.status]}</Tag>}
      title={title}
      intro={<>{active(j) ? t("You can close this page. mimir keeps studying and tells you when it is done.") : null}{active(j) ? " " : ""}{arch?.title ?? j.architecture}{" "}{t("learning from")}{" "}{j.datasetName || t("deleted examples")}{j.worker && (j.worker.includes(", ") ? t(" on workers {workers}", { workers: j.worker }) : t(" on worker {worker}", { worker: j.worker }))}{" "}{t("· started by")}{" "}{j.createdBy} {ago(j.createTime)}</>}
      back={{ to: linkOptions({ to: "/training" }), label: t("See all training") }}
      next={ready ? { label: t("See how it did"), to: linkOptions({ to: "/models/$id", params: { id: j.modelId }, search: { step: "evaluate" } }) } : undefined}
      hint={active(j) ? t("You can stop it any time. It keeps the best round.") : undefined}>
      {error && <Note tone="look">{message(error)}</Note>}
      <Side min={320}>
        <Pane title={t("What happens now")}
          end={
            <Acts>
              {active(j) && <Button variant="light" color="orange" loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop here")}</Button>}
              {(j.status === JobStatus.CANCELLED || j.status === JobStatus.FAILED) && <Button loading={resume.isPending} onClick={() => resume.mutate({ id })}>{t("Go on from there")}</Button>}
              {ready && <ButtonLink to="/try" search={{ model: j.modelId }} leftSection={<IconPlayerPlay size={18} />}>{t("Try it")}</ButtonLink>}
              {!active(j) && <Button variant="subtle" color="red" loading={remove.isPending} onClick={() => remove.mutate({ id })}>{t("Delete")}</Button>}
            </Acts>
          }>
          <ol className="m-0 flex list-none flex-col gap-3 p-0">
            {phases.map((p, i) => {
              const state = i < phase ? "done" : i === phase && active(j) ? "now" : "next";
              return (
                <li key={p.name} className="flex items-start gap-3">
                  <span aria-hidden className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-sm font-bold"
                    style={{ background: state === "done" ? "var(--mantine-primary-color-filled)" : state === "now" ? "var(--mantine-color-text)" : "var(--k-track)", color: state === "next" ? "inherit" : "var(--mantine-color-body)" }}>
                    {state === "done" ? <IconCheck size={16} stroke={3} /> : i + 1}
                  </span>
                  <span className="min-w-0"><b className="k-name">{p.name}</b>{p.says && <span className="k-says">{p.says}</span>}</span>
                </li>
              );
            })}
          </ol>
          {j.status === JobStatus.RUNNING && j.stepsPerEpoch > 0 && <Says>{t("Pass {n} of {total}, step {step} of {stepsPerEpoch}", { n: Math.min(j.epoch + 1, epochs), total: epochs, step: j.step, stepsPerEpoch: j.stepsPerEpoch })}</Says>}
          {j.status === JobStatus.QUEUED && <Says>{waitingFor ? (waitingFor.online ? t("It starts on {name} when that worker has room.", { name: waitingFor.name }) : t("It waits for {name}, which is offline. It starts as soon as that worker connects.", { name: waitingFor.name })) : waitsWhy || t("Another run is ahead of it, or it's about to begin.")}</Says>}
          {j.status === JobStatus.CANCELLED && <Says>{t("Stopped after {n} of {total} passes. Resume to carry on from there.", { n: j.epoch, total: epochs })}</Says>}
          {j.status === JobStatus.SUCCEEDED && <Says>{finishedWord(j)}</Says>}
        </Pane>
        <Pane title={right > 0 ? t("It {score}", { score: score(right, number, j.architecture) }) : epochs > 0 ? t("Round {n} of {total}", { n: Math.min(j.epoch + (active(j) ? 1 : 0), epochs), total: epochs }) : t("How it goes")}
          intro={j.report?.kind !== "plan" && (active(j) || j.history.length > 1) ? t("Each point is one round. Higher means it got more right.") : undefined} label={t("How it goes")}>
          <div aria-live="polite">
            {active(j) && <Progress value={progress(j)} size="lg" radius="xl" animated={j.status === JobStatus.RUNNING} aria-label={t("Progress")} mb="md" />}
            {j.report?.kind !== "plan" && (active(j) || j.history.length > 1) && <TrainingChart history={j.history} epochs={epochs} number={number} />}
          </div>
          {j.status === JobStatus.FAILED && <Note tone="look">{whyFailed(j.error)}</Note>}
          {j.status === JobStatus.SUCCEEDED && j.architecture === "language-model" && (
            <Note tone="good">{t("The fine-tune is ready. It writes")}{" "}{Math.round(j.accuracy * 100)}{" "}{t("of 100 word pieces of")}{" "}{j.settings && j.settings.holdOut > 0 ? t("examples it never saw while learning") : t("your examples")}{" "}{t("the way they go on.")}{" "}{seeModel}{t(", or chat with it under Try.")}</Note>
          )}
          {j.status === JobStatus.SUCCEEDED && j.report?.kind === "plan" && (
            <Note tone="good">{t("The model is ready. How it did shows what following it would likely have brought on journeys it never saw while learning, against what was done.")}{" "}{seeModel}.</Note>
          )}
          {j.status === JobStatus.SUCCEEDED && j.report?.groups && (
            <Note tone="good">{t("The model is ready. It sorts rows into {k} groups; see how they came out below.", { k: j.report.groups.chosen })}{" "}{seeModel}.</Note>
          )}
          {j.status === JobStatus.SUCCEEDED && usualOff && !j.report?.groups && (
            <Note tone="good">{t("The model is ready. What it takes as usual is off by about {typicalError} on a typical step, and steps much further off than that are the unusual ones.", { typicalError: round(off) })}{" "}{seeModel}.</Note>
          )}
          {j.status === JobStatus.SUCCEEDED && j.architecture === "map-rows" && (
            <Note tone="good">{t("The model is ready. Its map shows {n} of 100 parts of how your rows differ; the map is below.", { n: Math.round(j.accuracy * 100) })}{" "}{seeModel}.</Note>
          )}
          {j.status === JobStatus.SUCCEEDED && j.architecture !== "language-model" && j.architecture !== "map-rows" && !usualOff && j.report?.kind !== "plan" && !j.report?.groups && (
            <Note tone="good">{t("The model is ready. It")}{" "}{score(j.accuracy, number, j.architecture)}{" "}{t("on")}{" "}{j.settings && j.settings.holdOut > 0 ? t("examples it never saw while learning") : t("the examples it learned from")}{number && off > 0 ? several && ds?.dataset ? t(", and its {answer} is usually off by about {typicalError}", { answer: ds.dataset.target, typicalError: round(off) }) : t(", and is usually off by about {typicalError}", { typicalError: round(off) }) : ""}.{number && (several ? t(" It answers {columns} together; close means within a tenth of the real number.", { columns: [ds?.dataset?.target ?? "", ...(j.settings?.also ?? [])].filter(Boolean).join(", ") }) : t(" Close means within a tenth of the real answer."))}{rankScored.has(j.architecture) && t(" 50 would be guessing, and 100 always right.")}{j.architecture === "put-in-order" && t(" It is scored on whole lists, over the first ten rows of each, and 100 would be the best order.")}{j.architecture === "text-topics" && t(" The topics it found are listed on the model's page, each named by its commonest words.")}{" "}{seeModel}.</Note>
          )}
          {j.leftRows > 0n && (!j.report || j.report.kind === "groups" || j.report.kind === "map") && <Says>{leftOut(j.leftRows, arch?.input)}</Says>}
        </Pane>
      </Side>

      {chain && !renewable && (
        <Pane title={j.repeatSeconds > 0n ? t("Keeps learning {repeatSeconds}", { repeatSeconds: repeatWord(j.repeatSeconds) }) : t("Keep learning is off for this run")}>
          <Says>
            {j.repeatSeconds > 0n
              ? j.minNewRows > 0n
                ? <>{t("Next look")}{" "}{ago(j.nextRunTime)}{t(": it fetches the examples again, and once there are")}{" "}{j.minNewRows.toLocaleString()}{" "}{t("more rows than the")}{" "}{j.trainedRows.toLocaleString()}{" "}{t("this pass learned from, it continues from the model, replacing it only if it scores at least as well.")}</>
                : <>{t("Next pass")}{" "}{ago(j.nextRunTime)}{t(": it fetches the examples again and continues from the model, replacing it only if it scores at least as well.")}</>
              : j.parentId ? <>{t("This was one pass of a model that keeps learning.")}{" "}<Link to="/training/$id" params={{ id: j.parentId }}>{t("See the first run")}</Link>.</> : null}
          </Says>
          {j.note && <Says>{j.note}</Says>}
          {j.repeatSeconds > 0n && j.checkTime && j.checkNote && <Says>{t("Looked")}{" "}{ago(j.checkTime)}: {j.checkNote}</Says>}
          {!upload && (
            <div className="flex flex-wrap items-end gap-3">
              <NativeSelect label={t("When")} value={String(j.repeatSeconds)} onChange={(e) => setRepeat.mutate({ id, repeatSeconds: BigInt(e.currentTarget.value), minNewRows: j.minNewRows })} data={repeatChoicesFor(j.minNewRows, j.repeatSeconds)} disabled={setRepeat.isPending} />
              {j.repeatSeconds > 0n && <WaitForRows key={String(j.minNewRows)} job={j} pending={setRepeat.isPending} onSave={(n) => setRepeat.mutate({ id, repeatSeconds: n === 0n && j.repeatSeconds < 3600n ? 3600n : j.repeatSeconds, minNewRows: n })} />}
            </div>
          )}
        </Pane>
      )}
      {taughtByForecast && (
        <Pane title={ownOrders ? t("This model learns from orders") : t("An order forecast taught this model")}
          end={forecast && <ButtonLink variant="default" to="/visits/forecasts/$id" params={{ id: forecast.id }} leftSection={<IconChartLine size={18} />}>{t("Open {name}", { name: forecast.name })}</ButtonLink>}>
          <Says>{ownOrders
            ? t("It learns again from newer orders and visits on its own page: give it newer files, or let it read them from its database every week.")
            : t("It learns again through its forecast, from newer orders and visits: give the forecast newer files, or let it read them from its database every week.")}</Says>
          {!forecast && forecasts && <Says>{t("This run is from an earlier teaching; the forecast now uses newer models.")}</Says>}
        </Pane>
      )}
      {!taughtByForecast && renewable && files && <RunNewerFile model={model?.model} file={j.file} kind={files.kind} canWrite={canWrite} note={j.note} firstRun={j.parentId} />}
      {chain && <Passes job={j} number={number} />}

      <Pane title={t("About this training")} intro={t("You find it again under Training.")}
        end={<Acts><ButtonLink variant="default" to="/training">{t("See all training")}</ButtonLink>{j.status === JobStatus.SUCCEEDED && <ButtonLink variant="default" to="/training" search={{ part: "side", ids: j.id }}>{t("Put it side by side")}</ButtonLink>}</Acts>}>
        <Facts min={170} items={[
          [t("Algorithm"), arch?.title ?? j.architecture],
          j.trainedRows > 0n && [t("Learns from"), t("{n} rows", { n: j.trainedRows.toLocaleString() })],
          [t("Studies on"), j.worker || t("This server")],
          [t("Started"), ago(j.createTime)],
          [t("Passes over the examples"), String(epochs)],
          [t("Examples per step"), String(j.settings?.batchSize)],
          [t("Learning rate"), String(j.settings?.learningRate)],
          [t("Kept aside for scoring"), `${Math.round((j.settings?.holdOut ?? 0) * 100)}%`],
          !!j.settings?.keepTogether && [t("Rows kept together by"), j.settings.keepTogether],
          !!(j.settings?.balance && arch?.countsRarer) && [t("Rarer answers"), t("Each example counts for more")],
          !!j.settings?.learnAll && [t("At the end"), t("Learns from every row")],
          (j.settings?.lookClosely ?? 0) > 0 && [t("Looks closely"), t("In pieces of {n} pixels", { n: j.settings!.lookClosely })],
          (j.settings?.workers ?? 0) > 0 && [t("Workers for this run"), j.settings!.workers === 1 ? t("One worker") : t("{k} workers", { k: j.settings!.workers })],
          (j.settings?.also.length ?? 0) > 0 && [t("Also answers"), j.settings!.also.join(", ")],
          (j.settings?.daysOff.length ?? 0) > 0 && [t("Days off"), daysOffText(j.settings!.daysOff)],
          (j.settings?.layers.length ?? 0) > 0 && [t("Shape, designed"), j.settings!.layers.map((l) => (l.kind === "dense" ? `${l.units} units` : `forget ${Math.round(l.rate * 100)}%`)).join(" → ")],
        ]} />
        {j.description && <Says>{j.description}</Says>}
      </Pane>

      {(familyOf(j.architecture) || isAuto(j.architecture) || (isEither(j.architecture) && (active(j) || j.report?.story))) && j.status !== JobStatus.FAILED && j.status !== JobStatus.CANCELLED && (
        <WhatsHappening story={j.report?.story} report={j.report} running={active(j)} progress={progress(j)} family={familyOf(j.architecture)} number={number}
          onTry={j.status === JobStatus.SUCCEEDED ? () => void navigate({ to: "/try", search: { model: j.modelId } }) : undefined}
          onModel={j.status === JobStatus.SUCCEEDED ? () => void navigate({ to: "/models/$id", params: { id: j.modelId } }) : undefined} />
      )}

      {j.report && (
        <Pane title={j.report.kind === "groups" ? t("How the groups came out") : t("How it did")}>
          <RunReport report={j.report} input={arch?.input} answering={answering} regroup={regroup}
            brief={brief ? <Acts><ButtonLink variant="light" to="/models/$id" params={{ id: j.modelId }} search={{ step: "evaluate" }}>{t("See the whole test")}</ButtonLink></Acts> : undefined} />
        </Pane>
      )}

      {j.status === JobStatus.SUCCEEDED && j.report?.kind !== "groups" && <StudyCard job={j} canWrite={canWrite} number={number} run={j.accuracy} />}

      <Fold title={t("Each pass")} names={t("The score, the loss and the time of every round")}>
        {j.history.length === 0 ? <Says>{t("Nothing yet.")}</Says> : (
          <Wide label={t("Each pass")}>
            <Table verticalSpacing="xs">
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
          </Wide>
        )}
      </Fold>
    </StepPage>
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
    <Pane title={t("Every pass")} actions={
        <ButtonLink size="xs" variant="default" to="/training/compare" search={{ ids: passes.slice(0, maxCompare).map((p) => p.id).join(",") }}>{t("Compare the latest")}{" "}{Math.min(passes.length, maxCompare)}
        </ButtonLink>}>
      <Wide label={t("Every pass")}>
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
      </Wide>
    </Pane>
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
