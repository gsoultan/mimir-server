import { Code, ConnectError } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import { Anchor, NativeSelect } from "@mantine/core";
import { IconCode, IconFileText, IconListCheck, IconMessageCircle, IconPhoto, IconRoute, IconTable } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { z } from "zod";

import { ModelService, PredictService, type Architecture, type Model } from "../../api/gen/mimir/v1/model_pb";
import { getModel, listArchitectures, listModels, listVisitForecasts, whoAmI } from "../../api/queries";
import { forecastModels } from "../../lib/forecasts";
import { Ask, askIntro, type Answer, type Question } from "../../components/Ask";
import { Chat } from "../../components/Chat";
import { Facts, GoCard, Grid, Entry, Lines, More, Note, Page, Pane, Pills, Side, Switcher } from "../../components/kit";
import { Listen } from "../../components/Listen";
import { ButtonLink } from "../../components/links";
import { PhotoSearch } from "../../components/PhotoSearch";
import { Writer } from "../../components/Writer";
import * as device from "../../lib/device";
import { explains } from "../../lib/explain";
import { ago, bytes } from "../../lib/format";
import { isVisitModel } from "../../lib/scoring";
import { t } from "../../i18n";

export const Route = createFileRoute("/_app/try")({
  validateSearch: z.object({ model: z.string().optional(), mode: z.enum(["write"]).optional(), where: z.enum(["device"]).optional(), kind: z.enum(["tables", "photos", "words"]).optional() }),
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

type Kind = "tables" | "photos" | "words";
// kindOf says which tab a model is under: what it reads.
function kindOf(arch?: Architecture): Kind {
  if (!arch) return "tables";
  if (arch.input === "image" || arch.input === "photo_table" || arch.input === "scene" || arch.output === "matches") return "photos";
  if (arch.output === "text" || arch.output === "transcript" || arch.output === "embeddings" || arch.output === "relevance" || arch.output === "details" || arch.input === "sound" || arch.input === "text") return "words";
  return "tables";
}
const kindIcon = { tables: <IconTable />, photos: <IconPhoto />, words: <IconMessageCircle /> };

function Try() {
  const { model: selected } = Route.useSearch();
  const { data } = useSuspenseQuery(listModels);
  const model = picked(data.models, selected);
  if (!model) {
    return (
      <Page title={t("Try a model")} intro={t("Ask a model a question here and see its answer, before your apps rely on it.")}>
        <Pane title={t("There is no model yet")} end={<ButtonLink to="/models/build">{t("Build a model")}</ButtonLink>}>
          <p className="k-says">{t("Build or upload a model first, then come back to try it.")}</p>
        </Pane>
      </Page>
    );
  }
  return <TryModel id={model.id} models={data.models} />;
}

// How many models the list shows before "Show all".
const shownAtFirst = 8;

// TryModel asks one model. The list doesn't say what a model reads, so the
// model comes from its own query.
function TryModel({ id, models }: { id: string; models: Model[] }) {
  const { mode: writeMode, where, kind: kindAsked } = Route.useSearch();
  const mode = writeMode ?? "chat";
  const { data: me } = useSuspenseQuery(whoAmI);
  const navigate = Route.useNavigate();
  const { data } = useSuspenseQuery(getModel(id));
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: forecasts } = useQuery(listVisitForecasts);
  const predict = useMutation(PredictService.method.predict);
  const getExample = useMutation(ModelService.method.getModelExample);
  const [all, setAll] = useState(false);

  const model = data.model!;
  const archOf = (m: Model) => archs.architectures.find((a) => a.name === m.architecture);
  const arch = archOf(model);
  const writes = me.permissions.includes("models.write");

  // The list on the left: the models of one kind, the open one first in its tab.
  const kinds = (["tables", "photos", "words"] as const).filter((k) => models.some((m) => kindOf(archOf(m)) === k));
  const kind = kindAsked && kinds.includes(kindAsked) ? kindAsked : kindOf(arch);
  const ofKind = models.filter((m) => kindOf(archOf(m)) === kind);
  const shown = all ? ofKind : ofKind.slice(0, shownAtFirst);
  const kindName = { tables: t("Tables"), photos: t("Photos"), words: t("Words") };

  // A model someone let run on devices can answer here, in the browser.
  const canDevice = device.supported && model.onDevice && !!arch && !["text", "transcript", "matches", "embeddings", "relevance"].includes(arch.output);
  const onDevice = canDevice && where === "device";

  const list = (
    <Pane title={t("Your models")} grow={1} end={canDevice && (
      <NativeSelect className="w-full" label={t("Where should it answer?")} value={onDevice ? "device" : "server"}
        data={[{ value: "server", label: t("On the server, so it is counted") }, { value: "device", label: t("On this device, also without internet") }]}
        onChange={(e) => void navigate({ search: { model: model.id, where: e.currentTarget.value === "device" ? "device" : undefined } })} />
    )}>
      {kinds.length > 1 && <Pills label={t("Kind of model")} value={kind} onChange={(k) => { setAll(false); void navigate({ search: { model: model.id, where, kind: k } }); }} data={kinds.map((k) => ({ value: k, label: kindName[k] }))} />}
      <Lines label={t("Models to ask")}>
        {shown.map((m) => (
          <Entry key={m.id} on={m.id === model.id} icon={kindIcon[kindOf(archOf(m))]} title={m.name} text={m.description || archOf(m)?.title || m.architecture}
            onPick={() => void navigate({ search: { model: m.id, kind } })} />
        ))}
      </Lines>
      {!all && ofKind.length > shownAtFirst && <More onClick={() => setAll(true)}>{t("Show all {n}", { n: ofKind.length })}</More>}
      {!ofKind.some((m) => m.id === model.id) && <Note>{t("The model you are asking, {name}, is under another tab.", { name: model.name })}</Note>}
      <Facts items={[
        model.accuracy > 0 && [t("How good"), t("{n} of 100", { n: Math.round(model.accuracy * 100) })],
        [t("Taught"), ago(model.updateTime ?? model.createTime)],
      ]} min={120} />
      {onDevice && <DeviceNote model={model} />}
    </Pane>
  );

  const about = <ButtonLink variant="default" to="/models/$id" params={{ id: model.id }}>{t("About it")}</ButtonLink>;
  let body: ReactNode, intro: ReactNode;
  if (arch?.output === "text") {
    intro = mode === "chat" ? t("Chat with a language model, the way your apps will.") : t("Start a text and see how the model carries on.");
    const modes = <Switcher label={t("How to ask it")} data={[{ value: "chat", label: t("Chat") }, { value: "write", label: t("Carry on a text") }]} value={mode} onChange={(v) => void navigate({ search: { model: model.id, mode: v === "write" ? "write" : undefined, kind } })} />;
    body = mode === "chat"
      ? <Chat key={model.id} model={model} canWrite={writes} header={modes} />
      : <>{modes}<Writer key={model.id} modelId={model.id} /></>;
  } else if (arch?.output === "transcript" || arch?.output === "matches") {
    const speech = arch.output === "transcript";
    intro = speech ? t("Turn speech into text, the way your apps will.") : t("Find photos by describing them, or sort photos into labels.");
    body = speech ? <Listen key={model.id} modelId={model.id} /> : <PhotoSearch key={model.id} modelId={model.id} />;
  } else if (arch?.output === "embeddings" || arch?.output === "relevance") {
    intro = t("Document search models and re-rankers work inside a collection of documents.");
    body = (
      <>
        <p className="k-says">{arch.output === "embeddings"
          ? t("Choose it as the model that reads the documents when you make a collection, then ask the collection a question to see which passages it finds.")
          : t("Choose it as the re-ranker when you make a collection, or in a collection's settings, then ask the collection a question to see which passages it keeps.")}</p>
        <div className="k-end"><ButtonLink to="/documents">{t("Go to your documents")}</ButtonLink></div>
      </>
    );
  } else {
    intro = askIntro(arch);
    const ask = async (q: Question): Promise<Answer> => {
      if (onDevice) {
        await ensureSaved(model, arch!);
        return device.answer({ id: model.id, fields: q.fields, photo: q.photo, sound: q.sound, input: q.input?.values, topK: q.topK });
      }
      const r = await predict.mutateAsync({ modelId: model.id, ...q, photo: q.photo ?? new Uint8Array(), sound: q.sound ?? new Uint8Array() });
      return { number: r.number, value: r.value, guesses: r.guesses, values: arch?.target === "action" || arch?.output === "numbers" ? r.output?.values : undefined, boxes: r.boxes, details: r.details, outline: r.outline ? { width: r.outline.width, height: r.outline.height, classes: r.outline.classes, shares: r.outline.shares } : undefined, ms: Number(r.durationMicros) / 1000 };
    };
    body = (
      <Ask key={`${model.id}-${onDevice}`} model={model} arch={arch} answer={ask} where={onDevice ? t("on this device") : undefined} explainable={!onDevice && explains(model, arch)}
        sample={!onDevice && writes ? async () => { const r = await getExample.mutateAsync({ modelId: model.id }); return { fields: r.fields, answer: r.answer }; } : undefined} />
    );
  }

  // Plan visits, for a model that can plan them and has no plan yet.
  const plans = !!forecasts && !forecastModels(forecasts.forecasts).has(model.id) && isVisitModel(model, arch);
  const table = kindOf(arch) === "tables";
  return (
    <Page title={t("Try a model")} intro={t("Pick a model and ask it something. Nothing here changes your data.")}
      actions={writes && table && <ButtonLink variant="default" leftSection={<IconListCheck size={18} />} to="/scoring" search={{ model: model.id }}>{t("Ask about a whole list")}</ButtonLink>}>
      <Side min={300}>
        {list}
        <Pane title={model.name} intro={intro} grow={2} actions={about} label={t("Ask {name}", { name: model.name })}>
          {body}
        </Pane>
      </Side>
      <Grid min={220}>
        {writes && table && <GoCard icon={<IconListCheck />} title={t("Ask about a whole list")} text={t("One answer for each row of a file.")} to={{ to: "/scoring", search: { model: model.id } }} />}
        {writes && plans && <GoCard icon={<IconRoute />} title={t("Plan visits")} text={t("Who to visit, and in which order.")} to={{ to: "/visits/new", search: { model: model.id } }} />}
        <GoCard icon={<IconFileText />} title={t("Ask your documents")} text={t("Answers with the page they came from.")} to={{ to: "/documents" }} />
        <GoCard icon={<IconCode />} title={t("Ask it from your app")} text={t("Copy a ready question.")} to={{ to: "/apps", search: { model: model.id } }} />
      </Grid>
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
    <Note tone={current ? "good" : "info"}>
      {current
        ? <>{t("Saved on this device, so it answers here, even offline.")}{" "}<Anchor component={Link} to="/device" fw={650}>{t("Models on this device")}</Anchor></>
        : t("{n1}The first question downloads the model ({sizeBytes}) to this device. After that it answers here, even offline.", { n1: saved ? t("A newer version is on the server. ") : "", sizeBytes: bytes(model.sizeBytes) })}
    </Note>
  );
}
