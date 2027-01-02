import { useMutation, useQuery as useRPC } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Card, Checkbox, Collapse, Group, Modal, MultiSelect, NumberInput, Radio, SegmentedControl, Select, SimpleGrid, Stack, Stepper, Switch, Table, Text, Textarea, TextInput, UnstyledButton } from "@mantine/core";
import { Dropzone, type FileWithPath } from "@mantine/dropzone";
import { useDisclosure } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconAlertTriangle, IconBoxMultiple, IconBucket, IconCheck, IconDatabase, IconFileSpreadsheet, IconFileZip, IconFolder, IconNumbers, IconSparkles, IconTable } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import type { SavedConnection } from "../../../api/gen/mimir/v1/connection_pb";
import type { DataCheck as Check } from "../../../api/gen/mimir/v1/template_pb";
import { DatasetKind, DatasetService, MediaView, TrainingService, type Dataset } from "../../../api/gen/mimir/v1/training_pb";
import { adviseKind, allDatasetQueries, allTrainingQueries, listArchitectures, listDatasets, listMedia, listModels, listTemplates, whoAmI } from "../../../api/queries";
import { ColumnPicker } from "../../../components/ColumnPicker";
import { ConnectionPicker } from "../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../components/CsvDrop";
import { DaysOffPreview } from "../../../components/DaysOff";
import { QueryEditor } from "../../../components/QueryBuilder";
import { DataCheck } from "../../../components/DataCheck";
import { MakeRows } from "../../../components/MakeRows";
import { adviceScores, KindAdvice, reasonText, type Goal } from "../../../components/KindAdvice";
import { ModelGuide } from "../../../components/ModelGuide";
import { ModelShape } from "../../../components/ModelShape";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { useWorkerChoices, WorkerSelect } from "../../../components/Placement";
import { RunEstimate } from "../../../components/RunEstimate";
import { RunWorkers } from "../../../components/RunWorkers";
import { ScoredOn } from "../../../components/ScoredOn";
import { Sending, useSending } from "../../../components/Sending";
import { Shrinking, useSmaller } from "../../../components/Shrinking";
import { StartsFrom } from "../../../components/StartsFrom";
import { fewPhotos, usual } from "../../../lib/algorithms";
import { answer, guess, parse, profile, roleOf, type Role, type Shape } from "../../../lib/csv";
import { lopsided } from "../../../lib/folders";
import { goalOf, goals } from "../../../lib/goals";
import { handoffOf } from "../../../lib/handoff";
import { bytes } from "../../../lib/format";
import { categoryLabel, count, dataTypeOf, dataTypeOfKind, dataTypes, datasetKindOf, kindLabel, type DataType } from "../../../lib/templates";
import { layersOf, type Size, type Step } from "../../../lib/shape";
import { repeatChoices, repeatChoicesFor, timesOver } from "../../../lib/training";
import { discard } from "../../../lib/upload";
import { MaxZip, pathOf, zip } from "../../../lib/zip";
import { BoxMarker } from "../../../components/BoxMarker";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/models/teach")({
  validateSearch: z.object({
    template: z.string().optional(),
    example: z.boolean().optional(),
    data: z.enum(["table", "text", "photos", "photo_table", "sounds", "boxes"]).optional(),
    // arch is the model type to teach when the examples fit it, such as
    // one written in someone's own code.
    arch: z.string().optional(),
    // answer is what the model should answer, as picked on Build a
    // model: the answer column is checked against it.
    answer: z.enum(["yes_no", "group", "number"]).optional(),
    // handoff carries the table picked on Start from your data.
    handoff: z.string().optional(),
    // dataset is a dataset already here to teach from, picked on its page.
    dataset: z.string().optional(),
  }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listDatasets),
    context.queryClient.ensureQueryData(listArchitectures),
    context.queryClient.ensureQueryData(listTemplates),
    context.queryClient.ensureQueryData(listModels),
  ]),
  component: Teach,
});

const MaxCSV = 64 * 1024 * 1024;

// How long to teach for. Plain words up front, the numbers underneath.
const presets = [
  { value: "quick", label: t("Quick look"), epochs: 3, hint: t("A few minutes. Good for a first try.") },
  { value: "normal", label: t("Normal"), epochs: 10, hint: t("The usual choice.") },
  { value: "thorough", label: t("Thorough"), epochs: 30, hint: t("Takes longer; squeezes out the last few points.") },
];

type Source = "existing" | "upload" | "database" | "storage" | "digits" | "example";

// rows are the first rows of a table, enough to say what each column
// holds; total is how many the file has when all of it was read.
type Upload = { name: string; size: number; file: Blob; columns: string[]; rows: string[][]; total?: number; summary: string; zip: boolean; side?: number };

// How much of a table is read in the browser to look at its columns.
const PeekBytes = 512 * 1024;
const PeekRows = 2000;

// The batch size the server picks for a table of rows examples when it is
// left unset (training.SettingsFor): larger for large tables.
function tableBatch(rows: number) {
  let b = 32;
  while (b < 512 && b * 2 * 1000 <= rows) b *= 2;
  return b;
}

function Teach() {
  const search = Route.useSearch();
  const { data: templates } = useSuspenseQuery(listTemplates);
  const tpl = templates.templates.find((tm) => tm.id === search.template);
  const data = (tpl?.data ?? search.data) as DataType | undefined;
  if (!data) return <PickData />;
  return <Wizard key={`${tpl?.id}-${data}`} data={data} />;
}

// PickData asks what the examples look like before anything else.
function PickData() {
  const { data: templates } = useSuspenseQuery(listTemplates);
  const [picked, setPicked] = useState<DataType>("table");
  const d = dataTypeOf(picked);
  const fits = templates.templates.filter((tm) => tm.data === picked);
  const label = (id: string) => categoryLabel(templates.categories, id);
  return (
    <Page title={t("Teach a new model")} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: t("Teach") }]} intro={t("First, what does your data look like? Pick the closest one. You can change it later.")}>
      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_340px]">
        <SimpleGrid cols={{ base: 1, sm: 2 }}>
          {dataTypes.map((kind) => (
            <UnstyledButton
              key={kind.id}
              onClick={() => setPicked(kind.id)}
              aria-pressed={picked === kind.id}
              className={`flex flex-col gap-1.5 rounded-2xl border-2 bg-[var(--mantine-color-body)] p-4 text-left ${picked === kind.id ? "border-[var(--mantine-color-teal-7)] ring-4 ring-[var(--mantine-color-teal-light)]" : "border-[var(--mantine-color-default-border)]"}`}
            >
              <pre aria-hidden="true" className="m-0 overflow-hidden rounded-lg bg-[var(--mantine-color-default-hover)] p-2.5 font-mono text-xs leading-relaxed">{kind.pic}</pre>
              <Text fw={700} fz="lg">{kind.title}</Text>
              <Text size="sm" c="dimmed">{kind.hint}</Text>
              <Text size="xs" c="dimmed">{t("For example:")}{" "}{kind.examples}</Text>
            </UnstyledButton>
          ))}
        </SimpleGrid>
        <Card withBorder radius="lg" padding="lg" className="self-start">
          <Text fw={700}>{t("Start from a template for")}{" "}{d.title.toLowerCase()}</Text>
          <Stack gap={6} mt="sm">
            {fits.slice(0, 6).map((tm) => (
              <Link key={tm.id} to="/templates/$id" params={{ id: tm.id }} className="block rounded-lg text-inherit no-underline border border-[var(--mantine-color-default-border)] px-3 py-2 hover:border-[var(--mantine-color-teal-6)]">
                <Text size="sm" fw={600}>{tm.name}</Text>
                <Text size="xs" c="dimmed">{label(tm.category)} · {kindLabel(tm.kind)}</Text>
              </Link>
            ))}
          </Stack>
          <ButtonLink to="/templates" search={{ data: picked }} variant="subtle" mt="xs" px={0}>{t("See all")}{" "}{fits.length}{" "}{t("templates for this")}</ButtonLink>
          <Text size="sm" c="dimmed" mt="md">{t("Nothing fits?")}</Text>
          <ButtonLink to="/models/teach" search={{ data: picked }} mt={6} fullWidth>{d.scratch}</ButtonLink>
        </Card>
      </div>
    </Page>
  );
}

function Wizard({ data: dataType }: { data: DataType }) {
  const search = Route.useSearch();
  const { data: sets } = useSuspenseQuery(listDatasets);
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: templates } = useSuspenseQuery(listTemplates);
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: models } = useSuspenseQuery(listModels);
  const tpl = templates.templates.find((tm) => tm.id === search.template);
  // A model type asked for up front, such as Find groups, may read the
  // answer column as something else, or need none.
  const presetArch = archs.architectures.find((a) => a.name === search.arch);
  // want is what the model should answer, from Build a model; a template
  // or a model type picked up front says that itself.
  const want: Shape | undefined = tpl || search.arch ? undefined : search.answer;
  // asked is what was picked on Build a model, shown all along.
  const asked = tpl ? undefined : search.arch ? goals.find((g) => g.arch === search.arch) : search.answer ? goalOf(search.answer) : undefined;
  const role = roleOf(presetArch);
  // Finding and outlining things can start from nothing or from a ready-made
  // network; asked for on Build a model, the photos say which suits them.
  const looksFor = asked && presetArch?.input === "scene" ? presetArch.output : undefined;
  const photos = dataType === "photos";
  const archive = dataType === "photos" || dataType === "photo_table" || dataType === "sounds" || dataType === "boxes";
  const canStore = me.permissions.includes("databases.query");
  const canConnect = canStore && !archive;
  const navigate = useNavigate();
  const { queryClient } = Route.useRouteContext();
  const fitting = sets.datasets.filter((d) => dataTypeOfKind(d.kind).includes(dataType));
  const [step, setStep] = useState(0);
  const given = fitting.find((d) => d.id === search.dataset);
  const [source, setSource] = useState<Source>(given ? "existing" : search.example && tpl && !tpl.team ? "example" : fitting.length > 0 && !tpl ? "existing" : "upload");
  const [existing, setExisting] = useState(given?.id ?? fitting[0]?.id ?? "");
  const [upload, setUpload] = useState<Upload>();
  const [target, setTarget] = useState("");
  const [fileError, setFileError] = useState<string>();
  const small = useSmaller();
  const send = useSending();
  const [dataset, setDataset] = useState<Dataset>();
  const [check, setCheck] = useState<Check>();
  const [arch, setArch] = useState("");
  // goal is what matters most when picking a kind for a table; touched
  // says the person picked a kind, so the recommendation no longer moves it.
  const [goal, setGoal] = useState<Goal>("best");
  const [touched, setTouched] = useState(false);
  const [startFrom, setStartFrom] = useState("");
  const [size, setSize] = useState<Size>("medium");
  const [shapeSteps, setShapeSteps] = useState<Step[]>([]);
  const [name, setName] = useState(tpl?.name ?? "");
  const [description, setDescription] = useState(tpl?.question ?? "");
  const [preset, setPreset] = useState("normal");
  const [expert, { toggle }] = useDisclosure(false);
  // The screen for drawing boxes over the things in photos.
  const [marking, { open: openMarker, close: closeMarker }] = useDisclosure(false);
  // The other kinds of model wait behind a button, so the step is one
  // clear choice.
  const [moreKinds, { toggle: toggleKinds }] = useDisclosure(false);
  // guide names the kind whose "How it works" is open.
  const [guide, setGuide] = useState("");
  // Which way the answer goes as a number column rises: "up", "down",
  // or free when a column has none.
  const [rules, setRules] = useState<Record<string, string>>({});
  const [showRules, { toggle: toggleRules }] = useDisclosure(false);
  // More number columns to answer beside the answer, for a model of
  // several numbers at once.
  const [also, setAlso] = useState<string[]>([]);
  // Days off a forecast over time learns around, such as holidays.
  const [daysOff, setDaysOff] = useState<CsvFile>();
  // The passes typed in; until then as many as suit the examples.
  const [typedEpochs, setEpochs] = useState<number | string>();
  const [batch, setBatch] = useState<number | string>(32);
  // The learning rate typed in; until then it is what suits the kind.
  const [typedRate, setRate] = useState<number | string>();
  const [holdOut, setHoldOut] = useState<number | string>(20);
  // Whether to learn the rarer answers as well; until someone says, only of
  // photos or sounds whose folders are far from even.
  const [balance, setBalance] = useState<boolean>();
  const [learnAll, setLearnAll] = useState(false);
  // Looking at photos closely, piece by piece, and the size of a piece in
  // the photo's own pixels: empty fits it to the boxes, or is 96.
  const [closely, setClosely] = useState(false);
  const [piece, setPiece] = useState<number | string>("");
  // The column whose rows with the same value are scored on or learned from, all of them.
  const [together, setTogether] = useState<string | null>(null);
  const [runWorkers, setRunWorkers] = useState(0);
  // The saved connection the rows are read through, and its kind.
  const [connId, setConnId] = useState("");
  const [connKind, setConnKind] = useState("");
  const [query, setQuery] = useState(tpl?.query ?? "");
  const [examplesName, setExamplesName] = useState("");
  const [bucketConn, setBucketConn] = useState<SavedConnection>();
  const [bucketPath, setBucketPath] = useState("");
  const [repeat, setRepeat] = useState("0");
  const [minRows, setMinRows] = useState<number | string>(0);
  const waitRows = Math.max(0, Math.floor(Number(minRows) || 0));
  const [runOn, setRunOn] = useState("");
  const folder = useRef<HTMLInputElement>(null);
  const workers = useWorkerChoices(me.permissions.includes("models.write"));
  const tested = useMutation(DatasetService.method.testQuery, {
    onSuccess: (res) => setTarget(guessTarget(res.columns, res.sample.map((r) => r.values), role, want)),
  });
  const looked = useMutation(DatasetService.method.testBucket, {
    onSuccess: (res) => setTarget(guessTarget(res.columns, res.sample.map((r) => r.values), role, want)),
  });
  const kindToMake = tpl ? datasetKindOf(tpl) : dataType === "photos" ? DatasetKind.PHOTOS : dataType === "photo_table" ? DatasetKind.PHOTO_TABLE : dataType === "sounds" ? DatasetKind.SOUNDS : dataType === "boxes" ? DatasetKind.BOXES : DatasetKind.TABLE;

  const createDataset = useMutation(DatasetService.method.createDataset, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      if (res.dataset) chose(res.dataset, res.check);
    },
    onError: (_, sent) => { if (sent.upload) discard(sent.upload); },
  });
  const checkDataset = useMutation(DatasetService.method.checkDataset, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      if (res.dataset) chose(res.dataset, res.check);
    },
  });
  const createJob = useMutation(TrainingService.method.createJob, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      notifications.show({ color: "teal", icon: <IconCheck size={18} />, message: t("Teaching has started. You can watch it learn.") });
      await navigate({ to: "/training/$id", params: { id: res.job!.id } });
    },
  });

  // ownKind is the kind the template teaches, if it settles that. For photos
  // it names the quick one, which suits its example; few photos of someone's
  // own do better with another, so they pick from the list.
  function ownKind(d: Dataset) {
    if (!tpl || !d.architectures.includes(tpl.architecture)) return undefined;
    return tpl.architecture === "photo-cnn" && source !== "example" && fewPhotos(d) ? undefined : tpl.architecture;
  }

  // Keeps the examples picked. With a check to read, it stays on this
  // step; otherwise it moves on.
  function chose(d: Dataset, c?: Check) {
    setDataset(d);
    setCheck(c);
    // A rule belongs to these examples' columns and answers.
    setRules({});
    setTogether(null);
    const names = d.columns.map((c) => c.name);
    setAlso((tpl?.also ?? []).filter((c) => names.includes(c)));
    const allowed = archs.architectures.filter((a) => d.architectures.includes(a.name) && (role ? a.name === search.arch : !a.target));
    setArch((cur) => {
      const own = ownKind(d);
      if (own) return own;
      if (search.arch && d.architectures.includes(search.arch)) return looksFor ? usual(d, allowed.filter((a) => a.output === looksFor)) : search.arch;
      if (allowed.some((a) => a.name === cur) && (touched || d.kind !== DatasetKind.PHOTOS)) return cur;
      return usual(d, allowed);
    });
    if (!name) setName(d.kind === DatasetKind.MNIST ? t("My digits model") : t("{n1} model", { n1: d.name.replace(/\.(csv|zip)$/i, "") }));
    if (d.kind === DatasetKind.MNIST) setBatch(64);
    if (d.kind === DatasetKind.TABLE) setBatch(tableBatch(Number(d.rows)));
    if (!c) setStep(1);
  }

  // Try it with the example data: made once, then reused.
  const exampleName = tpl ? `${tpl.name} (example)` : "";
  const started = useRef(false);
  useEffect(() => {
    if (source !== "example" || !tpl || started.current || dataset) return;
    started.current = true;
    const have = sets.datasets.find((d) => d.name === exampleName);
    if (have) checkDataset.mutate({ datasetId: have.id, templateId: tpl.id });
    else createDataset.mutate({ name: exampleName, templateId: tpl.id, example: true });
  });

  function reset() {
    send.stop();
    setDataset(undefined);
    setCheck(undefined);
    createDataset.reset();
    checkDataset.reset();
  }

  async function pick(files: FileWithPath[]) {
    setFileError(undefined);
    reset();
    if (files.length === 0) return;
    if (!archive) {
      const file = files[0]!;
      if (file.size > MaxCSV) return setFileError(t("That file is {size}. The limit is {MaxCSV}.", { size: bytes(file.size), MaxCSV: bytes(MaxCSV) }));
      const whole = file.size <= PeekBytes;
      const p = parse(new TextDecoder().decode(await file.slice(0, PeekBytes).arrayBuffer()), { maxRows: PeekRows, cut: !whole });
      if (p.columns.length < 2) return setFileError(t("The first row should name at least two columns, separated by commas."));
      if (p.rows.length === 0) return setFileError(t("There are no rows under the header. Each row is one example."));
      setUpload({ name: file.name, size: file.size, file, columns: p.columns, rows: p.rows, total: whole ? p.rows.length : undefined, summary: t("{size} · {length} columns{n3}", { size: bytes(file.size), length: p.columns.length, n3: whole ? t(" · {n1} rows", { n1: p.rows.length.toLocaleString() }) : "" }), zip: false });
      setTarget(guessTarget(p.columns, p.rows, role, want));
      return;
    }
    small.stop();
    const total = files.reduce((n, f) => n + f.size, 0);
    const one = files.length === 1 && /\.zip$/i.test(files[0]!.name);
    const top = pathOf(files[0]!).split("/")[0] || "photos";
    if (total > MaxZip && (dataType === "photos" || dataType === "photo_table")) return makeSmaller(files, one ? files[0]!.name : `${top}.zip`, total);
    // A ZIP as it is, or a dropped folder packed into one.
    if (one) {
      const f = files[0]!;
      if (f.size > MaxZip) return setFileError(t("That file is {size}. The limit is {MaxZip}.", { size: bytes(f.size), MaxZip: bytes(MaxZip) }));
      setUpload({ name: f.name, size: f.size, file: f, columns: [], rows: [], summary: bytes(f.size), zip: true });
      return;
    }
    if (total > MaxZip) return setFileError(t("Those files come to {total}. The limit is {MaxZip}.", { total: bytes(total), MaxZip: bytes(MaxZip) }));
    const entries = await Promise.all(files.map(async (f) => ({ path: pathOf(f), data: new Uint8Array(await f.arrayBuffer()) })));
    const folders = new Set(entries.map((e) => e.path.split("/").slice(0, -1).join("/")).filter(Boolean));
    setUpload({ name: `${top}.zip`, size: total, file: new Blob([zip(entries) as BlobPart]), columns: [], rows: [], summary: t("{n1} files in {n2} folders", { n1: files.length.toLocaleString(), n2: folders.size.toLocaleString() }), zip: true });
  }

  // makeSmaller makes photos that are too large together small enough to send.
  async function makeSmaller(files: File[], name: string, before: number) {
    setUpload(undefined);
    try {
      const made = await small.run(files);
      if (!made) return;
      const now = made.bytes.length;
      setUpload({ name, size: now, file: new Blob([made.bytes as BlobPart]), columns: [], rows: [], summary: t("{count} photos, made smaller from {before} to {now}", { count: made.count.toLocaleString(), before: bytes(before), now: bytes(now) }), zip: true, side: made.side });
    } catch (err) {
      setFileError(message(err));
    }
  }

  // A table handed from Start from your data is filled in as if it had
  // just been picked here, with the answer column mimir found.
  const handed = useRef(false);
  useEffect(() => {
    const h = handoffOf(search.handoff);
    if (!h || handed.current || dataType !== "table") return;
    handed.current = true;
    if (h.file) {
      setSource("upload");
      void pick([Object.assign(new File([h.file.csv as BlobPart], h.file.name, { type: "text/csv" }), { path: h.file.name, relativePath: h.file.name })]).then(() => { if (h.answer) setTarget(h.answer); });
    } else if (h.connectionId) {
      setSource("database");
      setConnId(h.connectionId);
      setConnKind(h.connectionKind ?? "");
      setQuery(h.query ?? "");
      if (h.answer) setTarget(h.answer);
    }
    // Only once, for the table handed over when the page opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // sendIt sends the picked file, then makes a dataset of it.
  async function sendIt(u: Upload) {
    setFileError(undefined);
    createDataset.reset();
    try {
      const id = await send.run(u.file);
      if (id) createDataset.mutate({ name: u.name, kind: kindToMake, upload: id, target: tpl || archive ? "" : target, templateId: tpl?.id ?? "" });
    } catch (err) {
      setFileError(message(err));
    }
  }

  function next() {
    if (dataset) return setStep(1);
    const templateId = tpl?.id ?? "";
    if (source === "existing") {
      const d = sets.datasets.find((d) => d.id === existing);
      if (d && tpl) checkDataset.mutate({ datasetId: d.id, templateId });
      else if (d) chose(d);
    } else if (source === "database" && (tested.data || tpl)) {
      createDataset.mutate({ name: examplesName.trim() || (tpl ? t("{name} data", { name: tpl.name }) : t("Examples from a query")), kind: DatasetKind.TABLE, connection: { connectionId: connId }, query, target: tpl ? "" : target, templateId });
    } else if (source === "storage") {
      const where = `${bucketConn?.settings?.bucket ?? ""}/${bucketPath.trim().replace(/^\/+/, "")}`.replace(/\/+$/, "");
      createDataset.mutate({ name: examplesName.trim() || where, kind: kindToMake, bucket: { connectionId: bucketConn?.id ?? "" }, path: bucketPath.trim(), target: tpl || archive ? "" : target, templateId });
    } else if (source === "upload" && upload) {
      void sendIt(upload);
    } else if (source === "digits") {
      const have = sets.datasets.find((d) => d.kind === DatasetKind.MNIST);
      if (have) chose(have);
      else createDataset.mutate({ name: t("Handwritten digits"), kind: DatasetKind.MNIST });
    } else if (source === "example" && tpl) {
      started.current = false;
      reset();
    }
  }

  // match pairs a template column with one of the dataset's, keeps it, and
  // checks again.
  function match(column: string, found: string) {
    if (!dataset || !check) return;
    const m: Record<string, string> = {};
    for (const c of check.columns) if (c.found) m[c.name] = c.found;
    m[column] = found;
    checkDataset.mutate({ datasetId: dataset.id, templateId: tpl?.id ?? "", match: m, apply: true });
  }

  // pickDate keeps the column that says when each row happened, with the
  // template's columns as matched, and checks again.
  function pickDate(column: string) {
    if (!dataset || !check) return;
    const m: Record<string, string> = {};
    if (tpl) for (const c of check.columns) if (c.found) m[c.name] = c.found;
    checkDataset.mutate({ datasetId: dataset.id, templateId: tpl?.id ?? "", match: m, apply: true, dateColumn: column });
  }

  // Models that read the answer column as something else are offered
  // only when asked for.
  const allowed = archs.architectures.filter((a) => dataset?.architectures.includes(a.name) && (role ? a.name === search.arch : !a.target));
  // The kind to suggest comes first in the list.
  // For a table taught from scratch, the kind the data and the goal
  // point to, settled by a quick test when one was run.
  const advisable = dataset?.kind === DatasetKind.TABLE && !tpl && !role && allowed.some((a) => /^(table|number)-(boost|forest|linear|svm|knn|bayes)$/.test(a.name));
  const { data: advice } = useQuery({ ...adviseKind(dataset?.id ?? "", goal, !!dataset?.numberTarget), enabled: advisable });
  const advised = advisable ? advice?.kinds.find((k) => allowed.some((a) => a.name === k.architecture)) : undefined;
  // Columns that alone give the answer away, from the data check or the
  // advice: teaching waits until someone says they checked them.
  const givesAway = [...new Set([...(check?.columns.filter((c) => c.tellsAnswer && c.found).map((c) => c.found) ?? []), ...(advisable ? advice?.profile?.givesAway ?? [] : [])])];
  const [giveawayChecked, setGiveawayChecked] = useState(false);
  useEffect(() => setGiveawayChecked(false), [dataset?.id]);
  const quick = adviceScores(advisable ? advice : undefined);
  useEffect(() => {
    if (advised && !touched) setArch(advised.architecture);
  }, [advised?.architecture, touched]); // eslint-disable-line react-hooks/exhaustive-deps
  const suggested = advised?.architecture ?? usual(dataset, allowed);
  const ordered = [...allowed].sort((a, b) => Number(b.name === suggested) - Number(a.name === suggested));
  const why = (a: typeof allowed[number]) => a.name !== suggested ? undefined
    : advised && advised.reasons[0] ? reasonText(advised.reasons[0], !!dataset?.numberTarget)
    : a.name.endsWith("-auto") ? t("Tries several kinds on your rows and keeps the one that scores best. The safe choice when you're not sure; it takes a little longer.")
    : a.startsFrom && dataset?.kind === DatasetKind.BOXES ? t("This one already knows how things look, so it needs fewer of your photos than one that starts from nothing. It takes a little longer to answer.")
    : a.startsFrom ? t("You have few photos of each answer. This one already knows how things look, so it needs far fewer than the others.")
    : allowed.length > 1 ? t("The usual choice for this kind of data.") : undefined;
  const chosenArch = archs.architectures.find((a) => a.name === arch);
  // Some kinds learn best with steps of their own.
  const rate = typedRate ?? (chosenArch?.learningRate ? chosenArch.learningRate : dataset?.kind === DatasetKind.MNIST ? 0.001 : dataset?.kind === DatasetKind.TABLE ? 0.005 : 0.003);
  const earlier = models.models.filter((m) => m.architecture === arch);
  const picked = !!dataset && !!ownKind(dataset);
  const busy = !!send.sending || createDataset.isPending || checkDataset.isPending;
  const ready0 = !!dataset
    ? check?.verdict !== "bad"
    : source === "digits" || source === "example" || (source === "existing" && !!existing) || (source === "upload" && !!upload && (archive || !!tpl || canAnswer(upload.columns, upload.rows, target, role))) || (source === "database" && !!connId && !!query.trim() && (!!tpl || (!!tested.data && canAnswer(tested.data.columns, tested.data.sample.map((r) => r.values), target, role))))
      || (source === "storage" && !!bucketConn && (archive || !!tpl || (!!looked.data && canAnswer(looked.data.columns, looked.data.sample.map((r) => r.values), target, role))));
  const fromQuery = !!dataset?.query || !!dataset?.storage;
  // What the examples make the model answer, for a table with an answer.
  const gotShape: Shape | undefined = !dataset || role || dataset.kind !== DatasetKind.TABLE ? undefined
    : dataset.numberTarget ? "number" : dataset.labels.length === 2 ? "yes_no" : dataset.labels.length > 2 ? "group" : undefined;
  const inputs = Number((dataset?.inputShape ?? []).reduce((n, d) => n * d, 1n));
  const answers = dataset?.numberTarget
    ? { what: t("a number"), count: 1 }
    : { what: dataset?.labels.length === 2 ? dataset.labels.join(t(" or ")) : t("one of {n1} answers", { n1: dataset?.labels.length ?? 0 }), count: dataset?.labels.length ?? 2 };
  // Rules apply to boosted trees answering a number or one of two answers.
  const ruleColumns = chosenArch?.rules && dataset && (dataset.numberTarget || dataset.labels.length === 2)
    ? dataset.columns.filter((c) => c.kind === "number").map((c) => c.name)
    : [];
  const chosenRules = ruleColumns.filter((c) => rules[c]).map((c) => ({ column: c, direction: rules[c]! }));
  const ruleAnswer = dataset?.numberTarget ? t("the answer") : t("the chance of \"{label}\"", { label: dataset?.labels[1] ?? "" });
  // Several numbers at once answers more number columns beside the
  // answer; pulling details out of text pulls out more columns, any but
  // the text, and needs none.
  const pulls = chosenArch?.output === "details";
  const alsoColumns = chosenArch?.also && dataset
    ? dataset.columns.filter((c) => c.name !== dataset.target && (pulls ? c.kind !== "text" : c.kind === "number")).map((c) => c.name)
    : [];
  const chosenAlso = alsoColumns.length > 0 ? also.filter((c) => alsoColumns.includes(c)) : [];
  const needsAlso = !pulls && alsoColumns.length > 0 && chosenAlso.length === 0;
  // Rows of rarer answers can be made up for a table model that picks
  // one answer from a few.
  const balanceable = dataset?.kind === DatasetKind.TABLE && dataset.labels.length >= 2 && !dataset.numberTarget && chosenArch?.input === "table" && chosenArch.output === "class" && !chosenArch.target;
  // Nothing is made up of photos and sounds: each of a small folder counts
  // for more.
  const foldered = dataset?.kind === DatasetKind.PHOTOS || dataset?.kind === DatasetKind.SOUNDS;
  const weighable = (foldered || dataset?.kind === DatasetKind.PHOTO_TABLE) && dataset.labels.length >= 2 && !!chosenArch?.countsRarer;
  const inFolders = useQuery({ ...listMedia(dataset?.id ?? "", MediaView.FOLDER, "", 0, 1), enabled: weighable && foldered, retry: false });
  const far = weighable && foldered ? lopsided(inFolders.data?.folders ?? []) : undefined;
  const balanced = (balanceable && !!balance) || (weighable && (balance ?? !!far));
  // A table model can learn once more from every row once it is scored.
  const learnsAll = dataset?.kind === DatasetKind.TABLE && chosenArch?.input === "table" && (chosenArch.output === "class" || chosenArch.output === "number") && (!expert || Number(holdOut) > 0);
  // A picture classifier can look at photos closely; photos with boxes
  // always are, as the boxes mark the pieces.
  const boxed = dataset?.kind === DatasetKind.BOXES;
  const closeable = (dataset?.kind === DatasetKind.PHOTOS || boxed) && chosenArch?.input === "image" && chosenArch.output === "class" && !chosenArch.startsFrom;
  const lookClosely = !closeable || (!boxed && !closely) ? 0 : Number(piece) || (boxed ? 0 : 96);
  // A network goes over a few photos or sounds more often. One that already
  // knows how things look needs no more, and looked at closely every photo is
  // many examples.
  const few = dataset && [DatasetKind.PHOTOS, DatasetKind.PHOTO_TABLE, DatasetKind.SOUNDS].includes(dataset.kind) && !chosenArch?.startsFrom && !lookClosely ? Number(dataset.rows) : 0;
  const epochs = typedEpochs ?? timesOver(10, few);
  const chosenEpochs = expert ? Number(epochs) : timesOver(presets.find((p) => p.value === preset)!.epochs, few);
  // Rows of one customer or machine can all be kept on one side.
  const togetherColumns = chosenArch?.keepsTogether && dataset && (!expert || Number(holdOut) > 0)
    ? dataset.columns.filter((c) => c.name !== dataset.target && c.kind !== "photo").map((c) => c.name)
    : [];
  // The run as it is set up so far, to ask beforehand how long it takes and
  // how much memory.
  const ahead = {
    architecture: arch, datasetId: dataset?.id ?? "",
    balance: balanced, learnAll: learnsAll && learnAll, also: chosenAlso,
    holdOut: expert ? Number(holdOut) / 100 : 0.2,
  };
  const passes = chosenArch?.learned ? 0 : Math.max(0, Math.round(Number(chosenEpochs) || 0));
  // How many rows it learns from: fewer than the table's when they don't
  // all fit this server's memory, however many passes it makes.
  const plan = useRPC(TrainingService.method.estimateJob, { ...ahead, epochs: 0 }, { enabled: !!arch && !!dataset?.id, retry: false });
  const keep = plan.data?.memory?.keep ?? 0n;
  const start = () => dataset && createJob.mutate({
    name, description, architecture: arch, datasetId: dataset.id, repeatSeconds: fromQuery ? BigInt(repeat) : 0n, minNewRows: fromQuery && repeat !== "0" ? BigInt(waitRows) : 0n, workerId: runOn, startFromModelId: earlier.some((m) => m.id === startFrom) ? startFrom : "",
    // Outside the expert settings, zero lets the server pick what suits the examples.
    settings: {
      epochs: chosenEpochs, batchSize: expert ? Number(batch) : 0, learningRate: expert ? Number(rate) : 0, holdOut: expert ? Number(holdOut) / 100 : 0.2, balance: balanced, learnAll: learnsAll && learnAll, lookClosely, keepTogether: together && togetherColumns.includes(together) ? together : "",
      layers: chosenArch?.designable ? layersOf(size, shapeSteps, inputs) : [],
      rules: chosenRules,
      also: chosenAlso,
      daysOffCsv: chosenArch?.daysOff ? daysOff?.csv : undefined,
      // Only when the run may go to any worker; one placed on a worker stays there.
      workers: expert && chosenArch?.splits && !runOn ? runWorkers : 0,
    },
  });
  const steps = tpl ? [t("Your data"), t("Name it"), t("How long")] : [t("The examples"), t("What kind"), t("How long")];
  const dt = dataTypeOf(dataType);
  const uploadTitle = { table: t("Upload a table"), text: t("Upload a table with text"), photos: t("Upload your photos"), photo_table: t("Upload a ZIP"), sounds: t("Upload your sounds"), boxes: presetArch?.output === "outline" ? t("Upload your photos and masks") : t("Upload your photos and boxes") }[dataType];
  const uploadHint = {
    table: t("A .csv file with a header row, exported from Excel, Google Sheets or your app. One column holds the answer."),
    text: t("A .csv file with a header row. Each text sits in one cell, next to its answer."),
    photos: search.arch === "odd-photo"
      ? t("A ZIP file, or drop the folder of good photos. Bad ones in their own folders are optional; then name the good folder normal or good.")
      : t("A ZIP file, or drop the top folder with one folder per answer inside. Not in folders yet? mimir helps you sort them."),
    photo_table: t("The table as data.csv and a photos folder, zipped together. Or drop the folder that holds both."),
    sounds: t("A ZIP file of WAV recordings, or drop the top folder with one folder per answer inside."),
    boxes: presetArch?.output === "outline"
      ? t("The photos, a masks folder with a mask of the same name for each, and a labels.csv (colour, what), zipped together. Or drop the folder that holds them.")
      : t("The photos and a boxes.csv (photo, what, left, top, width, height), zipped together. Or drop the folder that holds both. To outline things instead, add a masks folder and a labels.csv."),
  }[dataType];

  return (
    <Page title={t("Teach a new model")} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: t("Teach") }]} intro={tpl ? undefined : t("{title}. Give it examples, pick what kind of model, and watch it learn.", { title: dt.title })}>
      {tpl ? (
        <Alert color="teal" variant="light" icon={<IconSparkles />}>
          <Group justify="space-between" gap="sm">
            <Text size="sm"><b>{t("Using the template")}{" "}{tpl.name}.</b>{" "}{t("We filled in what we could and will check your data against it.")}</Text>
            <ButtonLink to="/templates" variant="white" size="xs">{t("Change template")}</ButtonLink>
          </Group>
        </Alert>
      ) : (
        <Group gap="xs">
          {asked && <Text size="sm" c="dimmed">{t("The model:")}{" "}<b>{asked.title}</b>.</Text>}
          {asked && <ButtonLink to="/models/build" variant="subtle" size="compact-sm">{t("Change")}</ButtonLink>}
          <Text size="sm" c="dimmed">{t("Your data:")}{" "}<b>{dt.title}</b>.</Text>
          <ButtonLink to="/models/teach" search={{}} variant="subtle" size="compact-sm">{t("Change")}</ButtonLink>
        </Group>
      )}
      <Card withBorder radius="lg" padding="xl">
        <Stepper active={step} onStepClick={(s) => s < step && setStep(s)} size="sm">
          <Stepper.Step label={steps[0]} description={tpl ? t("Where it is") : t("What to learn from")}>
            <Radio.Group value={source} onChange={(v) => { setSource(v as Source); reset(); }} label={tpl ? t("Where is your data?") : t("Where are the examples?")} mt="md">
              <Stack gap="sm" mt="sm">
                {fitting.length > 0 && (
                  <Choice value="existing" icon={<IconTable size={22} />} title={t("Examples already here")} hint={t("Reuse examples you added before.")}>
                    {source === "existing" && (
                      <Select mt="sm" data={fitting.map((d) => ({ value: d.id, label: `${d.name} · ${d.rows.toLocaleString()} ${d.kind === DatasetKind.SOUNDS ? t("sounds") : archiveKind(d.kind) ? t("photos") : t("rows")}${d.query ? t(" · from a database") : d.storage ? t(" · from storage") : d.madeFrom && !/made up/i.test(d.name) ? t(" · made up") : ""}` }))} value={existing} onChange={(v) => { if (v) { setExisting(v); reset(); } }} allowDeselect={false} aria-label={t("Examples")} />
                    )}
                  </Choice>
                )}
                <Choice value="upload" icon={archive ? <IconFileZip size={22} /> : <IconFileSpreadsheet size={22} />} title={uploadTitle} hint={uploadHint}>
                  {source === "upload" && (
                    <Stack mt="sm" gap="sm">
                      <Dropzone
                        onDrop={pick}
                        onReject={() => setFileError(archive ? t("Pick a .zip file, or drop a folder of photos.") : t("Pick a single .csv file."))}
                        maxFiles={archive ? 100_000 : 1}
                        multiple={archive}
                        accept={dataType === "sounds" ? ["application/zip", ".zip", "audio/wav", "audio/x-wav", ".wav"] : archive ? ["application/zip", ".zip", "image/jpeg", "image/png", "image/gif", "text/csv", ".csv"] : ["text/csv", ".csv"]}
                        radius="md"
                      >
                        <Stack align="center" gap={2} py="md" className="pointer-events-none">
                          <Text fw={600}>{upload ? upload.name : archive ? (dataType === "sounds" ? t("Drop your .zip file or sound folder here") : t("Drop your .zip file or photo folder here")) : t("Drop your .csv file here")}</Text>
                          <Text size="sm" c="dimmed">{upload ? upload.summary : t("or click to choose one")}</Text>
                        </Stack>
                      </Dropzone>
                      {archive && (
                        <>
                          <input ref={folder} type="file" multiple hidden {...{ webkitdirectory: "" }} onChange={(e) => { const fs = Array.from(e.currentTarget.files ?? []); void pick(fs as FileWithPath[]); e.currentTarget.value = ""; }} />
                          <Button variant="default" leftSection={<IconFolder size={18} />} className="self-start" onClick={() => folder.current?.click()}>{t("Choose a folder instead")}</Button>
                          {dataType === "boxes" && (
                            <>
                              <Button variant="light" leftSection={<IconBoxMultiple size={18} />} className="self-start" onClick={openMarker}>{t("Draw the boxes here")}</Button>
                              <Text size="xs" c="dimmed">{t("No boxes.csv? Pick your photos and drag a box over each defect, right here.")}</Text>
                              <Modal opened={marking} onClose={closeMarker} title={t("Draw a box over each defect")} size="xl" keepMounted>
                                <BoxMarker onDone={(bytesOf, summary) => { reset(); setFileError(undefined); setUpload({ name: "boxes.zip", size: bytesOf.length, file: new Blob([bytesOf as BlobPart]), columns: [], rows: [], summary, zip: true }); closeMarker(); }} />
                              </Modal>
                            </>
                          )}
                        </>
                      )}
                      {small.making && <Shrinking making={small.making} onStop={small.stop} />}
                      {upload?.side && <Text size="xs" c="dimmed">{t("The longer side of each photo is now at most {side} dots, which is plenty for most models. If you look for tiny defects, pick photos that come to at most {MaxZip}, and mimir sends them as they are.", { side: upload.side.toLocaleString(), MaxZip: bytes(MaxZip) })}</Text>}
                      {fileError && <Alert color="red" icon={<IconAlertCircle />}>{fileError}</Alert>}
                      {upload && !archive && (tpl
                        ? <Preview columns={upload.columns} rows={upload.rows.slice(0, 5)} />
                        : <ColumnPicker columns={upload.columns} rows={upload.rows} total={upload.total} role={role} want={want} value={target} onChange={(v) => { setTarget(v); reset(); }} />)}
                    </Stack>
                  )}
                </Choice>
                {canConnect && (
                  <Choice value="database" icon={<IconDatabase size={22} />} title={t("From a database or web API")} hint={tpl ? t("We start the query for you. It can keep learning as rows change.") : t("Pick the rows from a saved connection. They become the examples, and the model can keep learning as they change.")}>
                    {source === "database" && (
                      <Stack mt="sm" gap="sm">
                        <ConnectionPicker only={["database", "webapi"]} value={connId} onChange={(id, c) => { setConnId(id); setConnKind(c?.kind ?? ""); tested.reset(); reset(); }} />
                        {connId && (connKind === "webapi" ? (
                          <TextInput label={t("Path")} description={t("Added to the connection's address. The answer can be JSON or CSV; mimir finds the list of rows in it.")} placeholder="/orders?status=done" value={query} onChange={(e) => { setQuery(e.currentTarget.value); tested.reset(); reset(); }} classNames={{ input: "font-mono" }} />
                        ) : (
                          <QueryEditor connectionId={connId} query={query} onQuery={(q) => { setQuery(q); tested.reset(); reset(); }} target={target} keepLearning={repeat !== "0"}
                            names={tpl?.columns.map((c) => c.name)}
                            label={tpl ? t("Query, started from the template") : t("Query")} description={tpl ? t("Change the table and column names to match your database.") : t("One row per example: the columns to learn from, plus the answer column.")}
                            placeholder="SELECT weight_grams, height_cm, sweetness, fruit FROM harvest" />
                        ))}
                        <Group><Button variant="default" loading={tested.isPending} disabled={!connId || !query.trim()} onClick={() => tested.mutate({ connection: { connectionId: connId }, query })}>{connKind === "webapi" ? t("Read it") : t("Try the query")}</Button></Group>
                        {tested.error && <Alert color="red" icon={<IconAlertCircle />}>{message(tested.error)}</Alert>}
                        {tested.data && (
                          <>
                            <Alert color="teal" icon={<IconCheck />}>{tested.data.rows.toLocaleString()}{" "}{t("rows,")}{" "}{tested.data.columns.length}{" "}{t("columns.")}</Alert>
                            {tpl
                              ? <Preview columns={tested.data.columns} rows={tested.data.sample.map((r) => r.values)} />
                              : <ColumnPicker columns={tested.data.columns} rows={tested.data.sample.map((r) => r.values)} total={Number(tested.data.rows)} role={role} want={want} value={target} onChange={setTarget} />}
                            <TextInput label={t("Name these examples")} placeholder={t("Harvest from the shop database")} maxLength={100} value={examplesName} onChange={(e) => setExamplesName(e.currentTarget.value)} />
                          </>
                        )}
                      </Stack>
                    )}
                  </Choice>
                )}
                {canStore && (
                  <Choice value="storage" icon={<IconBucket size={22} />} title={t("From storage")} hint={archive ? (dataType === "sounds" ? t("Read a .zip, or a folder of sounds, from Cloudflare R2, AWS S3 or other S3-compatible storage.") : t("Read a .zip, or a folder of photos, from Cloudflare R2, AWS S3 or other S3-compatible storage.")) : t("Read a .csv, or a folder of them, from Cloudflare R2, AWS S3 or other S3-compatible storage. The model can keep learning as new files land.")}>
                    {source === "storage" && (
                      <Stack mt="sm" gap="sm">
                        <ConnectionPicker only={["storage"]} value={bucketConn?.id ?? ""} onChange={(_, c) => { setBucketConn(c); looked.reset(); reset(); }} />
                        <TextInput
                          label={t("File or folder")}
                          placeholder={dataType === "sounds" ? "sounds/machines/" : archive ? "photos/pets/" : "exports/sales.csv"}
                          description={archive
                            ? (dataType === "photos" || dataType === "sounds" ? t("A .zip, or a folder with one folder of {dataType} per answer inside.", { dataType }) : dataType === "boxes" ? t("A .zip, or a folder holding boxes.csv and the photos it names.") : t("A .zip, or a folder holding data.csv and the photos it names."))
                            : t("A .csv file, or a folder of .csv files with the same header row. Empty reads the whole bucket.")}
                          value={bucketPath}
                          onChange={(e) => { setBucketPath(e.currentTarget.value); looked.reset(); reset(); }}
                          classNames={{ input: "font-mono" }}
                        />
                        <Group><Button variant="default" loading={looked.isPending} disabled={!bucketConn} onClick={() => looked.mutate({ bucket: { connectionId: bucketConn?.id ?? "" }, path: bucketPath.trim(), kind: kindToMake })}>{t("Look in the bucket")}</Button></Group>
                        {looked.error && <Alert color="red" icon={<IconAlertCircle />}>{message(looked.error)}</Alert>}
                        {looked.data && (
                          <>
                            <Alert color="teal" icon={<IconCheck />}>
                              {looked.data.files === 1n ? t("1 file") : t("{n1} files", { n1: looked.data.files.toLocaleString() })}, {bytes(Number(looked.data.sizeBytes))}{looked.data.columns.length > 0 && t(": {rows} rows, {columns} columns", { rows: looked.data.rows.toLocaleString(), columns: looked.data.columns.length })}.
                              {looked.data.columns.length === 0 && looked.data.names.length > 0 && <Text size="xs" c="dimmed" mt={4} className="font-mono">{looked.data.names.slice(0, 5).join(", ")}{looked.data.files > 5n ? ", …" : ""}</Text>}
                            </Alert>
                            {looked.data.columns.length > 0 && (
                              <>
                                {tpl
                                  ? <Preview columns={looked.data.columns} rows={looked.data.sample.map((r) => r.values)} />
                                  : <ColumnPicker columns={looked.data.columns} rows={looked.data.sample.map((r) => r.values)} total={Number(looked.data.rows)} role={role} want={want} value={target} onChange={setTarget} />}
                              </>
                            )}
                            <TextInput label={t("Name these examples")} placeholder={`${bucketConn?.settings?.bucket || "bucket"}/${bucketPath}`.replace(/\/+$/, "")} maxLength={100} value={examplesName} onChange={(e) => setExamplesName(e.currentTarget.value)} />
                          </>
                        )}
                      </Stack>
                    )}
                  </Choice>
                )}
                {tpl && !tpl.team && (
                  <Choice value="example" icon={<IconSparkles size={22} />} title={photos ? t("The example photos") : t("The example data")} hint={t("{n1}, made up. Good for a first look.", { n1: photos ? t("{n1} photos", { n1: tpl.folders.length * 60 }) : tpl.data === "photo_table" ? t("600 rows with photos") : t("2,000 rows") })}>{null}</Choice>
                )}
                {photos && !tpl && <Choice value="digits" icon={<IconNumbers size={22} />} title={t("Handwritten digits")} hint={t("70,000 pictures of the numbers 0 to 9, built in. Downloaded once on first use.")}>{null}</Choice>}
              </Stack>
            </Radio.Group>
            {send.sending && <div className="mt-4"><Sending sending={send.sending} onStop={send.stop} /></div>}
            {busy && !send.sending && !dataset && <Text size="sm" c="dimmed" mt="md">{t("Reading and checking your data…")}</Text>}
            {createDataset.error && <Alert mt="md" color="red" icon={<IconAlertCircle />}>{message(createDataset.error)}</Alert>}
            {checkDataset.error && <Alert mt="md" color="red" icon={<IconAlertCircle />}>{message(checkDataset.error)}</Alert>}
            {dataset && check && (
              <div className="mt-6">
                <DataCheck check={check} template={tpl?.id} photos={dataset.kind === DatasetKind.PHOTOS} sounds={dataset.kind === DatasetKind.SOUNDS} onMatch={match} onDate={tpl ? pickDate : undefined} busy={checkDataset.isPending} />
                {dataset.kind === DatasetKind.PHOTOS && dataset.skipped > 0n && !dataset.storage && (
                  <Group mt="md" justify="space-between" gap="sm" wrap="wrap">
                    <Text size="sm" className="min-w-0 flex-1 basis-60">{check.verdict === "bad" ? t("Sort your photos into folders first. You can teach a model from there.") : t("Your photos in no folder aren't learned from. You can sort them first, and teach a model from there.")}</Text>
                    <ButtonLink to="/datasets/$id" params={{ id: dataset.id }} variant={check.verdict === "bad" ? "filled" : "default"}>{t("Sort my photos")}</ButtonLink>
                  </Group>
                )}
              </div>
            )}
          </Stepper.Step>

          <Stepper.Step label={steps[1]} description={tpl ? t("And what it's for") : t("Pick the model type")}>
            {dataset && (
              <Alert mt="md" color="teal" icon={<IconCheck />}>
                {dataset.name}: {dataset.rows.toLocaleString()} {role ? t("rows") : t("examples")}{dataset.labels.length > 0 && !dataset.numberTarget && !role ? `, ${dataset.kind === DatasetKind.BOXES ? count(dataset.labels.length, "kind of thing to look for", "kinds of thing to look for") : count(dataset.labels.length, "possible answer")}` : ""}.
              </Alert>
            )}
            {dataset && presetArch && !dataset.architectures.includes(presetArch.name) && (
              <Alert mt="md" color="orange" variant="light" icon={<IconAlertTriangle />} title={t("These examples can't teach {title}", { title: asked?.title ?? presetArch.title })}>
                <Text size="sm">{asked?.learn?.data ?? presetArch.description}{" "}{t("Go back and pick other examples or another answer column, or choose what fits them on Build a model.")}</Text>
              </Alert>
            )}
            {gotShape && want && gotShape !== want && (
              <Alert mt="md" color="orange" variant="light" icon={<IconAlertTriangle />} title={t("You asked for {want}, but these examples give {got}", { want: wantWords(want), got: wantWords(gotShape) })}>
                <Text size="sm">{t("The answer column decides what the model answers. Go back and pick another answer column or other examples, or keep going and it will answer {got}.", { got: wantWords(gotShape) })}</Text>
              </Alert>
            )}
            {dataset?.kind === DatasetKind.TABLE && (
              <MakeRows key={dataset.id} dataset={dataset} from={sets.datasets.find((d) => d.id === dataset.madeFrom)} onMade={(d) => chose(d)} />
            )}
            {picked ? (
              <Card withBorder radius="md" mt="md" padding="md">
                <Text size="sm">{t("The template picked the kind of model for you:")}{" "}<b>{chosenArch?.title}</b>. {chosenArch?.description}</Text>
              </Card>
            ) : (
              <>
              {advisable && dataset && (
                <KindAdvice datasetId={dataset.id} number={!!dataset.numberTarget} goal={goal} onGoal={(g) => { setGoal(g); setTouched(false); }} advice={advice} chosen={arch}
                  onUse={(a) => { setArch(a); setTouched(true); }} />
              )}
              <Radio.Group value={arch} onChange={(v) => { setArch(v); setTouched(true); }} label={advisable ? t("The kind it will learn with") : t("What kind of model?")} description={advisable ? t("Change it here if you like. Best of several tries every kind while it teaches, and takes longer.") : allowed.length > 1 && (dataset?.kind === DatasetKind.PHOTOS || dataset?.kind === DatasetKind.BOXES) ? t("The recommended one is a good first choice for your photos. The others are for when you know what you want.") : allowed.length > 1 ? t("The recommended one suits most tables. The others are for when you know what you want, or want to see why it answers as it does.") : undefined} mt="md">
                <Stack gap="sm" mt="sm">
                  {ordered.filter((a) => moreKinds || allowed.length <= 2 || a.name === suggested || a.name === arch || a.startsFrom).map((a) => (
                    <Radio.Card key={a.name} value={a.name} radius="md" p="md">
                      <Group wrap="nowrap" align="flex-start">
                        <Radio.Indicator />
                        <div>
                          <Group gap="xs"><Text fw={600}>{a.title}</Text>{a.name === suggested && allowed.length > 1 && <Badge size="sm">{t("Recommended")}</Badge>}{a.startsFrom && <Badge size="sm" variant="light" color="blue">{t("Good with few photos")}</Badge>}{a.output === "number" && <Badge size="sm" variant="light" color="orange">{t("Answers a number")}</Badge>}{a.custom && <Badge size="sm" variant="light" color="grape">{t("Your own code")}</Badge>}{quick.has(a.name) && <Badge size="sm" variant="default">{dataset?.numberTarget ? t("Quick test: R² {v}", { v: quick.get(a.name)!.toFixed(2) }) : t("Quick test: {n} in 100", { n: Math.round(quick.get(a.name)! * 100) })}</Badge>}</Group>
                          {why(a) && <Text size="sm" fw={500} c="var(--mantine-color-teal-text)">{why(a)}</Text>}
                          <Text size="sm" c="dimmed">{a.description}</Text>
                          {advisable && (
                            <Anchor component="span" role="button" tabIndex={0} size="sm" mt={4} className="inline-block"
                              onClick={(e) => { e.preventDefault(); e.stopPropagation(); setGuide(a.name); }}
                              onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); e.stopPropagation(); setGuide(a.name); } }}>
                              {a.name === suggested ? t("How it works, and why it's recommended") : t("How it works")}
                            </Anchor>
                          )}
                        </div>
                      </Group>
                    </Radio.Card>
                  ))}
                  <ModelGuide arch={allowed.find((a) => a.name === guide)} opened={guide !== ""} onClose={() => setGuide("")}
                    recommended={guide === suggested} chosen={guide === arch} advice={advice} answer={dataset?.target ?? ""}
                    column={(dataset?.columns.find((c) => c.name !== dataset.target && c.kind === "number") ?? dataset?.columns.find((c) => c.name !== dataset.target))?.name ?? ""}
                    onUse={(name) => { setArch(name); setTouched(true); }} />
                  {allowed.length > 2 && (
                    <Button variant="subtle" size="compact-sm" className="self-start" onClick={toggleKinds}>
                      {moreKinds ? t("Show fewer kinds") : t("Choose another kind ({n1} more)", { n1: allowed.length - 1 })}
                    </Button>
                  )}
                </Stack>
              </Radio.Group>
              </>
            )}
            {chosenArch?.startsFrom && <StartsFrom of={chosenArch.startsFrom} />}
            {chosenArch && !chosenArch.learned && earlier.length > 0 && (
              <Select
                mt="md"
                label={t("Start from an earlier model")}
                description={t("It keeps what that model learned to see and learns these answers on top, so it needs fewer examples and less time.")}
                data={[{ value: "", label: t("No, start fresh") }, ...earlier.map((m) => ({ value: m.id, label: m.name }))]}
                value={startFrom}
                onChange={(v) => setStartFrom(v ?? "")}
                allowDeselect={false}
              />
            )}
            {chosenArch?.designable && dataset && (
              <ModelShape
                inputs={inputs}
                columns={dataset.columns.length > 0 ? dataset.columns.map((c) => c.name) : dataset.features}
                answers={answers}
                rows={Number(dataset.rows)}
                size={size}
                steps={shapeSteps}
                onChange={(sz, st) => { setSize(sz); setShapeSteps(st); }}
              />
            )}
            {alsoColumns.length > 0 && (
              <MultiSelect
                mt="md"
                label={pulls ? t("Which other details should it pull out?") : t("Which other numbers should it answer?")}
                description={pulls
                  ? t("It pulls out {answer} and these from each text. Each column holds the detail as its text writes it, or nothing when the text doesn't say.", { answer: dataset?.target ?? "" })
                  : t("It answers {answer} and these, all from one question. A question then leaves them out, so pick only numbers you won't know when you ask.", { answer: dataset?.target ?? "" })}
                placeholder={chosenAlso.length === 0 ? (pulls ? t("None, only {answer}", { answer: dataset?.target ?? "" }) : t("Pick at least one")) : undefined}
                data={alsoColumns}
                value={chosenAlso}
                onChange={setAlso}
                maxValues={8}
                searchable
                required={!pulls}
                error={needsAlso ? t("Pick at least one more number to answer.") : undefined}
              />
            )}
            {chosenArch?.daysOff && (
              <Stack gap={6} mt="md">
                <div>
                  <Text size="sm" fw={500}>{t("Days off (optional)")}</Text>
                  <Text size="xs" c="dimmed">{t("Holidays and other days nobody works, past and coming: one row per day off with date, and end_date for several days in a row. It learns what the days around them do, and forecasts the ones to come with that.")}</Text>
                </div>
                <CsvDrop file={daysOff} onFile={setDaysOff} hint={t("date, end_date, name")} />
                {daysOff && <DaysOffPreview csv={daysOff.csv} />}
              </Stack>
            )}
            {ruleColumns.length > 0 && (
              <Stack gap={4} mt="md">
                <UnstyledButton onClick={toggleRules} className="self-start text-sm text-[var(--mantine-color-teal-7)] underline">
                  {showRules ? t("Hide the up-or-down rules") : chosenRules.length > 0 ? t("Up-or-down rules ({n} set)", { n: chosenRules.length }) : t("Up-or-down rules")}
                </UnstyledButton>
                <Collapse expanded={showRules}>
                  <Text size="xs" c="dimmed" mt={4}>{t("Optional. If {answer} only ever goes one way as a number rises, set that rule here, and the model always keeps to it.", { answer: ruleAnswer })}</Text>
                  <Stack gap="xs" mt="sm">
                    {ruleColumns.map((c) => (
                      <Group key={c} justify="space-between" wrap="nowrap" gap="xs">
                        <Text size="sm" className="min-w-0 flex-1">{t("When {column} rises, {answer}:", { column: c, answer: ruleAnswer })}</Text>
                        <SegmentedControl
                          size="xs"
                          value={rules[c] ?? ""}
                          onChange={(v) => setRules({ ...rules, [c]: v })}
                          data={[{ value: "up", label: t("Goes up") }, { value: "", label: t("Either way") }, { value: "down", label: t("Goes down") }]}
                          aria-label={t("Which way {answer} goes as {column} rises", { answer: ruleAnswer, column: c })}
                        />
                      </Group>
                    ))}
                  </Stack>
                </Collapse>
              </Stack>
            )}
            <Stack mt="lg">
              <TextInput label={t("Name")} required maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
              <Textarea label={t("Description")} description={t("Optional. What is it for?")} maxLength={500} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} />
            </Stack>
          </Stepper.Step>

          <Stepper.Step label={steps[2]} description={t("Then start")}>
            {dataset?.kind === DatasetKind.TABLE && !tpl && !role && <div className="mt-4"><ScoredOn datasetId={dataset.id} /></div>}
            {chosenArch?.learned ? (
              <Text mt="md" size="sm">{chosenArch.title}{" "}{t("learns from the whole table in one go")}{chosenArch.target ? "" : t(", and stops on its own once more would not help")}{t(", so there is nothing to choose here.")}</Text>
            ) : (
            <Radio.Group value={preset} onChange={setPreset} label={t("How hard should it study?")} mt="md">
              <SimpleGrid cols={{ base: 1, sm: 3 }} mt="sm">
                {presets.map((p) => (
                  <Radio.Card key={p.value} value={p.value} radius="md" p="md" disabled={expert}>
                    <Group wrap="nowrap" align="flex-start">
                      <Radio.Indicator />
                      <div><Text fw={600}>{p.label}</Text><Text size="sm" c="dimmed">{timesOver(p.epochs, few)}{" "}{t("passes over the examples.")}{" "}{tpl && p.value === "normal" ? t("The template's pick.") : p.hint}</Text></div>
                    </Group>
                  </Radio.Card>
                ))}
              </SimpleGrid>
            </Radio.Group>
            )}
            {balanceable && (
              <Switch
                mt="lg"
                checked={balanced}
                onChange={(e) => setBalance(e.currentTarget.checked)}
                label={t("Make up extra rows of the rarer answers")}
                description={t("When one answer is much rarer than the others, the model can learn to ignore it. This makes up new rows of each rarer answer, between real rows that have it, until every answer has as many as the most common one. The rows kept aside for scoring stay real.")}
              />
            )}
            {weighable && (!foldered || far || expert) && (
              <Switch
                mt="lg"
                checked={balanced}
                onChange={(e) => setBalance(e.currentTarget.checked)}
                label={foldered ? t("Learn the small folders as well as the big ones") : t("Learn the rarer answers as well as the common ones")}
                description={<>
                  {far && <>{dataset.kind === DatasetKind.SOUNDS ? t("{most} has {times} times as many sounds as {least}.", far) : t("{most} has {times} times as many photos as {least}.", far)}{" "}</>}
                  {foldered
                    ? t("A model leans towards the answer it sees most. With this on, each one in a small folder counts for more, so the model finds more of the rare ones. It is then wrong a little more often about the common ones.")
                    : t("A model leans towards the answer it sees most. With this on, each example of a rare answer counts for more, so the model finds more of the rare ones. It is then wrong a little more often about the common ones.")}
                </>}
              />
            )}
            {togetherColumns.length > 0 && (
              <Select
                mt="lg"
                label={t("Keep rows of the same one together")}
                description={t("When the same customer, patient or machine has several rows, pick the column that says which. The model is then scored only on ones it never saw, so the score says how it does on new ones. Without it, the model can remember them, and the score comes out too high.")}
                placeholder={t("Every row is a different one")}
                data={togetherColumns}
                value={together}
                onChange={setTogether}
                clearable
                searchable
              />
            )}
            {learnsAll && (
              <Switch
                mt="lg"
                checked={learnAll}
                onChange={(e) => setLearnAll(e.currentTarget.checked)}
                label={t("Learn from every row at the end")}
                description={<>
                  {t("Once it is scored on the rows kept aside, it learns once more from all the rows, those too, so none go unused. The scores stay the ones from before. It takes about twice as long, and isn't done when the run is split between workers.")}
                  {!chosenArch?.learned && <>{" "}{t("When it keeps learning, each pass then starts from scratch, as the version before knows the rows it is scored on.")}</>}
                </>}
              />
            )}
            {closeable && !boxed && (
              <Switch
                mt="lg"
                checked={closely}
                onChange={(e) => setClosely(e.currentTarget.checked)}
                label={t("Look closely")}
                description={t("For small things in big photos, such as scratches, dents or stains. The model looks at each photo piece by piece at full detail, instead of the whole photo shrunk to 48 by 48 pixels. A photo's answer is then its pieces' answers together. Teaching and answers take longer.")}
              />
            )}
            {closeable && boxed && (
              <Text mt="lg" size="sm" c="dimmed">{t("The model looks at each photo closely, piece by piece at full detail, and your boxes say which pieces show a thing. The rest of each photo learns to be \"normal\". A photo's answer is its least normal piece, with boxes around the pieces that show something.")}</Text>
            )}
            {closeable && (boxed || closely) && (
              <NumberInput
                mt="sm"
                maw={320}
                label={t("Piece size, in pixels")}
                description={boxed ? t("Leave it empty to fit the pieces to your boxes: twice the size of a usual box.") : t("About twice the size of the smallest thing to find. Empty is 96.")}
                min={16}
                max={4096}
                allowDecimal={false}
                value={piece}
                onChange={setPiece}
              />
            )}
            <UnstyledButton mt="md" onClick={toggle} className="text-sm text-[var(--mantine-color-teal-7)] underline">{expert ? t("Hide expert settings") : t("Expert settings")}</UnstyledButton>
            <Collapse expanded={expert}>
              <SimpleGrid cols={{ base: 1, sm: 2 }} mt="sm">
                {!chosenArch?.learned && (
                  <>
                    <NumberInput label={t("Passes over the examples")} description={t("Epochs")} min={1} max={1000} value={epochs} onChange={setEpochs} />
                    <NumberInput label={t("Examples per step")} description={t("Batch size")} min={1} max={4096} value={batch} onChange={setBatch} />
                    <NumberInput label={t("Learning rate")} description={t("How big each adjustment is")} min={0.000001} max={1} step={chosenArch?.learningRate ? 0.0001 : 0.0005} decimalScale={6} value={rate} onChange={setRate} />
                  </>
                )}
                <NumberInput label={t("Kept aside for scoring")} description={t("Percent of examples the model never learns from, used to measure it honestly")} min={0} max={50} suffix="%" value={holdOut} onChange={setHoldOut} />
              </SimpleGrid>
              {chosenArch?.splits && workers.length > 0 && !runOn && (
                <div className="mt-4 max-w-xl">
                  <RunWorkers arch={chosenArch} rows={Number(keep > 0n ? keep : dataset?.rows ?? 0n)} workers={workers} value={runWorkers} onChange={setRunWorkers}
                    run={dataset && { ...ahead, epochs: passes }} />
                </div>
              )}
            </Collapse>
            {workers.length > 0 && (
              <div className="mt-6 max-w-md">
                <WorkerSelect
                  workers={workers}
                  value={runOn}
                  onChange={setRunOn}
                  forTraining
                  label={t("Train on")}
                  description={runOn ? (workers.find((w) => w.id === runOn)?.trainingOnly ? t("It trains there; the model then answers wherever there's room. If it's offline, the run waits for it.") : t("It trains there and answers there afterwards. If it's offline, the run waits for it.")) : t("The least busy worker that can teach starts it.")}
                />
              </div>
            )}
            {fromQuery && (
              <Stack gap={4} mt="lg">
                <Text fw={500} size="sm">{t("Keep learning")}</Text>
                <Text size="xs" c="dimmed">{dataset?.storage ? t("Read the files again on a schedule") : t("Run the query again on a schedule")}{" "}{t("and continue teaching the same model with the new rows. The model is only replaced when the new pass scores at least as well.")}</Text>
                <SegmentedControl value={repeat} onChange={setRepeat} data={repeatChoicesFor(waitRows)} className="self-start" />
                {repeat !== "0" && (
                  <NumberInput
                    mt="xs"
                    maw={320}
                    label={t("Wait for new rows")}
                    description={waitRows > 0 ? t("It looks {n1} and only learns again once there are {n2} more rows than last time.", { n1: repeatChoices.find((c) => c.value === repeat)!.label.toLowerCase(), n2: waitRows.toLocaleString() }) : t("0 learns on every schedule. Set a number to learn only once that many new rows have arrived.")}
                    min={0}
                    max={1_000_000_000}
                    step={100}
                    thousandSeparator=","
                    value={minRows}
                    onChange={(v) => {
                      setMinRows(v);
                      if (!(Number(v) > 0) && repeat === "900") setRepeat("3600");
                    }}
                  />
                )}
              </Stack>
            )}
            {dataset && arch && <RunEstimate run={{ ...ahead, epochs: passes }}
              titleOf={(n) => archs.architectures.find((a) => a.name === n)?.title ?? n}
              onPick={(n) => { setArch(n); setTouched(true); }} />}
            <Text size="sm" c="dimmed" mt="md">
              {t("{name} will learn from {rows} examples {how}{repeat}.", {
                name: name || t("The model"),
                rows: (keep > 0n ? keep : dataset?.rows)?.toLocaleString(),
                how: chosenArch?.learned ? t("in one go") : t("over {chosenEpochs} passes", { chosenEpochs }),
                repeat: fromQuery && repeat !== "0" ? t(", then keep learning {n1}{n2}", { n1: repeatChoices.find((c) => c.value === repeat)!.label.toLowerCase(), n2: waitRows > 0 ? t(" once {n1} new rows are in", { n1: waitRows.toLocaleString() }) : "" }) : "",
              })}{" "}{archive ? t("When it's done you can try it with one photo, or send it new ones from your apps.") : t("When it's done you can try it with one row, or send it new ones from your apps.")}{" "}{t("You can stop it any time and pick up later.")}</Text>
            {givesAway.length > 0 && (
              <Alert mt="md" color="orange" icon={<IconAlertTriangle />} title={givesAway.length === 1 ? t("A column may give the answer away") : t("Some columns may give the answer away")}>
                <Text size="sm">{t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: givesAway.join(", ") })}{" "}{t("Otherwise the model scores well here and poorly in use.")}</Text>
                <Checkbox mt="sm" checked={giveawayChecked} onChange={(e) => setGiveawayChecked(e.currentTarget.checked)}
                  label={givesAway.length === 1 ? t("I checked it: it is known before the answer, so teach with it.") : t("I checked them: they are known before the answer, so teach with them.")} />
              </Alert>
            )}
            {createJob.error && <Alert mt="md" color="red" icon={<IconAlertCircle />}>{message(createJob.error)}</Alert>}
          </Stepper.Step>
        </Stepper>

        <Group justify="space-between" mt="xl">
          {step === 0 && tpl
            ? <ButtonLink variant="default" to="/templates/$id" params={{ id: tpl.id }}>{t("Back")}</ButtonLink>
            : <Button variant="default" onClick={() => setStep(step - 1)} disabled={step === 0 || createJob.isPending}>{t("Back")}</Button>}
          {step === 0 && (
            <Button onClick={next} loading={busy} disabled={!ready0}>
              {dataset ? (check?.verdict === "bad" ? t("Fix the data first") : t("Continue")) : source === "existing" && !tpl ? t("Next") : t("Check my data")}
            </Button>
          )}
          {step === 1 && <Button onClick={() => setStep(2)} disabled={!arch || !name.trim() || needsAlso}>{t("Continue")}</Button>}
          {step === 2 && <Button loading={createJob.isPending} disabled={!dataset || !arch || !name.trim() || needsAlso || (givesAway.length > 0 && !giveawayChecked)} onClick={start}>{t("Start teaching")}</Button>}
        </Group>
      </Card>
      {!tpl && (
        <Text size="sm" c="dimmed">{t("Not sure how to shape your data?")}{" "}<Link to="/templates" search={dataType ? { data: dataType } : {}}>{t("Start from a template")}</Link>.
        </Text>
      )}
    </Page>
  );
}

const wantWords = (s: Shape) => s === "yes_no" ? t("a yes or no") : s === "group" ? t("a group") : t("a number");

// guessTarget picks the answer column to start with, from what the first
// rows hold: for a recommender the column that looks like the item, for a
// decision model the one that looks like the action, otherwise the last
// column that can be an answer.
function guessTarget(columns: string[], rows: string[][], role: Role, want?: Shape) {
  return guess(profile({ columns, rows }), role, want);
}

// canAnswer reports whether target can be the answer column, from what
// the first rows hold: not an ID, a date or an empty column. A model that
// reads every column needs none.
function canAnswer(columns: string[], rows: string[][], target: string, role: Role) {
  if (role === "none") return true;
  const c = profile({ columns, rows }).find((c) => c.name === target);
  return !!c && answer(c, role).level !== "bad";
}

// Preview shows the first rows of a table a template will match.
function Preview({ columns, rows }: { columns: string[]; rows: string[][] }) {
  return (
    <Table.ScrollContainer minWidth={300}>
      <Table fz="xs" withTableBorder>
        <Table.Thead><Table.Tr>{columns.map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
        <Table.Tbody>{rows.map((r, i) => <Table.Tr key={i}>{r.map((v, k) => <Table.Td key={k}>{v}</Table.Td>)}</Table.Tr>)}</Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}

function archiveKind(k: DatasetKind) {
  return k === DatasetKind.PHOTOS || k === DatasetKind.PHOTO_TABLE || k === DatasetKind.MNIST;
}

function Choice({ value, icon, title, hint, children }: { value: Source; icon: React.ReactNode; title: string; hint: string; children: React.ReactNode }) {
  return (
    <Radio.Card value={value} radius="md" p="md">
      <Group wrap="nowrap" align="flex-start">
        <Radio.Indicator />
        <div className="min-w-0 flex-1">
          <Group gap="xs">{icon}<Text fw={600}>{title}</Text></Group>
          <Text size="sm" c="dimmed">{hint}</Text>
          {/* What sits inside a card, such as the SQL editor or a list,
              keeps its own keys: the card moves to the next choice on any
              arrow key, even one pressed in a window opened from here. */}
          <div onClick={(e) => e.stopPropagation()} onKeyDown={(e) => { if (e.key.startsWith("Arrow")) e.stopPropagation(); }}>{children}</div>
        </div>
      </Group>
    </Radio.Card>
  );
}
