import { Code, ConnectError } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Card, Group, SegmentedControl, Select, Stack, Text } from "@mantine/core";
import { IconDeviceLaptop, IconDownload, IconListCheck, IconRoute } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { z } from "zod";

import { ModelService, PredictService, type Architecture, type Model } from "../../api/gen/mimir/v1/model_pb";
import { getModel, listArchitectures, listModels, listVisitForecasts, whoAmI } from "../../api/queries";
import { forecastModels } from "../../lib/forecasts";
import { Ask, askIntro, type Answer, type Question } from "../../components/Ask";
import { Chat } from "../../components/Chat";
import { Listen } from "../../components/Listen";
import { ButtonLink } from "../../components/links";
import { Page } from "../../components/Page";
import { PhotoSearch } from "../../components/PhotoSearch";
import { Writer } from "../../components/Writer";
import * as device from "../../lib/device";
import { explains } from "../../lib/explain";
import { bytes } from "../../lib/format";
import { isVisitModel } from "../../lib/scoring";
import { t } from "../../i18n";

export const Route = createFileRoute("/_app/try")({
  validateSearch: z.object({ model: z.string().optional(), mode: z.enum(["write"]).optional(), where: z.enum(["device"]).optional() }),
  loaderDeps: ({ search }) => ({ model: search.model }),
  loader: async ({ context: { queryClient }, deps }) => {
    const open = async (models: Model[]) => {
      const model = picked(models, deps.model);
      if (model) await queryClient.ensureQueryData(getModel(model.id));
    };
    const [{ models }] = await Promise.all([
      queryClient.ensureQueryData(listModels),
      queryClient.ensureQueryData(listArchitectures),
    ]);
    try {
      await open(models);
    } catch (e) {
      if (ConnectError.from(e).code !== Code.NotFound) throw e;
      // Someone deleted it after the list was read.
      const now = await queryClient.fetchQuery({ ...listModels, staleTime: 0 });
      await open(now.models);
    }
  },
  component: Try,
});

// picked is the model the address names, or else the first of the list.
const picked = (models: Model[], id?: string) => models.find((m) => m.id === id) ?? models[0];

function Try() {
  const { model: selected } = Route.useSearch();
  const { data } = useSuspenseQuery(listModels);
  const model = picked(data.models, selected);
  if (!model) {
    return (
      <Page title={t("Try a model")} intro={t("Ask a model a question here and see its answer, before your apps rely on it.")}>
        <Card withBorder radius="lg" padding="xl">
          <Text mb="md">{t("Build or upload a model first, then come back to try it.")}</Text>
          <ButtonLink to="/models/build" className="self-start">{t("Build a model")}</ButtonLink>
        </Card>
      </Page>
    );
  }
  return <TryModel id={model.id} models={data.models} />;
}

// TryModel asks one model. The list doesn't say what a model reads, so the
// model comes from its own query.
function TryModel({ id, models }: { id: string; models: Model[] }) {
  const { mode: writeMode, where } = Route.useSearch();
  const mode = writeMode ?? "chat";
  const { data: me } = useSuspenseQuery(whoAmI);
  const navigate = Route.useNavigate();
  const { data } = useSuspenseQuery(getModel(id));
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: forecasts } = useQuery(listVisitForecasts);
  const predict = useMutation(PredictService.method.predict);
  const getExample = useMutation(ModelService.method.getModelExample);

  const model = data.model!;
  const arch = archs.architectures.find((a) => a.name === model.architecture);
  const pickModel = (
    <Select
      label={t("Model")}
      className="w-full max-w-sm"
      data={models.map((m) => ({ value: m.id, label: m.name }))}
      value={model.id}
      allowDeselect={false}
      onChange={(id) => void navigate({ search: { model: id ?? undefined, where } })}
    />
  );
  if (arch?.output === "text") {
    const modes = (
      <div className="flex flex-wrap items-end gap-3">
        <div className="w-full sm:w-80">{pickModel}</div>
        <SegmentedControl data={[{ value: "chat", label: t("Chat") }, { value: "write", label: t("Carry on a text") }]} value={mode} onChange={(v) => void navigate({ search: { model: model.id, mode: v === "write" ? "write" : undefined } })} />
      </div>
    );
    return (
      <Page title={t("Try a model")} intro={mode === "chat" ? t("Chat with a language model, the way your apps will.") : t("Start a text and see how the model carries on.")}>
        {mode === "chat"
          ? <Chat key={model.id} model={model} canWrite={me.permissions.includes("models.write")} header={modes} />
          : <>{modes}<Writer key={model.id} modelId={model.id} /></>}
      </Page>
    );
  }
  if (arch?.output === "transcript" || arch?.output === "matches") {
    const speech = arch.output === "transcript";
    return (
      <Page title={t("Try a model")} intro={speech ? t("Turn speech into text, the way your apps will.") : t("Find photos by describing them, or sort photos into labels.")}>
        <div className="w-full sm:w-80">{pickModel}</div>
        {speech ? <Listen key={model.id} modelId={model.id} /> : <PhotoSearch key={model.id} modelId={model.id} />}
      </Page>
    );
  }
  if (arch?.output === "embeddings" || arch?.output === "relevance") {
    return (
      <Page title={t("Try a model")} intro={t("Document search models and re-rankers work inside a collection of documents.")}>
        <div className="w-full sm:w-80">{pickModel}</div>
        <Card withBorder padding="xl">
          <Text mb="md">{arch.output === "embeddings"
            ? t("Choose it as the model that reads the documents when you make a collection, then ask the collection a question to see which passages it finds.")
            : t("Choose it as the re-ranker when you make a collection, or in a collection's settings, then ask the collection a question to see which passages it keeps.")}</Text>
          <ButtonLink to="/documents">{t("Go to your documents")}</ButtonLink>
        </Card>
      </Page>
    );
  }
  // A model someone let run on devices can answer here, in the browser.
  const canDevice = device.supported && model.onDevice && !!arch;
  const onDevice = canDevice && where === "device";
  const ask = async (q: Question): Promise<Answer> => {
    if (onDevice) {
      await ensureSaved(model, arch);
      return device.answer({ id: model.id, fields: q.fields, photo: q.photo, sound: q.sound, input: q.input?.values, topK: q.topK });
    }
    const r = await predict.mutateAsync({ modelId: model.id, ...q, photo: q.photo ?? new Uint8Array(), sound: q.sound ?? new Uint8Array() });
    return { number: r.number, value: r.value, guesses: r.guesses, values: arch?.target === "action" || arch?.output === "numbers" ? r.output?.values : undefined, boxes: r.boxes, details: r.details, outline: r.outline ? { width: r.outline.width, height: r.outline.height, classes: r.outline.classes, shares: r.outline.shares } : undefined, ms: Number(r.durationMicros) / 1000 };
  };
  return (
    <Page title={t("Try a model")} intro={askIntro(arch)}
      actions={me.permissions.includes("models.write") && <Group gap="xs">
        <ButtonLink variant="default" leftSection={<IconListCheck size={18} />} to="/scoring" search={{ model: model.id }}>{t("Score a whole list")}</ButtonLink>
        {forecasts && !forecastModels(forecasts.forecasts).has(model.id) && isVisitModel(model, arch) && <ButtonLink variant="default" leftSection={<IconRoute size={18} />} to="/visits/new" search={{ model: model.id }}>{t("Plan visits")}</ButtonLink>}
      </Group>}>
      <div className="flex flex-wrap items-end gap-3">
        <div className="w-full sm:w-80">{pickModel}</div>
        {canDevice && (
          <Stack gap={4}>
            <Text size="sm" fw={500}>{t("Where it runs")}</Text>
            <SegmentedControl
              data={[{ value: "server", label: t("On the server") }, { value: "device", label: t("On this device") }]}
              value={onDevice ? "device" : "server"}
              onChange={(v) => void navigate({ search: { model: model.id, where: v === "device" ? "device" : undefined } })}
            />
          </Stack>
        )}
      </div>
      {onDevice && <DeviceNote model={model} />}
      <Ask key={`${model.id}-${onDevice}`} model={model} arch={arch} answer={ask} where={onDevice ? t("on this device") : undefined} explainable={!onDevice && explains(model, arch)}
        sample={!onDevice && me.permissions.includes("models.write") ? async () => { const r = await getExample.mutateAsync({ modelId: model.id }); return { fields: r.fields, answer: r.answer }; } : undefined} />
    </Page>
  );
}

// ensureSaved saves model m on this device, or its newer version.
async function ensureSaved(m: Model, arch: Architecture) {
  const saved = await device.get(m.id);
  if (!saved || !device.current(saved.model, m)) await device.save(m, arch);
}

// DeviceNote says whether the model is saved here, and what saving costs.
function DeviceNote({ model }: { model: Model }) {
  const all = device.useSaved();
  if (!all) return null;
  const saved = all.find((s) => s.model.id === model.id);
  const current = !!saved && device.current(saved.model, model);
  return (
    <Alert color={current ? "teal" : "blue"} variant="light" icon={current ? <IconDeviceLaptop /> : <IconDownload />} className="max-w-2xl">
      {current
        ? <>{t("Saved on this device, so it answers here, even offline.")}{" "}<Anchor component={Link} to="/device" size="sm">{t("Models on this device")}</Anchor></>
        : t("{n1}The first question downloads the model ({sizeBytes}) to this device. After that it answers here, even offline.", { n1: saved ? t("A newer version is on the server. ") : "", sizeBytes: bytes(model.sizeBytes) })}
    </Alert>
  );
}
