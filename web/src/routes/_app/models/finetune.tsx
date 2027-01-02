import { useMutation } from "@connectrpc/connect-query";
import { Alert, Select, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconFileText, IconMessages, IconMicrophone, IconTable, IconTextScan2 } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { DatasetKind, DatasetService, TrainingService } from "../../../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, allTrainingQueries, listDatasets, listModels, profileDataset, whoAmI } from "../../../api/queries";
import { DataProfile, type FixTools } from "../../../components/DataProfile";
import { Fold, GoLine, Grid, Note, Pane, Pick, Side, StepPage, Switcher } from "../../../components/kit";
import { useWorkerChoices, WorkerSelect } from "../../../components/Placement";
import { TextExamples } from "../../../components/TextExamples";
import { AddWriting, type From, type Writing } from "../../../components/writing/AddWriting";
import { HowItReads } from "../../../components/writing/HowItReads";
import { LooksLike } from "../../../components/writing/LooksLike";
import { locale, t } from "../../../i18n";
import { stepAt, steps, type StepId } from "../../../lib/steps";
import { keepPlace } from "../../../lib/unfinished";

const stages = ["collect", "clean", "split", "prepare", "train"] as const;
type Stage = (typeof stages)[number];

export const Route = createFileRoute("/_app/models/finetune")({
  validateSearch: z.object({ model: z.string().optional(), dataset: z.string().optional(), step: z.enum(stages).optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listDatasets),
  ]),
  component: FineTune,
});

// How many times a model goes over the writing.
const presets = [
  { value: "1", label: t("Quick look"), hint: t("One pass. Good for a first try.") },
  { value: "3", label: t("Normal"), hint: t("The usual choice.") },
  { value: "6", label: t("Thorough"), hint: t("Takes twice as long; follows your examples more closely.") },
];
const say = (n: number) => n.toLocaleString(locale);

// FineTune teaches a language model the way someone writes or answers, in
// the same steps as every other model. Text becomes a dataset after the
// first step, so what is fixed in it stays fixed and people can go on later.
function FineTune() {
  const search = Route.useSearch();
  const navigate = useNavigate();
  const { queryClient } = Route.useRouteContext();
  const { data: models } = useSuspenseQuery(listModels);
  const { data: sets } = useSuspenseQuery(listDatasets);
  const { data: me } = useSuspenseQuery(whoAmI);
  const workers = useWorkerChoices(me.permissions.includes("models.write"));
  const languageModels = models.models.filter((m) => m.architecture === "language-model");
  const writings = sets.datasets.filter((d) => d.kind === DatasetKind.TEXT && !d.versionOf);
  const d = writings.find((w) => w.id === search.dataset);

  const [from, setFrom] = useState<From>(d ? "saved" : "file");
  const [existing, setExisting] = useState(d?.id ?? writings[0]?.id ?? "");
  const [writing, setWriting] = useState<Writing>();
  // An empty base teaches a new language model from zero.
  const [base, setBase] = useState(search.model && languageModels.some((m) => m.id === search.model) ? search.model : languageModels[0]?.id ?? "");
  const [hold, setHold] = useState("10");
  const [name, setName] = useState("");
  const [epochs, setEpochs] = useState("3");
  const [runOn, setRunOn] = useState("");
  const scratch = base === "";
  const ready = languageModels.find((m) => m.id === base);

  const step: Stage = d ? search.step ?? "clean" : "collect";
  const go = (to: Stage, dataset = d?.id) => void navigate({ to: "/models/finetune", search: { ...search, dataset, step: to } });
  const modelName = name.trim() || (scratch ? t("My language model") : t("{n1} (your writing)", { n1: ready?.name ?? t("Model") }));
  // Home offers to go on from here, until the model is being taught.
  const taught = useRef(false);
  useEffect(() => {
    if (d && !taught.current) keepPlace({ name: t("A model from {name}", { name: d.name }), step, href: `/models/finetune?${new URLSearchParams({ dataset: d.id, step, ...(search.model ? { model: search.model } : {}) })}` });
  }, [d?.id, step]);
  useEffect(() => { window.scrollTo({ top: 0 }); }, [step]);

  const add = useMutation(DatasetService.method.createDataset, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      if (res.dataset) { setFrom("saved"); setExisting(res.dataset.id); setWriting(undefined); go("clean", res.dataset.id); }
    },
  });
  const teach = useMutation(TrainingService.method.createJob, {
    onSuccess: async (res) => {
      taught.current = true;
      keepPlace();
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      notifications.show({ color: "teal", icon: <IconCheck size={18} />, message: scratch ? t("Teaching has started. You can watch it learn.") : t("Fine-tuning has started. You can watch it learn.") });
      await navigate({ to: "/training/$id", params: { id: res.job!.id } });
    },
  });
  // Zero settings let the server pick what suits this kind of learning.
  const start = () => d && teach.mutate({
    name: modelName, architecture: "language-model", datasetId: d.id, baseModelId: base, workerId: runOn,
    settings: { epochs: Number(epochs), batchSize: 0, learningRate: 0, holdOut: Number(hold) / 100 },
  });

  const frame = {
    step: step as StepId,
    about: d ? t("{name} · {n} examples", { name: d.name, n: say(Number(d.rows)) }) : t("New model, no text yet"),
    aside: <Switcher label={t("What the model learns from")} value="text" onChange={(v) => void (v === "data" ? navigate({ to: "/models/build/data" }) : v === "photos" ? navigate({ to: "/models/teach", search: { data: "photos" } }) : undefined)}
      data={[{ value: "data", label: t("Data") }, { value: "photos", label: t("Photos") }, { value: "text", label: t("Text") }]} />,
    goTo: (id: StepId) => stepAt(id) < 5 && (d || id === "collect") ? () => go(id as Stage) : undefined,
  };
  const nextTo = (to: Stage) => ({ label: t("Next: {step}", { step: steps[stepAt(to)]!.name.toLowerCase() }), onClick: () => go(to) });

  if (step === "collect") {
    const have = from === "saved" ? !!existing : !!writing;
    return (
      <StepPage {...frame} title={t("Add your text")} intro={t("mimir learns to answer and write like you. Where is your text now?")}
        back={{ to: { to: "/models/build" } }}
        next={{ label: have ? t("Next: {step}", { step: t("Clean").toLowerCase() }) : t("Add your text first"), disabled: !have, loading: add.isPending,
          why: t("You can change or add text later."),
          onClick: () => from === "saved" ? go("clean", existing) : writing && add.mutate({ name: writing.name, kind: DatasetKind.TEXT, text: writing.bytes }) }}>
        <AddWriting saved={writings} from={from} onFrom={setFrom} existing={existing} onExisting={setExisting} writing={writing} onWriting={setWriting} />
        {add.error && <Alert color="red" icon={<IconAlertCircle />}>{message(add.error)}</Alert>}
        <LooksLike />
        <Others />
      </StepPage>
    );
  }
  if (step === "clean") return <Clean id={d!.id} frame={frame} back={{ onClick: () => go("collect") }} next={nextTo("split")} />;
  if (step === "split") {
    const n = Number(d!.rows), test = n < 10 ? 0 : Math.min(n - 1, Math.max(1, Math.round(n * Number(hold) / 100)));
    const squares = 40, dark = Math.round(squares * Number(hold) / 100);
    return (
      <StepPage {...frame} title={t("How big should the test be?")} intro={t("mimir keeps some examples away for a test. A test is only fair if the questions were not in the homework.")}
        back={{ onClick: () => go("clean") }} next={{ ...nextTo("prepare"), why: t("You can change this later.") }}>
        <Side>
          <div role="radiogroup" aria-label={t("How big the test is")} className="k-lines" style={{ "--k-grow": 0.85 } as React.CSSProperties}>
            <Pick on={hold === "10"} onPick={() => setHold("10")} title={t("Small: 10 of 100")} text={t("The usual choice. Most of your text is used to learn.")} />
            <Pick on={hold === "20"} onPick={() => setHold("20")} title={t("Bigger: 20 of 100")} text={t("With hundreds of examples, for a surer score.")} />
            <Pick on={hold === "30"} onPick={() => setHold("30")} title={t("Big: 30 of 100")} text={t("With thousands of examples, when the score matters most.")} />
            <Note tone="tip">{t("mimir mixes your examples first, so the test is like the rest.")}</Note>
          </div>
          <Pane grow={1.15} title={t("Your {n} examples", { n: say(n) })} intro={t("Each square stands for some of them.")}>
            <p className="k-says"><b>{t("Study: {n}", { n: say(n - test) })}</b> · {t("mimir learns from these")}</p>
            <div className="k-squares" aria-hidden>{Array.from({ length: squares - dark }, (_, i) => <i key={i} />)}</div>
            <p className="k-says"><b>{t("Test: {n}", { n: say(test) })}</b> · {t("locked away until the end")}</p>
            <div className="k-squares" aria-hidden>{Array.from({ length: test ? dark : 0 }, (_, i) => <i key={i} data-test />)}</div>
            {test ? <Note tone="good" title={t("A fair test.")}>{t("It has never seen these.")}</Note> : <Note tone="look" title={t("Too few for a test.")}>{t("With fewer than 10 examples mimir can only be scored on what it learned from. Add more if you can.")}</Note>}
          </Pane>
        </Side>
      </StepPage>
    );
  }
  if (step === "prepare") return (
    <StepPage {...frame} title={t("How does mimir read your text?")} intro={t("It can only read numbers, so it turns your words into numbers first. Tap each one to see how.")}
      back={{ onClick: () => go("split") }} next={{ ...nextTo("train"), why: t("Nothing to do here. mimir does it for you.") }}>
      <HowItReads />
    </StepPage>
  );

  const passes = presets.find((p) => p.value === epochs)!;
  return (
    <StepPage {...frame} title={t("Should mimir start from a ready model?")} intro={t("A person who can already write learns your way of writing faster.")}
      back={{ onClick: () => go("prepare") }} next={{ label: t("Teach it now"), onClick: start, loading: teach.isPending, why: t("You can leave. mimir tells you when it is done.") }}>
      <Side>
        <div role="radiogroup" aria-label={t("What it starts from")} className="k-lines" style={{ "--k-grow": 0.85 } as React.CSSProperties}>
          <Pick on={!scratch} disabled={languageModels.length === 0} onPick={() => setBase(ready?.id ?? languageModels[0]?.id ?? "")} title={t("Yes, start smart")} text={languageModels.length ? t("It can already read and write, and knows a lot.") : t("There is no ready model in mimir yet.")} />
          <Pick on={scratch} onPick={() => setBase("")} title={t("No, start from zero")} text={t("It will know only what you give it.")} />
          {languageModels.length === 0 ? <GoLine icon={<IconFileText />} title={t("Add a ready model")} text={t("A GGUF file, such as Llama, Qwen, Gemma, Mistral, SmolLM or Phi")} to={{ to: "/models/new" }} />
            : scratch ? <Note tone="look">{t("A few megabytes of writing make a start; tens of megabytes make it good.")}</Note>
            : <Note tone="tip">{t("mimir does not change the ready model. It teaches a small add-on of a few megabytes, so you can always go back and keep several.")}</Note>}
        </div>
        <Pane grow={1.15} title={scratch ? t("A new language model") : t("Which ready model?")} intro={scratch ? t("It learns to write like your text, word by word.") : t("A model that already learned from your text can go on learning from where it left off.")}>
          {!scratch && (
            <Select aria-label={t("Which ready model?")} searchable allowDeselect={false} value={base} onChange={(v) => v && setBase(v)}
              data={languageModels.map((m) => ({ value: m.id, label: m.baseModelName ? t("{name} (fine-tune of {base})", { name: m.name, base: m.baseModelName }) : m.name }))} />
          )}
          <div className="k-talk"><span>{t("Someone asks")}</span><p>{t("When are you open?")}</p>
            <span data-me>{t("Before")}</span><p data-me>{scratch ? t("open open the is") : t("Opening hours differ. Please check the website.")}</p>
            <span data-me>{t("After")}</span><p data-me>{t("We are open from 9 to 5, Monday to Friday.")}</p></div>
        </Pane>
      </Side>
      <Pane title={t("How long should it study?")} intro={passes.hint}>
        <Switcher label={t("How long")} value={epochs} onChange={setEpochs} data={presets.map((p) => ({ value: p.value, label: p.label }))} />
      </Pane>
      <Fold title={t("More settings")} names={workers.length > 0 ? t("Its name, and where it studies") : t("Its name")}>
        <Grid min={280}>
          <TextInput label={t("Name of the model")} placeholder={modelName} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
          {workers.length > 0 && (
            <WorkerSelect workers={workers} value={runOn} onChange={setRunOn} forTraining label={t("Train on")}
              description={t("A worker with a GPU, such as a rented one, fine-tunes much faster. Models up to 1 GB go to workers; larger ones train here.")} />
          )}
        </Grid>
      </Fold>
      {teach.error && <Alert color="red" icon={<IconAlertCircle />}>{message(teach.error)}</Alert>}
    </StepPage>
  );
}

// Clean shows what mimir found in the text, fixes it with one click, and
// shows the examples themselves.
function Clean({ id, frame, back, next }: { id: string; frame: Frame; back: { onClick: () => void }; next: { label: string; onClick: () => void } }) {
  const { queryClient } = Route.useRouteContext();
  const { data: sets } = useSuspenseQuery(listDatasets);
  const d = sets.datasets.find((x) => x.id === id)!;
  const profile = useQuery(profileDataset(id)).data?.profile;
  const [match, setMatch] = useState<{ finding: string; title: string }>();
  const examples = useRef<HTMLDivElement>(null);
  const fix = useMutation(DatasetService.method.fixDataset, {
    onSuccess: async (_, req) => {
      setMatch(undefined);
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ color: "teal", message: (req.fixes?.length ?? 0) < d.fixes.length ? t("Fix taken back.") : t("Fixed.") });
    },
  });
  const tools: FixTools = {
    fixes: d.fixes, answer: d.target, busy: fix.isPending,
    onFix: (fixes) => fix.mutate({ id, fixes: fixes.map((f) => ({ kind: f.kind, column: f.column, values: f.values })) }),
    onShow: (m, title) => { setMatch({ finding: m.finding, title }); examples.current?.scrollIntoView({ behavior: "smooth", block: "start" }); },
  };
  const odd = profile?.findings.filter((f) => f.level === "warn" || f.level === "bad").length;
  return (
    <StepPage {...frame} title={odd === undefined ? t("Looking at your text…") : odd === 0 ? t("Your text looks good") : odd === 1 ? t("1 thing to clean up") : t("{n} things to clean up", { n: odd })}
      intro={t("mimir looks at every example for you. One click fixes each thing, and you can take it back.")}
      back={back} next={{ ...next, why: t("You can also skip this. mimir will still learn.") }}>
      {fix.error && <Alert color="red" icon={<IconAlertCircle />} withCloseButton onClose={() => fix.reset()}>{message(fix.error)}</Alert>}
      <DataProfile datasetId={id} tools={tools} />
      <div ref={examples} className="scroll-mt-20">
        <TextExamples key={match?.finding ?? ""} d={d} finding={match?.finding ?? ""} title={match?.title ?? ""} onAll={() => setMatch(undefined)} />
      </div>
    </StepPage>
  );
}
type Frame = Omit<Parameters<typeof StepPage>[0], "title" | "children">;

// Others are the other things mimir can do with text.
function Others() {
  return (
    <Fold title={t("I want something else from my text")} names={t("Sort messages, find topics, pull out details, search documents")}>
      <Grid min={300} gap={8}>
        <GoLine icon={<IconTable />} title={t("Sort messages, or give each a number")} text={t("Such as which team a message is for")} to={{ to: "/models/teach", search: { data: "text" } }} />
        <GoLine icon={<IconMessages />} title={t("Find what people write about")} text={t("It finds the topics by itself")} to={{ to: "/models/build/$goal", params: { goal: "text_topics" } }} />
        <GoLine icon={<IconTextScan2 />} title={t("Pull details out of text")} text={t("Such as a number, a date or a name")} to={{ to: "/models/build/$goal", params: { goal: "pull_details" } }} />
        <GoLine icon={<IconFileText />} title={t("Ask questions about documents")} text={t("For facts that change, such as prices. No teaching needed.")} to={{ to: "/documents" }} />
        <GoLine icon={<IconMicrophone />} title={t("Write down what is said")} text={t("Add a ready speech model and use it right away")} to={{ to: "/models/new" }} />
      </Grid>
    </Fold>
  );
}
