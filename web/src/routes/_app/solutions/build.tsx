import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Card, Group, Loader, SegmentedControl, Select, Stack, Table, Tabs, Text, TextInput, ThemeIcon, Tooltip } from "@mantine/core";
import { IconAlertCircle, IconCircleCheck, IconCircleDashed, IconCube, IconMath, IconPlayerPlay, IconPlus, IconSparkles, IconTrash, IconBolt } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { SolutionService, type CheckSolutionResponse, type ModelFit, type SolutionResult, type TrySolutionResponse } from "../../../api/gen/mimir/v1/solution_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listConnections, listDatasets, listModels, listSolutions, listVisitForecasts, whoAmI } from "../../../api/queries";
import { ConnectionPicker } from "../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../components/CsvDrop";
import { Page } from "../../../components/Page";
import { QueryEditor } from "../../../components/QueryBuilder";
import { emptyResult, ResultShape, resultMissing, shapeIcon, type Result } from "../../../components/ResultShape";
import { shapeTitle, SolutionResultView } from "../../../components/SolutionResult";
import { t } from "../../../i18n";
import { opNames } from "../../../lib/builtSteps";
import { forecastModels, fromOrders } from "../../../lib/forecasts";

// The builder: the four steps of a solution, about anything. It makes a
// new one, or changes the one ?id names.
export const Route = createFileRoute("/_app/solutions/build")({
  validateSearch: z.object({ id: z.string().optional() }),
  loaderDeps: ({ search }) => ({ id: search.id }),
  loader: ({ context, deps }) => Promise.all([
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listDatasets),
    context.queryClient.ensureQueryData(listSolutions),
    context.queryClient.ensureQueryData(listVisitForecasts),
    context.queryClient.ensureQueryData(whoAmI),
    deps.id ? context.queryClient.ensureQueryData(getSolution(deps.id)) : null,
  ]),
  component: Build,
});

type Source = "upload" | "dataset" | "query";
// A question is answered by a model or another solution; by is
// "model:<id>", "solution:<id>" or "forecast:<id>". An order forecast is
// a ready-made solution, and a model taught from orders is asked through
// the orders it learned from, so both go by "forecast:<id>".
type Question = { key: number; label: string; by: string; matches: Record<string, string> };
type Candidate = { by: string; name: string; group: string };
type Rule = { label: string; column: string; op: string; value: string };
type Combine = { key: number; name: string; how: "math" | "rules"; math: string; rules: Rule[]; otherwise: string };

let nextKey = 1;
const newRule = (): Rule => ({ label: "", column: "", op: "over", value: "" });

function Build() {
  const { id } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: models } = useSuspenseQuery(listModels);
  const { data: datasets } = useSuspenseQuery(listDatasets);
  const { data: built } = useSuspenseQuery(listSolutions);
  const { data: fdata } = useSuspenseQuery(listVisitForecasts);
  const { data: me } = useSuspenseQuery(whoAmI);
  const editing = Route.useLoaderData()[5]?.solution;
  // Reading through a connection needs the right to query databases.
  const canConnect = me.permissions.includes("databases.query");

  const [name, setName] = useState(editing?.name ?? "");
  const [about, setAbout] = useState(editing?.about ?? "");
  const [source, setSource] = useState<Source>(editing?.source === "dataset" || editing?.source === "query" ? editing.source : "upload");
  const [file, setFile] = useState<CsvFile>();
  const [datasetId, setDatasetId] = useState(editing?.datasetId ?? "");
  // A query is read once Read the list is pressed: read is the connection
  // and query last read, so typing doesn't read the list on every key.
  const [connId, setConnId] = useState(editing?.connectionId ?? "");
  const [query, setQuery] = useState(editing?.query ?? "");
  const [read, setRead] = useState<{ connId: string; query: string } | undefined>(editing?.source === "query" ? { connId: editing.connectionId, query: editing.query } : undefined);
  const conns = useQuery({ ...listConnections, enabled: canConnect });
  const connKind = conns.data?.connections.find((c) => c.id === connId)?.kind ?? "";
  const changeQuery = (id: string, q: string) => { setConnId(id); setQuery(q); setRead(undefined); };
  const [questions, setQuestions] = useState<Question[]>(() =>
    (editing?.steps?.questions ?? []).map((q) => ({
      key: nextKey++, label: q.label, matches: { ...q.matches },
      by: q.solutionId ? `solution:${q.solutionId}` : q.forecastId ? `forecast:${q.forecastId}` : `model:${q.modelId}`,
    })));
  const [combines, setCombines] = useState<Combine[]>(() =>
    (editing?.steps?.combines ?? []).map((c) => ({ key: nextKey++, name: c.name, how: c.math ? "math" : "rules", math: c.math, rules: c.rules.map((r) => ({ ...r })), otherwise: c.otherwise })));
  const [result, setResult] = useState<Result>(() => resultOf(editing?.steps?.result));
  const [tried, setTried] = useState<TrySolutionResponse>();

  // The rows, as the requests send them: new ones, or the saved ones.
  const sameQuery = editing?.source === "query" && read?.connId === editing.connectionId && read.query === editing.query;
  const rows = source === "upload" ? (file ? { csv: file.csv } : undefined)
    : source === "query" ? (read && !sameQuery ? { connection: { connectionId: read.connId }, query: read.query } : undefined)
    : (datasetId && datasetId !== editing?.datasetId ? { datasetId } : undefined);
  const savedRows = !!editing && !rows && (source === "dataset" ? editing.source === "dataset" && datasetId === editing.datasetId : source === "query" ? sameQuery : editing.source === "upload");
  const hasRows = !!rows || savedRows;
  const rowsKey = rows ? (rows.csv ? `f:${file?.name}:${file?.csv.length}` : rows.query ? `q:${read?.connId}:${read?.query}` : `d:${rows.datasetId}`) : savedRows ? `s:${id}` : "";

  // Every model but language ones and every other solution is checked
  // against the rows; those that can't read them come back as not
  // fitting. Models taught from orders, and the two of an order forecast,
  // are asked through their orders, by customer id.
  const candidates = useMemo((): Candidate[] => {
    const parts = forecastModels(fdata.forecasts);
    const ordersModels = fdata.forecasts.filter(fromOrders);
    const readyMade = fdata.forecasts.filter((f) => !fromOrders(f));
    return [
      ...models.models.filter((m) => !m.language && !parts.has(m.id)).slice(0, 200).map((m) => ({ by: `model:${m.id}`, name: m.name, group: t("Models") })),
      ...ordersModels.slice(0, 50).map((f) => ({ by: `forecast:${f.id}`, name: f.name, group: t("Models") })),
      ...built.solutions.filter((x) => x.id !== id).slice(0, 50).map((x) => ({ by: `solution:${x.id}`, name: x.name, group: t("Your solutions") })),
      ...readyMade.slice(0, 50).map((f) => ({ by: `forecast:${f.id}`, name: f.name, group: t("Your solutions") })),
    ];
  }, [models, built, fdata, id]);
  const check = useMutation(SolutionService.method.checkSolution);
  const [fit, setFit] = useState<CheckSolutionResponse>();
  useEffect(() => {
    setFit(undefined); setTried(undefined);
    if (!rowsKey) return;
    const ids = (kind: string) => candidates.filter((c) => c.by.startsWith(kind + ":")).map((c) => c.by.slice(kind.length + 1));
    check.mutate({ rows, solutionId: savedRows ? id : "", modelIds: ids("model"), solutionIds: ids("solution"), forecastIds: ids("forecast") }, { onSuccess: setFit });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rowsKey]);
  const fits = useMemo(() => new Map((fit?.fits ?? []).map((f) => [`${f.kind || "model"}:${f.modelId}`, f])), [fit]);
  const listColumns = fit?.columns ?? [];

  // Columns a combined answer can read: the list's and every answer's.
  // The first answer takes the question's name; the rest add theirs.
  const namesOf = (q: Question) => {
    const label = q.label.trim();
    if (!label) return [];
    return [label, ...(fits.get(q.by)?.adds ?? []).map((a) => `${label} ${a}`)];
  };
  const answerColumns = questions.flatMap(namesOf);
  const combineNames = combines.map((c) => c.name.trim()).filter(Boolean);
  const columnsFor = (upTo: number) => [...listColumns, ...answerColumns, ...combines.slice(0, upTo).map((c) => c.name.trim()).filter(Boolean)];
  const allColumns = [...listColumns, ...answerColumns, ...combineNames];

  const steps = () => ({
    questions: questions.map((q) => {
      const [kind, ref] = split(q.by);
      return {
        label: q.label.trim(), matches: Object.fromEntries(Object.entries(q.matches).filter(([, v]) => v)),
        modelId: kind === "model" ? ref : "", solutionId: kind === "solution" ? ref : "", forecastId: kind === "forecast" ? ref : "",
      };
    }),
    combines: combines.map((c) => c.how === "math"
      ? { name: c.name.trim(), math: c.math, rules: [], otherwise: "" }
      : { name: c.name.trim(), math: "", rules: c.rules, otherwise: c.otherwise }),
    result: { ...result, sums: result.sums.filter((x) => x.how === "count" || x.column), people: result.people.filter((p) => p.name.trim()), rules: result.rules.filter((r) => r.column) },
  });
  const trySol = useMutation(SolutionService.method.trySolution, { onSuccess: setTried });
  const create = useMutation(SolutionService.method.createSolution);
  const update = useMutation(SolutionService.method.updateSolution);
  const saving = create.isPending || update.isPending;
  const saveError = create.error ?? update.error;
  const save = () => {
    const done = (sid: string) => {
      void queryClient.invalidateQueries({ queryKey: listSolutions.queryKey });
      void queryClient.invalidateQueries({ queryKey: getSolution(sid).queryKey });
      void navigate({ to: "/solutions/$id", params: { id: sid } });
    };
    if (editing) update.mutate({ id: editing.id, name, about, rows, steps: steps() }, { onSuccess: () => done(editing.id) });
    else create.mutate({ name, about, rows, steps: steps() }, { onSuccess: (r) => done(r.solution!.id) });
  };

  const missing = resultMissing(result);
  const ready = hasRows && name.trim() !== "" && questions.length > 0 && questions.every((q) => q.label.trim() && q.by) && !missing;
  // "a machine" reads "each machine" in the second step.
  const rowWord = about.trim().replace(/^(a|an|the)\s+/i, "") || t("row");
  // Tables mimir made for itself, such as the examples an order forecast
  // teaches its models with, aren't lists to answer about.
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE && (!d.madeFor || d.id === datasetId)).map((d) => ({ value: d.id, label: d.name }));

  return (
    <Page
      title={editing ? t("Change {name}", { name: editing.name }) : t("Build your own")}
      crumbs={editing
        ? [{ label: t("Solutions"), to: "/solutions" }, { label: editing.name, to: `/solutions/${editing.id}` }, { label: t("Change") }]
        : [{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution"), to: "/solutions/new" }, { label: t("Build your own") }]}
      intro={t("A list of anything, your models' answers about each row, and how to put them together. Nothing here assumes sales: machines, invoices, students and shipments all work the same way.")}
      actions={
        <Group gap="xs">
          <Button variant="default" leftSection={<IconPlayerPlay size={18} />} disabled={!ready} loading={trySol.isPending}
            onClick={() => trySol.mutate({ rows, solutionId: savedRows ? id : "", steps: steps() })}>{t("Try on 20 rows")}</Button>
          <Button disabled={!ready} loading={saving} onClick={save}>{t("Save and run")}</Button>
        </Group>
      }
    >
      {saveError && <Alert color="red" icon={<IconAlertCircle />}>{message(saveError)}</Alert>}
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <Stack gap="md">
          <StepCard n={1} done={hasRows && about.trim() !== ""} title={about.trim() ? t("Each row is {about}", { about: about.trim() }) : t("What is each row about?")}
            hint={t("Your models already learned from past examples. Here you bring the rows you want answers about now, such as today's customers or this month's invoices: one row for each.")}>
            <Stack gap="sm">
              <div className="grid gap-3 sm:grid-cols-2">
                <TextInput label={t("Each row is")} placeholder={t("a machine, an invoice, a student…")} value={about} onChange={(e) => setAbout(e.currentTarget.value)} maxLength={80} />
                <TextInput label={t("Name")} placeholder={t("Machine health")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
              </div>
              <SegmentedControl value={source} onChange={(v) => setSource(v as Source)} data={[
                { value: "upload", label: t("Upload a file") },
                ...(canConnect || source === "query" ? [{ value: "query", label: t("From a database") }] : []),
                { value: "dataset", label: t("A table already here") },
              ]} />
              {source === "upload" && (
                <CsvDrop file={file} onFile={setFile} sheets hint={editing?.source === "upload" ? t("Keeps the file you uploaded before. Drop a new one to replace it.") : t("A .csv or .xlsx file with a header row.")} />
              )}
              {source === "dataset" && (
                <Select placeholder={t("Pick a table")} data={tables} value={datasetId || null} onChange={(v) => setDatasetId(v ?? "")} searchable
                  description={t("A table you already added to mimir, for example one you taught a model with. Pick it only if it holds the rows you want answers about.")}
                  nothingFoundMessage={t("No tables yet.")} />
              )}
              {source === "query" && (
                <Stack gap="sm">
                  <Text size="sm" c="dimmed">{t("The list is read again every time the solution runs, so it always answers about the rows as they are then.")}</Text>
                  <ConnectionPicker only={["database", "webapi"]} value={connId} onChange={(cid) => changeQuery(cid, query)} />
                  {connId && (connKind === "webapi" ? (
                    <TextInput label={t("Path")} description={t("Added to the connection's address. The answer can be JSON or CSV; mimir finds the list of rows in it.")} placeholder="/customers?active=true"
                      value={query} onChange={(e) => changeQuery(connId, e.currentTarget.value)} classNames={{ input: "font-mono" }} />
                  ) : (
                    <QueryEditor connectionId={connId} query={query} onQuery={(q) => changeQuery(connId, q)}
                      description={t("One row for each thing you want answers about, with the columns your models read.")}
                      placeholder="SELECT customer_id, last_order_days, orders_last_year FROM customers WHERE active" />
                  ))}
                  <Group>
                    <Button variant="default" disabled={!connId || !query.trim() || (read?.connId === connId && read.query === query.trim())} loading={check.isPending}
                      onClick={() => setRead({ connId, query: query.trim() })}>{t("Read the list")}</Button>
                  </Group>
                </Stack>
              )}
              {check.isPending && <Group gap="xs"><Loader size="xs" /><Text size="sm" c="dimmed">{t("Reading the list…")}</Text></Group>}
              {check.error && <Alert color="red" icon={<IconAlertCircle />}>{message(check.error)}</Alert>}
              {fit && (
                <Group gap={6}>
                  <Badge variant="light" color="gray">{fit.rows === 1n ? t("1 row") : t("{n} rows", { n: fit.rows.toLocaleString() })}</Badge>
                  <Badge variant="light" color="gray">{t("{n} columns", { n: fit.columns.length })}</Badge>
                </Group>
              )}
            </Stack>
          </StepCard>

          <StepCard n={2} done={questions.length > 0 && questions.every((q) => q.label && q.by)} title={t("Ask about each {about}", { about: rowWord })}
            hint={t("Each question is answered by one of your models or another of your solutions. A later question can use an earlier answer.")}>
            <Stack gap="sm">
              {questions.map((q, i) => (
                <QuestionCard key={q.key} q={q} index={i} fits={fits} candidates={candidates} listColumns={[...listColumns, ...questions.slice(0, i).flatMap(namesOf)]} hasFit={!!fit}
                  onChange={(next) => setQuestions((qs) => qs.map((x) => x.key === q.key ? next : x))}
                  onRemove={() => setQuestions((qs) => qs.filter((x) => x.key !== q.key))} />
              ))}
              <Group>
                <Button variant="default" leftSection={<IconPlus size={16} />}
                  onClick={() => setQuestions((qs) => [...qs, { key: nextKey++, label: "", by: "", matches: {} }])}>{t("Add a question")}</Button>
              </Group>
            </Stack>
          </StepCard>

          <StepCard n={3} done={combines.length > 0} title={t("Put the answers together")}
            hint={t("Optional. Work out a number with math, or a decision with rules such as Stop now if the chance of failing is over 80%.")}>
            <Stack gap="sm">
              {combines.map((c, i) => (
                <CombineCard key={c.key} c={c} columns={columnsFor(i)}
                  onChange={(next) => setCombines((cs) => cs.map((x) => x.key === c.key ? next : x))}
                  onRemove={() => setCombines((cs) => cs.filter((x) => x.key !== c.key))} />
              ))}
              <Group gap="xs">
                <Button variant="default" leftSection={<IconMath size={16} />}
                  onClick={() => setCombines((cs) => [...cs, { key: nextKey++, name: "", how: "math", math: "", rules: [], otherwise: "" }])}>{t("Add math")}</Button>
                <Button variant="default" leftSection={<IconBolt size={16} />}
                  onClick={() => setCombines((cs) => [...cs, { key: nextKey++, name: "", how: "rules", math: "", rules: [newRule()], otherwise: "" }])}>{t("Add rules")}</Button>
              </Group>
            </Stack>
          </StepCard>

          <StepCard n={4} done={!missing && questions.length > 0} title={t("Show the result as: {shape}", { shape: shapeTitle(result.shape).toLowerCase() })}
            hint={t("How the answers come out: every row, a ranked list, a summary, alerts, a plan for people and more. Every result downloads as Excel, CSV, JSON or a PDF report, and apps get it by API.")}>
            <ResultShape value={result} onChange={setResult} listColumns={listColumns} answers={[...answerColumns, ...combineNames]} all={allColumns} />
            {missing && questions.length > 0 && <Text size="sm" c="orange">{missing}</Text>}
          </StepCard>
        </Stack>

        <Stack gap="md" className="lg:sticky lg:top-4">
          <Card withBorder padding="lg" radius="lg">
            <Text fw={650}>{t("How it fits together")}</Text>
            <Text size="sm" c="dimmed" mb="sm">{fit ? t("We checked each model against your list.") : t("Bring a list to check your models against it.")}</Text>
            <Stack gap="xs">
              {questions.filter((q) => q.by).map((q) => {
                const f = fits.get(q.by);
                const missing = (f?.missing ?? []).filter((m) => !q.matches[m]);
                const ok = f?.fits && missing.length === 0;
                return (
                  <Group key={q.key} justify="space-between" wrap="nowrap" gap="xs">
                    <Text size="sm" className="min-w-0" truncate>{q.label || f?.modelName}</Text>
                    {f && (ok
                      ? <Group gap={4} wrap="nowrap"><IconCircleCheck size={16} color="var(--mantine-color-teal-6)" /><Text size="xs" c="dimmed">{t("{n} of {m} columns", { n: f.reads.length, m: f.reads.length })}</Text></Group>
                      : <Text size="xs" c={f.fits ? "orange" : "red"}>{f.fits ? t("{n} missing", { n: missing.length }) : t("Doesn't fit")}</Text>)}
                  </Group>
                );
              })}
              {questions.length === 0 && <Text size="sm" c="dimmed">{t("Add a question to see how it fits.")}</Text>}
            </Stack>
          </Card>
          <Card withBorder padding="lg" radius="lg">
            <Group gap="xs" wrap="nowrap" mb={4}>
              <ThemeIcon variant="light" size={30} radius="md">{(() => { const I = shapeIcon(result.shape); return <I size={18} />; })()}</ThemeIcon>
              <Text fw={650}>{shapeTitle(result.shape)}</Text>
            </Group>
            <Text size="sm" c="dimmed">{t("Try it on 20 rows to see the result before you save.")}</Text>
          </Card>
        </Stack>
      </div>
      {(tried || trySol.error) && (
        <Card withBorder padding="lg" radius="lg">
          <Text fw={650} fz="lg" mb="xs">{t("Last try")}</Text>
          {trySol.error ? <Alert color="red" icon={<IconAlertCircle />}>{message(trySol.error)}</Alert> : tried && <Tried tried={tried} result={steps().result} />}
        </Card>
      )}
    </Page>
  );
}

function StepCard({ n, done, title, hint, children }: { n: number; done: boolean; title: string; hint: string; children?: ReactNode }) {
  return (
    <Card withBorder padding="lg" radius="lg">
      <Group align="flex-start" wrap="nowrap" gap="md">
        <ThemeIcon size={34} radius="xl" variant={done ? "filled" : "light"} className="shrink-0">
          {done ? <IconCircleCheck size={20} /> : <Text fw={700}>{n}</Text>}
        </ThemeIcon>
        <Stack gap="sm" className="min-w-0 flex-1">
          <div>
            <Text fw={650} fz="lg">{title}</Text>
            <Text size="sm" c="dimmed">{hint}</Text>
          </div>
          {children}
        </Stack>
      </Group>
    </Card>
  );
}

const answerWords = (a: string) => a === "label" ? t("Picks a label") : a === "number" ? t("A number") : a === "ranked" ? t("A ranked list") : a === "several" ? t("Several numbers") : a === "details" ? t("Details from text")
  : a === "solution" ? t("Another solution's answers") : a === "forecast" ? t("Expected order, chance and amount") : "";

const split = (by: string) => { const i = by.indexOf(":"); return [by.slice(0, i), by.slice(i + 1)] as const; };
// kindIcon marks what answers a question: a model, or a solution.
const kindIcon = (c?: Candidate) => !c ? <IconCube size={16} /> : c.group === t("Models") ? <IconCube size={16} /> : <IconSparkles size={16} />;

function QuestionCard({ q, index, fits, candidates, listColumns, hasFit, onChange, onRemove }: {
  q: Question; index: number; fits: Map<string, ModelFit>; candidates: Candidate[]; listColumns: string[]; hasFit: boolean;
  onChange: (q: Question) => void; onRemove: () => void;
}) {
  const f = fits.get(q.by);
  // In each group, what fits comes first; what can't read the list can't
  // be picked.
  const groups = [...new Set(candidates.map((c) => c.group))].map((group) => ({
    group,
    items: candidates.filter((c) => c.group === group).map((c) => {
      const cf = fits.get(c.by);
      const disabled = hasFit && !!cf && !cf.fits;
      return { value: c.by, label: disabled ? t("{name} · {why}", { name: c.name, why: cf.why ? shortWhy(cf) : t("doesn't fit") }) : c.name, disabled };
    }).sort((a, b) => Number(a.disabled) - Number(b.disabled)),
  })).filter((g) => g.items.length > 0);
  const pick = (by: string | null) => {
    const cf = by ? fits.get(by) : undefined;
    // A missing column with a likely match starts matched to it.
    const matches: Record<string, string> = {};
    (cf?.missing ?? []).forEach((m, i) => { if (cf?.suggestions[i]) matches[m] = cf.suggestions[i]; });
    onChange({ ...q, by: by ?? "", matches, label: q.label || (cf?.modelName ?? candidates.find((c) => c.by === by)?.name ?? "") });
  };
  return (
    <Card withBorder padding="md" radius="md">
      <Stack gap="sm">
        <Group justify="space-between" wrap="nowrap" align="flex-start">
          <div className="grid min-w-0 flex-1 gap-3 sm:grid-cols-2">
            <TextInput label={t("Question {n}", { n: index + 1 })} placeholder={t("Will it fail in the next 7 days?")} value={q.label} maxLength={80}
              onChange={(e) => onChange({ ...q, label: e.currentTarget.value })} />
            <Select label={t("Answered by")} placeholder={t("A model or solution")} searchable value={q.by || null} onChange={pick}
              data={groups} nothingFoundMessage={t("Nothing matches.")} leftSection={kindIcon(candidates.find((c) => c.by === q.by))} />
          </div>
          <Tooltip label={t("Remove this question")}>
            <ActionIcon variant="subtle" color="gray" mt={24} aria-label={t("Remove this question")} onClick={onRemove}><IconTrash size={16} /></ActionIcon>
          </Tooltip>
        </Group>
        {f && (
          <Stack gap={6}>
            <Group gap={6}>
              {f.answers && <Badge variant="light" color="gray">{answerWords(f.answers)}</Badge>}
              {f.found.length > 0 && <Badge variant="light" color="teal" leftSection={<IconCircleCheck size={12} />}>{t("{n} columns found", { n: f.found.length })}</Badge>}
            </Group>
            {!f.fits && <Text size="sm" c="red">{f.why}</Text>}
            {f.missing.length > 0 && (
              <Stack gap={6}>
                <Text size="sm" c="dimmed">{t("Your list doesn't have these columns by name. Match each to one of yours, or leave it empty and the answers get less sure.")}</Text>
                {f.missing.map((m) => (
                  <Group key={m} gap="xs" wrap="nowrap">
                    {q.matches[m] ? <IconCircleCheck size={16} color="var(--mantine-color-teal-6)" className="shrink-0" /> : <IconCircleDashed size={16} className="shrink-0 opacity-50" />}
                    <Text size="sm" ff="monospace" className="w-40 shrink-0 truncate">{m}</Text>
                    <Select size="xs" placeholder={t("Leave empty")} clearable searchable data={listColumns} value={q.matches[m] || null} className="min-w-0 flex-1"
                      aria-label={t("Column for {name}", { name: m })}
                      onChange={(v) => onChange({ ...q, matches: { ...q.matches, [m]: v ?? "" } })} />
                  </Group>
                ))}
              </Stack>
            )}
          </Stack>
        )}
      </Stack>
    </Card>
  );
}

function CombineCard({ c, columns, onChange, onRemove }: { c: Combine; columns: string[]; onChange: (c: Combine) => void; onRemove: () => void }) {
  const ref = (col: string) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(col) ? col : `[${col}]`;
  const setRule = (i: number, r: Partial<Rule>) => onChange({ ...c, rules: c.rules.map((x, j) => j === i ? { ...x, ...r } : x) });
  return (
    <Card withBorder padding="md" radius="md">
      <Stack gap="sm">
        <Group justify="space-between" wrap="nowrap" align="flex-end">
          <TextInput label={c.how === "math" ? t("Number to work out") : t("Decision to make")} placeholder={c.how === "math" ? t("Cost at risk") : t("Do next")}
            value={c.name} maxLength={80} onChange={(e) => onChange({ ...c, name: e.currentTarget.value })} className="flex-1" />
          <Tooltip label={t("Remove this")}>
            <ActionIcon variant="subtle" color="gray" mb={4} aria-label={t("Remove this")} onClick={onRemove}><IconTrash size={16} /></ActionIcon>
          </Tooltip>
        </Group>
        {c.how === "math" ? (
          <Stack gap={6}>
            <TextInput label={t("Math")} placeholder="[Will it fail? confidence] * downtime_cost_per_day" ff="monospace" value={c.math}
              styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
              onChange={(e) => onChange({ ...c, math: e.currentTarget.value })}
              description={t("Use + - * / and brackets. Click a column to add it.")} />
            <Group gap={4}>
              {columns.map((col) => (
                <Badge key={col} variant="light" color="gray" className="cursor-pointer normal-case" component="button" type="button"
                  onClick={() => onChange({ ...c, math: (c.math ? c.math.trimEnd() + " " : "") + ref(col) })}>{col}</Badge>
              ))}
            </Group>
          </Stack>
        ) : (
          <Stack gap={6}>
            {c.rules.map((r, i) => (
              <div key={i} className="grid items-end gap-2 sm:grid-cols-[1fr_auto_1fr_auto_0.7fr_auto]">
                <TextInput size="sm" label={i === 0 ? t("Say") : undefined} placeholder={t("Stop now")} value={r.label} onChange={(e) => setRule(i, { label: e.currentTarget.value })} />
                <Text size="sm" pb={6}>{t("if")}</Text>
                <Select size="sm" label={i === 0 ? t("Column") : undefined} placeholder={t("Pick a column")} searchable data={columns} value={r.column || null} onChange={(v) => setRule(i, { column: v ?? "" })} />
                <Select size="sm" label={i === 0 ? t("Compare") : undefined} data={opNames()} value={r.op} onChange={(v) => setRule(i, { op: v ?? "over" })} allowDeselect={false} w={110} />
                <TextInput size="sm" label={i === 0 ? t("Value") : undefined} placeholder={r.op === "equal" ? t("yes") : "80%"} value={r.value} onChange={(e) => setRule(i, { value: e.currentTarget.value })} />
                <ActionIcon variant="subtle" color="gray" mb={4} aria-label={t("Remove this rule")} disabled={c.rules.length === 1}
                  onClick={() => onChange({ ...c, rules: c.rules.filter((_, j) => j !== i) })}><IconTrash size={14} /></ActionIcon>
              </div>
            ))}
            <Group gap="xs" align="flex-end">
              <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange({ ...c, rules: [...c.rules, newRule()] })}>{t("Add a rule")}</Button>
              <TextInput size="sm" label={t("Otherwise")} placeholder={t("Keep running")} value={c.otherwise} onChange={(e) => onChange({ ...c, otherwise: e.currentTarget.value })} className="ml-auto w-48" />
            </Group>
          </Stack>
        )}
      </Stack>
    </Card>
  );
}

// shortWhy is why something can't answer the list, in a few words for
// the picker.
function shortWhy(f: ModelFit): string {
  if (f.kind === "solution") return t("asks this one");
  if (f.kind === "forecast") return t("not taught yet");
  return t("doesn't read table rows");
}

// resultOf is a saved result's settings, ready to change.
function resultOf(r?: SolutionResult): Result {
  const out = emptyResult();
  if (!r) return out;
  return {
    ...out, shape: r.shape || "table", key: r.key, main: r.main, keep: [...r.keep], by: r.by, ascending: r.ascending, top: r.top, groupBy: r.groupBy,
    sums: r.sums.map((x) => ({ name: x.name, how: x.how, column: x.column })), rules: r.rules.map((x) => ({ label: x.label, column: x.column, op: x.op, value: x.value })),
    people: r.people.map((p) => ({ name: p.name, match: p.match, limit: p.limit })), matchColumn: r.matchColumn, start: r.start,
    days: r.days || out.days, weekdays: r.weekdays.length ? [...r.weekdays] : out.weekdays, perDay: r.perDay || out.perDay,
    item: r.item, date: r.date, every: r.every || out.every, ahead: r.ahead || out.ahead, value: r.value, count: r.count || out.count, using: [...r.using],
  };
}

// Tried shows a try: the result as it will look, and every answer for
// each row tried.
function Tried({ tried, result }: { tried: TrySolutionResponse; result: Result }) {
  const [tab, setTab] = useState<string | null>("result");
  return (
    <Tabs value={tab} onChange={setTab}>
      <Tabs.List mb="md">
        <Tabs.Tab value="result">{t("The result")}</Tabs.Tab>
        <Tabs.Tab value="rows">{tried.rows.length === 1 ? t("1 row answered") : t("{n} rows answered", { n: tried.rows.length })}</Tabs.Tab>
      </Tabs.List>
      <Tabs.Panel value="result">
        <SolutionResultView result={result as unknown as SolutionResult} data={{ columns: tried.resultColumns, rows: tried.result.map((r) => r.values), notes: tried.notes }} />
      </Tabs.Panel>
      <Tabs.Panel value="rows"><TryTable tried={tried} /></Tabs.Panel>
    </Tabs>
  );
}

// TryTable shows a try's rows: a few of the list's columns, then every
// answer.
function TryTable({ tried }: { tried: TrySolutionResponse }) {
  const added = tried.added;
  const own = tried.columns.length - added;
  const show = [...Array(Math.min(own, 2)).keys(), ...Array.from({ length: added }, (_, i) => own + i)];
  return (
    <Table.ScrollContainer minWidth={360} maxHeight={480}>
      <Table fz="xs" striped stickyHeader>
        <Table.Thead><Table.Tr>{show.map((i) => <Table.Th key={i} className="whitespace-nowrap">{tried.columns[i]}</Table.Th>)}</Table.Tr></Table.Thead>
        <Table.Tbody>
          {tried.rows.map((r, j) => (
            <Table.Tr key={j}>{show.map((i) => <Table.Td key={i} className={i >= own ? "font-semibold" : undefined}>{r.values[i]}</Table.Td>)}</Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}
