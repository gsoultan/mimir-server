import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Card, Group, Menu, Modal, SimpleGrid, Stack, Tabs, Text, Textarea, TextInput } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconDots, IconFileDescription, IconListCheck, IconPlayerPlay, IconRoute, IconSparkles, IconTemplate, IconTrash } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { ModelService } from "../../../api/gen/mimir/v1/model_pb";
import { allModelQueries, getJob, getModel, listArchitectures, listVisitForecasts, modelQuality, modelReviews, whoAmI } from "../../../api/queries";
import { forecastModels } from "../../../lib/forecasts";
import { ButtonLink } from "../../../components/links";
import { CodeBlock } from "../../../components/CodeBlock";
import { Page } from "../../../components/Page";
import { SaveAsTemplate } from "../../../components/SaveAsTemplate";
import { CutoffCard, yesNo } from "../../../components/Cutoff";
import { hasCases, KnownAnswersCard, TestQuestionsCard } from "../../../components/Cases";
import { LanguageDefaults } from "../../../components/LanguageDefaults";
import { OnDevice } from "../../../components/OnDevice";
import { RunOnItsOwn } from "../../../components/RunOnItsOwn";
import { RunsOn } from "../../../components/Placement";
import { InUse } from "../../../components/InUse";
import { Versions } from "../../../components/Versions";
import { TeachAgain, WhereItReads } from "../../../components/TeachAgain";
import { RenewalPill, RenewalSettings, WhereItLearns } from "../../../components/NewerFile";
import { ago, bytes } from "../../../lib/format";
import { isVisitModel, scores } from "../../../lib/scoring";
import { explains } from "../../../lib/explain";
import { ColumnsThatMatter } from "../../../components/Why";
import { FairAcrossGroups } from "../../../components/Fairness";
import { ReviewQueue } from "../../../components/Review";
import { StatTile, StatusPill } from "../../../components/ui";
import { HowItLearns } from "../../../components/HowItLearns";
import { RunReport } from "../../../components/RunReport";
import { GradePill } from "../../../components/TestScores";
import { gradeWord as gradeWordOf, overall } from "../../../lib/grade";
import { UsedBy } from "../../../components/UsedBy";
import { useUsedBy } from "../../../lib/usedby";
import { t } from "../../../i18n";

const tabs = ["overview", "scores", "review", "use", "versions", "runs", "settings"] as const;
type Tab = (typeof tabs)[number];

export const Route = createFileRoute("/_app/models/$id")({
  validateSearch: z.object({ tab: z.enum(tabs).optional() }),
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
  const { queryClient } = Route.useRouteContext();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery(getModel(id));
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  const usedBy = useUsedBy();
  const m = data.model!;
  const arch = archs.architectures.find((a) => a.name === m.architecture);
  const [name, setName] = useState(m.name);
  const [description, setDescription] = useState(m.description);
  const [confirming, confirm] = useDisclosure();
  const [savingTemplate, savingTemplateOn] = useDisclosure();

  const refresh = () => queryClient.invalidateQueries({ queryKey: allModelQueries });
  const update = useMutation(ModelService.method.updateModel, {
    onSuccess: async () => { await refresh(); notifications.show({ color: "teal", message: t("Saved.") }); },
  });
  const remove = useMutation(ModelService.method.deleteModel, {
    onSuccess: async () => {
      await navigate({ to: "/models" });
      queryClient.removeQueries({ queryKey: getModel(id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: m.name }) });
    },
  });

  const shape = m.inputShape.length > 0 ? m.inputShape : arch?.inputShape ?? [];
  const input = shape.reduce((a, b) => a * b, 1n);
  const number = arch?.output === "number";
  const wantsPhoto = (arch?.input === "image" && shape.length === 0) || arch?.input === "photo_table" || arch?.input === "scene";
  const wantsSound = arch?.input === "sound";
  const columns = arch?.input === "image" || arch?.input === "scene" || wantsSound ? [] : m.columns.length > 0 ? m.columns.filter((c) => c.kind !== "photo" && c.kind !== "id") : m.features.map((name) => ({ name, kind: "number" }));
  const named = columns.length > 0 || wantsPhoto || wantsSound;
  const sample = (c: { kind: string; values?: string[] }) => c.kind === "number" ? "1.5" : c.kind === "yesno" ? "yes" : c.kind === "category" || c.kind === "key" ? c.values?.[0] ?? "a" : c.kind === "date" ? "2026-01-31" : c.kind === "id" ? "1042" : t("some words");
  const fields = JSON.stringify(Object.fromEntries(columns.map((c) => [c.name, sample(c)])));
  const body = (id: string) => named
    ? `{"${id}": "${m.id}"${columns.length > 0 ? `, "fields": ${fields}` : ""}${wantsPhoto ? t(", \"photo\": \"<the photo, base64>\"") : ""}${wantsSound ? t(", \"sound\": \"<the WAV file, base64>\"") : ""}}`
    : `{"${id}": "${m.id}", "input": {"values": [ /* ${input} numbers */ ]}}`;
  const writes = arch?.output === "text";
  // Speech and photo search models answer through their own calls, and
  // have no answers to count or devices to run on.
  const media = arch?.output === "transcript" ? "Transcribe" : arch?.output === "matches" ? "MatchPhotos" : undefined;
  // Document search models and re-rankers answer through the
  // OpenAI-style /v1/embeddings and /v1/rerank.
  const searchApi = arch?.output === "embeddings" ? "embeddings" : arch?.output === "relevance" ? "rerank" : undefined;
  const plain = writes || !!media || !!searchApi;
  // A model taught from a table can become a template for the team.
  const templatable = !plain && m.jobId !== "" && columns.length > 0 && !wantsPhoto && !wantsSound;
  const method = media ? `MediaService/${media}` : `PredictService/${writes ? "Generate" : "Predict"}`;
  const request = (id: string) => writes
    ? `{"${id}": "${m.id}", "prompt": "Once upon a time", "${id === "modelId" ? "maxTokens" : "max_tokens"}": 128}`
    : media === "Transcribe"
    ? `{"${id}": "${m.id}", "recording": "${t("<the WAV file, base64>")}", "language": ""}`
    : media
    ? `{"${id}": "${m.id}", "photos": ["${t("<a JPG or PNG, base64>")}"], "texts": ["a dog", "a cat"]}`
    : body(id);
  const curl = searchApi
    ? `curl ${location.origin}/v1/${searchApi} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${searchApi === "embeddings" ? `{"model": "${m.id}", "input": ["How long does delivery take?"]}` : `{"model": "${m.id}", "query": "How long does delivery take?", "documents": ["Orders arrive in 3 to 5 days.", "We are closed on holidays."]}`}'`
    : `curl ${location.origin}/mimir.v1.${method} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${request("modelId")}'`;
  const grpc = `grpcurl -plaintext -H 'Authorization: Bearer mimir_...' \\
  -d '${request("model_id")}' \\
  ${location.host} mimir.v1.${method}`;
  const answer = arch?.output === "outline" ? t("You get back an outline: for each pixel of the photo stretched to width by height, row by row, 0 for nothing or the place of its label among {n1}, counting from 1, and how much of the photo each covers.", { n1: m.labels.join(", ") }) : arch?.output === "details" ? t("You get back details: for each of {n1}, the text as the message writes it (empty when it doesn't hold it), where it starts and ends in characters, and how sure the model is.", { n1: m.labels.join(", ") }) : arch?.output === "boxes" ? t("You get back boxes: each thing found, its score, and where it is as shares of the photo (left, top, width, height).") : number ? t("You get back a number in value.") : arch?.output === "numbers" ? t("You get back a number for each of {n1}, in that order, in output; value is the first.", { n1: m.labels.join(", ") }) : t("You get back the likeliest of: {n1}.", { n1: m.labels.join(", ") });

  const { data: quality } = useQuery(modelQuality(m.id));
  // The run that taught it holds its test scores and, for "Best of
  // several", what it tried.
  const { data: job } = useQuery({ ...getJob(m.jobId), enabled: m.jobId !== "" });
  const report = job?.job?.report;
  const grade = report ? overall(report) : undefined;
  const { data: forecasts } = useQuery(listVisitForecasts);
  const tab = search.tab ?? "overview";
  const setTab = (t: string | null) => void navigate({ to: "/models/$id", params: { id }, search: { tab: (t ?? "overview") as Tab }, replace: true });
  const checked = Number(quality?.weekFeedback ?? 0n);
  // A model that picks a label says how sure it is, so its unsure answers
  // can wait for people to check them.
  const picks = !plain && (arch?.output === "" || arch?.output === "class" || arch?.output === "ranked");
  const canAnswer = me.permissions.includes("models.predict");
  const { data: reviews } = useQuery({ ...modelReviews(m.id), enabled: picks && canAnswer && m.reviewBelow > 0 });
  const waiting = Number(reviews?.waiting ?? 0n);

  return (
    <Page
      title={m.name}
      crumbs={[{ label: t("Models"), to: "/models" }, { label: m.name }]}
      badge={<Group gap={6} wrap="wrap">{quality?.dropped || quality?.dataChanged ? <StatusPill tone="warn">{t("Needs a look")}</StatusPill> : <StatusPill tone="ok">{t("Ready")}</StatusPill>}{!plain && <RenewalPill modelId={m.id} />}</Group>}
      intro={t("{n1}{n2} · {sizeBytes} · added {createTime}{n5}", { n1: arch?.title ?? m.architecture, n2: m.baseModelName ? t(", fine-tuned from {name}", { name: m.baseModelName }) : "", sizeBytes: bytes(m.sizeBytes), createTime: ago(m.createTime), n5: m.updateTime && m.createTime && m.updateTime.seconds - m.createTime.seconds > 60n ? t(" · last learned {updateTime}", { updateTime: ago(m.updateTime) }) : "" })}
      actions={
        <Group gap="xs">
          {!plain && <ButtonLink variant="default" to="/models/$id/report" params={{ id: m.id }} leftSection={<IconFileDescription size={18} />}>{t("Model report")}</ButtonLink>}
          {canWrite && scores(arch) && <ButtonLink variant="default" to="/scoring" search={{ model: m.id }} leftSection={<IconListCheck size={18} />}>{t("Score a list")}</ButtonLink>}
          {canWrite && forecasts && !forecastModels(forecasts.forecasts).has(m.id) && isVisitModel(m, arch) && <ButtonLink variant="default" to="/visits/new" search={{ model: m.id }} leftSection={<IconRoute size={18} />}>{t("Plan visits")}</ButtonLink>}
          {canWrite && !plain && m.jobId !== "" && <TeachAgain model={m} />}
          <ButtonLink to="/try" search={{ model: m.id }} leftSection={<IconPlayerPlay size={18} />}>{writes ? t("Chat with it") : t("Try it")}</ButtonLink>
          {canWrite && templatable && (
            <Menu position="bottom-end" radius="md" shadow="md">
              <Menu.Target><ActionIcon variant="default" size={36} radius="md" aria-label={t("More")}><IconDots size={18} /></ActionIcon></Menu.Target>
              <Menu.Dropdown>
                <Menu.Item leftSection={<IconTemplate size={16} />} onClick={savingTemplateOn.open}>{t("Save as a template")}</Menu.Item>
              </Menu.Dropdown>
            </Menu>
          )}
        </Group>
      }
    >
      <Tabs value={tab} onChange={setTab} keepMounted={false}>
        <Tabs.List mb="lg">
          <Tabs.Tab value="overview">{t("Overview")}</Tabs.Tab>
          {report && <Tabs.Tab value="scores" rightSection={grade ? <GradePill grade={grade.grade} /> : undefined}>{report.kind === "groups" ? t("How the groups came out") : t("Test scores")}</Tabs.Tab>}
          {picks && <Tabs.Tab value="review" rightSection={waiting > 0 ? <Badge size="sm" variant="light" circle={waiting < 10}>{waiting > 99 ? "99+" : waiting}</Badge> : undefined}>{t("Check answers")}</Tabs.Tab>}
          <Tabs.Tab value="use">{t("Use from your app")}</Tabs.Tab>
          <Tabs.Tab value="versions">{t("Versions")}</Tabs.Tab>
          {!plain && <Tabs.Tab value="runs">{t("Where it runs")}</Tabs.Tab>}
          <Tabs.Tab value="settings">{canWrite ? t("Settings") : t("About")}</Tabs.Tab>
        </Tabs.List>

        {report && (
          <Tabs.Panel value="scores">
            <Stack gap="md">
              <Text size="sm" c="dimmed">{report.kind !== "groups" && report.kind !== "map" && <>{t("How it did on examples it never learned from, kept aside before teaching.")}{" "}</>}{m.jobId && <Link to="/training/$id" params={{ id: m.jobId }}>{t("See how it learned")}</Link>}</Text>
              <RunReport report={report} input={arch?.input} />
            </Stack>
          </Tabs.Panel>
        )}

        <Tabs.Panel value="overview">
          <Stack gap="lg">
            {!plain && (
              <SimpleGrid cols={{ base: 2, md: 4 }}>
                <StatTile value={Number(quality?.weekAnswers ?? 0n).toLocaleString()} label={t("answers this week")} />
                <StatTile value={checked > 0 ? `${Math.round((quality?.weekAccuracy ?? 0) * 100)} of 100` : "–"} label={number ? t("close this week") : t("right this week")} hint={checked > 0 ? liveGap(quality?.weekAccuracy ?? 0, m.accuracy, checked) : t("unknown: no app sends answers back")} />
                <StatTile value={m.accuracy > 0 ? `${Math.round(m.accuracy * 100)} of 100` : "–"} label={t("when taught")} hint={report ? <Link to="/models/$id" params={{ id: m.id }} search={{ tab: "scores" }}>{grade ? t("{word}: see the test scores", { word: gradeWordOf(grade.grade) }) : t("See the test scores")}</Link> : m.jobId ? <Link to="/training/$id" params={{ id: m.jobId }}>{t("See how it learned")}</Link> : undefined} />
                <StatTile value={bytes(m.sizeBytes)} label={t("model size")} hint={arch?.title} />
              </SimpleGrid>
            )}
            <SimpleGrid cols={{ base: 1, md: explains(m, arch) ? 2 : 1 }}>
              {!plain && <InUse model={m} number={number} canWrite={canWrite} />}
              {explains(m, arch) && <ColumnsThatMatter model={m} />}
            </SimpleGrid>
            {arch && arch.output !== "transcript" && arch.output !== "matches" && <HowItLearns arch={arch} report={report} />}
            {explains(m, arch) && m.jobId !== "" && <FairAcrossGroups model={m} />}
            {!plain && <WhereItLearns model={m} number={number} canWrite={canWrite} />}
            {!plain && <WhereItReads model={m} canWrite={canWrite} />}
            <UsedBy uses={usedBy.get(m.id) ?? []} />
            {media && (
              <Card withBorder padding="lg">
                <Text fw={700} mb={4}>{media === "Transcribe" ? "Turns speech into text" : "Finds photos by what is in them"}</Text>
                <Text size="sm" c="dimmed">
                  {media === "Transcribe"
                    ? "Give it a recording and it writes down what is said, in the language spoken or translated into English. It works out the language itself if you don't say."
                    : "Give it photos and a few words, and it says which photos fit the words best. Use it to search photos by a description, or to sort photos into labels you choose, without teaching it first."}
                </Text>
              </Card>
            )}
            {writes && m.language && <LanguageDefaults model={m} canWrite={canWrite} />}
            {writes && (
              <Card withBorder padding="lg">
                <Text fw={700} mb={4}>{m.baseModelId ? t("A fine-tune") : t("Teach it your writing")}</Text>
                <Text size="sm" c="dimmed" mb="sm">
                  {m.baseModelId
                    ? <>{t("It runs on")}{" "}<Link to="/models/$id" params={{ id: m.baseModelId }}>{m.baseModelName || t("its base model")}</Link>{" "}{t("with small adapters it learned from your examples; this file holds only the adapters. Fine-tune it again to keep teaching it.")}</>
                    : t("Fine-tune it on your documents or on example chats, so it knows what you know and answers your way. It learns small adapters next to the model, which stays as it is.")}
                </Text>
                <Text size="sm" c="dimmed" mb="sm">{t("It also makes embeddings for search: POST /v1/embeddings with its API name as model.")}</Text>
                {canWrite && <ButtonLink variant="default" to="/models/finetune" search={{ model: m.id }} leftSection={<IconSparkles size={16} />}>{t("Fine-tune it")}</ButtonLink>}
              </Card>
            )}
          </Stack>
        </Tabs.Panel>

        {picks && (
          <Tabs.Panel value="review">
            <ReviewQueue model={m} canWrite={canWrite} canAnswer={canAnswer} />
          </Tabs.Panel>
        )}

        <Tabs.Panel value="use">
          <Card withBorder padding="lg">
            <Text fw={700} mb={4}>{t("Use it from your app")}</Text>
            <Text size="sm" c="dimmed" mb="sm">
              {writes
                ? t("Send the start of a text as prompt; get back how the model carries on, in text.")
                : searchApi === "embeddings"
                ? t("Send texts as input; get back a list of numbers for each, whose products with another's say how alike they are, as OpenAI's embeddings API does. Collections use it to find passages when you choose it as the model that reads the documents.")
                : searchApi
                ? t("Send a question and passages; get back each passage's chance of answering the question, from 0 to 1, best first. Collections use it when you choose it as their re-ranker.")
                : media === "Transcribe"
                ? t("Send a WAV recording of up to 2 hours, and the code of the language spoken if you know it (such as en or de; leave it empty to have it found). Set translate to get English instead. You get back the text, and each 30-second part with its start and end in seconds.")
                : media
                ? t("Send up to 64 photos (JPG, PNG or GIF) and up to 64 short texts in English. For each photo you get back how well it fits each text, as similarity (from -1 to 1; higher is a better fit) and as chance (the texts share each photo, adding up to 1).")
                : named
                ? t("Send {n1}. {answer}", { n1: [columns.length > 0 && t("each column by name in fields"), wantsPhoto && t("the photo as a JPG, PNG or GIF")].filter(Boolean).join(t(", and ")), answer })
                : arch?.custom
                ? t("Send the {n1} its code reads; get back {n2}.", { n1: input.toString() === "1" ? t("number") : t("{n} numbers", { n: input.toString() }), n2: number ? t("a number in value") : arch.output === "ranked" ? t("the top {items}, best first, in guesses", { items: arch.items }) : t("the likeliest answers") })
                : t("Send {n1} numbers between 0 and 1; get back the likeliest answers.", { n1: input.toString() })}{" "}{t("Your app needs a key:")}{" "}<Link to="/apps">{t("make one under Connect your apps")}</Link>.
            </Text>
            {searchApi ? <CodeBlock code={curl} /> : (
              <Tabs defaultValue="http">
                <Tabs.List>
                  <Tabs.Tab value="http">{t("HTTP")}</Tabs.Tab>
                  <Tabs.Tab value="grpc">{t("gRPC")}</Tabs.Tab>
                </Tabs.List>
                <Tabs.Panel value="http" pt="sm"><CodeBlock code={curl} /></Tabs.Panel>
                <Tabs.Panel value="grpc" pt="sm"><CodeBlock code={grpc} /></Tabs.Panel>
              </Tabs>
            )}
          </Card>
        </Tabs.Panel>

        <Tabs.Panel value="versions">
          <Stack gap="lg">
            <Versions model={m} number={number} canWrite={canWrite} trialable={!plain && arch?.output !== "boxes"} />
            {hasCases(m, arch) && <TestQuestionsCard model={m} arch={arch} canWrite={canWrite} />}
          </Stack>
        </Tabs.Panel>

        {!plain && (
          <Tabs.Panel value="runs">
            <SimpleGrid cols={{ base: 1, md: 2 }}>
              <RunsOn model={m} canWrite={canWrite} />
              <OnDevice model={m} arch={arch} canWrite={canWrite} />
              {canWrite && <RunOnItsOwn model={m} arch={arch} />}
            </SimpleGrid>
          </Tabs.Panel>
        )}

        <Tabs.Panel value="settings">
          <Stack gap="lg" maw={640}>
            <Card withBorder padding="lg">
              <Stack>
                <TextInput label={t("Name")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} readOnly={!canWrite} />
                <Textarea label={t("Description")} description={t("Shown on the model list and in search.")} maxLength={500} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} readOnly={!canWrite} />
                {update.error && <Alert color="red" icon={<IconAlertCircle />}>{message(update.error)}</Alert>}
                {canWrite && <Group justify="flex-end">
                  <Button
                    loading={update.isPending}
                    disabled={!name.trim() || (name === m.name && description === m.description)}
                    onClick={() => update.mutate({ id, name, description })}
                  >{t("Save")}</Button>
                </Group>}
              </Stack>
            </Card>
            {!plain && <RenewalSettings model={m} canWrite={canWrite} />}
            {yesNo(m, arch) && <CutoffCard model={m} canWrite={canWrite} />}
            {hasCases(m, arch) && <KnownAnswersCard model={m} arch={arch} canWrite={canWrite} />}
            {canWrite && (
              <Card withBorder padding="lg" style={{ borderColor: "var(--mantine-color-red-light-hover)" }}>
                <Group justify="space-between" wrap="wrap" gap="sm">
                  <div className="min-w-0 flex-1">
                    <Text fw={650}>{t("Delete this model")}</Text>
                    <Text size="sm" c="dimmed">{t("Apps using it stop getting answers. This can't be undone.")}</Text>
                  </div>
                  <Button variant="default" color="red" c="red" leftSection={<IconTrash size={16} />} onClick={confirm.open}>{t("Delete model")}</Button>
                </Group>
              </Card>
            )}
          </Stack>
        </Tabs.Panel>
      </Tabs>

      <Modal opened={confirming} onClose={confirm.close} title={t("Delete {name}?", { name: m.name })} centered>
        <Text mb="lg">{t("Apps using this model will stop getting answers. This can't be undone.")}</Text>
        {remove.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={confirm.close}>{t("Keep it")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => remove.mutate({ id })}>{t("Delete")}</Button>
        </Group>
      </Modal>
      {savingTemplate && <SaveAsTemplate modelId={m.id} modelName={m.name} onClose={savingTemplateOn.close} />}
    </Page>
  );
}

// CodeBlock is a request to copy, with a copy button in its corner.

// liveGap compares how often a model was right this week, over checked
// answers sent back, with its score when taught: the gap that says it
// does worse in use than it learned to. Under 20 checked answers are too
// few to compare.
function liveGap(week: number, taught: number, checked: number) {
  const n = checked.toLocaleString();
  if (taught <= 0) return t("of {n1} checked", { n1: n });
  if (checked < 20) return t("of {n1} checked, too few to compare with when taught", { n1: n });
  const gap = Math.round((week - taught) * 100);
  if (gap <= -3) return t("{pts} points below when taught, of {n1} checked", { pts: -gap, n1: n });
  if (gap >= 3) return t("{pts} points above when taught, of {n1} checked", { pts: gap, n1: n });
  return t("about the same as when taught, of {n1} checked", { n1: n });
}
