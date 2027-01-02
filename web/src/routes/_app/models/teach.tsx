import { useMutation, useQuery as useRPC } from "@connectrpc/connect-query";
import { Alert, Anchor, Button, Checkbox, Title, Modal, MultiSelect, NumberInput, SegmentedControl, Select, Stack, Switch, Table, Text, Textarea, TextInput } from "@mantine/core";
import { Dropzone, type FileWithPath } from "@mantine/dropzone";
import { useDisclosure } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconBoxMultiple, IconBucket, IconCheck, IconDatabase, IconFileSpreadsheet, IconFileZip, IconFolder, IconNumbers, IconSparkles, IconTable } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, linkOptions, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import type { SavedConnection } from "../../../api/gen/mimir/v1/connection_pb";
import type { DataCheck as Check } from "../../../api/gen/mimir/v1/template_pb";
import { DatasetKind, DatasetService, MediaView, TrainingService, type Dataset, type Fetch, type RowMatch } from "../../../api/gen/mimir/v1/training_pb";
import { adviseKind, allDatasetQueries, allTrainingQueries, datasetRows, listArchitectures, listDatasets, listMedia, listModels, listTemplates, profileDataset, whoAmI } from "../../../api/queries";
import { ColumnPicker } from "../../../components/ColumnPicker";
import { ConnectionPicker } from "../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../components/CsvDrop";
import { DaysOffPreview } from "../../../components/DaysOff";
import { QueryEditor } from "../../../components/QueryBuilder";
import { DataCheck } from "../../../components/DataCheck";
import { ProfileView, type FixTools, type NewFix } from "../../../components/DataProfile";
import { Acts, Bars, Facts, Fold, GoLine, Grid, Lines, Line, More, Note, Pane, Pick, Pills, Says, Side, Small, StepPage, Switcher, Tag, Wide } from "../../../components/kit";
import { MakeRows } from "../../../components/MakeRows";
import { adviceScores, KindAdvice, reasonText, type Goal } from "../../../components/KindAdvice";
import { ModelGuide } from "../../../components/ModelGuide";
import { ModelShape } from "../../../components/ModelShape";
import { ButtonLink } from "../../../components/links";
import { useWorkerChoices, WorkerSelect } from "../../../components/Placement";
import { Fetched, Fetching, useFetching } from "../../../components/Fetching";
import { RunEstimate } from "../../../components/RunEstimate";
import { RunWorkers } from "../../../components/RunWorkers";
import { ScoredOn } from "../../../components/ScoredOn";
import { Sending, useSending } from "../../../components/Sending";
import { canKeep, type Packed, Shrinking, usePacking } from "../../../components/Shrinking";
import { StartsFrom } from "../../../components/StartsFrom";
import { fewPhotos, usual } from "../../../lib/algorithms";
import { answer, guess, parse, profile, roleOf, type Role, type Shape } from "../../../lib/csv";
import { lopsided } from "../../../lib/folders";
import { goalOf, goals } from "../../../lib/goals";
import { handoffOf } from "../../../lib/handoff";
import { ago, bytes } from "../../../lib/format";
import { categoryLabel, count, dataTypeOf, dataTypeOfKind, dataTypes, datasetKindOf, kindLabel, type DataType } from "../../../lib/templates";
import { layersOf, type Size, type Step } from "../../../lib/shape";
import { steps, type StepId } from "../../../lib/steps";
import { keepPlace } from "../../../lib/unfinished";
import { repeatChoices, repeatChoicesFor, timesOver } from "../../../lib/training";
import { discard } from "../../../lib/upload";
import { isZip, MaxZipWords, pathOf } from "../../../lib/zip";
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
    // step is the step of the five on this page that is open.
    step: z.enum(["collect", "clean", "split", "prepare", "train"]).optional(),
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
type Upload = { name: string; size: number; file: Blob; columns: string[]; rows: string[][]; total?: number; summary: string; zip: boolean; side?: number; whole?: File[] };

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
  const { data: sets } = useSuspenseQuery(listDatasets);
  // Examples named in the address say what they look like themselves.
  const named = sets.datasets.find((d) => d.id === search.dataset);
  const data = (tpl?.data ?? search.data ?? (named ? dataTypeOfKind(named.kind)[0] : undefined)) as DataType | undefined;
  if (!data) return <PickData />;
  // A model type picked later, such as from an idea on Clean, reads the
  // examples again for it.
  return <Wizard key={`${tpl?.id}-${data}-${search.arch ?? ""}`} data={data} />;
}

// PickData asks what the examples look like before anything else.
function PickData() {
  const { data: templates } = useSuspenseQuery(listTemplates);
  const [picked, setPicked] = useState<DataType>("table");
  const d = dataTypeOf(picked);
  const fits = templates.templates.filter((tm) => tm.data === picked);
  const label = (id: string) => categoryLabel(templates.categories, id);
  return (
    <StepPage step="collect" title={t("What do your examples look like?")} intro={t("Pick the closest one. You can change it later.")}
      back={{ to: linkOptions({ to: "/models/build" }) }}
      next={{ label: d.scratch, to: linkOptions({ to: "/models/teach", search: { data: picked } }) }}>
      <>
        <Pane title={t("Your examples")}>
          <div role="radiogroup" aria-label={t("What do your examples look like?")}>
            <Grid min={240}>
              {dataTypes.map((kind) => (
                <Pick key={kind.id} on={picked === kind.id} onPick={() => setPicked(kind.id)} title={kind.title}
                  text={<>{kind.hint}{" "}{t("For example:")}{" "}{kind.examples}</>}>
                  <pre aria-hidden="true" className="m-0 bg-[var(--mimir-sunken)] mt-2 overflow-x-auto whitespace-pre rounded-lg p-2.5 font-mono text-xs leading-relaxed">{kind.pic}</pre>
                </Pick>
              ))}
            </Grid>
          </div>
        </Pane>
        <Pane title={t("Start from a template for {kind}", { kind: d.title.toLowerCase() })}
          end={<ButtonLink to="/templates" search={{ data: picked }} variant="default">{t("See all {n} templates for this", { n: fits.length })}</ButtonLink>}>
          <Grid min={260}>
            {fits.slice(0, 6).map((tm) => (
              <GoLine key={tm.id} to={linkOptions({ to: "/templates/$id", params: { id: tm.id } })} title={tm.name} text={`${label(tm.category)} · ${kindLabel(tm.kind)}`} />
            ))}
          </Grid>
          {fits.length === 0 && <Says>{t("No template for this yet. Start from your own examples.")}</Says>}
        </Pane>
      </>
    </StepPage>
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
  // now is the step that is open; it is in the address, so Back in the
  // browser and a reload keep it.
  const now: StepId = search.step ?? "collect";
  const go = (step: StepId, datasetId?: string) => void navigate({ to: "/models/teach", search: (cur) => ({ ...cur, step: step === "collect" ? undefined : step as Exclude<StepId, "collect" | "evaluate" | "serve" | "monitor">, ...(datasetId ? { dataset: datasetId } : {}) }) });
  const given = fitting.find((d) => d.id === search.dataset);
  const [source, setSource] = useState<Source>(given ? "existing" : search.example && tpl && !tpl.team ? "example" : fitting.length > 0 && !tpl ? "existing" : "upload");
  const [existing, setExisting] = useState(given?.id ?? fitting[0]?.id ?? "");
  const [upload, setUpload] = useState<Upload>();
  const [target, setTarget] = useState("");
  const [fileError, setFileError] = useState<string>();
  const pack = usePacking();
  const send = useSending();
  const [dataset, setDataset] = useState<Dataset>();
  const [check, setCheck] = useState<Check>();
  const [arch, setArch] = useState("");
  // goal is what matters most when picking a kind for a table; touched
  // says the person picked a kind, so the recommendation no longer moves it.
  const [goal, setGoal] = useState<Goal>("best");
  // A model type named in the address counts as picked, so the advice
  // does not swap it for its own.
  const [touched, setTouched] = useState(!!search.arch);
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
  // What came of photos or sounds that the server read from storage by itself.
  const [fetched, setFetched] = useState<Fetch>();
  const fetching = useFetching(kindToMake, archive && canStore, (f) => {
    setFetched(f);
    checkDataset.mutate({ datasetId: f.datasetId, templateId: tpl?.id ?? "" });
  });
  useEffect(() => { if (fetching.fetching) setSource("storage"); }, [!!fetching.fetching]); // eslint-disable-line react-hooks/exhaustive-deps
  // restoring says the examples are being read again for a page opened at a
  // later step, such as after a reload, so the step stays as it is.
  const restoring = useRef(false);
  useEffect(() => {
    if (now === "collect" || !given || restoring.current) return;
    restoring.current = true;
    checkDataset.mutate({ datasetId: given.id, templateId: tpl?.id ?? "" });
    // Only once, for the examples named in the address when the page opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // A model type the check says these examples can answer opens on Train
  // with the same examples; one they can't teach as they are opens its goal.
  const kindLink = (title: string) => {
    const a = archs.architectures.find((x) => x.title === title);
    if (!a) return undefined;
    if (dataset?.architectures.includes(a.name)) {
      return <Anchor fw={650} renderRoot={(props) => <Link {...props} to="/models/teach" search={{ data: dataType, dataset: dataset.id, arch: a.name, step: "train" }} />}>{title}</Anchor>;
    }
    const g = goals.find((x) => x.arch === a.name);
    return g ? <Anchor fw={650} renderRoot={(props) => <Link {...props} to="/models/build/$goal" params={{ goal: g.id }} />}>{title}</Anchor> : undefined;
  };
  // A fix from the profile changes the table; it is checked again after.
  const fix = useMutation(DatasetService.method.fixDataset, {
    onSuccess: async (res, req) => {
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      const nd = res.dataset;
      if (!nd) return;
      const back = (req.fixes?.length ?? 0) < (dataset?.fixes.length ?? 0);
      notifications.show({ color: "teal", message: back ? t("Fix taken back. {name} now holds {rows}.", { name: nd.name, rows: count(Number(nd.rows), "row") }) : t("Fixed. {name} now holds {rows}.", { name: nd.name, rows: count(Number(nd.rows), "row") }) });
      restoring.current = true;
      checkDataset.mutate({ datasetId: nd.id, templateId: tpl?.id ?? "" });
    },
  });
  // The rows behind something the profile found, shown in a window.
  const [rowsOf, setRowsOf] = useState<{ match: Pick<RowMatch, "finding" | "column" | "values">; title: string }>();
  const createJob = useMutation(TrainingService.method.createJob, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      keepPlace();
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
    // Once read, the examples are checked in the next step; a page opened
    // again at a later step stays there.
    if (restoring.current) restoring.current = false;
    else go("clean", d.id);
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
    fetching.clear();
    setFetched(undefined);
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
    await packUp(files, () => pack.run(files, dataType === "photos" || dataType === "photo_table"));
  }

  // packUp makes the ZIP to send of a ZIP, of a dropped folder or of some files.
  async function packUp(files: File[], packing: () => Promise<Packed | undefined>) {
    setUpload(undefined);
    const total = files.reduce((n, f) => n + f.size, 0);
    const folders = new Set(files.map((f) => pathOf(f).split("/").slice(0, -1).join("/")).filter(Boolean));
    try {
      const made = await packing();
      if (!made) return;
      const now = made.file.size;
      const summary = made.smaller ? t("{count} photos, made smaller from {before} to {now}", { count: made.smaller.count.toLocaleString(), before: bytes(total), now: bytes(now) })
        : isZip(files) ? bytes(total)
        : t("{n1} files in {n2} folders", { n1: files.length.toLocaleString(), n2: folders.size.toLocaleString() });
      const name = isZip(files) ? files[0]!.name : `${pathOf(files[0]!).split("/")[0] || "photos"}.zip`;
      setUpload({ name, size: now, file: made.file, columns: [], rows: [], summary, zip: true, side: made.smaller?.side, whole: made.smaller && canKeep(files) ? files : undefined });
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
    if (dataset) return go("clean");
    const templateId = tpl?.id ?? "";
    if (source === "existing") {
      // Data already here is checked on its own, or against the template.
      const d = sets.datasets.find((d) => d.id === existing);
      if (d) checkDataset.mutate({ datasetId: d.id, templateId });
    } else if (source === "database" && (tested.data || tpl)) {
      createDataset.mutate({ name: examplesName.trim() || (tpl ? t("{name} data", { name: tpl.name }) : t("Examples from a query")), kind: DatasetKind.TABLE, connection: { connectionId: connId }, query, target: tpl ? "" : target, templateId });
    } else if (source === "storage") {
      const where = `${bucketConn?.settings?.bucket ?? ""}/${bucketPath.trim().replace(/^\/+/, "")}`.replace(/\/+$/, "");
      const from = { name: examplesName.trim() || where, kind: kindToMake, bucket: { connectionId: bucketConn?.id ?? "" }, path: bucketPath.trim(), templateId };
      if (archive) void fetching.start(from);
      else createDataset.mutate({ ...from, target: tpl ? "" : target });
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
  const busy = !!send.sending || fetching.busy || createDataset.isPending || checkDataset.isPending;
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
  const learnsAll = dataset?.kind === DatasetKind.TABLE && chosenArch?.input === "table" && (chosenArch.output === "class" || chosenArch.output === "number") && Number(holdOut) > 0;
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
  const togetherColumns = chosenArch?.keepsTogether && dataset && Number(holdOut) > 0
    ? dataset.columns.filter((c) => c.name !== dataset.target && c.kind !== "photo").map((c) => c.name)
    : [];
  // The run as it is set up so far, to ask beforehand how long it takes and
  // how much memory.
  const ahead = {
    architecture: arch, datasetId: dataset?.id ?? "",
    balance: balanced, learnAll: learnsAll && learnAll, also: chosenAlso,
    holdOut: Number(holdOut) / 100,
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
      epochs: chosenEpochs, batchSize: expert ? Number(batch) : 0, learningRate: expert ? Number(rate) : 0, holdOut: Number(holdOut) / 100, balance: balanced, learnAll: learnsAll && learnAll, lookClosely, keepTogether: together && togetherColumns.includes(together) ? together : "",
      layers: chosenArch?.designable ? layersOf(size, shapeSteps, inputs) : [],
      rules: chosenRules,
      also: chosenAlso,
      daysOffCsv: chosenArch?.daysOff ? daysOff?.csv : undefined,
      // Only when the run may go to any worker; one placed on a worker stays there.
      workers: expert && chosenArch?.splits && !runOn ? runWorkers : 0,
    },
  });
  // Home offers to go on where someone stopped, once the examples are saved.
  useEffect(() => {
    if (dataset && now !== "collect") keepPlace({ name: name.trim() || dataset.name, step: now, href: `${window.location.pathname}${window.location.search}` });
  }, [dataset?.id, now]); // eslint-disable-line react-hooks/exhaustive-deps
  // Only a table of its own can be fixed here: not a version, nor rows mimir
  // builds from a history.
  const fixable = !!dataset && dataset.kind === DatasetKind.TABLE && !dataset.versionOf && dataset.origin !== "history";
  const tools: FixTools | undefined = fixable && dataset ? {
    fixes: dataset.fixes, answer: dataset.target, busy: fix.isPending || checkDataset.isPending,
    onFix: (fixes: NewFix[]) => fix.mutate({ id: dataset.id, fixes: fixes.map((f) => ({ kind: f.kind, column: f.column, values: f.values })) }),
    onShow: (m, title) => setRowsOf({ match: m, title }),
  } : undefined;
  const shown = useQuery({ ...datasetRows(dataset?.id ?? "", 0, 50, rowsOf?.match), enabled: !!rowsOf && !!dataset });
  const dt = dataTypeOf(dataType);
  const uploadTitle = { table: t("A file on my computer"), text: t("A table with text from my computer"), photos: t("Photos on my computer"), photo_table: t("A ZIP on my computer"), sounds: t("Sounds on my computer"), boxes: presetArch?.output === "outline" ? t("Photos and masks on my computer") : t("Photos and boxes on my computer") }[dataType];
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

  // The first rows of the table picked so far, to pick the answer from.
  const peek = source === "upload" && upload && !archive ? { columns: upload.columns, rows: upload.rows, total: upload.total, onChange: (v: string) => { setTarget(v); reset(); } }
    : source === "database" && tested.data ? { columns: tested.data.columns, rows: tested.data.sample.map((r) => r.values), total: Number(tested.data.rows), onChange: setTarget }
    : source === "storage" && looked.data && looked.data.columns.length > 0 ? { columns: looked.data.columns, rows: looked.data.sample.map((r) => r.values), total: Number(looked.data.rows), onChange: setTarget }
    : undefined;
  const unit = dataset?.kind === DatasetKind.SOUNDS ? "sound" : dataset && archiveKind(dataset.kind) ? "photo" : "row";
  const isTable = dataset?.kind === DatasetKind.TABLE;
  // Words for the examples: rows of a table, photos or sounds.
  const looked1 = unit === "photo" ? t("mimir looked at every photo for you. Fix what it found here, or go on: mimir will still learn.")
    : unit === "sound" ? t("mimir looked at every sound for you. Fix what it found here, or go on: mimir will still learn.")
    : t("mimir looked at every row for you. Fix what it found here, or go on: mimir will still learn.");
  const keptAway = unit === "row" ? t("mimir keeps some rows away for a test. A test is only fair if the questions were not in the homework.") : t("mimir keeps some examples away for a test. A test is only fair if the questions were not in the homework.");
  const prepIntro = unit === "row" ? t("It can only read numbers, so it turns everything into numbers first. mimir does this for you, with the study rows only, so the test stays a secret.") : t("It can only read numbers, so it turns everything into numbers first. mimir does this for you.");
  const profiled = useQuery({ ...profileDataset(dataset?.id ?? ""), enabled: !!isTable && now === "clean" });
  const canStart = !!dataset && !!arch && !!name.trim() && !needsAlso && !(givesAway.length > 0 && !giveawayChecked);
  const whyNot = !dataset ? t("Add your examples first.")
    : !arch ? t("Pick an algorithm first.")
    : !name.trim() ? t("Give the model a name under More settings.")
    : needsAlso ? t("Pick the other numbers to answer in Prepare.")
    : givesAway.length > 0 && !giveawayChecked ? t("Say that you checked the columns that give the answer away.")
    : t("You can stop it any time.");
  const order: StepId[] = ["collect", "clean", "split", "prepare", "train"];
  const at = order.indexOf(now);
  // A step can be opened once the examples are read and checked.
  const goTo = (id: StepId) => {
    const i = order.indexOf(id);
    if (i < 0 || i === at) return undefined;
    if (i > 0 && (!dataset || check?.verdict === "bad")) return undefined;
    return () => go(id);
  };
  const about = (
    <>
      {tpl ? t("From the template {name}", { name: tpl.name }) : asked ? asked.title : now === "collect" && !dataset ? "" : dt.title}
      {dataset && <>{tpl && dataset.name.startsWith(tpl.name) ? "" : <>{" · "}{dataset.name}</>}{" · "}{count(Number(dataset.rows), unit)}{isTable && dataset.columns.length > 0 ? <>{" · "}{count(dataset.columns.length, "column")}</> : null}</>}
    </>
  );
  // The kinds of data, to switch between before the examples are picked.
  const aside = now === "collect" && !tpl && !dataset ? (
    <Pills label={t("What your examples are")} value={dataType} onChange={(v) => void navigate({ to: "/models/teach", search: { data: v, answer: search.answer } })}
      data={dataTypes.map((k) => ({ value: k.id, label: k.title }))} />
  ) : tpl ? <ButtonLink to="/templates" variant="default">{t("Change template")}</ButtonLink> : asked ? <ButtonLink to="/models/build" variant="default">{t("Change the question")}</ButtonLink> : undefined;
  const back = at === 0
    ? tpl ? { to: linkOptions({ to: "/templates/$id", params: { id: tpl.id } }) } : { to: linkOptions({ to: "/models/build" }) }
    : { onClick: () => go(order[at - 1]!), disabled: createJob.isPending };

  const frame = { step: now, about, aside, goTo, back };

  // A later step opened before the examples are read again.
  if (now !== "collect" && !dataset) {
    return (
      <StepPage {...frame} title={steps[order.indexOf(now)]?.says ?? ""} back={{ onClick: () => go("collect") }}>
        {checkDataset.error || !given
          ? <Note tone="look" title={t("mimir can't find your examples any more.")}>{checkDataset.error ? message(checkDataset.error) : t("Go back to the first step and add them again.")}</Note>
          : <Says>{t("Reading your examples again…")}</Says>}
      </StepPage>
    );
  }

  if (now === "collect") {
    const sources: { value: Source; icon: ReactNode; title: string; text: string; show: boolean }[] = [
      { value: "database", icon: <IconDatabase size={22} />, title: t("A database or another app"), text: tpl ? t("We start the query for you. It can keep learning as rows change.") : t("Pick the rows from a saved connection. The model can keep learning as they change."), show: canConnect },
      { value: "upload", icon: archive ? <IconFileZip size={22} /> : <IconFileSpreadsheet size={22} />, title: uploadTitle, text: uploadHint, show: true },
      { value: "storage", icon: <IconBucket size={22} />, title: t("Online storage"), text: archive ? (dataType === "sounds" ? t("Read a .zip, or a folder of sounds, of any size from Cloudflare R2, AWS S3 or other S3-compatible storage.") : dataType === "boxes" ? t("Read a .zip, or a folder of photos, from Cloudflare R2, AWS S3 or other S3-compatible storage.") : t("Read a .zip, or a folder of photos, of any size from Cloudflare R2, AWS S3 or other S3-compatible storage.")) : t("Read a .csv, or a folder of them, from Cloudflare R2, AWS S3 or other S3-compatible storage. The model can keep learning as new files land."), show: canStore },
      { value: "existing", icon: <IconTable size={22} />, title: t("Data that is in mimir"), text: t("Reuse examples you added before."), show: fitting.length > 0 },
      { value: "example", icon: <IconSparkles size={22} />, title: photos ? t("The example photos") : t("The example data"), text: t("{n1}, made up. Good for a first look.", { n1: photos ? t("{n1} photos", { n1: tpl ? tpl.folders.length * 60 : 0 }) : tpl?.data === "photo_table" ? t("600 rows with photos") : t("2,000 rows") }), show: !!tpl && !tpl.team },
      { value: "digits", icon: <IconNumbers size={22} />, title: t("Handwritten digits"), text: t("70,000 pictures of the numbers 0 to 9, built in. Downloaded once on first use."), show: photos && !tpl },
    ];
    const pickedSource = sources.find((s) => s.value === source);
    const pickedSet = source === "existing" ? fitting.find((d) => d.id === existing) : undefined;
    return (
      <StepPage {...frame}
        title={peek && !tpl ? t("What should mimir learn to guess?") : t("Add your examples")}
        intro={tpl ? t("Using the template {name}. We filled in what we could and will check your data against it.", { name: tpl.name }) : peek ? t("Pick the column that holds the answer. mimir learns from the others.") : t("Bring them as they are. mimir reads them, and checks them in the next step.")}
        next={{ label: dataset ? t("Next: clean") : t("Check my data"), onClick: next, loading: busy, disabled: !ready0, why: ready0 ? t("You can change this later.") : t("Add your examples first.") }}>
        {fetching.ready && !dataset && (
          <Note tone="good" title={t("{name} is here.", { name: fetching.ready.name })}>
            {t("mimir read it from your storage while you were away.")}{" "}<Button variant="subtle" size="compact-md" disabled={busy} onClick={fetching.take}>{t("Go on with it")}</Button>
          </Note>
        )}
        <Side min={300}>
          <Pane title={tpl ? t("Where is your data?") : t("Where are your examples?")} grow={1}>
            <div role="radiogroup" aria-label={tpl ? t("Where is your data?") : t("Where are your examples?")}>
              <Lines>
                {sources.filter((s) => s.show).map((s) => (
                  <Pick key={s.value} on={source === s.value} onPick={() => { setSource(s.value); reset(); }} icon={s.icon} title={s.title} text={s.text} />
                ))}
              </Lines>
            </div>
          </Pane>
          <Pane title={pickedSource?.title} grow={1} label={t("Your examples")}>
            <Stack gap="sm">
              {source === "existing" && (
                <>
                  <Select data={fitting.map((d) => ({ value: d.id, label: d.name }))} value={existing} onChange={(v) => { if (v) { setExisting(v); reset(); } }} allowDeselect={false} label={t("Examples")} searchable={fitting.length > 8} />
                  {pickedSet && (
                    <Facts min={120} items={[
                      [pickedSet.kind === DatasetKind.SOUNDS ? t("Sounds") : archiveKind(pickedSet.kind) ? t("Photos") : t("Rows"), pickedSet.rows.toLocaleString()],
                      pickedSet.columns.length > 0 && !archiveKind(pickedSet.kind) && [t("Columns"), pickedSet.columns.length.toLocaleString()],
                      pickedSet.labels.length > 0 && !pickedSet.numberTarget && [t("Answers"), pickedSet.labels.length.toLocaleString()],
                      [t("From"), pickedSet.query ? t("A database") : pickedSet.storage ? t("Online storage") : pickedSet.madeFrom && !/made up/i.test(pickedSet.name) ? t("Made up") : t("A file")],
                      [pickedSet.refreshTime ? t("Last read") : t("Added"), ago(pickedSet.refreshTime ?? pickedSet.createTime)],
                    ]} />
                  )}
                </>
              )}
              {source === "upload" && (
                <>
                  <Dropzone
                    onDrop={pick}
                    onReject={() => setFileError(archive ? t("Pick a .zip file, or drop a folder of photos.") : t("Pick a single .csv file."))}
                    maxFiles={archive ? 100_000 : 1}
                    multiple={archive}
                    accept={dataType === "sounds" ? ["application/zip", ".zip", "audio/wav", "audio/x-wav", ".wav"] : archive ? ["application/zip", ".zip", "image/jpeg", "image/png", "image/gif", "text/csv", ".csv"] : ["text/csv", ".csv"]}
                    radius="md"
                  >
                    <Stack align="center" gap={2} py="md" className="pointer-events-none text-center">
                      <Text fw={600} className="break-words">{upload ? upload.name : archive ? (dataType === "sounds" ? t("Drop your .zip file or sound folder here") : t("Drop your .zip file or photo folder here")) : t("Drop your .csv file here")}</Text>
                      <Text size="sm" c="dimmed">{upload ? upload.summary : t("or click to choose one")}</Text>
                    </Stack>
                  </Dropzone>
                  {archive && (
                    <Acts>
                      <input ref={folder} type="file" multiple hidden {...{ webkitdirectory: "" }} onChange={(e) => { const fs = Array.from(e.currentTarget.files ?? []); void pick(fs as FileWithPath[]); e.currentTarget.value = ""; }} />
                      <Button variant="default" leftSection={<IconFolder size={18} />} onClick={() => folder.current?.click()}>{t("Choose a folder instead")}</Button>
                      {dataType === "boxes" && <Button variant="light" leftSection={<IconBoxMultiple size={18} />} onClick={openMarker}>{t("Draw the boxes here")}</Button>}
                    </Acts>
                  )}
                  {dataType === "boxes" && (
                    <>
                      <Says>{t("No boxes.csv? Pick your photos and drag a box over each defect, right here.")}</Says>
                      <Modal opened={marking} onClose={closeMarker} title={t("Draw a box over each defect")} size="xl" keepMounted>
                        <BoxMarker onDone={(zipped, summary) => { reset(); setFileError(undefined); setUpload({ name: "boxes.zip", size: zipped.size, file: zipped, columns: [], rows: [], summary, zip: true }); closeMarker(); }} />
                      </Modal>
                    </>
                  )}
                  {pack.packing && <Shrinking packing={pack.packing} onStop={pack.stop} onKeep={pack.keep} />}
                  {upload?.side && (
                    <>
                      <Says>{upload.whole
                        ? t("The longer side of each photo is now at most {side} dots, which is plenty for most models. If you look for tiny defects, send the photos as they are.", { side: upload.side.toLocaleString() })
                        : t("The longer side of each photo is now at most {side} dots, which is plenty for most models. If you look for tiny defects, pick photos that come to at most {MaxZip}, and mimir can send them as they are.", { side: upload.side.toLocaleString(), MaxZip: MaxZipWords })}</Says>
                      {upload.whole && <Acts><Button variant="default" onClick={() => { const files = upload.whole!; reset(); void packUp(files, () => pack.asTheyAre(files)); }}>{t("Send them as they are")}</Button></Acts>}
                    </>
                  )}
                  {fileError && <Alert color="red" icon={<IconAlertCircle />}>{fileError}</Alert>}
                </>
              )}
              {source === "database" && (
                <>
                  <ConnectionPicker only={["database", "webapi"]} value={connId} onChange={(id, c) => { setConnId(id); setConnKind(c?.kind ?? ""); tested.reset(); reset(); }} />
                  {connId && (connKind === "webapi" ? (
                    <TextInput label={t("Path")} description={t("Added to the connection's address. The answer can be JSON or CSV; mimir finds the list of rows in it.")} placeholder="/orders?status=done" value={query} onChange={(e) => { setQuery(e.currentTarget.value); tested.reset(); reset(); }} classNames={{ input: "font-mono" }} />
                  ) : (
                    <QueryEditor connectionId={connId} query={query} onQuery={(q) => { setQuery(q); tested.reset(); reset(); }} target={target} keepLearning={repeat !== "0"}
                      onTry={(q) => tested.mutate({ connection: { connectionId: connId }, query: q })} trying={tested.isPending}
                      names={tpl?.columns.map((c) => c.name)}
                      label={tpl ? t("Query, started from the template") : t("Query")} description={tpl ? t("Change the table and column names to match your database.") : t("One row per example: the columns to learn from, plus the answer column.")}
                      placeholder="SELECT weight_grams, height_cm, sweetness, fruit FROM harvest" />
                  ))}
                  {connId && connKind === "webapi" && <Acts><Button variant="default" loading={tested.isPending} disabled={!query.trim()} onClick={() => tested.mutate({ connection: { connectionId: connId }, query })}>{t("Read it")}</Button></Acts>}
                  {tested.error && <Alert color="red" icon={<IconAlertCircle />}>{message(tested.error)}</Alert>}
                  {tested.data && (
                    <>
                      <Note tone="good">{t("{rows} rows, {columns} columns.", { rows: tested.data.rows.toLocaleString(), columns: tested.data.columns.length })}</Note>
                      <TextInput label={t("Name these examples")} placeholder={t("Harvest from the shop database")} maxLength={100} value={examplesName} onChange={(e) => setExamplesName(e.currentTarget.value)} />
                    </>
                  )}
                </>
              )}
              {source === "storage" && (
                <>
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
                  <Acts><Button variant="default" loading={looked.isPending} disabled={!bucketConn} onClick={() => looked.mutate({ bucket: { connectionId: bucketConn?.id ?? "" }, path: bucketPath.trim(), kind: kindToMake })}>{t("Look in the bucket")}</Button></Acts>
                  {looked.error && <Alert color="red" icon={<IconAlertCircle />}>{message(looked.error)}</Alert>}
                  {looked.data && (
                    <>
                      <Note tone="good">
                        {looked.data.files === 1n ? t("1 file") : t("{n1} files", { n1: looked.data.files.toLocaleString() })}, {bytes(Number(looked.data.sizeBytes))}{looked.data.columns.length > 0 && t(": {rows} rows, {columns} columns", { rows: looked.data.rows.toLocaleString(), columns: looked.data.columns.length })}.
                        {looked.data.columns.length === 0 && looked.data.names.length > 0 && <Text size="xs" c="dimmed" mt={4} className="break-all font-mono">{looked.data.names.slice(0, 5).join(", ")}{looked.data.files > 5n ? ", …" : ""}</Text>}
                      </Note>
                      <TextInput label={t("Name these examples")} placeholder={`${bucketConn?.settings?.bucket || "bucket"}/${bucketPath}`.replace(/\/+$/, "")} maxLength={100} value={examplesName} onChange={(e) => setExamplesName(e.currentTarget.value)} />
                    </>
                  )}
                </>
              )}
              {source === "example" && <Note tone="tip">{t("mimir fills in the example data for you. Press Check my data.")}</Note>}
              {source === "digits" && <Note tone="tip">{t("mimir has these built in. Press Check my data.")}</Note>}
              {send.sending && <Sending sending={send.sending} onStop={send.stop} />}
              {fetching.busy && <Fetching fetching={fetching.fetching} onStop={fetching.stop} />}
              {fetching.error && <Alert color="red" icon={<IconAlertCircle />}>{fetching.error}</Alert>}
              {busy && !send.sending && !fetching.busy && !dataset && <Says>{t("Reading and checking your data…")}</Says>}
              {createDataset.error && <Alert color="red" icon={<IconAlertCircle />}>{message(createDataset.error)}</Alert>}
              {checkDataset.error && <Alert color="red" icon={<IconAlertCircle />}>{message(checkDataset.error)}</Alert>}
              {dataset && <Note tone="good">{t("{name} is read. Go on to see what mimir found in it.", { name: dataset.name })}</Note>}
            </Stack>
          </Pane>
        </Side>
        {peek && (
          <Pane title={tpl ? t("The first rows") : t("Pick the column that holds the answer")}>
            {tpl
              ? <Wide label={t("The first rows")}><Preview columns={peek.columns} rows={peek.rows.slice(0, 5)} /></Wide>
              : <ColumnPicker columns={peek.columns} rows={peek.rows} total={peek.total} role={role} want={want} value={target} onChange={peek.onChange} />}
          </Pane>
        )}
        {!tpl && (
          <Fold title={t("Not sure how to shape your data?")} names={t("Templates with example data, for every kind of question")}>
            <Acts><ButtonLink to="/templates" search={dataType ? { data: dataType } : {}} variant="default">{t("Start from a template")}</ButtonLink></Acts>
          </Fold>
        )}
      </StepPage>
    );
  }

  if (now === "clean") {
    return (
      <StepPage {...frame}
        title={check?.verdict === "bad" ? t("Fix these first") : t("What mimir found")}
        intro={looked1}
        next={{ label: t("Next: split"), onClick: () => go("split"), loading: busy, disabled: !dataset || check?.verdict === "bad", why: check?.verdict === "bad" ? t("Fix the data first.") : t("You can also skip this. mimir will still learn.") }}>
        {dataset && !check && (
          <Note tone="good">
            {dataset.name}: {dataset.rows.toLocaleString()} {role ? t("rows") : t("examples")}{dataset.labels.length > 0 && !dataset.numberTarget && !role ? t(", {length} possible answers", { length: dataset.labels.length }) : ""}.
          </Note>
        )}
        {fetched && dataset?.id === fetched.datasetId && <Fetched fetch={fetched} />}
        {dataset && presetArch && !dataset.architectures.includes(presetArch.name) && (
          <Note tone="look" title={t("These examples can't teach {title}", { title: asked?.title ?? presetArch.title })}>
            {asked?.learn?.data ?? presetArch.description}{" "}{t("Go back and pick other examples or another answer column, or choose what fits them on Build a model.")}
          </Note>
        )}
        {gotShape && want && gotShape !== want && (
          <Note tone="look" title={t("You asked for {want}, but these examples give {got}", { want: wantWords(want), got: wantWords(gotShape) })}>
            {t("The answer column decides what the model answers. Go back and pick another answer column or other examples, or keep going and it will answer {got}.", { got: wantWords(gotShape) })}
          </Note>
        )}
        {givesAway.length > 0 && (
          <Note tone="look" title={givesAway.length === 1 ? t("A column may give the answer away") : t("Some columns may give the answer away")}>
            {t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: givesAway.join(", ") })}
          </Note>
        )}
        {fix.error && <Alert color="red" icon={<IconAlertCircle />} withCloseButton onClose={() => fix.reset()}>{message(fix.error)}</Alert>}
        {checkDataset.error && <Alert color="red" icon={<IconAlertCircle />}>{message(checkDataset.error)}</Alert>}
        {dataset && check && (
          <DataCheck check={check} template={tpl?.id} photos={dataset.kind === DatasetKind.PHOTOS} sounds={dataset.kind === DatasetKind.SOUNDS} onMatch={match} onDate={tpl ? pickDate : undefined} busy={checkDataset.isPending} kindLink={kindLink} />
        )}
        {dataset?.kind === DatasetKind.PHOTOS && dataset.skipped > 0n && !dataset.storage && check && (
          <Pane>
            <Line title={check.verdict === "bad" ? t("Sort your photos into folders first") : t("Some photos are in no folder")} text={check.verdict === "bad" ? t("You can teach a model from there.") : t("Those aren't learned from. You can sort them first, and teach a model from there.")}>
              <ButtonLink to="/datasets/$id" params={{ id: dataset.id }} variant={check.verdict === "bad" ? "filled" : "default"}>{t("Sort my photos")}</ButtonLink>
            </Line>
          </Pane>
        )}
        {dataset && (dataset.kind === DatasetKind.PHOTOS || dataset.kind === DatasetKind.SOUNDS) && !(dataset.skipped > 0n && !dataset.storage) && (
          <Pane>
            <Line title={t("Look inside the folders")} text={dataset.kind === DatasetKind.SOUNDS ? t("Listen to the sounds, and move one that is in the wrong folder.") : t("Look at the photos, and move one that is in the wrong folder.")}>
              <ButtonLink to="/datasets/$id" params={{ id: dataset.id }} variant="default">{t("Open the folders")}</ButtonLink>
            </Line>
          </Pane>
        )}
        {isTable && dataset && (
          <section aria-label={t("Look inside your table")} className="flex flex-col gap-3">
            <Title order={2}>{t("Look inside your table")}</Title>
            <Says>{t("The data profile. mimir read every row for you.")}</Says>
            {profiled.error ? <Alert color="red" icon={<IconAlertCircle />}>{message(profiled.error)}</Alert>
              : !profiled.data ? <Says>{t("Reading every row…")}</Says>
              : <ProfileView p={profiled.data.profile} tools={tools} />}
          </section>
        )}
        {isTable && dataset && (
          <Fold title={t("More ways to fix your table")} names={t("Make up rows of the rarer answers")}>
            <MakeRows key={dataset.id} dataset={dataset} from={sets.datasets.find((d) => d.id === dataset.madeFrom)} onMade={(d) => chose(d)} />
          </Fold>
        )}
        <Modal opened={!!rowsOf} onClose={() => setRowsOf(undefined)} title={rowsOf?.title} size="xl">
          {shown.error ? <Alert color="red" icon={<IconAlertCircle />}>{message(shown.error)}</Alert>
            : !shown.data ? <Says>{t("Reading the rows…")}</Says>
            : <Wide label={t("The rows behind it")}><Preview columns={shown.data.columns} rows={shown.data.rows.map((r) => r.values)} /></Wide>}
          {shown.data && Number(shown.data.total) > shown.data.rows.length && <Says>{t("The first {n} of {total} rows.", { n: shown.data.rows.length, total: Number(shown.data.total).toLocaleString() })}</Says>}
        </Modal>
      </StepPage>
    );
  }

  if (now === "split") {
    const withTogether = togetherColumns.length > 0;
    const testShare = Math.max(0, Math.min(50, Number(holdOut) || 0));
    return (
      <StepPage {...frame}
        title={withTogether ? t("Does the same one show up more than once?") : t("How much is kept away for the test?")}
        intro={keptAway}
        next={{ label: t("Next: prepare"), onClick: () => go("prepare"), why: t("You can change this later.") }}>
        <Side min={300}>
          {withTogether ? (
            <Pane grow={1} title={t("Is each row a different one?")}>
              <div role="radiogroup" aria-label={t("Is each row a different one?")}>
                <Lines>
                  <Pick on={!!together} onPick={() => setTogether(together ?? togetherColumns[0] ?? null)} title={t("No, the same one comes back")} text={t("Keep all the rows of one together, in the study rows or in the test.")} />
                  <Pick on={!together} onPick={() => setTogether(null)} title={t("Yes, every row is a different one")} text={t("Each row is on its own.")} />
                </Lines>
              </div>
              {together && (
                <Select mt="md" label={t("Which column says which one it is?")} data={togetherColumns} value={together} onChange={setTogether} searchable allowDeselect={false} />
              )}
              <Note tone="tip">{t("When the same customer, patient or machine has several rows, pick the column that says which. The model is then scored only on ones it never saw, so the score says how it does on new ones. Without it, the model can remember them, and the score comes out too high.")}</Note>
            </Pane>
          ) : null}
          <Pane grow={1} title={t("Study and test")} intro={unit === "row" ? t("mimir learns from the study rows. The test rows stay locked away until the end.") : t("mimir learns from the study examples. The test examples stay locked away until the end.")}>
            <Bars top={100} rows={[
              { name: t("Study"), value: 100 - testShare, shown: dataset ? t("{pct}%, {n}", { pct: 100 - testShare, n: count(Number(dataset.rows) - Math.round(Number(dataset.rows) * testShare / 100), unit) }) : `${100 - testShare}%`, tone: "soft" },
              { name: t("Test"), value: testShare, shown: dataset ? t("{pct}%, {n}", { pct: testShare, n: count(Math.round(Number(dataset.rows) * testShare / 100), unit) }) : `${testShare}%` },
            ]} />
            {testShare > 0 ? <Note tone="good" title={t("A fair test.")}>{together ? t("The ones in the test are all new to mimir.") : unit === "row" ? t("The rows in the test are new to mimir.") : t("The examples in the test are new to mimir.")}</Note>
              : <Note tone="look">{t("Nothing is kept for the test, so mimir can't say how good the model is.")}</Note>}
          </Pane>
        </Side>
        <Fold title={t("Change how the test is made")} names={t("How big it is, the newest rows in the test, learning from every row at the end")}>
          <Stack gap="md">
            <NumberInput label={t("Kept aside for scoring")} description={t("Percent of examples the model never learns from, used to measure it honestly")} min={0} max={50} suffix="%" value={holdOut} onChange={setHoldOut} maw={360} />
            {isTable && !tpl && !role && dataset && <ScoredOn datasetId={dataset.id} />}
            {learnsAll && (
              <Switch
                checked={learnAll}
                onChange={(e) => setLearnAll(e.currentTarget.checked)}
                label={t("Learn from every row at the end")}
                description={<>
                  {t("Once it is scored on the rows kept aside, it learns once more from all the rows, those too, so none go unused. The scores stay the ones from before. It takes about twice as long, and isn't done when the run is split between workers.")}
                  {!chosenArch?.learned && <>{" "}{t("When it keeps learning, each pass then starts from scratch, as the version before knows the rows it is scored on.")}</>}
                </>}
              />
            )}
          </Stack>
        </Fold>
      </StepPage>
    );
  }

  if (now === "prepare") {
    const kindWords: Record<string, string> = { number: t("A number"), category: t("One of a few words"), yesno: t("Yes or no"), text: t("Text"), date: t("A date"), id: t("A name, not learned from"), photo: t("A photo"), empty: t("Empty, left out") };
    const cols = dataset?.columns ?? [];
    return (
      <StepPage {...frame}
        title={isTable || dataset?.kind === DatasetKind.TEXT ? t("How does mimir read your table?") : t("How does mimir look at your examples?")}
        intro={prepIntro}
        next={{ label: t("Next: train"), onClick: () => go("train"), why: needsAlso ? t("Pick the other numbers to answer first.") : t("Nothing to do here. mimir has done it.") }}>
        {cols.length > 0 && (
          <Pane title={t("How each column is read")} intro={chosenArch ? t("For {kind}, the algorithm mimir picked. You can pick another in the next step.", { kind: chosenArch.title }) : undefined}>
            <Wide label={t("How each column is read")}>
              <Table verticalSpacing={6}>
                <Table.Thead><Table.Tr><Table.Th>{t("Column")}</Table.Th><Table.Th>{t("Read as")}</Table.Th></Table.Tr></Table.Thead>
                <Table.Tbody>
                  {cols.map((c) => (
                    <Table.Tr key={c.name}>
                      <Table.Td className="break-words">{c.name}</Table.Td>
                      <Table.Td>{c.name === dataset?.target ? <Tag tone="good">{t("The answer")}</Tag> : kindWords[c.kind] ?? c.kind}</Table.Td>
                    </Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </Wide>
          </Pane>
        )}
        {cols.length === 0 && dataset && (
          <Pane title={t("mimir gets them ready by itself")}>
            <Says>{dataset.kind === DatasetKind.SOUNDS ? t("Each sound is cut to the same length and turned into numbers.") : t("Each photo is made the same size and turned into numbers.")}</Says>
          </Pane>
        )}
        {alsoColumns.length > 0 && (
          <Pane title={pulls ? t("Which other details should it pull out?") : t("Which other numbers should it answer?")}>
            <MultiSelect
              aria-label={pulls ? t("Which other details should it pull out?") : t("Which other numbers should it answer?")}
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
          </Pane>
        )}
        {(balanceable || (weighable && (!foldered || far || expert)) || closeable) && (
          <Pane title={t("Rare answers and small things")}>
            <Stack gap="md">
              {balanceable && (
                <Switch
                  checked={balanced}
                  onChange={(e) => setBalance(e.currentTarget.checked)}
                  label={t("Make up extra rows of the rarer answers")}
                  description={t("When one answer is much rarer than the others, the model can learn to ignore it. This makes up new rows of each rarer answer, between real rows that have it, until every answer has as many as the most common one. The rows kept aside for scoring stay real.")}
                />
              )}
              {weighable && (!foldered || far || expert) && (
                <Switch
                  checked={balanced}
                  onChange={(e) => setBalance(e.currentTarget.checked)}
                  label={foldered ? t("Learn the small folders as well as the big ones") : t("Learn the rarer answers as well as the common ones")}
                  description={<>
                    {far && <>{dataset?.kind === DatasetKind.SOUNDS ? t("{most} has {times} times as many sounds as {least}.", far) : t("{most} has {times} times as many photos as {least}.", far)}{" "}</>}
                    {foldered
                      ? t("A model leans towards the answer it sees most. With this on, each one in a small folder counts for more, so the model finds more of the rare ones. It is then wrong a little more often about the common ones.")
                      : t("A model leans towards the answer it sees most. With this on, each example of a rare answer counts for more, so the model finds more of the rare ones. It is then wrong a little more often about the common ones.")}
                  </>}
                />
              )}
              {closeable && !boxed && (
                <Switch
                  checked={closely}
                  onChange={(e) => setClosely(e.currentTarget.checked)}
                  label={t("Look closely")}
                  description={t("For small things in big photos, such as scratches, dents or stains. The model looks at each photo piece by piece at full detail, instead of the whole photo shrunk to 48 by 48 pixels. A photo's answer is then its pieces' answers together. Teaching and answers take longer.")}
                />
              )}
              {closeable && boxed && (
                <Says>{t("The model looks at each photo closely, piece by piece at full detail, and your boxes say which pieces show a thing. The rest of each photo learns to be \"normal\". A photo's answer is its least normal piece, with boxes around the pieces that show something.")}</Says>
              )}
              {closeable && (boxed || closely) && (
                <NumberInput
                  maw={360}
                  label={t("Piece size, in pixels")}
                  description={boxed ? t("Leave it empty to fit the pieces to your boxes: twice the size of a usual box.") : t("About twice the size of the smallest thing to find. Empty is 96.")}
                  min={16}
                  max={4096}
                  allowDecimal={false}
                  value={piece}
                  onChange={setPiece}
                />
              )}
            </Stack>
          </Pane>
        )}
        {(ruleColumns.length > 0 || chosenArch?.daysOff || (chosenArch?.designable && dataset)) && (
          <Fold title={t("Change how mimir reads it")} names={t("Rules that always hold, days off, the shape of the network")} open={chosenRules.length > 0 || !!daysOff}>
            <Stack gap="lg">
              {ruleColumns.length > 0 && (
                <div>
                  <Small>{t("Up-or-down rules")}</Small>
                  <Says>{t("Optional. If {answer} only ever goes one way as a number rises, set that rule here, and the model always keeps to it.", { answer: ruleAnswer })}</Says>
                  <Lines>
                    {ruleColumns.map((c) => (
                      <Line key={c} title={c} text={t("When {column} rises, {answer}:", { column: c, answer: ruleAnswer })}>
                        <Switcher
                          value={(rules[c] ?? "") as "up" | "" | "down"}
                          onChange={(v) => setRules({ ...rules, [c]: v })}
                          data={[{ value: "up", label: t("Goes up") }, { value: "", label: t("Either way") }, { value: "down", label: t("Goes down") }]}
                          label={t("Which way {answer} goes as {column} rises", { answer: ruleAnswer, column: c })}
                        />
                      </Line>
                    ))}
                  </Lines>
                </div>
              )}
              {chosenArch?.daysOff && (
                <div>
                  <Small>{t("Days off (optional)")}</Small>
                  <Says>{t("Holidays and other days nobody works, past and coming: one row per day off with date, and end_date for several days in a row. It learns what the days around them do, and forecasts the ones to come with that.")}</Says>
                  <CsvDrop file={daysOff} onFile={setDaysOff} hint={t("date, end_date, name")} />
                  {daysOff && <DaysOffPreview csv={daysOff.csv} />}
                </div>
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
            </Stack>
          </Fold>
        )}
      </StepPage>
    );
  }

  // Train: how long, which algorithm, and the rest.
  // The recommended kind, picked and explained by the advice, is shown once;
  // the others open on "Choose another kind".
  const oneShown = advisable && !!dataset && !!advised && arch === suggested && !moreKinds;
  const shownKinds = ordered.filter((a) => moreKinds || allowed.length <= 2 || a.name === suggested || a.name === arch || a.startsFrom);
  return (
    <StepPage {...frame}
      title={chosenArch?.learned ? t("Ready to learn") : t("How long may mimir study?")}
      intro={t("You can leave this page. mimir keeps studying and tells you when it is done.")}
      next={{ label: t("Teach it now"), onClick: start, loading: createJob.isPending, disabled: !canStart, why: whyNot }}>
      <Side min={300}>
        {!chosenArch?.learned && <Pane grow={1} title={t("How hard should it study?")}>
          {(
            <div role="radiogroup" aria-label={t("How hard should it study?")}>
              <Lines>
                {presets.map((p) => (
                  <Pick key={p.value} on={preset === p.value && !expert} disabled={expert} onPick={() => setPreset(p.value)} title={p.label}
                    text={<>{timesOver(p.epochs, few)}{" "}{t("passes over the examples.")}{" "}{tpl && p.value === "normal" ? t("The template's pick.") : p.hint}</>} />
                ))}
              </Lines>
            </div>
          )}
          {expert && !chosenArch?.learned && <Note tone="info">{t("You set the numbers yourself under More settings.")}</Note>}
          <Note tone="tip">{unit === "row" ? t("The rows kept for the test stay locked until the end.") : t("The examples kept for the test stay locked until the end.")}</Note>
        </Pane>}
        <Pane grow={1} title={t("What it will do")}>
          {chosenArch?.learned && <Says>{chosenArch.title}{" "}{t("learns from the whole table in one go")}{chosenArch.target ? "" : t(", and stops on its own once more would not help")}{t(", so there is nothing to choose here.")}</Says>}
          <Says>
            {t("{name} will learn from {rows} examples {how}{repeat}.", {
              name: name || t("The model"),
              rows: (keep > 0n ? keep : dataset?.rows)?.toLocaleString(),
              how: chosenArch?.learned ? t("in one go") : t("over {chosenEpochs} passes", { chosenEpochs }),
              repeat: fromQuery && repeat !== "0" ? t(", then keep learning {n1}{n2}", { n1: repeatChoices.find((c) => c.value === repeat)!.label.toLowerCase(), n2: waitRows > 0 ? t(" once {n1} new rows are in", { n1: waitRows.toLocaleString() }) : "" }) : "",
            })}{" "}{archive ? t("When it's done you can try it with one photo, or send it new ones from your apps.") : t("When it's done you can try it with one row, or send it new ones from your apps.")}
          </Says>
          {dataset && arch && <RunEstimate run={{ ...ahead, epochs: passes }}
            titleOf={(n) => archs.architectures.find((a) => a.name === n)?.title ?? n}
            onPick={(n) => { setArch(n); setTouched(true); }} />}
        </Pane>
      </Side>

      <Pane title={t("Which algorithm should learn it?")} intro={picked ? undefined : t("This is the kind of model. mimir has picked one, and you can take another.")}>
        {picked ? (
          <Note tone="good">{t("The template picked the kind of model for you:")}{" "}<b>{chosenArch?.title}</b>. {chosenArch?.description}</Note>
        ) : (
          <Stack gap="md">
            {advisable && dataset && (
              <KindAdvice datasetId={dataset.id} number={!!dataset.numberTarget} goal={goal} onGoal={(g) => { setGoal(g); setTouched(false); }} advice={advice} chosen={arch}
                onUse={(a) => { setArch(a); setTouched(true); }} />
            )}
            {advisable && !oneShown && <Says>{t("Change it here if you like. Best of several tries every kind while it teaches, and takes longer.")}</Says>}
            {!advisable && allowed.length > 1 && <Says>{dataset?.kind === DatasetKind.PHOTOS ? t("The recommended one is a good first choice for your photos. The others are for when you know what you want.") : t("The recommended one suits most tables. The others are for when you know what you want, or want to see why it answers as it does.")}</Says>}
            {!oneShown && <div role="radiogroup" aria-label={t("Which algorithm should learn it?")}>
              <Lines>
                {shownKinds.map((a) => (
                  <Pick key={a.name} on={arch === a.name} onPick={() => { setArch(a.name); setTouched(true); }} title={a.title}
                    text={<>
                      {why(a) && <span className="block font-semibold">{why(a)}</span>}
                      <span className="block">{a.description}</span>
                      <span className="mt-1 flex flex-wrap gap-1">
                        {a.name === suggested && allowed.length > 1 && <Tag tone="good">{t("mimir's pick")}</Tag>}
                        {a.startsFrom && <Tag>{t("Good with few photos")}</Tag>}
                        {a.output === "number" && <Tag>{t("Answers a number")}</Tag>}
                        {a.custom && <Tag>{t("Your own code")}</Tag>}
                        {quick.has(a.name) && <Tag>{dataset?.numberTarget ? t("Quick test: R² {v}", { v: quick.get(a.name)!.toFixed(2) }) : t("Quick test: {n} in 100", { n: Math.round(quick.get(a.name)! * 100) })}</Tag>}
                      </span>
                    </>} />
                ))}
              </Lines>
            </div>}
            <Acts>
              {(allowed.length > 2 || (oneShown && allowed.length > 1)) && <More onClick={toggleKinds}>{moreKinds ? t("Show fewer kinds") : t("Choose another kind ({n1} more)", { n1: allowed.length - 1 })}</More>}
              {advisable && chosenArch && <More onClick={() => setGuide(chosenArch.name)}>{chosenArch.name === suggested ? t("How it works, and why it's recommended") : t("How it works")}</More>}
            </Acts>
            <ModelGuide arch={allowed.find((a) => a.name === guide)} opened={guide !== ""} onClose={() => setGuide("")}
              recommended={guide === suggested} chosen={guide === arch} advice={advice} answer={dataset?.target ?? ""}
              column={(dataset?.columns.find((c) => c.name !== dataset.target && c.kind === "number") ?? dataset?.columns.find((c) => c.name !== dataset.target))?.name ?? ""}
              onUse={(n) => { setArch(n); setTouched(true); }} />
          </Stack>
        )}
        {chosenArch?.startsFrom && <StartsFrom of={chosenArch.startsFrom} />}
      </Pane>

      {givesAway.length > 0 && (
        <Note tone="look" title={givesAway.length === 1 ? t("A column may give the answer away") : t("Some columns may give the answer away")}>
          {t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: givesAway.join(", ") })}{" "}{t("Otherwise the model scores well here and poorly in use.")}
          <Checkbox mt="sm" checked={giveawayChecked} onChange={(e) => setGiveawayChecked(e.currentTarget.checked)}
            label={givesAway.length === 1 ? t("I checked it: it is known before the answer, so teach with it.") : t("I checked them: they are known before the answer, so teach with them.")} />
        </Note>
      )}

      <Fold title={t("More settings")} names={t("Name, where it studies, keep learning, go on from an earlier model, for experts")} open={!name.trim()}>
        <Stack gap="lg">
          <TextInput label={t("Name")} required maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} error={!name.trim() ? t("Give the model a name.") : undefined} />
          <Textarea label={t("Description")} description={t("Optional. What is it for?")} maxLength={500} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} />
          {chosenArch && !chosenArch.learned && earlier.length > 0 && (
            <Select
              label={t("Start from an earlier model")}
              description={t("It keeps what that model learned to see and learns these answers on top, so it needs fewer examples and less time.")}
              data={[{ value: "", label: t("No, start fresh") }, ...earlier.map((m) => ({ value: m.id, label: m.name }))]}
              value={startFrom}
              onChange={(v) => setStartFrom(v ?? "")}
              allowDeselect={false}
            />
          )}
          {workers.length > 0 && (
            <WorkerSelect
              workers={workers}
              value={runOn}
              onChange={setRunOn}
              forTraining
              label={t("Train on")}
              description={runOn ? (workers.find((w) => w.id === runOn)?.trainingOnly ? t("It trains there; the model then answers wherever there's room. If it's offline, the run waits for it.") : t("It trains there and answers there afterwards. If it's offline, the run waits for it.")) : t("The least busy worker that can teach starts it.")}
            />
          )}
          {fromQuery && (
            <div>
              <Small>{t("Keep learning")}</Small>
              <Says>{dataset?.storage ? t("Read the files again on a schedule") : t("Run the query again on a schedule")}{" "}{t("and continue teaching the same model with the new rows. The model is only replaced when the new pass scores at least as well.")}</Says>
              <SegmentedControl value={repeat} onChange={setRepeat} data={repeatChoicesFor(waitRows)} className="max-w-full" />
              {repeat !== "0" && (
                <NumberInput
                  mt="xs"
                  maw={360}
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
            </div>
          )}
          <Switch checked={expert} onChange={toggle} label={t("Expert settings")} description={t("Set the passes, the examples per step and the learning rate yourself.")} />
          {expert && (
            <Grid min={220}>
              {!chosenArch?.learned && (
                <>
                  <NumberInput label={t("Passes over the examples")} description={t("Epochs")} min={1} max={1000} value={epochs} onChange={setEpochs} />
                  <NumberInput label={t("Examples per step")} description={t("Batch size")} min={1} max={4096} value={batch} onChange={setBatch} />
                  <NumberInput label={t("Learning rate")} description={t("How big each adjustment is")} min={0.000001} max={1} step={chosenArch?.learningRate ? 0.0001 : 0.0005} decimalScale={6} value={rate} onChange={setRate} />
                </>
              )}
            </Grid>
          )}
          {expert && chosenArch?.splits && workers.length > 0 && !runOn && (
            <RunWorkers arch={chosenArch} rows={Number(keep > 0n ? keep : dataset?.rows ?? 0n)} workers={workers} value={runWorkers} onChange={setRunWorkers}
              run={dataset && { ...ahead, epochs: passes }} />
          )}
        </Stack>
      </Fold>
      {createJob.error && <Alert color="red" icon={<IconAlertCircle />}>{message(createJob.error)}</Alert>}
    </StepPage>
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
