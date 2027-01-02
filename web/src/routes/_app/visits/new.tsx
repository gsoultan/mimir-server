import type { MessageInitShape } from "@bufbuild/protobuf";
import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Autocomplete, Button, Checkbox, Chip, Group, NumberInput, Paper, Radio, SegmentedControl, Select, SimpleGrid, Stack, Switch, Table, Text, Textarea, TextInput, Title,
} from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconDownload, IconFlask, IconPlus, IconRoute, IconSparkles, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { z } from "zod";

import { message } from "../../../api/client";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { VisitService, type GetVisitPlanExampleResponse, type SalespersonSchema, type SimulateVisitPlanResponse, type VisitPlanSettingsSchema } from "../../../api/gen/mimir/v1/visit_pb";
import { allVisitQueries, listArchitectures, listDatasets, listModelColumns, listSolutions, listVisitForecasts, whoAmI } from "../../../api/queries";
import { ConnectionPicker } from "../../../components/Connections";
import { DaysOffPreview, DaysStrip, LeavePill, localToday, PlanDaysOffNote, readDaysOff, type DayOffRow } from "../../../components/DaysOff";
import { AnchorLink } from "../../../components/links";
import { Acts, Line, Note, Pane, Pills, Says, Side, Wide } from "../../../components/kit";
import { Page } from "../../../components/Page";
import { QueryEditor } from "../../../components/QueryBuilder";
import { PlanRepeat } from "../../../components/PlanRepeat";
import { StatTile, StatusPill } from "../../../components/ui";
import { bytes, percent } from "../../../lib/format";
import { forecastModels, fromOrders } from "../../../lib/forecasts";
import { isVisitModel } from "../../../lib/scoring";
import { download } from "../../../lib/templates";
import { once, planDays, repeatRequest, weekdays, type Repeat } from "../../../lib/visits";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/visits/new")({
  validateSearch: z.object({ model: z.string().optional(), forecast: z.string().optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listModelColumns),
    context.queryClient.ensureQueryData(listVisitForecasts),
    context.queryClient.ensureQueryData(listSolutions),
    context.queryClient.ensureQueryData(listArchitectures),
    context.queryClient.ensureQueryData(listDatasets),
  ]),
  component: NewVisitPlan,
});

type File = { name: string; csv: Uint8Array };

function Upload({ file, onFile, hint }: { file?: File; onFile: (f: File) => void; hint: string }) {
  return (
    <Dropzone accept={["text/csv", ".csv"]} multiple={false} maxSize={64 << 20}
      onDrop={async ([f]) => f && onFile({ name: f.name, csv: new Uint8Array(await f.arrayBuffer()) })}
      onReject={() => notifications.show({ color: "red", message: t("Choose a .csv file of up to 64 MB.") })}>
      <Stack align="center" gap={2} py="md" className="pointer-events-none">
        <Text fw={600}>{file ? file.name : t("Drop your .csv file here")}</Text>
        <Text size="sm" c="dimmed" ta="center">{file ? bytes(file.csv.length) : hint}</Text>
      </Stack>
    </Dropzone>
  );
}

// Typed is a salesperson typed in on the page, as the fields hold them.
type Typed = { id: string; name: string; area: string; lat: string; lon: string; start: string; end: string; max: number | string; target: number | string };

const blankPerson = (n: number): Typed => ({ id: `S-${String(n).padStart(2, "0")}`, name: "", area: "", lat: "", lon: "", start: "08:00", end: "17:00", max: "", target: "" });

// minutes reads HH:MM as minutes after midnight; -1 when it can't.
function minutes(s: string): number {
  const m = /^(\d{1,2}):(\d{2})$/.exec(s.trim());
  if (!m) return -1;
  const v = Number(m[1]) * 60 + Number(m[2]);
  return v <= 24 * 60 ? v : -1;
}

const clock = (m: number) => `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;

// typedProblem says what is wrong with salespeople typed in; "" when they
// can be planned.
function typedProblem(people: Typed[]): string {
  if (people.length === 0) return t("Add at least one salesperson.");
  const seen = new Set<string>();
  for (const p of people) {
    const id = p.id.trim();
    if (!id) return t("Every salesperson needs an id.");
    if (seen.has(id)) return t("{id} is there twice; give each salesperson their own id.", { id });
    seen.add(id);
    const lat = Number(p.lat), lon = Number(p.lon);
    if (p.lat.trim() === "" || p.lon.trim() === "" || !Number.isFinite(lat) || !Number.isFinite(lon) || Math.abs(lat) > 90 || Math.abs(lon) > 180 || (lat === 0 && lon === 0)) {
      return t("{id} needs a start place: a latitude and longitude in degrees, such as -6.2 and 106.8.", { id });
    }
    const a = minutes(p.start), b = minutes(p.end);
    if (a < 0 || b < 0) return t("{id} needs a working day, such as 08:00 to 17:00.", { id });
    if (b <= a) return t("{id}'s working day ends before it starts.", { id });
  }
  return "";
}

function toSalesperson(p: Typed): MessageInitShape<typeof SalespersonSchema> {
  return {
    id: p.id.trim(), name: p.name.trim(), area: p.area.trim(), startLatitude: Number(p.lat), startLongitude: Number(p.lon),
    dayStartMinute: minutes(p.start), dayEndMinute: minutes(p.end), maxVisits: typeof p.max === "number" ? p.max : 0,
    monthlyTarget: typeof p.target === "number" ? p.target : 0,
  };
}

// TypeIn lets people type salespeople in, one card each.
function TypeIn({ people, onChange }: { people: Typed[]; onChange: (p: Typed[]) => void }) {
  const set = (i: number, part: Partial<Typed>) => onChange(people.map((p, j) => (j === i ? { ...p, ...part } : p)));
  return (
    <Stack gap="sm">
      {people.map((p, i) => (
        <Paper key={i} withBorder p="sm" radius="md">
          <Group justify="space-between" mb={6}>
            <Text size="sm" fw={600}>{p.name.trim() || p.id.trim() || t("Salesperson {n}", { n: i + 1 })}</Text>
            <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this salesperson")} onClick={() => onChange(people.filter((_, j) => j !== i))}><IconTrash size={16} /></ActionIcon>
          </Group>
          <SimpleGrid cols={{ base: 2, sm: 4 }} spacing="xs" verticalSpacing="xs">
            <TextInput size="sm" label={t("Id")} value={p.id} onChange={(e) => set(i, { id: e.currentTarget.value })} />
            <TextInput size="sm" label={t("Name")} value={p.name} onChange={(e) => set(i, { name: e.currentTarget.value })} />
            <TextInput size="sm" label={t("Start latitude")} placeholder="-6.2" inputMode="decimal" value={p.lat} onChange={(e) => set(i, { lat: e.currentTarget.value })} />
            <TextInput size="sm" label={t("Start longitude")} placeholder="106.8" inputMode="decimal" value={p.lon} onChange={(e) => set(i, { lon: e.currentTarget.value })} />
            <TextInput size="sm" type="time" label={t("Starts work")} value={p.start} onChange={(e) => set(i, { start: e.currentTarget.value })} />
            <TextInput size="sm" type="time" label={t("Stops work")} value={p.end} onChange={(e) => set(i, { end: e.currentTarget.value })} />
            <NumberInput size="sm" label={t("Visits a day")} placeholder={t("No limit")} min={1} max={100} value={p.max} onChange={(v) => set(i, { max: v })} />
            <TextInput size="sm" label={t("Area")} placeholder={t("Optional")} value={p.area} onChange={(e) => set(i, { area: e.currentTarget.value })} />
            <NumberInput size="sm" label={t("Target this month")} placeholder={t("Optional")} min={0} thousandSeparator="," value={p.target} onChange={(v) => set(i, { target: v })} />
          </SimpleGrid>
        </Paper>
      ))}
      <Group justify="space-between" gap="xs">
        <Button variant="default" size="sm" leftSection={<IconPlus size={16} />} disabled={people.length >= 100} onClick={() => onChange([...people, blankPerson(people.length + 1)])}>{t("Add a salesperson")}</Button>
        <Text size="xs" c="dimmed">{t("To find a start place, right-click it on an online map and copy the two numbers it shows.")}</Text>
      </Group>
    </Stack>
  );
}

function NewVisitPlan() {
  const { model: modelParam, forecast: forecastParam } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: models } = useSuspenseQuery(listModelColumns);
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: datasets } = useSuspenseQuery(listDatasets);
  const { data: forecasts } = useSuspenseQuery(listVisitForecasts);
  const { data: built } = useSuspenseQuery(listSolutions);
  // Order forecasts rank a plan; a model taught from orders is asked in a
  // solution instead.
  const readyForecasts = forecasts.forecasts.filter((f) => f.ready && !fromOrders(f));
  const canConnect = me.permissions.includes("databases.query");
  const archOf = (m: (typeof models.models)[number]) => archs.architectures.find((a) => a.name === m.architecture);
  // Only models about visiting customers rank them; a forecast's own
  // models are picked through the forecast.
  const taught = forecastModels(forecasts.forecasts);
  const visitModels = models.models.filter((m) => !taught.has(m.id) && isVisitModel(m, archOf(m)));
  const fit = visitModels.map((m) => ({ value: m.id, label: m.name }));
  // A forecast's value starts with "forecast:" and a solution's with
  // "solution:", so one list picks any of them. An order forecast is a
  // ready-made solution, so it is listed with the others.
  const solutionItems = [
    ...readyForecasts.map((f) => ({ value: `forecast:${f.id}`, label: f.name })),
    ...built.solutions.map((x) => ({ value: `solution:${x.id}`, label: x.name })),
  ];
  const modelChoices = [
    ...(fit.length > 0 ? [{ group: t("Visit models"), items: fit }] : []),
    ...(solutionItems.length > 0 ? [{ group: t("Your solutions"), items: solutionItems }] : []),
  ];
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE).map((d) => ({ value: d.id, label: t("{name} ({n2} rows)", { name: d.name, n2: Number(d.rows).toLocaleString() }) }));

  const [model, setModel] = useState<string>(
    readyForecasts.some((f) => f.id === forecastParam) ? `forecast:${forecastParam}` : fit.find((m) => m.value === modelParam)?.value ?? "");
  const forecastId = model.startsWith("forecast:") ? model.slice("forecast:".length) : "";
  const solutionId = model.startsWith("solution:") ? model.slice("solution:".length) : "";
  const rankSolution = built.solutions.find((x) => x.id === solutionId);
  const [solutionColumn, setSolutionColumn] = useState("");
  // A solution ranks by its answer, or by another of its numbers.
  const solutionAnswers = rankSolution ? [
    ...(rankSolution.steps?.questions ?? []).flatMap((q) => q.forecastId && !forecasts.forecasts.some((f) => f.id === q.forecastId && fromOrders(f)) ? [q.label, `${q.label} chance`, `${q.label} amount`] : [q.label]),
    ...(rankSolution.steps?.combines ?? []).map((c) => c.name),
  ] : [];
  const [source, setSource] = useState(canConnect ? "database" : "upload");
  const [customers, setCustomers] = useState<File>();
  const [dataset, setDataset] = useState<string | null>(tables.at(0)?.value ?? null);
  const [connId, setConnId] = useState("");
  const [customersQuery, setCustomersQuery] = useState("");
  const [peopleSource, setPeopleSource] = useState(canConnect ? "database" : "upload");
  const [people, setPeople] = useState<File>();
  const [peopleQuery, setPeopleQuery] = useState("");
  const [typed, setTyped] = useState<Typed[]>([blankPerson(1)]);
  const [example, setExample] = useState(false);
  const [days, setDays] = useState("7");
  const [startDate, setStartDate] = useState("");
  const [timeZone, setTimeZone] = useState(Intl.DateTimeFormat().resolvedOptions().timeZone);
  const [skip, setSkip] = useState<string[]>(["0"]);
  const [skipVisited, setSkipVisited] = useState<number>(3);
  const [visitMinutes, setVisitMinutes] = useState<number>(30);
  const [repeat, setRepeat] = useState<Repeat>(once);
  const [name, setName] = useState("");
  const [ownColumns, setOwnColumns] = useState(false);
  const [preview, setPreview] = useState<SimulateVisitPlanResponse>();
  const [tab, setTab] = useState<"where" | "who" | "how" | "offer">("where");
  // Offer too: whom each customer is compared with.
  const [offerScope, setOfferScope] = useState("");
  const [offerKm, setOfferKm] = useState<number>(30);
  const [offerBranch, setOfferBranch] = useState("");
  const [offerSameKind, setOfferSameKind] = useState(false);
  // Dates off: "" none, or from the forecast, a query, or a file.
  const [daysOffFrom, setDaysOffFrom] = useState("");
  const [daysOffQuery, setDaysOffQuery] = useState("");
  const [daysOffFile, setDaysOffFile] = useState<File>();

  const usesDB = source === "database" || peopleSource === "database";
  const peopleDB = source === "database" && peopleSource === "database";
  const ready = (source === "upload" ? !!customers : source === "dataset" ? !!dataset : !!customersQuery.trim())
    && (peopleSource === "upload" ? !!people : peopleSource === "typed" ? typedProblem(typed) === "" : !!peopleQuery.trim())
    && (!usesDB || !!connId)
    && (daysOffFrom !== "query" || (usesDB && !!daysOffQuery.trim()))
    && (daysOffFrom !== "upload" || !!daysOffFile)
    && (daysOffFrom !== "forecast" || !!forecastId);
  const forecast = readyForecasts.find((f) => f.id === forecastId);
  const forecastHasDaysOff = !!forecast?.daysOff;
  // The days off the strip can show before the plan is tried: the
  // forecast's coming ones, or the file's. A query's show once tried.
  const stripRows: DayOffRow[] | undefined = daysOffFrom === "forecast" ? forecast?.findings?.daysOffComing
    : daysOffFrom === "upload" && daysOffFile ? readDaysOff(daysOffFile.csv).rows : undefined;

  const settings = (): MessageInitShape<typeof VisitPlanSettingsSchema> => ({
    modelId: forecastId || solutionId ? "" : model,
    forecastId,
    solutionId,
    solutionColumn: solutionId ? solutionColumn : "",
    useCustomerColumns: !!forecastId && ownColumns,
    customersCsv: source === "upload" ? customers?.csv : undefined,
    customersDatasetId: source === "dataset" ? dataset ?? "" : "",
    connection: usesDB ? { connectionId: connId } : undefined,
    customersQuery: source === "database" ? customersQuery.trim() : "",
    salespeopleCsv: peopleSource === "upload" ? people?.csv : undefined,
    salespeople: peopleSource === "typed" ? typed.map(toSalesperson) : [],
    salespeopleQuery: peopleSource === "database" ? peopleQuery.trim() : "",
    days: Number(days),
    startDate: repeat.mode === "0" || source !== "database" ? startDate : "",
    timeZone,
    skipWeekdays: skip.map(Number),
    skipVisitedDays: skipVisited,
    visitMinutes,
    offerScope: forecastId ? offerScope : "",
    offerKm: forecastId && offerScope === "near" ? offerKm : 0,
    offerBranch: forecastId && offerScope === "branch" ? offerBranch.trim() : "",
    offerSameKind: !!forecastId && offerSameKind,
    daysOffFrom,
    daysOffQuery: daysOffFrom === "query" ? daysOffQuery.trim() : "",
    daysOffCsv: daysOffFrom === "upload" ? daysOffFile?.csv : undefined,
  });
  const simulate = useMutation(VisitService.method.simulateVisitPlan, { onSuccess: setPreview });
  const create = useMutation(VisitService.method.createVisitPlan, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allVisitQueries });
      notifications.show({ message: t("Making {name}.", { name: res.plan?.name }) });
      await navigate({ to: "/visits/$id", params: { id: res.plan!.id } });
    },
  });
  // Made-up customers and salespeople that go together, with the columns
  // the chosen model reads.
  const exampleData = useMutation(VisitService.method.getVisitPlanExample);
  const fillExample = async (forModel = model) => {
    const res = await exampleData.mutateAsync({ modelId: forModel.startsWith("forecast:") || forModel.startsWith("solution:") ? "" : forModel });
    setCustomers({ name: res.customersName, csv: res.customersCsv });
    setPeople({ name: res.salespeopleName, csv: res.salespeopleCsv });
    setTyped(res.salespeople.map((sp) => ({
      id: sp.id, name: sp.name, area: sp.area, lat: String(sp.startLatitude), lon: String(sp.startLongitude),
      start: clock(sp.dayStartMinute), end: clock(sp.dayEndMinute), max: sp.maxVisits || "", target: sp.monthlyTarget || "",
    })));
    setSource("upload");
    if (peopleSource === "database") setPeopleSource("upload");
    setExample(true);
    changed();
  };
  const saveExample = async (which: "customers" | "salespeople") => {
    const res: GetVisitPlanExampleResponse = await exampleData.mutateAsync({ modelId: forecastId || solutionId ? "" : model });
    if (which === "customers") download(res.customersName, "text/csv", res.customersCsv);
    else download(res.salespeopleName, "text/csv", res.salespeopleCsv);
  };
  const error = simulate.error ?? create.error ?? exampleData.error;
  const changed = () => { setPreview(undefined); simulate.reset(); create.reset(); };

  return (
    <Page
      title={t("Plan visits")}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Plan visits"), to: "/visits" }, { label: t("New plan") }]}
      intro={t("Who visits whom, and in what order, for the next days. Try the plan on your data first; nothing is kept until you make it.")}
    >
      {example ? (
        <Note tone="good" title={t("Using made-up example data.")}>
          {t("180 customers around Jakarta and the 4 salespeople they belong to. Press Try it to see a plan, then swap in your own files.")}
          <Acts><Button size="sm" variant="default" onClick={() => { setCustomers(undefined); setPeople(undefined); setTyped([blankPerson(1)]); setExample(false); changed(); }}>{t("Clear the example")}</Button></Acts>
        </Note>
      ) : (
        <Pane>
          <Line title={t("New to visit plans?")} text={t("Fill in made-up customers and salespeople that go together, and see a plan before you bring your own.")}>
            <Button variant="light" leftSection={<IconSparkles size={18} />} loading={exampleData.isPending} onClick={() => void fillExample()}>{t("Use example data")}</Button>
          </Line>
        </Pane>
      )}

      <Side min={340}>
        <Pane grow={3} title={t("What to plan")} intro={t("Where to go, who goes, and how the days are planned.")}
          end={<Stack gap={6}>
            <Acts>
        <Button variant="default" leftSection={<IconFlask size={18} />} disabled={!ready} loading={simulate.isPending}
          onClick={() => simulate.mutate({ settings: settings() })}>{t("Try it")}</Button>
        <Button leftSection={<IconRoute size={18} />} disabled={!ready} loading={create.isPending}
          onClick={() => create.mutate({ name: name.trim(), settings: settings(), ...repeatRequest(source === "database" ? repeat : once) })}>{t("Make the plan")}</Button>
            </Acts>
            <Text size="xs" c="dimmed" >{t("Try it plans up to 20,000 customers and 100 salespeople and keeps nothing. Make the plan has no such limit and runs in the background.")}</Text>
          </Stack>}>
          <Pills label={t("What to plan")} value={tab} onChange={setTab} data={[
            { value: "where", label: t("Where to go") }, { value: "who", label: t("Who goes") }, { value: "how", label: t("How") },
            ...(forecastId ? [{ value: "offer" as const, label: t("Offer too") }] : []),
          ]} />
          {tab === "where" && (
        <Stack gap="md">
          <Title order={3}>{t("Where to go")}</Title>
          <Stack gap={4}>
            <Text size="sm" c="dimmed">{t("One row per customer, with customer_id, latitude and longitude. Add salesperson_id when there is more than one salesperson; it must match a salesperson's id.")}</Text>
            <Text size="sm" c="dimmed">{t("Without a model, add a priority column: higher is visited first. With an order_value column, such as the average order amount, customers rank by their chance times that value.")}</Text>
            <Text size="sm" c="dimmed">{t("Optional: name, must_visit, open_minute, close_minute, visit_minutes and days_since_last_visit.")}</Text>
          </Stack>
          <SegmentedControl value={source} onChange={(v) => { setSource(v); if (v !== "database" && peopleSource === "database") setPeopleSource("upload"); changed(); }} data={[
            ...(canConnect ? [{ value: "database", label: t("Database") }] : []),
            { value: "upload", label: t("A file") },
            { value: "dataset", label: t("Examples") },
          ]} />
          {source === "upload" && (
            <Stack gap={6}>
              <Upload file={customers} onFile={(f) => { setCustomers(f); setExample(false); changed(); }} hint={t("up to 64 MB; for more customers, read them from a database")} />
              <Anchor component="button" type="button" size="sm" className="self-start" onClick={() => void saveExample("customers")}>
                <Group gap={4} component="span"><IconDownload size={14} />{model && !forecastId ? t("Download an example file with the model's columns") : t("Download an example file")}</Group>
              </Anchor>
            </Stack>
          )}
          {source === "dataset" && (tables.length === 0
            ? <Text size="sm" c="dimmed">{t("No tables of examples yet.")}</Text>
            : <Select label={t("Examples")} data={tables} value={dataset} onChange={(v) => { setDataset(v); changed(); }} allowDeselect={false} />)}
          {usesDB && (
            <Stack gap="sm">
              <ConnectionPicker only={["database"]} value={connId} onChange={(id) => { setConnId(id); changed(); }} />
            </Stack>
          )}
          {source === "database" && connId && (
            <QueryEditor connectionId={connId} label={t("Customers query")} minRows={3} query={customersQuery} onQuery={(q) => { setCustomersQuery(q); changed(); }} stacked
              names={["customer_id", "name", "latitude", "longitude", "salesperson_id", "visit_minutes", "open_minute", "close_minute", "must_visit", "days_since_last_visit", "days_since_last_order", "avg_days_between_orders", "orders_last_90d", "order_value", "priority"]}
              placeholder={"SELECT c.id AS customer_id, c.name, c.lat AS latitude, c.lon AS longitude,\n  a.salesperson_id, current_date - c.last_visit AS days_since_last_visit, ...\nFROM customers c JOIN assignments a ON a.customer_id = c.id AND a.month = date_trunc('month', current_date)"}
              description={t("Join this month's salesperson to each customer, so a rotation shows up the day it starts.")} />
          )}
          <Select label={t("Rank by")} placeholder={t("None: use the priority column")} clearable data={modelChoices} value={model || null}
            onChange={(v) => { setModel(v ?? ""); changed(); if (example) void fillExample(v ?? ""); }}
            description={forecastId
              ? t("The forecast ranks each customer by their chance of ordering in the plan's days times how much, matched by customer_id to its orders, and says why.")
              : solutionId
                ? t("The solution answers each customer, and its answer is their priority: higher is visited first. The customers need the columns its questions read.")
              : fit.length === 0 && readyForecasts.length === 0
                ? t("No model can rank customers yet. Plan from the priority column, or teach an order forecast from your orders.")
                : t("An order forecast, or a model that answers whether a customer orders soon, or in how many days, ranks the customers. A model needs the columns it reads.")} />
          {readyForecasts.length === 0 && (
            <Text size="sm" c="dimmed">{t("No order forecast yet?")}{" "}<AnchorLink size="sm" to="/visits/forecasts/new">{t("Build one from your orders and visits")}</AnchorLink></Text>
          )}
          {solutionId && (
            <Select label={t("Rank by its answer")} placeholder={rankSolution?.steps?.result?.main ? t("{name} (its answer)", { name: rankSolution.steps.result.main }) : t("Its answer")} clearable
              data={[...new Set(solutionAnswers)]} value={solutionColumn || null} onChange={(v) => { setSolutionColumn(v ?? ""); changed(); }}
              description={t("Pick a number the solution works out. Higher is visited first.")} />
          )}
          {forecastId && (
            <Switch label={t("Also use the customers' own priority and order_value")} checked={ownColumns}
              onChange={(e) => { setOwnColumns(e.currentTarget.checked); changed(); }}
              description={t("A priority column weighs each customer against the average priority, and an order_value replaces the forecast's amount where you give one.")} />
          )}
        </Stack>
          )}
          {tab === "who" && (
        <Stack gap="md">
          <Title order={3}>{t("Who goes")}</Title>
          <Stack gap={4}>
            <Text size="sm" c="dimmed">{t("Who visits, and where each one starts and ends the day. Each salesperson's id is what the customers' salesperson_id points to.")}</Text>
            {peopleSource !== "typed" && <Text size="sm" c="dimmed">{t("One row per salesperson, with id, start_latitude and start_longitude. Optional: name, area, day_start_minute and day_end_minute (such as 08:00 and 17:00), max_visits, and monthly_target with an order forecast.")}</Text>}
          </Stack>
          <SegmentedControl value={peopleSource} onChange={(v) => { setPeopleSource(v); changed(); }} data={[
            ...(source === "database" ? [{ value: "database", label: t("Same database") }] : []),
            { value: "upload", label: t("A file") },
            { value: "typed", label: t("Type them in") },
          ]} />
          {peopleSource === "upload" && (
            <Stack gap={6}>
              <Upload file={people} onFile={(f) => { setPeople(f); setExample(false); changed(); }} hint={t("up to 5,000 salespeople")} />
              <Anchor component="button" type="button" size="sm" className="self-start" onClick={() => void saveExample("salespeople")}>
                <Group gap={4} component="span"><IconDownload size={14} />{t("Download an example file")}</Group>
              </Anchor>
            </Stack>
          )}
          {peopleSource === "typed" && (
            <>
              <TypeIn people={typed} onChange={(p) => { setTyped(p); setExample(false); changed(); }} />
              {typedProblem(typed) && <Text size="sm" c="orange">{typedProblem(typed)}</Text>}
            </>
          )}
          {peopleDB && (connId
            ? <QueryEditor connectionId={connId} label={t("Salespeople query")} minRows={2} query={peopleQuery} onQuery={(q) => { setPeopleQuery(q); changed(); }} compact
                names={["id", "name", "area", "start_latitude", "start_longitude", "day_start_minute", "day_end_minute", "max_visits", "monthly_target"]}
                placeholder="SELECT id, name, area, home_lat AS start_latitude, home_lon AS start_longitude FROM salespeople WHERE active" />
            : <Textarea label={t("Salespeople query")} autosize minRows={2} classNames={{ input: "font-mono" }} value={peopleQuery} onChange={(e) => { setPeopleQuery(e.currentTarget.value); changed(); }}
                placeholder="SELECT id, name, area, home_lat AS start_latitude, home_lon AS start_longitude FROM salespeople WHERE active" />)}
        </Stack>
          )}
          {tab === "offer" && forecastId && (
        <OfferTooCard
          kinds={readyForecasts.find((f) => f.id === forecastId)?.findings}
          areas={peopleSource === "typed" ? typed.map((p) => p.area.trim()).filter(Boolean) : []}
          scope={offerScope} km={offerKm} branch={offerBranch} sameKind={offerSameKind}
          onChange={(o) => {
            if (o.scope !== undefined) setOfferScope(o.scope);
            if (o.km !== undefined) setOfferKm(o.km);
            if (o.branch !== undefined) setOfferBranch(o.branch);
            if (o.sameKind !== undefined) setOfferSameKind(o.sameKind);
            changed();
          }} />
          )}
          {tab === "how" && (
        <Stack gap="md">
          <Title order={3}>{t("The days")}</Title>
          <SimpleGrid cols={{ base: 1, sm: 2 }}>
            <div>
              <Text size="sm" fw={500} mb={4}>{t("Days to plan")}</Text>
              <SegmentedControl fullWidth value={days} onChange={(v) => { setDays(v); changed(); }} data={["1", "2", "3", "4", "5", "6", "7"]} />
            </div>
            <PlanRepeat value={source === "database" ? repeat : once} disabled={source !== "database"} onChange={(r) => { setRepeat(r); changed(); }}
              description={source === "database" ? t("Made again, it reads the customers afresh and plans from that day.") : t("Only a plan from a database can be made again.")} />
            <TextInput type="date" label={t("First day")} description={t("Empty means the day it is made.")} value={startDate} disabled={repeat.mode !== "0" && source === "database"} onChange={(e) => { setStartDate(e.currentTarget.value); changed(); }} />
            <TextInput label={t("Time zone")} description={t("Whose day it is.")} value={timeZone} onChange={(e) => { setTimeZone(e.currentTarget.value); changed(); }} />
          </SimpleGrid>
          <div>
            <Text size="sm" fw={500} mb={6}>{t("Days off every week")}</Text>
            <Chip.Group multiple value={skip} onChange={(v) => { setSkip(v); changed(); }}>
              <Group gap="xs">{weekdays.map((d, i) => <Chip key={d} value={String(i)} size="sm">{d}</Chip>)}</Group>
            </Chip.Group>
          </div>
          <Stack gap="xs">
            <div>
              <Text size="sm" fw={500}>{t("Dates off (optional)")}</Text>
              <Text size="xs" c="dimmed">{t("Holidays nobody works, and leave for one salesperson when the row has a salesperson_id. Nobody is planned on them.")}</Text>
            </div>
            <SegmentedControl value={daysOffFrom} onChange={(v) => { setDaysOffFrom(v); changed(); }} data={[
              { value: "", label: t("The company's") },
              ...(forecastId ? [{ value: "forecast", label: t("From the sales forecast") }] : []),
              ...(usesDB ? [{ value: "query", label: t("Same database") }] : []),
              { value: "upload", label: t("A file") },
            ]} />
            {daysOffFrom === "" && <Text size="xs" c="dimmed">{t("The company's days off from Settings, if any are set.")}</Text>}
            {daysOffFrom === "forecast" && !forecastHasDaysOff && (
              <Alert color="orange" icon={<IconAlertCircle />}>{t("This sales forecast has no days off. Add them to the forecast, or give them here as a file.")}</Alert>
            )}
            {daysOffFrom === "query" && (
              <QueryEditor connectionId={connId} label={t("Days off query")} minRows={3} query={daysOffQuery} onQuery={(q) => { setDaysOffQuery(q); changed(); }} stacked
                names={["date", "end_date", "salesperson_id", "name"]}
                description={t("date, and optionally end_date, salesperson_id and name.")} />
            )}
            {daysOffFrom === "upload" && (
              <>
                <Upload file={daysOffFile} onFile={(f) => { setDaysOffFile(f); changed(); }} hint={t("date, end_date, salesperson_id, name")} />
                {daysOffFile && <DaysOffPreview csv={daysOffFile.csv} />}
              </>
            )}
            {stripRows && (daysOffFrom !== "forecast" || forecastHasDaysOff) && (
              <DaysStrip start={startDate || localToday()} days={Number(days)} skipWeekdays={skip.map(Number)} rows={stripRows}
                names={peopleSource === "typed" ? new Map(typed.map((p) => [p.id.trim(), p.name.trim()])) : undefined} />
            )}
            {daysOffFrom === "query" && <Text size="xs" c="dimmed">{t("Try it to see which days the query gives.")}</Text>}
          </Stack>
          <SimpleGrid cols={{ base: 1, sm: 2 }}>
            <NumberInput label={t("Leave out customers visited in the last")} rightSection={<Text size="sm" c="dimmed" pr="sm">{t("days")}</Text>} rightSectionWidth={56} min={0} max={90}
              description={t("By any salesperson, from days_since_last_visit. 0 plans everyone. A must_visit customer is always planned.")}
              value={skipVisited} onChange={(v) => { setSkipVisited(typeof v === "number" ? v : 0); changed(); }} />
            <NumberInput label={t("A visit takes")} rightSection={<Text size="sm" c="dimmed" pr="sm">{t("min")}</Text>} rightSectionWidth={48} min={0} max={720}
              description={t("Unless the customer's visit_minutes says otherwise.")}
              value={visitMinutes} onChange={(v) => { setVisitMinutes(typeof v === "number" ? v : 30); changed(); }} />
          </SimpleGrid>
          <TextInput label={t("Name")} placeholder={t("Optional")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
        </Stack>
          )}
        </Pane>
        <Pane grow={2} title={t("The plan, tried")} intro={t("Try it to see who goes where. Nothing is kept until you make the plan.")}>
          {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
          {preview ? <Preview res={preview} /> : <Says>{t("No plan tried yet.")}</Says>}
        </Pane>
      </Side>
    </Page>
  );
}

type OfferChange = { scope?: string; km?: number; branch?: string; sameKind?: boolean };

// OfferTooCard says whom Offer too compares each customer with: everyone,
// the customers within some km, or a branch; and whether only customers of
// the same kind count.
function OfferTooCard({ kinds, areas, scope, km, branch, sameKind, onChange }: {
  kinds?: { kinds: number; kindColumn: string; kindIgnored: boolean };
  areas: string[]; scope: string; km: number; branch: string; sameKind: boolean; onChange: (o: OfferChange) => void;
}) {
  const hasKinds = !!kinds && kinds.kinds > 0;
  return (
    <div>
      <Stack gap="md">
        <Stack gap={4}>
          <Title order={3}>{t("Offer too")}</Title>
          <Text size="sm" c="dimmed">{t("Each visit can suggest products, and promos, the customer doesn't buy yet but customers like them do. Choose whom they are compared with.")}</Text>
        </Stack>
        <Radio.Group value={scope} onChange={(v) => onChange({ scope: v })} label={t("Compare with")}>
          <Stack gap="sm" mt={6}>
            <Radio value="" label={t("Everyone")} description={t("All customers in the forecast. Without same kind, this suggests what goes together with what they already buy.")} />
            <Radio value="near" label={t("Customers nearby")} description={t("Those within a distance of each customer, by their latitude and longitude.")} />
            {scope === "near" && (
              <NumberInput ml={30} maw={220} label={t("Within")} rightSection={<Text size="sm" c="dimmed" pr="sm">km</Text>} rightSectionWidth={40} min={1} max={200}
                value={km} onChange={(v) => onChange({ km: typeof v === "number" ? v : 30 })} />
            )}
            <Radio value="branch" label={t("Customers in a branch")} description={t("From a branch column in the customers or orders, or the salesperson's area.")} />
            {scope === "branch" && (
              <Autocomplete ml={30} maw={320} label={t("Branch")} placeholder={t("Each customer's own branch")} data={[...new Set(areas)]}
                description={t("Leave it empty to compare each customer with their own branch, or name one, such as Bandung, to compare everyone with it.")}
                value={branch} onChange={(v) => onChange({ branch: v })} maxLength={100} />
            )}
          </Stack>
        </Radio.Group>
        <Checkbox checked={sameKind} onChange={(e) => onChange({ sameKind: e.currentTarget.checked })}
          label={t("Only customers of the same kind")}
          description={hasKinds
            ? t("Kinds come from the {column} column of the orders: {n} kinds.", { column: kinds!.kindColumn, n: kinds!.kinds })
            : t("Add a customer_category column, such as minimarket or warung, to the orders or the customers.")} />
        <Text size="xs" c="dimmed">{t("With fewer than 5 customers to compare with, the group widens, and the reason says so.")}</Text>
      </Stack>
    </div>
  );
}

function Preview({ res }: { res: SimulateVisitPlanResponse }) {
  const p = res.plan!;
  const shown = res.salespeople.slice(0, 50);
  const offDays = p.daysOffFrom !== "";
  return (
    <div>
      <Stack gap="md">
        <Group justify="space-between">
          <Text size="sm" fw={650}>{offDays ? t("{days}, {n} working days", { days: planDays(p), n: p.workDays }) : planDays(p)}</Text>
        </Group>
        <SimpleGrid cols={2} spacing="xs">
          <StatTile value={Number(p.salespeople).toLocaleString()} label={t("salespeople")} />
          <StatTile value={Number(p.visits).toLocaleString()} label={t("visits")} hint={t("of {n1} customers", { n1: Number(p.customers).toLocaleString() })} />
          <StatTile value={percent(p.covered)} label={t("of likely orders visited")} />
          <StatTile value={Number(p.needLook).toLocaleString()} label={t("need a look")} />
        </SimpleGrid>
        {p.warnings.map((w) => <Alert key={w} color="orange" icon={<IconAlertCircle />}>{w}</Alert>)}
        {offDays && <PlanDaysOffNote rows={p.daysOff} workDays={p.workDays} />}
        <Wide label={t("The plan, tried")}>
          <Table fz="sm">
            <Table.Thead><Table.Tr><Table.Th>{t("Salesperson")}</Table.Th><Table.Th>{t("Area")}</Table.Th><Table.Th ta="right">{t("Customers")}</Table.Th><Table.Th ta="right">{t("Visits")}</Table.Th><Table.Th ta="right">{t("Km")}</Table.Th>{offDays && <Table.Th ta="right">{t("Days")}</Table.Th>}<Table.Th>{t("Note")}</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>
              {shown.map((s) => {
                const sp = s.salesperson!;
                return (
                  <Table.Tr key={sp.id}>
                    <Table.Td>{sp.name || sp.id}</Table.Td>
                    <Table.Td>{sp.area}</Table.Td>
                    <Table.Td ta="right">{sp.customers.toLocaleString()}</Table.Td>
                    <Table.Td ta="right">{sp.visits.toLocaleString()}</Table.Td>
                    <Table.Td ta="right">{Math.round(sp.km).toLocaleString()}</Table.Td>
                    {offDays && <Table.Td ta="right">{t("{w} of {n}", { w: sp.workDays, n: p.workDays })}</Table.Td>}
                    <Table.Td>{sp.problem ? <StatusPill tone="warn">{sp.problem}</StatusPill> : <LeavePill rows={sp.daysOff} />}</Table.Td>
                  </Table.Tr>
                );
              })}
            </Table.Tbody>
          </Table>
        </Wide>
        {res.salespeople.length > shown.length && <Text size="sm" c="dimmed">{t("And")}{" "}{res.salespeople.length - shown.length}{" "}{t("more. Make the plan to see them all, with each day's route.")}</Text>}
      </Stack>
    </div>
  );
}
