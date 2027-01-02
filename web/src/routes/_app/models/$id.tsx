import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Modal, Text, Textarea, TextInput } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconFileDescription, IconListCheck, IconPlayerPlay, IconRoute, IconSparkles, IconTemplate, IconTrash, IconTrophy } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, linkOptions, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { ModelService, type Model } from "../../../api/gen/mimir/v1/model_pb";
import { JobStatus, type Job } from "../../../api/gen/mimir/v1/training_pb";
import { allModelQueries, getJob, getModel, listArchitectures, listVisitForecasts, modelQuality, modelReviews, whoAmI } from "../../../api/queries";
import { hasCases, KnownAnswersCard, TestQuestionsCard } from "../../../components/Cases";
import { CutoffCard, useAnswering, yesNo } from "../../../components/Cutoff";
import { DayBars } from "../../../components/DayBars";
import { FairAcrossGroups } from "../../../components/Fairness";
import { HowItLearns } from "../../../components/HowItLearns";
import { InUse } from "../../../components/InUse";
import { Acts, Facts, Fold, GoLine, Lines, Note, Pane, Pick, Pills, Says, Side, StepPage, Tag } from "../../../components/kit";
import { LanguageDefaults } from "../../../components/LanguageDefaults";
import { ButtonLink } from "../../../components/links";
import { ApiUse, headline, liveGap, monitorTitle, serveIcons, shapeOf, StepTiles, weak, type Shape } from "../../../components/ModelSteps";
import { RenewalPill, RenewalSettings, WhereItLearns } from "../../../components/NewerFile";
import { OnDevice } from "../../../components/OnDevice";
import { Page } from "../../../components/Page";
import { RunsOn } from "../../../components/Placement";
import { ReviewQueue } from "../../../components/Review";
import { RunOnItsOwn } from "../../../components/RunOnItsOwn";
import { RunReport } from "../../../components/RunReport";
import { SaveAsTemplate } from "../../../components/SaveAsTemplate";
import { StudyCard } from "../../../components/StudyPictures";
import { TeachAgain, WhereItReads } from "../../../components/TeachAgain";
import { GradePill } from "../../../components/TestScores";
import { UsedBy } from "../../../components/UsedBy";
import { Versions } from "../../../components/Versions";
import { ColumnsThatMatter } from "../../../components/Why";
import { t } from "../../../i18n";
import { explains } from "../../../lib/explain";
import { forecastModels } from "../../../lib/forecasts";
import { ListsHelped, ModelListsBehind } from "../../../components/HistoryLists";
import { ago, bytes } from "../../../lib/format";
import { overall } from "../../../lib/grade";
import { answerWord } from "../../../lib/models";
import { isVisitModel, scores } from "../../../lib/scoring";
import { useUsedBy } from "../../../lib/usedby";

// The parts of a model's page. scores and use are the older names of the
// Evaluate and Serve steps, kept so links from before still open them.
const tabs = ["overview", "versions", "review", "known", "runs", "settings", "about", "scores", "use"] as const;
type Tab = (typeof tabs)[number];
const stepIds = ["evaluate", "serve", "monitor"] as const;
type Step = (typeof stepIds)[number];
const serveWays = ["here", "list", "app"] as const;
type Way = (typeof serveWays)[number];

export const Route = createFileRoute("/_app/models/$id")({
  validateSearch: z.object({ tab: z.enum(tabs).optional(), step: z.enum(stepIds).optional(), way: z.enum(serveWays).optional() }),
  loader: ({ context, params }) => Promise.all([
    context.queryClient.ensureQueryData(getModel(params.id)),
    context.queryClient.ensureQueryData(listArchitectures),
  ]),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/models">{t("Back to models")}</Link>
    </Alert>
  ),
  component: ModelDetails,
});

function ModelDetails() {
  const { id } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery(getModel(id));
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  const canAnswer = me.permissions.includes("models.predict");
  const m = data.model!;
  const arch = archs.architectures.find((a) => a.name === m.architecture);
  const s = shapeOf(m, arch);
  const { data: quality } = useQuery(modelQuality(m.id));
  // The run that taught it holds its test scores and, for "Best of
  // several", what it tried.
  const { data: job } = useQuery({ ...getJob(m.jobId), enabled: m.jobId !== "" });
  const report = job?.job?.report;
  const { data: reviews } = useQuery({ ...modelReviews(m.id), enabled: s.picks && canAnswer && m.reviewBelow > 0 });
  const waiting = Number(reviews?.waiting ?? 0n);
  const look = !!(quality?.dropped || quality?.dataChanged);
  const low = weak(m, s);

  const step: Step | undefined = search.step ?? (search.tab === "scores" && report ? "evaluate" : search.tab === "use" ? "serve" : undefined);
  const tab: Tab = search.tab && search.tab !== "scores" && search.tab !== "use" ? search.tab : "overview";
  const open = (to: { tab?: Tab; step?: Step; way?: Way }) => void navigate({ to: "/models/$id", params: { id }, search: to, replace: !to.step });

  if (step === "evaluate") return <Evaluate m={m} s={s} job={job?.job} canWrite={canWrite} />;
  if (step === "serve") return <Serve m={m} s={s} way={search.way ?? "here"} canWrite={canWrite} onWay={(way) => open({ step: "serve", way })} />;
  if (step === "monitor") return <Monitor m={m} s={s} canWrite={canWrite} />;

  const grade = report ? overall(report) : undefined;
  const right = m.accuracy > 0 ? Math.round(m.accuracy * 100) : 0;
  const checked = Number(quality?.weekFeedback ?? 0n);
  const parts: { value: Tab; label: string }[] = [
    { value: "overview", label: t("Overview") },
    { value: "versions", label: t("Versions") },
    ...(s.picks ? [{ value: "review" as const, label: waiting > 0 ? t("Check answers ({n})", { n: waiting > 99 ? "99+" : waiting }) : t("Check answers") }] : []),
    ...(hasCases(m, arch) ? [{ value: "known" as const, label: t("Known answers") }] : []),
    ...(!s.plain ? [{ value: "runs" as const, label: t("Where it runs") }] : []),
    ...(canWrite ? [{ value: "settings" as const, label: t("Settings") }] : []),
    { value: "about" as const, label: t("About") },
  ];

  return (
    <Page
      title={m.name}
      crumbs={[{ label: t("Your models"), to: "/models" }, { label: m.name }]}
      badge={<Group gap={6} wrap="wrap">{look || low ? <Tag tone="look">{t("Needs a look")}</Tag> : <Tag tone="good">{t("Ready")}</Tag>}{!s.plain && <RenewalPill modelId={m.id} />}</Group>}
      intro={right > 0 && !s.plain ? t("{kind}. {score}", { kind: answerWord(arch, m), score: headline(m, report, s.number) }) : answerWord(arch, m)}
      actions={
        <Group gap="xs">
          <ButtonLink to="/try" search={{ model: m.id }} leftSection={<IconPlayerPlay size={18} />}>{s.writes ? t("Chat with it") : t("Ask it something")}</ButtonLink>
          <ButtonLink variant="default" to="/models/$id" params={{ id: m.id }} search={{ step: "serve", way: "app" }}>{t("Use it from your app")}</ButtonLink>
        </Group>
      }
    >
      {!s.plain && <StepTiles m={m} look={look} />}
      <Pills label={t("Parts of this model")} value={parts.some((p) => p.value === tab) ? tab : "overview"} onChange={(v) => open({ tab: v })} data={parts} />

      {tab === "overview" && (
        <>
          {!s.plain && (
            <Side min={320}>
              <Pane title={t("How well it does")} actions={grade && <GradePill grade={grade.grade} />}
                end={<Acts>{canWrite && m.jobId !== "" && <TeachAgain model={m} />}{report && <Button variant="default" onClick={() => open({ step: "evaluate" })}>{t("See the whole test")}</Button>}</Acts>}>
                <Facts min={120} items={[
                  right > 0 && [t("It gets"), t("{n} of 100", { n: right })],
                  [t("This week"), checked > 0 ? t("{n} of 100", { n: Math.round((quality?.weekAccuracy ?? 0) * 100) }) : "–"],
                ]} />
                <Says>{checked > 0 ? liveGap(quality?.weekAccuracy ?? 0, m.accuracy, checked) : t("No app sends the right answers back yet, so how it does this week is unknown.")}</Says>
                {low && <Note tone="look">{s.number ? t("Only {n} of 100 answers are close, so don't trust it yet. More rows or other choices may help.", { n: right }) : t("Only {n} of 100 answers are right, so don't trust it yet. More rows or other choices may help.", { n: right })}</Note>}
                {quality?.dropped && <Note tone="look">{t("It gets fewer right than before. Newer rows would help.")}</Note>}
                {!quality?.dropped && quality?.dataChanged && <Note tone="look">{t("The questions it gets now look different from the rows it learned from.")}</Note>}
              </Pane>
              <Pane title={t("Asked this week")} intro={t("{n} times.", { n: Number(quality?.weekAnswers ?? 0n).toLocaleString() })}
                end={<Acts><Button variant="default" onClick={() => open({ step: "monitor" })}>{t("See what changed")}</Button><ButtonLink variant="default" to="/try" search={{ model: m.id }}>{t("Ask it something")}</ButtonLink></Acts>}>
                <DayBars quality={quality} />
              </Pane>
            </Side>
          )}
          {explains(m, arch) && <ColumnsThatMatter model={m} />}
          <Lines>
            {!s.plain && canWrite && scores(arch) && <GoLine icon={<IconListCheck size={20} />} title={t("Score a list")} text={t("One answer for each row of a file.")} to={linkOptions({ to: "/scoring", search: { model: m.id } })} />}
            {!s.plain && canWrite && <PlanVisits m={m} s={s} />}
          </Lines>
          <UsedBy uses={useUsedBy().get(m.id) ?? []} />
          {s.media && (
            <Pane title={s.media === "Transcribe" ? t("Turns speech into text") : t("Finds photos by what is in them")}>
              <Says>
                {s.media === "Transcribe"
                  ? t("Give it a recording and it writes down what is said, in the language spoken or translated into English. It works out the language itself if you don't say.")
                  : t("Give it photos and a few words, and it says which photos fit the words best. Use it to search photos by a description, or to sort photos into labels you choose, without teaching it first.")}
              </Says>
            </Pane>
          )}
          {s.writes && (
            <Pane title={m.baseModelId ? t("A fine-tune") : t("Teach it your writing")}
              end={canWrite && <ButtonLink variant="default" to="/models/finetune" search={{ model: m.id }} leftSection={<IconSparkles size={16} />}>{t("Fine-tune it")}</ButtonLink>}>
              <Says>
                {m.baseModelId
                  ? <>{t("It runs on")}{" "}<Link to="/models/$id" params={{ id: m.baseModelId }}>{m.baseModelName || t("its base model")}</Link>{" "}{t("with small adapters it learned from your examples; this file holds only the adapters. Fine-tune it again to keep teaching it.")}</>
                  : t("Fine-tune it on your documents or on example chats, so it knows what you know and answers your way. It learns small adapters next to the model, which stays as it is.")}
              </Says>
              <Says>{t("It also makes embeddings for search: POST /v1/embeddings with its API name as model.")}</Says>
            </Pane>
          )}
        </>
      )}

      {tab === "versions" && <VersionsPart m={m} s={s} canWrite={canWrite} />}
      {tab === "review" && s.picks && <ReviewQueue model={m} canWrite={canWrite} canAnswer={canAnswer} />}
      {tab === "known" && hasCases(m, arch) && (
        <>
          <KnownAnswersCard model={m} arch={arch} canWrite={canWrite} />
          <TestQuestionsCard model={m} arch={arch} canWrite={canWrite} />
        </>
      )}
      {tab === "runs" && !s.plain && (
        <Side min={320}>
          <RunsOn model={m} canWrite={canWrite} />
          <OnDevice model={m} arch={arch} canWrite={canWrite} />
          {canWrite && <RunOnItsOwn model={m} arch={arch} />}
        </Side>
      )}
      {tab === "settings" && canWrite && <SettingsPart m={m} s={s} />}
      {tab === "about" && <AboutPart m={m} s={s} job={job?.job} />}
    </Page>
  );
}

function PlanVisits({ m, s }: { m: Model; s: Shape }) {
  const { data: forecasts } = useQuery(listVisitForecasts);
  if (!forecasts || forecastModels(forecasts.forecasts).has(m.id) || !isVisitModel(m, s.arch)) return null;
  return <GoLine icon={<IconRoute size={20} />} title={t("Plan visits")} text={t("Who to visit next, and in which order.")} to={linkOptions({ to: "/visits/new", search: { model: m.id } })} />;
}

function VersionsPart({ m, s, canWrite }: { m: Model; s: Shape; canWrite: boolean }) {
  const [savingTemplate, savingTemplateOn] = useDisclosure();
  // A model taught from a table can become a template for the team.
  const templatable = !s.plain && m.jobId !== "" && s.columns.length > 0 && !s.wantsPhoto && !s.wantsSound;
  return (
    <>
      <Versions model={m} number={s.number} canWrite={canWrite} trialable={!s.plain && s.arch?.output !== "boxes"} />
      {canWrite && templatable && (
        <Pane title={t("Save as a template")} intro={t("Your team can start a new model from the same columns and choices.")}
          end={<Button variant="default" leftSection={<IconTemplate size={16} />} onClick={savingTemplateOn.open}>{t("Save as a template")}</Button>} />
      )}
      {savingTemplate && <SaveAsTemplate modelId={m.id} modelName={m.name} onClose={savingTemplateOn.close} />}
    </>
  );
}

function SettingsPart({ m, s }: { m: Model; s: Shape }) {
  const navigate = useNavigate();
  const { queryClient } = Route.useRouteContext();
  const [name, setName] = useState(m.name);
  const [description, setDescription] = useState(m.description);
  const [confirming, confirm] = useDisclosure();
  const refresh = () => queryClient.invalidateQueries({ queryKey: allModelQueries });
  const update = useMutation(ModelService.method.updateModel, {
    onSuccess: async () => { await refresh(); notifications.show({ color: "teal", message: t("Saved.") }); },
  });
  const remove = useMutation(ModelService.method.deleteModel, {
    onSuccess: async () => {
      await navigate({ to: "/models" });
      queryClient.removeQueries({ queryKey: getModel(m.id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: m.name }) });
    },
  });
  return (
    <>
      <Pane title={t("What is it for?")}
        end={<Button loading={update.isPending} disabled={!name.trim() || (name === m.name && description === m.description)} onClick={() => update.mutate({ id: m.id, name, description })}>{t("Save")}</Button>}>
        <TextInput label={t("Name")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
        <Textarea label={t("Description")} description={t("Shown on the model list and in search.")} maxLength={500} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} />
        {update.error && <Alert color="red" icon={<IconAlertCircle />}>{message(update.error)}</Alert>}
      </Pane>
      {s.writes && m.language && <LanguageDefaults model={m} canWrite />}
      {!s.plain && <RenewalSettings model={m} canWrite />}
      <Pane title={t("Delete this model")} intro={t("Apps using it stop getting answers. This can't be undone.")}
        end={<Button variant="default" color="red" c="red" leftSection={<IconTrash size={16} />} onClick={confirm.open}>{t("Delete model")}</Button>} />
      <Modal opened={confirming} onClose={confirm.close} title={t("Delete {name}?", { name: m.name })} centered>
        <Text mb="lg">{t("Apps using this model will stop getting answers. This can't be undone.")}</Text>
        {remove.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Acts>
          <Button variant="default" onClick={confirm.close}>{t("Keep it")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => remove.mutate({ id: m.id })}>{t("Delete")}</Button>
        </Acts>
      </Modal>
    </>
  );
}

function AboutPart({ m, s, job }: { m: Model; s: Shape; job?: Job }) {
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  return (
    <>
      <Pane title={t("About this model")}
        end={<Acts>
          {!s.plain && <ButtonLink variant="default" to="/models/$id/report" params={{ id: m.id }} leftSection={<IconFileDescription size={18} />}>{t("Model report")}</ButtonLink>}
          {m.jobId && <ButtonLink variant="default" to="/training/$id" params={{ id: m.jobId }}>{t("See how it learned")}</ButtonLink>}
        </Acts>}>
        <Facts min={150} items={[
          [t("How it learns"), s.arch?.title ?? m.architecture],
          !!m.baseModelName && [t("Fine-tuned from"), m.baseModelName],
          [t("Size"), bytes(m.sizeBytes)],
          [t("Added"), ago(m.createTime)],
          !!(m.updateTime && m.createTime && m.updateTime.seconds - m.createTime.seconds > 60n) && [t("Last learned"), ago(m.updateTime)],
          !!job?.datasetName && [t("Learned from"), job.datasetName],
        ]} />
        {!canWrite && m.description && <Says>{m.description}</Says>}
      </Pane>
      {s.arch && s.arch.output !== "transcript" && s.arch.output !== "matches" && <HowItLearns arch={s.arch} report={job?.report} />}
      {!canWrite && s.writes && m.language && <LanguageDefaults model={m} canWrite={false} />}
      {!canWrite && !s.plain && <RenewalSettings model={m} canWrite={false} />}
    </>
  );
}

// Step 6: how it did on rows it never saw, and everything to look closer.
function Evaluate({ m, s, job, canWrite }: { m: Model; s: Shape; job?: Job; canWrite: boolean }) {
  const report = job?.report;
  const answering = useAnswering(s.arch?.output === "class" && job ? m.id : "", job?.id ?? "");
  const grade = report ? overall(report) : undefined;
  const steps = stepLinks(m);
  return (
    <StepPage step="evaluate" goTo={steps} about={<><Link to="/models/$id" params={{ id: m.id }}>{m.name}</Link>{job?.trainedRows ? ` · ${t("{n} rows", { n: job.trainedRows.toLocaleString() })}` : ""}</>}
      title={headline(m, report, s.number)}
      intro={report && report.kind !== "groups" && report.kind !== "map" ? t("Can you trust it? mimir tested it on examples it never learned from, kept aside before teaching.") : undefined}
      back={{ to: linkOptions({ to: "/models/$id", params: { id: m.id } }), label: t("Back to the model") }}
      next={{ label: t("Next: serve"), to: linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: "serve" } }) }}
      hint={t("Not happy? Go back and teach it longer.")}>
      {!report ? (
        <Pane title={t("No test yet")} intro={m.jobId ? t("The run that taught it has no test to show.") : t("This model was uploaded, so mimir never tested it.")} />
      ) : (
        <Pane title={report.kind === "groups" ? t("How the groups came out") : t("How many does it get right?")} actions={grade && <GradePill grade={grade.grade} />}>
          <RunReport report={report} input={s.arch?.input} answering={answering} />
        </Pane>
      )}
      <ListsHelped modelId={m.id} />
      {job && job.status === JobStatus.SUCCEEDED && report?.kind !== "groups" && <StudyCard job={job} canWrite={canWrite} number={s.number} run={job.accuracy} />}
      {explains(m, s.arch) && m.jobId !== "" && <FairAcrossGroups model={m} />}
      {yesNo(m, s.arch) && <CutoffCard model={m} canWrite={canWrite} />}
      <Fold title={t("More to do with the score")} names={t("A report, known answers, test questions, compare, a benchmark")}>
        <Lines>
          {!s.plain && <GoLine icon={<IconFileDescription size={20} />} title={t("Model report")} text={t("One page to print or send.")} to={linkOptions({ to: "/models/$id/report", params: { id: m.id } })} />}
          {hasCases(m, s.arch) && <GoLine title={t("Known answers and test questions")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "known" } })} />}
          {m.jobId && <GoLine title={t("See how it learned")} to={linkOptions({ to: "/training/$id", params: { id: m.jobId } })} />}
          <GoLine title={t("Put it side by side with another run")} to={linkOptions({ to: "/training", search: { part: "side" } })} />
          {canWrite && <GoLine icon={<IconTrophy size={20} />} title={t("Benchmarks")} text={t("Give several models the same test.")} to={linkOptions({ to: "/benchmarks" })} />}
          {canWrite && <GoLine icon={<IconTemplate size={20} />} title={t("Save as a template")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "versions" } })} />}
        </Lines>
      </Fold>
    </StepPage>
  );
}

const stepLinks = (m: Model) => (id: string) => {
  if (id === "evaluate" || id === "serve" || id === "monitor") return linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: id } });
  return m.jobId ? linkOptions({ to: "/training/$id", params: { id: m.jobId } }) : undefined;
};

// Step 7: ask it here, a whole list, or from your app.
function Serve({ m, s, way, canWrite, onWay }: { m: Model; s: Shape; way: Way; canWrite: boolean; onWay: (w: Way) => void }) {
  const list = canWrite && !s.plain && scores(s.arch);
  const shown: Way = way === "list" && !list ? "here" : way;
  return (
    <StepPage step="serve" goTo={stepLinks(m)} about={<><Link to="/models/$id" params={{ id: m.id }}>{m.name}</Link> · {t("ready to use")}</>}
      title={t("How do you want to use it?")} intro={t("It is ready. Try it here, or put it to work.")}
      back={{ to: linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: "evaluate" } }) }}
      next={{ label: t("Next: monitor"), to: linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: "monitor" } }) }}
      hint={t("You can use all three.")}>
      <Side min={320}>
        <div className="flex flex-col gap-3" role="radiogroup" aria-label={t("How do you want to use it?")}>
          <Pick on={shown === "here"} onPick={() => onWay("here")} icon={serveIcons.here} title={s.writes ? t("Chat with it here") : t("Ask it here")} text={t("One at a time, on this page.")} />
          {list && <Pick on={shown === "list"} onPick={() => onWay("list")} icon={serveIcons.list} title={t("Send a whole table")} text={t("mimir fills in the answers.")} />}
          <Pick on={shown === "app"} onPick={() => onWay("app")} icon={serveIcons.app} title={t("Connect your app")} text={t("Your app asks. mimir answers.")} />
          {s.picks && <Note tone="tip">{t("When mimir is not sure, it says so. Then a person can decide.")}</Note>}
        </div>
        {shown === "here" && (
          <Pane title={s.writes ? t("Chat with it") : t("Ask it something")} intro={t("Fill in what you know, and see the answer and why.")}
            end={<ButtonLink to="/try" search={{ model: m.id }} leftSection={<IconPlayerPlay size={18} />}>{s.writes ? t("Chat with it") : t("Try it")}</ButtonLink>}>
            {s.columns.length > 0 && <Says>{t("It asks for: {list}.", { list: s.columns.slice(0, 8).map((c) => c.name).join(", ") + (s.columns.length > 8 ? t(" and {n} more", { n: s.columns.length - 8 }) : "") })}</Says>}
          </Pane>
        )}
        {shown === "list" && (
          <Pane title={t("Send a whole table")} intro={t("Give a list and get it back with an answer on every row. It can also do it on its own, every night.")}
            end={<ButtonLink to="/scoring" search={{ model: m.id }} leftSection={<IconListCheck size={18} />}>{t("Score a list")}</ButtonLink>} />
        )}
        {shown === "app" && <Pane title={t("Use it from your app")}><ApiUse m={m} s={s} /></Pane>}
      </Side>
      <Fold title={t("More ways to use it")} names={t("On a worker, on phones, on its own machine, try a new version first")}>
        <Lines>
          {!s.plain && <GoLine title={t("Where it runs")} text={t("On this server, on a worker, on people's devices, or as one file of its own.")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "runs" } })} />}
          <GoLine title={t("Try a new version on a few questions first")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "versions" } })} />
          {canWrite && !s.plain && <PlanVisits m={m} s={s} />}
          <GoLine title={t("Connect your apps")} text={t("Keys, examples and messages back.")} to={linkOptions({ to: "/apps" })} />
        </Lines>
      </Fold>
    </StepPage>
  );
}

// Step 8: is it still right, do the questions still look the same, and is
// it still asked. Everything that keeps it good is under it.
function Monitor({ m, s, canWrite }: { m: Model; s: Shape; canWrite: boolean }) {
  const { data: quality } = useQuery(modelQuality(m.id));
  const look = !!(quality?.dropped || quality?.dataChanged);
  return (
    <StepPage step="monitor" goTo={stepLinks(m)} about={<><Link to="/models/$id" params={{ id: m.id }}>{m.name}</Link> · {t("added {when}", { when: ago(m.createTime) })}</>}
      title={s.plain ? t("How it is used") : monitorTitle(quality)} intro={t("The world changes, and your model does not. So mimir keeps checking.")}
      back={{ to: linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: "serve" } }) }}
      next={{ label: t("Back to the model"), to: linkOptions({ to: "/models/$id", params: { id: m.id } }) }}
      hint={look ? t("Teach it again with newer rows. The old model keeps working meanwhile.") : undefined}>
      {look && canWrite && m.jobId !== "" && !s.plain && <Pane title={t("Teach it again")} intro={t("Newer rows go in, and the model you have keeps answering until the new one is ready.")} end={<TeachAgain model={m} />} />}
      <ModelListsBehind modelId={m.id} />
      {!s.plain && <InUse model={m} number={s.number} canWrite={canWrite} />}
      <Pane title={t("Is anybody using it?")} intro={t("{n} answers this week.", { n: Number(quality?.weekAnswers ?? 0n).toLocaleString() })}>
        <DayBars quality={quality} days={14} />
      </Pane>
      {!s.plain && <WhereItLearns model={m} number={s.number} canWrite={canWrite} />}
      {!s.plain && <WhereItReads model={m} canWrite={canWrite} />}
      <Fold title={t("Keep it good")} names={t("Check unsure answers, learn by itself, older versions")}>
        <Lines>
          {s.picks && <GoLine title={t("Check answers")} text={t("When it is less sure, a person says what is right.")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "review" } })} />}
          {canWrite && !s.plain && <GoLine title={t("When it learns again")} text={t("Reminders, a newer file, and teaching again when it gets worse.")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "settings" } })} />}
          <GoLine title={t("Older versions")} text={t("Put an older one back.")} to={linkOptions({ to: "/models/$id", params: { id: m.id }, search: { tab: "versions" } })} />
          <GoLine title={t("Learns by itself")} to={linkOptions({ to: "/training", search: { part: "auto" } })} />
        </Lines>
      </Fold>
    </StepPage>
  );
}
