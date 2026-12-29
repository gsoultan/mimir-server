import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Badge, Button, Card, Chip, Group, List, Menu, NumberInput, Paper, SegmentedControl, Select, SimpleGrid, Stack, Switch, Table, Text, TextInput, ThemeIcon, Title,
} from "@mantine/core";
import {
  IconAlertCircle, IconAlertTriangle, IconArrowLeft, IconArrowRight, IconCheck, IconCircleCheck, IconDownload, IconHash, IconHourglass, IconInfoCircle, IconLink, IconPlus, IconSchool, IconSparkles, IconSum, IconThumbUp, IconTrash,
} from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import { VisitService, type CheckHistoryResponse, type HistorySpec, type HistoryTable } from "../../../../api/gen/mimir/v1/visit_pb";
import { allVisitQueries, whoAmI } from "../../../../api/queries";
import { ConnectionPicker } from "../../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { Page } from "../../../../components/Page";
import { QueryEditor } from "../../../../components/QueryBuilder";
import { StatTile } from "../../../../components/ui";
import { percent } from "../../../../lib/format";
import { handoffOf, stem } from "../../../../lib/handoff";
import { columnWords, guessWhen, guessWho, joined, matchWho, numberColumns, periodName, periods, dateWords, questionWords, slug, spanOn, spanWords, starts, whoOf, yesNoColumn, type Span } from "../../../../lib/history";
import { download } from "../../../../lib/templates";
import { historyChoices } from "../../../../lib/visits";
import { t } from "../../../../i18n";

// /models/build/history builds a model from raw records, one row per
// thing that happened, in four steps: the records, what they are about,
// what to predict, and a check of the examples mimir built from them.
export const Route = createFileRoute("/_app/models/build/history")({
  validateSearch: z.object({
    kind: z.enum(["yes_no", "number", "count"]).optional(),
    start: z.enum(["orders", "visits", "readings", "usage", "other"]).optional(),
    // handoff carries the table picked on Start from your data.
    handoff: z.string().optional(),
  }),
  component: FromHistory,
});

type Source = { name: string; file?: CsvFile; query: string };
type Cond = { column: string; value: string; not: boolean };
// A measure with from counts the days from that date column to column.
type Measure = { log: number; agg: string; column: string; from?: string; where?: Cond; name: string };
type Kind = "yes_no" | "number" | "count";
// A question answers for ahead days, or with a period for count calendar
// periods after skipping skip, or for the rest of this one and count-1
// more.
type Question = { kind: Kind; log: number; column: string; where?: Cond; none: boolean; ahead: number; period: string; count: number; skip: number; rest: boolean };
const spanOf = (q: Question): Span => ({ aheadDays: q.ahead, period: q.period, count: q.count, skip: q.skip, rest: q.rest });
// who are the columns that together say what each row is about. In a table
// after the first they are in the first one's order, "" for one it
// doesn't have.
type Log = { who: string[]; when: string };

// maxWho is how many columns an answer can be about together.
const maxWho = 5;

const aggs = () => [
  { value: "count", label: t("How many") },
  { value: "sum", label: t("Add up") },
  { value: "avg", label: t("Average") },
  { value: "max", label: t("Highest") },
  { value: "min", label: t("Lowest") },
];

const week = 7n * 24n * 3600n;

// kinds are the three questions a model from a history can answer. One
// model answers one of them; the wizard shows which all along.
const kinds = (): { value: Kind; title: string; hint: string; icon: ReactNode }[] => [
  { value: "yes_no", title: t("Yes or no"), hint: t("Will it happen? A chance from 0 to 100% for each one, such as whether a customer orders again."), icon: <IconThumbUp size={18} /> },
  { value: "number", title: t("How much?"), hint: t("A total of a column, such as the money each customer spends."), icon: <IconSum size={18} /> },
  { value: "count", title: t("How many?"), hint: t("A count of rows, such as how many orders each customer places."), icon: <IconHash size={18} /> },
];
const kindOf = (k: Kind) => kinds().find((x) => x.value === k)!;

// aboutNote says, in the banner on the "What it's about" step, why the
// answer is shown there and how this step and the next one lead to it.
const aboutNote = (k: Kind) =>
  k === "yes_no" ? t("You picked this on the first page. On this page, tell mimir who each answer is about and which clues to learn from. On the next page, you say what counts as a yes.")
  : k === "number" ? t("You picked this on the first page. On this page, tell mimir who each answer is about and which clues to learn from. On the next page, you say what to add up.")
  : t("You picked this on the first page. On this page, tell mimir who each answer is about and which clues to learn from. On the next page, you say what to count.");

// whoHint and cluesHint explain the first two questions of that step with
// an example that fits the kind of answer.
const whoHint = (k: Kind) =>
  k === "yes_no" ? t("Pick the column that names them, such as a customer id. mimir gives each one its own chance, such as the chance that this customer orders again.")
  : k === "number" ? t("Pick the column that names them, such as a customer id. mimir gives each one its own amount, such as how much this customer will spend.")
  : t("Pick the column that names them, such as a customer id. mimir gives each one its own count, such as how many orders this customer will place.");

const cluesHint = (k: Kind, who: string) =>
  k === "yes_no" ? t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns which clues usually come before a yes. We picked some for you; change them as you like.", { who })
  : k === "number" ? t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns how these clues lead to the amount. We picked some for you; change them as you like.", { who })
  : t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns how these clues lead to the count. We picked some for you; change them as you like.", { who });

// learnNote says, above the clues, how they lead to the answer: they are
// what mimir learns from, not what it predicts.
const learnNote = (k: Kind, who: string) =>
  k === "yes_no" ? t("Clues are what mimir looks at to work out each {who}'s chance of a yes. It learns from all of them together. None of them is the answer: you say what counts as a yes on the next page.", { who })
  : k === "number" ? t("Clues are what mimir looks at to work out how much each {who} will have. It learns from all of them together. None of them is the answer: you pick what to add up on the next page.", { who })
  : t("Clues are what mimir looks at to work out how many each {who} will have. It learns from all of them together. None of them is the answer: you pick what to count on the next page.", { who });

function FromHistory() {
  const search = Route.useSearch();
  const start = starts.find((s) => s.value === search.start) ?? starts[0]!;
  const navigate = useNavigate();
  const goTo = Route.useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canConnect = me.permissions.includes("databases.query");

  const [step, setStep] = useState(1);
  // 1. The records.
  // handed is the table brought from Start from your data, if any: its
  // steps start at what it's about, with the table already read.
  const handed = handoffOf(search.handoff);
  const [from, setFrom] = useState<"upload" | "database">(handed ? (handed.file ? "upload" : "database") : canConnect ? "database" : "upload");
  const [connId, setConnId] = useState(handed?.connectionId ?? "");
  const [sources, setSources] = useState<Source[]>([handed ? { name: handed.file ? stem(handed.file.name) : start.rows, file: handed.file, query: handed.query ?? "" } : { name: start.rows, query: "" }]);
  const [details, setDetails] = useState<Source | null>(null);
  const [example, setExample] = useState(false);
  const [tables, setTables] = useState<HistoryTable[]>([]);
  // 2. What it's about.
  const [logs, setLogs] = useState<Log[]>(handed?.who && handed.when ? [{ who: [handed.who, ...(handed.also ?? [])], when: handed.when }] : []);
  const [measures, setMeasures] = useState<Measure[]>([]);
  const [keep, setKeep] = useState<string[]>([]);
  const [detailsWho, setDetailsWho] = useState<string[]>([]);
  const [detailsCols, setDetailsCols] = useState<string[]>([]);
  // 3. What to predict.
  const [question, setQuestion] = useState<Question>({ kind: search.kind ?? "yes_no", log: 0, column: "", none: false, ahead: 30, period: "", count: 1, skip: 0, rest: false });
  const [recent, setRecent] = useState<number | string>(30);
  const [longer, setLonger] = useState<number | string>(90);
  const [usual, setUsual] = useState<number | string>(365);
  const [months, setMonths] = useState("0");
  // 4. Check and teach.
  const [name, setName] = useState("");
  const [weekly, setWeekly] = useState(true);
  const [checked, setChecked] = useState<CheckHistoryResponse>();

  const columns = (i: number) => tables[i]?.columns ?? [];
  const rowsOf = (i: number) => (tables[i]?.rows ?? []).map((r) => r.cells);
  const detailsAt = sources.length;

  const spec: HistorySpec = useMemo(() => ({
    $typeName: "mimir.v1.HistorySpec",
    logs: sources.map((s, i) => ({ $typeName: "mimir.v1.HistoryLog", name: slug(s.name || `rows ${i + 1}`), who: logs[i]?.who[0] ?? "", also: logs[i]?.who.slice(1) ?? [], when: logs[i]?.when ?? "", query: from === "database" ? s.query.trim() : "" })),
    measures: measures.map((m) => ({ $typeName: "mimir.v1.HistoryMeasure", log: m.log, agg: m.agg, column: m.agg === "count" ? "" : m.column, from: m.agg === "count" ? "" : m.from ?? "", name: m.name, where: m.where?.column ? { $typeName: "mimir.v1.HistoryCond", ...m.where } : undefined })),
    keep: keep.map((column) => ({ $typeName: "mimir.v1.HistoryKeep", log: 0, column })),
    details: details && detailsCols.length > 0 ? { $typeName: "mimir.v1.HistoryDetails", who: detailsWho[0] ?? "", also: detailsWho.slice(1), columns: detailsCols, query: from === "database" ? details.query.trim() : "" } : undefined,
    question: { $typeName: "mimir.v1.HistoryQuestion", kind: question.kind, log: question.log, column: question.kind === "number" ? question.column : "", none: question.kind === "yes_no" && question.none, aheadDays: question.ahead, name: "",
      period: question.period, count: question.period ? question.count : 0, skip: question.period && !question.rest ? question.skip : 0, rest: !!question.period && question.rest,
      where: question.where?.column ? { $typeName: "mimir.v1.HistoryCond", ...question.where } : undefined },
    recentDays: Number(recent) || 0, longerDays: Number(longer) || 0, usualDays: Number(usual) || 0,
  }), [sources, logs, measures, keep, details, detailsWho, detailsCols, question, recent, longer, usual, from]);

  const tablesIn = () => from === "upload"
    ? { logCsvs: sources.map((s) => s.file?.csv ?? new Uint8Array()), detailsCsv: details?.file?.csv }
    : { connection: { connectionId: connId } };

  const peek = useMutation(VisitService.method.peekHistory, {
    onSuccess: (res) => {
      setTables(res.tables);
      // Guess what each table is about, the first time.
      const had = (logs[0]?.who ?? []).filter((c) => res.tables[0]!.columns.includes(c));
      const main = had.length > 0 ? had : [guessWho(res.tables[0]!.columns)];
      const lined = (cols: string[], columns: string[]) => {
        const m = matchWho(main, { who: logs[0]?.who ?? [], cols }, columns);
        return m.some(Boolean) ? m : [guessWho(columns), ...main.slice(1).map(() => "")];
      };
      const ls = res.tables.slice(0, sources.length).map((tb, i) => {
        const rows = tb.rows.map((r) => r.cells);
        return { who: i === 0 ? main : lined(logs[i]?.who ?? [], tb.columns), when: logs[i]?.when && tb.columns.includes(logs[i].when) ? logs[i].when : guessWhen(tb.columns, rows) };
      });
      setLogs(ls);
      if (measures.length === 0) {
        const tb0 = res.tables[0]!;
        const l0 = ls[0]!;
        const nums = numberColumns(tb0.columns, tb0.rows.map((r) => r.cells), [...l0.who, l0.when]);
        const ms: Measure[] = [{ log: 0, agg: "count", column: "", name: "" }];
        if (nums[0]) ms.push({ log: 0, agg: "sum", column: nums[0], name: "" });
        for (let i = 1; i < ls.length; i++) ms.push({ log: i, agg: "count", column: "", name: "" });
        setMeasures(ms);
        if (question.kind === "number" && nums[0]) { const c = nums[0]; setQuestion((q) => ({ ...q, column: c })); }
      } else {
        // A history added after the clues were picked, such as visits
        // next to orders brought from the first page, starts with a count
        // of its rows, as it would have with the others.
        setMeasures((ms) => {
          const more: Measure[] = [];
          for (let i = 1; i < ls.length; i++) if (!ms.some((m) => m.log === i)) more.push({ log: i, agg: "count", column: "", name: "" });
          return more.length > 0 ? [...ms, ...more] : ms;
        });
      }
      if (details) {
        const dt = res.tables[sources.length];
        if (dt) {
          setDetailsWho((w) => lined(w, dt.columns));
          setDetailsCols((cs) => cs.filter((c) => dt.columns.includes(c)));
        }
      }
      setStep(2);
    },
  });
  const check = useMutation(VisitService.method.checkHistory, { onSuccess: setChecked });
  const exampleData = useMutation(VisitService.method.getHistoryExample);
  const create = useMutation(VisitService.method.createVisitForecast, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allVisitQueries });
      await navigate({ to: "/visits/forecasts/$id", params: { id: res.forecast!.id } });
    },
  });

  const runCheck = () => check.mutate({ spec, historyMonths: Number(months), ...tablesIn() });
  useEffect(() => {
    if (step === 4) runCheck();
    // Checked again whenever step 4 is reached or its fixes change the spec.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step, recent, longer, usual, question.ahead, question.period, question.count, question.skip, question.rest]);

  const fillExample = async () => {
    const res = await exampleData.mutateAsync({});
    const ex = res.spec!;
    setFrom("upload");
    setSources(res.logCsvs.map((csv, i) => ({ name: ex.logs[i]?.name ?? "", file: { name: res.logNames[i] ?? `rows-${i + 1}.csv`, csv }, query: "" })));
    setDetails({ name: "companies", file: { name: res.detailsName, csv: res.detailsCsv }, query: "" });
    setLogs(ex.logs.map((l) => ({ who: [l.who, ...l.also], when: l.when })));
    setMeasures(ex.measures.map((m) => ({ log: m.log, agg: m.agg, column: m.column, from: m.from || undefined, name: m.name, where: m.where ? { column: m.where.column, value: m.where.value, not: m.where.not } : undefined })));
    setDetailsWho(ex.details ? [ex.details.who, ...ex.details.also] : []);
    setDetailsCols(ex.details?.columns ?? []);
    const q = ex.question!;
    // The example keeps the question already picked; only its details come
    // from the example.
    const kind = search.kind ?? (q.kind as Kind);
    const money = ex.measures.find((m) => m.log === q.log && m.agg === "sum")?.column ?? "";
    setQuestion({ kind, log: q.log, column: kind === "number" ? q.column || money : "", none: kind === "yes_no" && q.none, ahead: q.aheadDays, period: q.period, count: q.count || 1, skip: q.skip, rest: q.rest, where: q.where ? { column: q.where.column, value: q.where.value, not: q.where.not } : undefined });
    setName(kind === "yes_no" ? t("Will they buy again?") : kind === "number" ? t("How much will they buy?") : t("How many times will they buy?"));
    setExample(true);
    setTables([]);
  };
  const saveExample = async () => {
    const res = await exampleData.mutateAsync({});
    res.logCsvs.forEach((csv, i) => download(res.logNames[i] ?? `rows-${i + 1}.csv`, "text/csv", csv));
    download(res.detailsName, "text/csv", res.detailsCsv);
  };

  const sourcesReady = from === "upload"
    ? sources.every((s) => !!s.file) && (!details || !!details.file)
    : !!connId && sources.every((s) => s.query.trim() !== "") && (!details || details.query.trim() !== "");
  const lookAt = () => peek.mutate(from === "upload"
    ? { csvs: [...sources.map((s) => s.file!.csv), ...(details ? [details.file!.csv] : [])] }
    : { connection: { connectionId: connId }, queries: [...sources.map((s) => s.query), ...(details ? [details.query] : [])] });
  // A handed table is read straight away, which moves on to what it's about.
  const readHanded = useRef(false);
  useEffect(() => {
    if (!handed || readHanded.current) return;
    readHanded.current = true;
    lookAt();
    // Only once, for the table handed over when the page opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const aboutReady = logs.length === sources.length && logs.every((l) => l.who.some(Boolean) && l.when) && measures.length > 0 && measures.every((m) => m.agg === "count" || (m.column && m.from !== ""))
    && (!details || detailsCols.length === 0 || detailsWho.some(Boolean));
  const questionReady = question.kind !== "number" || !!question.column;
  const numbersIn = (log: number) => numberColumns(columns(log), rowsOf(log), [...(logs[log]?.who ?? []), logs[log]?.when ?? ""]);
  // pickKind changes what the model answers, wherever it is changed.
  const pickKind = (kind: Kind) => {
    setQuestion((q) => ({ ...q, kind, column: kind === "number" ? q.column || numbersIn(q.log)[0] || "" : q.column, none: kind === "yes_no" && q.none }));
    void goTo({ search: (cur) => ({ ...cur, kind }), replace: true });
  };
  const kind = kindOf(question.kind);
  const found = checked?.findings;
  const teachable = !!found && !found.problem;
  const fromDB = from === "database";
  const error = peek.error ?? check.error ?? create.error ?? exampleData.error;
  const rowsName = (i: number) => (sources[i]?.name || t("rows")).trim();
  const main = logs[0]?.who ?? [];
  const who = joined(main) || t("id");
  // pickMain changes what each answer is about; the other tables' columns
  // follow, and a column that names it isn't a detail too.
  const pickMain = (next: string[]) => {
    if (next.length === 0) return;
    const line = (cols: string[], i: number) => {
      const m = matchWho(next, { who: main, cols }, columns(i));
      return m.some(Boolean) ? m : [guessWho(columns(i)), ...next.slice(1).map(() => "")];
    };
    setLogs((ls) => ls.map((l, i) => ({ ...l, who: i === 0 ? next : line(l.who, i) })));
    if (details) setDetailsWho((w) => line(w, detailsAt));
    setKeep((ks) => ks.filter((c) => !next.includes(c)));
  };

  // clueNames lists, in words, every clue the model learns from: the ones
  // picked on the "What it's about" step and the two always included.
  const clueNames = [
    ...measures.map((m) => m.name.trim() || (m.agg === "count"
      ? t("How many {rows}", { rows: rowsName(m.log) })
      : m.from !== undefined ? t("Days from {from} to {to}", { from: m.from || "…", to: m.column || "…" })
      : t("{what}: {column}", { what: aggs().find((a) => a.value === m.agg)?.label ?? "", column: m.column || "…" }))),
    ...keep,
    ...(details ? detailsCols : []),
    t("Days since the last one"),
    t("Usual days between them"),
    ...(!question.period ? [] : question.rest ? [t("Days left in the period")] : [t("Days until the period starts"), t("Days in the period")]),
  ];

  const teach = () => create.mutate({ name: name.trim(), history: spec, teach: true, historyMonths: Number(months), repeatSeconds: fromDB && weekly ? week : 0n, ...tablesIn() });

  return (
    <Page
      title={t("Build a model from a history")}
      crumbs={[{ label: t("Models"), to: "/models" }, { label: t("Build a model"), to: "/models/build" }, { label: t("From a history") }]}
      intro={t("Bring your raw records as they are, one row per thing that happened. mimir turns them into examples for you, so you don't have to add anything up first.")}
    >
      <Steps step={step} onStep={(n) => n < step && setStep(n)} />
      <Answers kind={question.kind} sentence={step >= 3 && main.length > 0 ? questionWords(spec) : ""} note={step === 2 ? aboutNote(question.kind) : ""} onPick={pickKind} />
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}

      {step === 1 && (
        <>
          {example ? (
            <Alert color="teal" icon={<IconSparkles />} title={t("Using made-up example data")}>
              <Stack gap="xs">
                <Text size="sm">{t("Two years of invoices and sales visits for 150 made-up companies, and a list of the companies with their category and branch. Some buy more over time, some less, and some stop.")}</Text>
                <Group gap="xs">
                  <Button size="xs" variant="default" onClick={() => { setSources([{ name: start.rows, query: "" }]); setDetails(null); setExample(false); setLogs([]); setMeasures([]); setTables([]); }}>{t("Clear the example")}</Button>
                  <Anchor component="button" type="button" size="sm" onClick={() => void saveExample()}><Group gap={4} component="span"><IconDownload size={14} />{t("Download the example files")}</Group></Anchor>
                </Group>
              </Stack>
            </Alert>
          ) : (
            <Card withBorder padding="lg">
              <Group justify="space-between" gap="md" wrap="wrap">
                <Stack gap={2} className="min-w-0 flex-1 basis-72">
                  <Text fw={650}>{t("Want to see it work first?")}</Text>
                  <Text size="sm" c="dimmed">{t("Fill in made-up invoices, visits and companies, and go through the steps before you bring your own.")}</Text>
                </Stack>
                <Button variant="light" leftSection={<IconSparkles size={18} />} loading={exampleData.isPending} onClick={() => void fillExample()}>{t("Use example data")}</Button>
              </Group>
            </Card>
          )}
          <Card withBorder padding="lg">
            <Stack gap="md">
              <div>
                <Title order={2}>{t("Where is your history?")}</Title>
                <Text size="sm" c="dimmed">{t("One row per thing that happened, as it is in your system: an invoice, an order, a visit, a reading. There's no need to add up or rename anything.")}</Text>
              </div>
              <SegmentedControl className="self-start" value={from} onChange={(v) => { setFrom(v as "upload" | "database"); setExample(false); }} data={[
                ...(canConnect ? [{ value: "database", label: t("From a database") }] : []),
                { value: "upload", label: t("Upload files") },
              ]} />
              {fromDB && <ConnectionPicker only={["database"]} value={connId} onChange={setConnId} />}
              {sources.map((s, i) => (
                <Paper key={i} withBorder p="md" radius="md">
                  <Stack gap="sm">
                    <Group justify="space-between" wrap="nowrap" align="flex-end">
                      <TextInput className="flex-1" label={i === 0 ? t("What is one row?") : t("What is one row of this history?")} description={t("In the plural, such as invoices, visits or readings. It names the columns mimir makes.")}
                        value={s.name} onChange={(e) => { const v = e.currentTarget.value; setSources((ss) => ss.map((x, j) => (j === i ? { ...x, name: v } : x))); }} />
                      {i > 0 && <ActionIcon variant="subtle" color="red" size={36} aria-label={t("Remove this history")} onClick={() => { setSources((ss) => ss.filter((_, j) => j !== i)); setMeasures((ms) => ms.filter((m) => m.log !== i).map((m) => ({ ...m, log: m.log > i ? m.log - 1 : m.log }))); setQuestion((q) => ({ ...q, log: 0 })); setTables([]); }}><IconTrash size={18} /></ActionIcon>}
                    </Group>
                    {fromDB
                      ? connId
                        ? <QueryEditor connectionId={connId} label={t("Where its rows come from")} minRows={3} query={s.query} onQuery={(q) => setSources((ss) => ss.map((x, j) => (j === i ? { ...x, query: q } : x)))} keepLearning={weekly} stacked
                            description={t("Pick the table, and keep only the rows that count, such as not cancelled. No adding up: mimir does that.")} />
                        : <Text size="sm" c="dimmed">{t("Pick a connection above first.")}</Text>
                      : <CsvDrop file={s.file} onFile={(f) => { setSources((ss) => ss.map((x, j) => (j === i ? { ...x, file: f } : x))); setExample(false); }} hint={t("A CSV with one row per thing that happened")} />}
                  </Stack>
                </Paper>
              ))}
              {sources.length < 3 && (
                <Group justify="space-between" wrap="wrap" gap="sm">
                  <Text size="sm" c="dimmed" className="min-w-0 flex-1 basis-72">{t("Another history that helps? Such as sales visits next to orders, or support tickets next to invoices. It must name the same ids.")}</Text>
                  <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => setSources((ss) => [...ss, { name: "", query: "" }])}>{t("Add another history")}</Button>
                </Group>
              )}
              {details ? (
                <Paper withBorder p="md" radius="md">
                  <Stack gap="sm">
                    <Group justify="space-between" wrap="nowrap">
                      <div>
                        <Text fw={600}>{t("Details about each one")}</Text>
                        <Text size="sm" c="dimmed">{t("A list with one row per customer, machine or account, such as its category or branch.")}</Text>
                      </div>
                      <ActionIcon variant="subtle" color="red" size={36} aria-label={t("Remove the details")} onClick={() => { setDetails(null); setDetailsCols([]); setTables([]); }}><IconTrash size={18} /></ActionIcon>
                    </Group>
                    {fromDB
                      ? connId
                        ? <QueryEditor connectionId={connId} label={t("Where the details come from")} minRows={2} query={details.query} onQuery={(q) => setDetails((d) => d && { ...d, query: q })} stacked />
                        : <Text size="sm" c="dimmed">{t("Pick a connection above first.")}</Text>
                      : <CsvDrop file={details.file} onFile={(f) => setDetails((d) => d && { ...d, file: f })} hint={t("One row per id, with its details")} />}
                  </Stack>
                </Paper>
              ) : (
                <Group justify="space-between" wrap="wrap" gap="sm">
                  <Text size="sm" c="dimmed" className="min-w-0 flex-1 basis-72">{t("Have a list with details about each one, such as a customer list with a category or branch? It can help.")}</Text>
                  <Button variant="default" leftSection={<IconLink size={16} />} onClick={() => setDetails({ name: "details", query: "" })}>{t("Add details")}</Button>
                </Group>
              )}
            </Stack>
          </Card>
          <Footer back={null} next={<Button rightSection={<IconArrowRight size={18} />} disabled={!sourcesReady} loading={peek.isPending} onClick={lookAt}>{t("Next")}</Button>} />
        </>
      )}

      {step === 2 && (
        <>
          <Card withBorder padding={0}>
            {sources.map((_, i) => (
              <Ask key={i} n={i + 1} title={sources.length > 1 ? t("Who or what is each of the {rows} about?", { rows: rowsName(i) }) : t("Who or what should each answer be about?")}
                hint={i === 0 ? whoHint(question.kind) : main.length > 1 ? t("Say which column is which. A table with only some of them still helps: its rows then count for every {who} they fit.", { who }) : t("The same ids as in the {rows}.", { rows: rowsName(0) })}>
                {i === 0 ? (
                  <>
                    <Chip.Group multiple value={main} onChange={pickMain}>
                      <Group gap="xs" mt="xs">{columns(0).map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace" disabled={main.length >= maxWho && !main.includes(c)}>{c}</Chip>)}</Group>
                    </Chip.Group>
                    <Text size="sm" c="dimmed" mt="xs">{main.length > 1
                      ? t("One answer for each {who} together.", { who })
                      : t("Is it about more than one thing together, such as each product a customer buys, or each machine at each site? Pick every column that names them.")}</Text>
                  </>
                ) : (
                  <WhoIn main={main} columns={columns(i)} value={logs[i]?.who ?? []} onChange={(v) => setLogs((ls) => ls.map((l, j) => (j === i ? { ...l, who: v } : l)))} />
                )}
                <Text size="sm" fw={600} mt="sm">{t("Which column says when each row happened?")}</Text>
                <Text size="sm" c="dimmed">{t("With the dates, mimir can look back from any day and check what came after it.")}</Text>
                <Picks columns={columns(i)} value={logs[i]?.when ?? ""} onChange={(v) => setLogs((ls) => ls.map((l, j) => (j === i ? { ...l, when: v } : l)))} />
              </Ask>
            ))}
          </Card>
          <Card withBorder padding={0}>
            <Stack gap={4} p="md" pb={0}>
              <Title order={2}>{t("What mimir learns from")}</Title>
              <Text size="sm" c="dimmed">{learnNote(question.kind, who)}</Text>
            </Stack>
            <Ask n={sources.length + 1} title={t("Which clues should mimir learn from?")} hint={cluesHint(question.kind, who)}>
              <Stack gap="xs" mt="xs">
                {measures.map((m, k) => (
                  <MeasureRow key={k} m={m} logs={sources.map((_, i) => rowsName(i))} columns={columns(m.log)} columnsIn={columns} share={m.agg === "avg" && yesNoColumn(columns(m.log), rowsOf(m.log), m.column)}
                    onChange={(x) => setMeasures((ms) => ms.map((y, j) => (j === k ? x : y)))} onRemove={measures.length > 1 ? () => setMeasures((ms) => ms.filter((_, j) => j !== k)) : undefined} />
                ))}
                <Group gap="xs">
                  <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => setMeasures((ms) => [...ms, { log: 0, agg: "sum", column: "", name: "" }])}>{t("Add up a column")}</Button>
                  <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => setMeasures((ms) => [...ms, { log: 0, agg: "count", column: "", name: "", where: { column: "", value: "", not: false } }])}>{t("Count only some rows")}</Button>
                  <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => setMeasures((ms) => [...ms, { log: 0, agg: "avg", column: "", from: "", name: "" }])}>{t("Days between two dates")}</Button>
                </Group>
                <Text size="xs" c="dimmed">{t("Two clues are always included: how many days since the last row of each {who}, and how many days usually pass between their rows.", { who })}</Text>
              </Stack>
            </Ask>
            <Ask n={sources.length + 2} title={t("More clues: what else describes each {who}?", { who })} hint={t("Optional. Tick the columns of the {rows} that describe each {who}, such as a category. mimir learns from them along with the clues above, using the latest value from before each date.", { rows: rowsName(0), who })}>
              <Chip.Group multiple value={keep} onChange={setKeep}>
                <Group gap="xs" mt="xs">{columns(0).filter((c) => !main.includes(c) && c !== logs[0]?.when).map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace">{c}</Chip>)}</Group>
              </Chip.Group>
              {details && tables[detailsAt] && (
                <Stack gap="xs" mt="md">
                  <Text size="sm" fw={600}>{t("From the details table")}</Text>
                  {main.length > 1
                    ? <WhoIn main={main} columns={columns(detailsAt)} value={detailsWho} onChange={setDetailsWho} />
                    : <Select label={t("Its id column")} data={columns(detailsAt)} value={detailsWho[0] ?? null} onChange={(v) => setDetailsWho([v ?? ""])} allowDeselect={false} className="max-w-xs" />}
                  <Chip.Group multiple value={detailsCols} onChange={setDetailsCols}>
                    <Group gap="xs">{columns(detailsAt).filter((c) => !detailsWho.includes(c)).map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace">{c}</Chip>)}</Group>
                  </Chip.Group>
                  <Alert color="orange" variant="light" icon={<IconAlertTriangle />}>
                    <Text size="sm">{t("These are today's values, used for every past date too. Leave out anything that changes because of what you predict, such as an \"account closed\" flag.")}</Text>
                  </Alert>
                </Stack>
              )}
            </Ask>
          </Card>
          {tables[0] && (
            <Card withBorder padding={0}>
              <Text fw={650} p="md" pb={0}>{t("What mimir understood")}</Text>
              <Text size="sm" c="dimmed" px="md" pb="xs">{t("mimir learns from the clues and the columns it adds up, and from the counts and days between rows it works out itself. Who and when only say which rows belong together.")}</Text>
              {sources.map((_, i) => tables[i] && (
                <div key={i}>
                  {sources.length > 1 && <Text size="sm" fw={600} px="md" pt="xs">{rowsName(i)}</Text>}
                  <RawTable table={tables[i]} roles={{
                    ...Object.fromEntries((i === 0 ? main : logs[i]?.who ?? []).filter(Boolean).map((c) => [c, t("who")])), [logs[i]?.when ?? ""]: t("when"),
                    ...Object.fromEntries((i === 0 ? keep : []).map((c) => [c, t("clue")])),
                    ...Object.fromEntries(measures.filter((m) => m.log === i && m.column).map((m) => [m.column, aggs().find((a) => a.value === m.agg)?.label ?? ""])),
                  }} />
                </div>
              ))}
              {details && tables[detailsAt] && detailsCols.length > 0 && (
                <>
                  <Text size="sm" fw={600} px="md" pt="xs">{t("From the details table")}</Text>
                  <RawTable table={tables[detailsAt]} roles={{
                    ...Object.fromEntries(detailsWho.filter(Boolean).map((c) => [c, t("who")])),
                    ...Object.fromEntries(detailsCols.map((c) => [c, t("clue")])),
                  }} />
                </>
              )}
            </Card>
          )}
          <Footer back={() => setStep(1)} next={<Button rightSection={<IconArrowRight size={18} />} disabled={!aboutReady} onClick={() => setStep(3)}>{t("Next")}</Button>} />
        </>
      )}

      {step === 3 && (
        <>
          <Card withBorder padding="lg">
            <Stack gap="md">
              <div>
                <Title order={2}>{question.kind === "yes_no" ? t("What should it say yes or no to?") : question.kind === "number" ? t("What should it add up?") : t("What should it count?")}</Title>
                <Text size="sm" c="dimmed">{t("Read it as a sentence and change the parts in boxes.")}</Text>
              </div>
              {question.kind !== "yes_no" && (
                <SegmentedControl className="self-start" value={question.kind} onChange={(v) => pickKind(v as Kind)} data={[
                  { value: "number", label: t("Add up a column") }, { value: "count", label: t("Count the rows") },
                ]} aria-label={t("Add up or count")} />
              )}
              <Group gap="xs" align="center" wrap="wrap">
                {question.kind === "yes_no" && <Text fw={550}>{t("Will each {who} have", { who })}</Text>}
                {question.kind === "yes_no" && (
                  <Select w={170} data={[{ value: "some", label: t("any") }, { value: "none", label: t("no") }]} value={question.none ? "none" : "some"} allowDeselect={false}
                    onChange={(v) => setQuestion((q) => ({ ...q, none: v === "none" }))} aria-label={t("Any, or none")} />
                )}
                {question.kind === "number" && <Text fw={550}>{t("How much")}</Text>}
                {question.kind === "number" && (
                  <Select w={190} data={numbersIn(question.log)} value={question.column || null} placeholder={t("Pick a column")}
                    onChange={(v) => setQuestion((q) => ({ ...q, column: v ?? "" }))} aria-label={t("The column to add up")} />
                )}
                {question.kind === "number" && <Text fw={550}>{t("will each {who} have", { who })}</Text>}
                {question.kind === "count" && <Text fw={550}>{t("How many")}</Text>}
                {question.kind !== "number" ? (
                  <Select w={170} data={sources.map((_, i) => ({ value: String(i), label: rowsName(i) }))} value={String(question.log)} allowDeselect={false}
                    onChange={(v) => setQuestion((q) => ({ ...q, log: Number(v), where: undefined }))} aria-label={t("Which rows")} />
                ) : sources.length > 1 && (
                  <Select w={170} data={sources.map((_, i) => ({ value: String(i), label: t("in the {rows}", { rows: rowsName(i) }) }))} value={String(question.log)} allowDeselect={false}
                    onChange={(v) => setQuestion((q) => ({ ...q, log: Number(v), column: "", where: undefined }))} aria-label={t("Which rows")} />
                )}
                {question.kind === "count" && <Text fw={550}>{t("will each {who} have", { who })}</Text>}
                <Text fw={550}>{t("in")}</Text>
                <Select w={210} allowDeselect={false} aria-label={t("Which time")} value={!question.period ? "days" : question.rest ? "rest" : "next"}
                  data={[{ value: "days", label: t("the next number of days") }, { value: "next", label: t("the next whole") }, { value: "rest", label: t("the rest of this") }]}
                  onChange={(v) => setQuestion((q) => v === "days" ? { ...q, period: "" } : { ...q, period: q.period || "month", rest: v === "rest", skip: v === "rest" ? 0 : q.skip })} />
                {!question.period && <>
                  <NumberInput w={90} min={1} max={365} value={question.ahead} onChange={(v) => setQuestion((q) => ({ ...q, ahead: Number(v) || 0 }))} aria-label={t("Days ahead")} />
                  <Text fw={550}>{t("days?")}</Text>
                </>}
                {question.period && !question.rest && (
                  <NumberInput w={80} min={1} max={24} value={question.count} onChange={(v) => setQuestion((q) => ({ ...q, count: Math.max(1, Number(v) || 1) }))} aria-label={t("How many periods")} />
                )}
                {question.period && (
                  <Select w={150} allowDeselect={false} aria-label={t("Which period")} value={question.period}
                    data={periods.map((p) => ({ value: p, label: periodName(p, question.rest ? 1 : question.count) }))}
                    onChange={(v) => setQuestion((q) => ({ ...q, period: v ?? "month" }))} />
                )}
                {question.period && <Text fw={550}>?</Text>}
              </Group>
              {question.period && (
                <Paper withBorder p="md" radius="md">
                  <Stack gap="sm">
                    <Group gap="xs" align="center" wrap="wrap">
                      {question.rest ? <>
                        <Text size="sm">{t("Also count the next")}</Text>
                        <NumberInput w={80} min={0} max={23} value={question.count - 1} onChange={(v) => setQuestion((q) => ({ ...q, count: Math.max(0, Number(v) || 0) + 1 }))} aria-label={t("How many more periods")} />
                        <Text size="sm">{periodName(question.period, question.count - 1)}</Text>
                      </> : <>
                        <Text size="sm">{t("Skip")}</Text>
                        <NumberInput w={80} min={0} max={23} value={question.skip} onChange={(v) => setQuestion((q) => ({ ...q, skip: Math.max(0, Number(v) || 0) }))} aria-label={t("Periods to skip")} />
                        <Text size="sm">{t("{periods} first, to answer for later ones", { periods: periodName(question.period, question.skip) })}</Text>
                      </>}
                    </Group>
                    <Text size="sm">{(() => { const [a, b] = spanOn(spanOf(question), new Date()); const v = { today: dateWords(new Date()), from: dateWords(a), to: dateWords(b), period: periodName(question.period), periods: periodName(question.period, 2) }; return question.rest ? t("Asked today, {today}, it answers for {from} to {to}. It follows the calendar, so on any day it answers up to the end of the {period}.", v) : t("Asked today, {today}, it answers for {from} to {to}. It follows the calendar, so the answer always covers whole {periods}, whatever day it is asked.", v); })()}</Text>
                    {question.period === "week" && <Text size="xs" c="dimmed">{t("A week runs from Monday to Sunday.")}</Text>}
                    {question.period === "semester" && <Text size="xs" c="dimmed">{t("A half year runs from January to June or from July to December.")}</Text>}
                    {question.period === "quarter" && <Text size="xs" c="dimmed">{t("A quarter runs from January to March, April to June, July to September or October to December.")}</Text>}
                  </Stack>
                </Paper>
              )}
              <CondEditor cond={question.where} columns={columns(question.log)} label={t("Count only rows where")}
                onChange={(c) => setQuestion((q) => ({ ...q, where: c }))} />
              <Paper withBorder p="md" radius="md">
                <Text size="sm" fw={600}>{t("To answer this, mimir learns from these clues about each {who}:", { who })}</Text>
                <Group gap={6} mt="xs">
                  {clueNames.map((c, i) => <Badge key={i} variant="outline" color="teal" tt="none" fw={500} size="lg" radius="sm">{c}</Badge>)}
                </Group>
                <Anchor component="button" type="button" size="sm" mt="xs" onClick={() => setStep(2)}>{t("Change the clues")}</Anchor>
              </Paper>
              <Alert color="gray" variant="light" icon={<IconInfoCircle />}>
                <Text size="sm">{question.kind === "yes_no"
                  ? t("One model answers one question. Want to know how much as well? Teach this one, then build a second model from the same history and pick How much? there.")
                  : t("One model answers one question. Want a yes or no as well, such as whether they buy at all? Teach this one, then build a second model from the same history and pick Yes or no there.")}</Text>
              </Alert>
            </Stack>
          </Card>
          <Card withBorder padding="lg">
            <Stack gap="md">
              <div>
                <Title order={2}>{t("How far back it looks")}</Title>
                <Text size="sm" c="dimmed">{t("Side by side, a short stretch and a longer one show whether a {who} is more active lately or going quiet. Shorter for those with rows every few days, longer for those with rows every month or two.", { who })}</Text>
              </div>
              <SimpleGrid cols={{ base: 1, sm: 2, md: 4 }} spacing="sm">
                <NumberInput label={t("Recent: the last … days")} description={t("7 to 180; usually 30.")} min={7} max={180} value={recent} onChange={setRecent} />
                <NumberInput label={t("Longer: the last … days")} description={t("Up to 365; usually 90.")} min={8} max={365} value={longer} onChange={setLonger} />
                <NumberInput label={t("Usual: over … days")} description={t("For the usual days between rows. 30 to 730.")} min={30} max={730} value={usual} onChange={setUsual} />
                <Select label={t("Learn from")} data={historyChoices} value={months} onChange={(v) => setMonths(v ?? "0")} allowDeselect={false} description={t("Older rows can mislead when things changed.")} />
              </SimpleGrid>
              <Paper withBorder p="md" radius="md" bg="var(--mantine-color-default-hover)">
                <Text size="sm">{t("mimir steps through your history one week at a time. On each date it describes every {who} only from rows before that date, and writes down what happened in {span}, counted from that date. That way the model never learns from the future.", { who, span: spanWords(spanOf(question)) })}</Text>
              </Paper>
            </Stack>
          </Card>
          <Footer back={() => setStep(2)} next={<Button rightSection={<IconArrowRight size={18} />} disabled={!questionReady} onClick={() => { setChecked(undefined); setStep(4); }}>{t("Build the examples")}</Button>} />
        </>
      )}

      {step === 4 && (
        <>
          {check.isPending && !checked && <Card withBorder padding="lg"><Text c="dimmed">{t("Building the examples…")}</Text></Card>}
          {found?.problem && (
            <Card withBorder padding="lg">
              <Stack gap="md">
                <Group gap="sm" wrap="nowrap" align="flex-start">
                  <IconHourglass size={28} color="var(--mantine-color-orange-6)" />
                  <div>
                    <Title order={2}>{found.fixes.length > 0 || found.readyOn ? t("There isn't enough history yet") : t("It can't be taught yet")}</Title>
                    <Text size="sm" c="dimmed" mt={4}>{found.problem}</Text>
                  </div>
                </Group>
                {found.fixes.map((f) => (
                  <Paper key={f.kind} withBorder p="md" radius="md">
                    <Group justify="space-between" wrap="wrap" gap="sm">
                      <div className="min-w-0 flex-1 basis-72">
                        <Text fw={600}>{f.kind === "longer" ? t("Look back {n} days instead of {m}", { n: f.days, m: Number(longer) }) : t("Answer for the next {n} days instead of {m}", { n: f.days, m: question.ahead })}</Text>
                        <Text size="sm" c="dimmed">{f.dates === 1 ? t("Gives 1 past date to learn from.") : t("Gives {n} past dates to learn from.", { n: f.dates })}</Text>
                      </div>
                      <Button variant="light" onClick={() => (f.kind === "longer" ? (setLonger(f.days), Number(recent) >= f.days && setRecent(Math.max(7, Math.floor(f.days / 3)))) : setQuestion((q) => ({ ...q, ahead: f.days })))}>
                        {f.kind === "longer" ? t("Look back {n} days", { n: f.days }) : t("Use {n} days", { n: f.days })}
                      </Button>
                    </Group>
                  </Paper>
                ))}
                {found.readyOn && (
                  <Paper withBorder p="md" radius="md">
                    <Text fw={600}>{t("Bring older rows, or wait")}</Text>
                    <Text size="sm" c="dimmed">{fromDB
                      ? t("Save it now: it reads the history every week and you can teach it once there is enough, around {date}.", { date: found.readyOn })
                      : t("At this pace there will be enough history around {date}.", { date: found.readyOn })}</Text>
                  </Paper>
                )}
              </Stack>
            </Card>
          )}
          {checked?.sample && found && (
            <>
              <Alert color="blue" variant="light" title={t("Here is what mimir made from your {rows}", { rows: rowsName(0) })}>
                <Text size="sm">{t("Each row is one {who} on one past date. The numbers only use rows from before that date; the last column is what happened in {span}, counted from that date.", { who, span: spanWords(spanOf(question)) })}</Text>
              </Alert>
              <SimpleGrid cols={{ base: 2, md: 4 }} spacing={{ base: "xs", sm: "md" }}>
                <StatTile value={found.entities.toLocaleString()} label={t("ids, each with its own examples")} />
                <StatTile value={found.dates.toLocaleString()} label={found.stepDays === 7 ? t("past dates, a week apart") : t("past dates, {n} days apart", { n: found.stepDays })} />
                <StatTile value={Number(found.examples).toLocaleString()} label={t("examples to learn from")} />
                <StatTile value={percent(found.happened)} label={question.kind === "yes_no" ? t("answered yes") : t("had any {rows}", { rows: rowsName(question.log) })} />
              </SimpleGrid>
              <Card withBorder padding={0}>
                <Stack gap={2} p="md" pb="xs">
                  <Text fw={650}>{t("Some of the examples")}</Text>
                  <Text size="sm" c="dimmed">{t("The columns between the date and the last one are the clues mimir learns from. The last column, in orange, is the answer it learns to predict. Scroll sideways to see every clue.")}</Text>
                </Stack>
                <BuiltTable table={checked.sample} spec={spec} answer={found.answer} />
              </Card>
              <Card withBorder padding="lg">
                <Title order={3} mb="xs">{t("Checked for you")}</Title>
                <List size="sm" spacing={6} icon={<IconCircleCheck size={18} color="var(--mantine-color-teal-6)" />}>
                  {found.rows.map((n, i) => (
                    <List.Item key={i}>{(found.skipped[i] ?? 0) > 0
                      ? t("{n} of the {rows} read; {m} had no id or no date and were left out.", { n: n.toLocaleString(), rows: rowsName(i), m: (found.skipped[i] ?? 0).toLocaleString() })
                      : t("All {n} of the {rows} read.", { n: n.toLocaleString(), rows: rowsName(i) })}</List.Item>
                  ))}
                  <List.Item>{t("The history runs from {from} to {to}: enough to look back {longer} days and then answer for {span}.", { from: found.from, to: found.to, longer: Number(longer), span: spanWords(spanOf(question)) })}</List.Item>
                  <List.Item>{question.period ? t("The latest dates aren't used as answers yet: the {periods} after them haven't finished.", { periods: periodName(question.period, 2) }) : t("The last {n} days aren't used as answers yet: what happens after them isn't known.", { n: question.ahead })}</List.Item>
                  {details && <List.Item>{t("{n} ids found in the details table.", { n: found.detailRows.toLocaleString() })}</List.Item>}
                </List>
                {found.leaks.length > 0 && (
                  <Alert color="orange" variant="light" icon={<IconAlertTriangle />} mt="md" title={t("This may give the answer away")}>
                    <Text size="sm">{t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: found.leaks.join(", ") })}</Text>
                  </Alert>
                )}
              </Card>
              <Card withBorder padding="lg">
                <SimpleGrid cols={{ base: 1, sm: 2 }}>
                  <TextInput label={t("Name")} placeholder={kind.title} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
                  {fromDB && <Switch mt={{ sm: 28 }} label={t("Learn again every week from fresh rows")} checked={weekly} onChange={(e) => setWeekly(e.currentTarget.checked)}
                    description={t("So it learns from new rows and from those that change.")} />}
                </SimpleGrid>
              </Card>
            </>
          )}
          <Footer back={() => setStep(3)} next={(
            <Group gap="xs">
              {found?.problem && fromDB && found.readyOn && (
                <Button variant="default" loading={create.isPending} onClick={() => create.mutate({ name: name.trim(), history: spec, teach: false, historyMonths: Number(months), repeatSeconds: week, ...tablesIn() })}>{t("Save for later")}</Button>
              )}
              <Button leftSection={<IconSchool size={18} />} disabled={!teachable} loading={create.isPending || check.isPending} onClick={teach}>{t("Teach it")}</Button>
            </Group>
          )} />
        </>
      )}
    </Page>
  );
}

// Answers says, above every step, what the model will answer, and lets
// it be changed there; it is the one place the question is picked.
function Answers({ kind, sentence, note, onPick }: { kind: Kind; sentence: string; note: string; onPick: (k: Kind) => void }) {
  const k = kindOf(kind);
  return (
    <Paper withBorder radius="md" p="sm" bg="var(--mantine-color-teal-light)">
      <Group justify="space-between" wrap="nowrap" gap="sm" align="center">
        <Group gap="sm" wrap="nowrap" className="min-w-0">
          <ThemeIcon size={36} radius="xl" variant="filled" color="teal" className="shrink-0">{k.icon}</ThemeIcon>
          <div className="min-w-0">
            <Text size="sm" fw={700}>{t("This model answers: {kind}", { kind: k.title })}</Text>
            <Text size="sm" c="dimmed">{sentence || k.hint}</Text>
            {note && <Text size="sm" mt={4}>{note}</Text>}
          </div>
        </Group>
        <Menu position="bottom-end" withinPortal width={320}>
          <Menu.Target><Button variant="default" size="xs" className="shrink-0">{t("Change")}</Button></Menu.Target>
          <Menu.Dropdown>
            <Menu.Label>{t("What should this model answer?")}</Menu.Label>
            {kinds().map((x) => (
              <Menu.Item key={x.value} leftSection={x.icon} rightSection={x.value === kind ? <IconCheck size={16} /> : undefined} onClick={() => onPick(x.value)}>
                <Text size="sm" fw={600}>{x.title}</Text>
                <Text size="xs" c="dimmed">{x.hint}</Text>
              </Menu.Item>
            ))}
          </Menu.Dropdown>
        </Menu>
      </Group>
    </Paper>
  );
}

function Steps({ step, onStep }: { step: number; onStep: (n: number) => void }) {
  const names = [t("Your history"), t("What it's about"), t("What to predict"), t("Check and teach")];
  return (
    <Group gap={6} wrap="wrap">
      {names.map((n, i) => (
        <Badge key={n} size="lg" radius="xl" tt="none" fw={600} variant={i + 1 === step ? "filled" : i + 1 < step ? "light" : "default"} color={i + 1 <= step ? "teal" : "gray"}
          className={i + 1 < step ? "cursor-pointer" : undefined} onClick={() => onStep(i + 1)} leftSection={i + 1 < step ? <IconCircleCheck size={14} /> : `${i + 1}`}>
          <span className={i + 1 === step ? undefined : "hidden sm:inline"}>{n}</span>
        </Badge>
      ))}
    </Group>
  );
}

function Footer({ back, next }: { back: (() => void) | null; next: ReactNode }) {
  return (
    <Group justify="space-between" wrap="wrap-reverse" gap="sm">
      {back ? <Button variant="subtle" color="gray" leftSection={<IconArrowLeft size={18} />} onClick={back}>{t("Back")}</Button> : <span />}
      {next}
    </Group>
  );
}

function Ask({ n, title, hint, children }: { n: number; title: string; hint: string; children: ReactNode }) {
  return (
    <Group gap="md" align="flex-start" wrap="nowrap" p="md" className="border-0 border-b border-solid border-[var(--mantine-color-default-border)] last:border-b-0">
      <Badge size="lg" circle variant="light" color="teal">{n}</Badge>
      <div className="min-w-0 flex-1">
        <Text fw={650}>{title}</Text>
        <Text size="sm" c="dimmed">{hint}</Text>
        {children}
      </div>
    </Group>
  );
}

function Picks({ columns, value, onChange }: { columns: string[]; value: string; onChange: (v: string) => void }) {
  return (
    <Chip.Group value={value} onChange={(v) => onChange(v as string)}>
      <Group gap="xs" mt="xs">{columns.map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace">{c}</Chip>)}</Group>
    </Chip.Group>
  );
}

// WhoIn says which columns of another table name what each answer is
// about. With one, it is a pick of that table's columns; with several,
// each is matched to one of them, or to none.
function WhoIn({ main, columns, value, onChange }: { main: string[]; columns: string[]; value: string[]; onChange: (v: string[]) => void }) {
  if (main.length < 2) return <Picks columns={columns} value={value[0] ?? ""} onChange={(v) => onChange([v])} />;
  return (
    <Group gap="sm" mt="xs" align="flex-end">
      {main.map((w, k) => (
        <Select key={w} w={220} label={w} data={columns} value={value[k] || null} clearable placeholder={t("Not in this table")}
          onChange={(v) => onChange(main.map((_, j) => (j === k ? v ?? "" : value[j] ?? "")))} />
      ))}
    </Group>
  );
}

function MeasureRow({ m, share, logs, columns, columnsIn, onChange, onRemove }: { m: Measure; share: boolean; logs: string[]; columns: string[]; columnsIn: (log: number) => string[]; onChange: (m: Measure) => void; onRemove?: () => void }) {
  // Moving a clue to another table keeps what it can: a column that table
  // has too, and the condition, whose column is picked again when that
  // table doesn't have it.
  const moveTo = (log: number) => {
    const cols = columnsIn(log);
    const keep = (c: string) => (cols.includes(c) ? c : "");
    onChange({ ...m, log, column: keep(m.column), from: m.from === undefined ? undefined : keep(m.from), where: m.where ? { ...m.where, column: keep(m.where.column) } : undefined });
  };
  return (
    <Paper withBorder p="sm" radius="md">
      <Stack gap="xs">
        <Group gap="xs" wrap="wrap" align="flex-end">
          <Select w={140} label={t("What")} data={m.from === undefined ? aggs() : aggs().filter((a) => a.value !== "count")} value={m.agg} allowDeselect={false} onChange={(v) => onChange({ ...m, agg: v ?? "count" })} />
          {m.from !== undefined && <Select w={190} label={t("Days from")} data={columns} value={m.from || null} placeholder={t("Pick a date")} onChange={(v) => onChange({ ...m, from: v ?? "" })} />}
          {m.agg !== "count" && <Select w={190} label={m.from === undefined ? t("Of the column") : t("to")} data={columns} value={m.column || null} placeholder={t("Pick a column")} onChange={(v) => onChange({ ...m, column: v ?? "" })} />}
          {logs.length > 1 && <Select w={150} label={t("In the")} data={logs.map((l, i) => ({ value: String(i), label: l }))} value={String(m.log)} allowDeselect={false} onChange={(v) => moveTo(Number(v))} />}
          <TextInput w={170} label={t("Called")} placeholder={t("as it comes")} value={m.name} onChange={(e) => onChange({ ...m, name: e.currentTarget.value })} />
          {onRemove && <ActionIcon variant="subtle" color="gray" size={36} aria-label={t("Remove")} onClick={onRemove}><IconTrash size={16} /></ActionIcon>}
        </Group>
        {m.from !== undefined && <Text size="xs" c="dimmed">{t("Such as from a due date to a payment date. It is below 0 when the second date comes first, and a row counts once both dates have passed.")}</Text>}
        {share && m.from === undefined && <Text size="xs" c="dimmed">{t("The average of a yes or no column is the share of yes: 0.25 is 1 in 4.")}</Text>}
        <CondEditor cond={m.where} columns={columns} label={t("Only rows where")} onChange={(c) => onChange({ ...m, where: c })} />
      </Stack>
    </Paper>
  );
}

function CondEditor({ cond, columns, label, onChange }: { cond?: Cond; columns: string[]; label: string; onChange: (c?: Cond) => void }) {
  if (!cond) return <Anchor component="button" type="button" size="sm" className="self-start" onClick={() => onChange({ column: "", value: "", not: false })}>{label}…</Anchor>;
  return (
    <Group gap="xs" wrap="wrap" align="flex-end">
      <Text size="sm" mb={8}>{label}</Text>
      <Select w={170} data={columns} value={cond.column || null} placeholder={t("Pick a column")} onChange={(v) => onChange({ ...cond, column: v ?? "" })} aria-label={t("Column")} />
      <Select w={100} data={[{ value: "is", label: t("is") }, { value: "not", label: t("is not") }]} value={cond.not ? "not" : "is"} allowDeselect={false} onChange={(v) => onChange({ ...cond, not: v === "not" })} aria-label={t("Is or is not")} />
      <TextInput w={150} value={cond.value} onChange={(e) => onChange({ ...cond, value: e.currentTarget.value })} aria-label={t("Value")} placeholder={t("such as cancelled")} />
      <ActionIcon variant="subtle" color="gray" size={36} aria-label={t("Remove the condition")} onClick={() => onChange(undefined)}><IconTrash size={16} /></ActionIcon>
    </Group>
  );
}

function RawTable({ table, roles }: { table: HistoryTable; roles: Record<string, string> }) {
  return (
    <Table.ScrollContainer minWidth={500}>
      <Table verticalSpacing="xs" fz="sm">
        <Table.Thead>
          <Table.Tr>{table.columns.map((c) => (
            <Table.Th key={c} bg={roles[c] ? "var(--mantine-color-teal-light)" : undefined}>
              {roles[c] && <Text size="xs" fw={700} tt="uppercase" c="teal">{roles[c]}</Text>}{c}
            </Table.Th>
          ))}</Table.Tr>
        </Table.Thead>
        <Table.Tbody>{table.rows.map((r, i) => (
          <Table.Tr key={i}>{r.cells.map((v, j) => <Table.Td key={j} ff="monospace" bg={roles[table.columns[j] ?? ""] ? "var(--mantine-color-teal-light)" : undefined}>{v}</Table.Td>)}</Table.Tr>
        ))}</Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}

function BuiltTable({ table, spec, answer }: { table: HistoryTable; spec: HistorySpec; answer: string }) {
  const last = table.columns.length - 1;
  const sticky = { position: "sticky", right: 0, background: "var(--mantine-color-orange-light)", backdropFilter: "blur(8px)" } as const;
  return (
    <Table.ScrollContainer minWidth={700}>
      <Table verticalSpacing="xs" fz="sm">
        <Table.Thead>
          <Table.Tr>{table.columns.map((c, i) => (
            <Table.Th key={c} style={i === last ? sticky : undefined} className="whitespace-nowrap align-bottom">
              {c}<Text size="xs" c="dimmed" fw={500}>{columnWords(c, spec, answer)}</Text>
            </Table.Th>
          ))}</Table.Tr>
        </Table.Thead>
        <Table.Tbody>{table.rows.map((r, i) => (
          <Table.Tr key={i}>{r.cells.map((v, j) => <Table.Td key={j} ff="monospace" className="whitespace-nowrap" fw={j < whoOf(spec).length || j === last ? 650 : undefined} style={j === last ? sticky : undefined}>{v}</Table.Td>)}</Table.Tr>
        ))}</Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}
