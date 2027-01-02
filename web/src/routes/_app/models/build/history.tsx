import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Anchor, Button, Chip, Group, MultiSelect, NumberInput, Paper, Select, Stack, Switch, Table, Text, TextInput } from "@mantine/core";
import {
  IconApi, IconCalendarEvent, IconCloud, IconDatabase, IconDownload, IconFile, IconHash, IconLink, IconList, IconPlus, IconSparkles, IconSum, IconTable, IconThumbUp, IconTrash,
} from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import { VisitService, type CheckHistoryResponse, type HistorySpec, type HistoryTable } from "../../../../api/gen/mimir/v1/visit_pb";
import { DatasetKind } from "../../../../api/gen/mimir/v1/training_pb";
import { allVisitQueries, listDatasets, whoAmI } from "../../../../api/queries";
import { ConnectionPicker } from "../../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { Acts, Entry, Facts, Fold, Grid, Lines, Line, Note, Pane, Pick, Says, Side, Small, StepPage, Tag, Wide } from "../../../../components/kit";
import { QueryEditor } from "../../../../components/QueryBuilder";
import { percent } from "../../../../lib/format";
import { handoffOf, stem } from "../../../../lib/handoff";
import { columnWords, guessWhen, guessWho, joined, matchWho, numberColumns, periodName, periods, dateWords, questionWords, slug, spanOn, spanWords, starts, whoOf, yesNoColumn, type Span } from "../../../../lib/history";
import type { StepId } from "../../../../lib/steps";
import { count, download } from "../../../../lib/templates";
import { historyChoices } from "../../../../lib/visits";
import { t } from "../../../../i18n";

// The parts of the page, in order. The lists and the question are both
// step 1, Collect; the rest are one step each. The part is in the address,
// so Back in the browser goes back a part.
const parts = ["lists", "ask", "clean", "split", "prepare", "train"] as const;
type Part = (typeof parts)[number];
const stepOf: Record<Part, StepId> = { lists: "collect", ask: "collect", clean: "clean", split: "split", prepare: "prepare", train: "train" };

// /models/build/history builds a model from raw records, one row per
// thing that happened: the lists and how mimir reads them, the question,
// a check of what mimir made from them, the test, the clues, and teaching.
export const Route = createFileRoute("/_app/models/build/history")({
  validateSearch: z.object({
    kind: z.enum(["yes_no", "number", "count"]).optional(),
    start: z.enum(["orders", "visits", "readings", "usage", "other"]).optional(),
    // handoff carries the table picked on Start from your data.
    handoff: z.string().optional(),
    part: z.enum(parts).optional(),
  }),
  component: FromHistory,
});

// Place is where one list comes from: a query on a database, a file on
// this computer, a file in online storage, an app (a web API), or data
// already in mimir.
type Place = "database" | "upload" | "storage" | "webapi" | "dataset";
type Source = { name: string; place: Place; file?: CsvFile; query: string; connId: string; datasetId: string };
const onConnection = (p: Place) => p === "database" || p === "storage" || p === "webapi";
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
  { value: "yes_no", title: t("Yes or no"), hint: t("Will it happen? A chance from 0 to 100 for each one."), icon: <IconThumbUp size={18} /> },
  { value: "number", title: t("How much?"), hint: t("Add up a number column for each one."), icon: <IconSum size={18} /> },
  { value: "count", title: t("How many?"), hint: t("Count the rows of each one."), icon: <IconHash size={18} /> },
];
const kindOf = (k: Kind) => kinds().find((x) => x.value === k)!;

// cluesHint says where the clues come from, with what they lead to.
const cluesHint = (k: Kind, who: string) =>
  k === "yes_no" ? t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns which clues usually come before a yes. We picked some for you; change them as you like.", { who })
  : k === "number" ? t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns how these clues lead to the amount. We picked some for you; change them as you like.", { who })
  : t("For each {who}, mimir sums up their recent rows into clues, such as how many there were and their total. It learns how these clues lead to the count. We picked some for you; change them as you like.", { who });

// maxLists is how many lists of things that happened a model can read.
const maxLists = 20;

// aims are what people do with the answer. Each one leads to the question
// that fits it best, which mimir then picks; people can still change it.
type Aim = "act" | "plan" | "stop" | "unsure";
const aims = (): { value: Aim; title: string; text: string; why: string }[] => [
  { value: "act", title: t("Act before it happens"), text: t("A warning, with time to do something"), why: t("A chance for each one, so you can start with the most likely.") },
  { value: "plan", title: t("Plan for it"), text: t("People, stock or money to have ready"), why: t("An amount for each one, so you know how much to plan for.") },
  { value: "stop", title: t("Find what stops"), text: t("The ones that go quiet for a long time"), why: t("The chance that nothing happens, so you can reach them before they stop.") },
  { value: "unsure", title: t("I do not know yet"), text: t("Start simple, and look at the answers"), why: t("A yes or no is the simplest to start with and to check.") },
];

function FromHistory() {
  const search = Route.useSearch();
  const start = starts.find((s) => s.value === search.start) ?? starts[0]!;
  const navigate = useNavigate();
  const goTo = Route.useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canConnect = me.permissions.includes("databases.query");
  const datasets = useQuery(listDatasets);
  const tableSets = (datasets.data?.datasets ?? []).filter((d) => d.kind === DatasetKind.TABLE).map((d) => ({ value: d.id, label: t("{name} ({n2} rows)", { name: d.name, n2: Number(d.rows).toLocaleString() }) }));
  // Reading from a connection needs people who may query databases.
  const placesFor: { value: Place; title: string; text: string }[] = [
    ...(canConnect ? [{ value: "database" as const, title: t("A database"), text: t("Each list can have its own database.") }] : []),
    { value: "upload", title: t("A file on my computer"), text: t("A .csv file.") },
    ...(canConnect ? [
      { value: "storage" as const, title: t("Online storage"), text: t("A file you keep in the cloud.") },
      { value: "webapi" as const, title: t("Another app"), text: t("From a web address (API).") },
    ] : []),
    { value: "dataset", title: t("Data that is in mimir"), text: t("You added it before.") },
  ];
  const part: Part = search.part ?? "lists";
  const setPart = (p: Part) => void goTo({ search: (cur) => ({ ...cur, part: p === "lists" ? undefined : p }) });

  // 1. The lists, and how mimir reads them.
  // handed is the table brought from Start from your data, if any: it is
  // read straight away.
  const handed = handoffOf(search.handoff);
  const firstPlace: Place = handed ? (handed.file ? "upload" : "database") : canConnect ? "database" : "upload";
  const blank = (name: string, like?: Source): Source => ({ name, place: like?.place ?? firstPlace, query: "", connId: like && onConnection(like.place) ? like.connId : "", datasetId: "" });
  const [sources, setSources] = useState<Source[]>([handed
    ? { name: handed.file ? stem(handed.file.name) : start.rows, place: firstPlace, file: handed.file, query: handed.query ?? "", connId: handed.connectionId ?? "", datasetId: "" }
    : blank(search.start ? start.rows : "")]);
  const [details, setDetails] = useState<Source | null>(null);
  // A list without a name takes one from what it reads: the file, the saved
  // data, or the table its query reads.
  const guessName = (s?: Source) => {
    if (!s) return "";
    if (s.place === "upload" && s.file) return stem(s.file.name);
    if (s.place === "dataset") return (datasets.data?.datasets ?? []).find((d) => d.id === s.datasetId)?.name ?? "";
    if (s.place === "database") return /\bfrom\s+["`\[]?([\w.]+)/i.exec(s.query)?.[1]?.split(".").pop() ?? "";
    return (s.query.split(/[/?#]/).filter(Boolean).pop() ?? "").replace(/\.[a-z0-9]+$/i, "");
  };
  const nameOf = (s?: Source) => (s?.name.trim() || guessName(s)).trim();
  // open is the list shown on the right: its number, or -1 for the details.
  const [open, setOpen] = useState(0);
  const [example, setExample] = useState(false);
  const [tables, setTables] = useState<HistoryTable[]>([]);
  const [logs, setLogs] = useState<Log[]>(handed?.who && handed.when ? [{ who: [handed.who, ...(handed.also ?? [])], when: handed.when }] : []);
  const [measures, setMeasures] = useState<Measure[]>([]);
  const [keep, setKeep] = useState<string[]>([]);
  const [detailsWho, setDetailsWho] = useState<string[]>([]);
  const [detailsCols, setDetailsCols] = useState<string[]>([]);
  // 2. The question.
  const [aim, setAim] = useState<Aim>();
  const [question, setQuestion] = useState<Question>({ kind: search.kind ?? "yes_no", log: 0, column: "", none: false, ahead: 30, period: "", count: 1, skip: 0, rest: false });
  const [recent, setRecent] = useState<number | string>(30);
  const [longer, setLonger] = useState<number | string>(90);
  const [usual, setUsual] = useState<number | string>(365);
  const [months, setMonths] = useState("0");
  // 3. Check and teach.
  const [name, setName] = useState("");
  const [weekly, setWeekly] = useState(true);
  const [checked, setChecked] = useState<CheckHistoryResponse>();
  // clueList is the list whose clues show on the Prepare step; -1 the details.
  const [clueList, setClueList] = useState(0);

  // shared is the one database every list reads from, when they all do:
  // then the lists are read as they always were. Otherwise each list says
  // where it comes from itself.
  const all = details ? [...sources, details] : sources;
  const shared = all.every((s) => s.place === "database") && all.every((s) => s.connId === all[0]!.connId) ? all[0]!.connId : "";
  const fromOf = useCallback((s: Source) => shared || s.place === "upload" ? undefined
    : { $typeName: "mimir.v1.HistorySource" as const, connectionId: onConnection(s.place) ? s.connId : "", datasetId: s.place === "dataset" ? s.datasetId : "" }, [shared]);
  const columns = (i: number) => tables[i]?.columns ?? [];
  const rowsOf = (i: number) => (tables[i]?.rows ?? []).map((r) => r.cells);
  const detailsAt = sources.length;

  const spec: HistorySpec = useMemo(() => ({
    $typeName: "mimir.v1.HistorySpec",
    logs: sources.map((s, i) => ({ $typeName: "mimir.v1.HistoryLog", name: slug(nameOf(s) || `rows ${i + 1}`), who: logs[i]?.who[0] ?? "", also: logs[i]?.who.slice(1) ?? [], when: logs[i]?.when ?? "", query: onConnection(s.place) ? s.query.trim() : "", from: fromOf(s) })),
    measures: measures.map((m) => ({ $typeName: "mimir.v1.HistoryMeasure", log: m.log, agg: m.agg, column: m.agg === "count" ? "" : m.column, from: m.agg === "count" ? "" : m.from ?? "", name: m.name, where: m.where?.column ? { $typeName: "mimir.v1.HistoryCond", ...m.where } : undefined })),
    keep: keep.map((column) => ({ $typeName: "mimir.v1.HistoryKeep", log: 0, column })),
    details: details && detailsCols.length > 0 ? { $typeName: "mimir.v1.HistoryDetails", who: detailsWho[0] ?? "", also: detailsWho.slice(1), columns: detailsCols, query: onConnection(details.place) ? details.query.trim() : "", from: fromOf(details) } : undefined,
    question: { $typeName: "mimir.v1.HistoryQuestion", kind: question.kind, log: question.log, column: question.kind === "number" ? question.column : "", none: question.kind === "yes_no" && question.none, aheadDays: question.ahead, name: "",
      period: question.period, count: question.period ? question.count : 0, skip: question.period && !question.rest ? question.skip : 0, rest: !!question.period && question.rest,
      where: question.where?.column ? { $typeName: "mimir.v1.HistoryCond", ...question.where } : undefined },
    recentDays: Number(recent) || 0, longerDays: Number(longer) || 0, usualDays: Number(usual) || 0,
  }), [sources, logs, measures, keep, details, detailsWho, detailsCols, question, recent, longer, usual, fromOf]);

  // The lists go to the server the old way when they are all files or all
  // on one database, and each with its own place otherwise.
  const allFiles = all.every((s) => s.place === "upload");
  const tablesIn = () => shared ? { connection: { connectionId: shared } } : {
    logCsvs: sources.map((s) => (s.place === "upload" && s.file?.csv) || new Uint8Array()), detailsCsv: details?.place === "upload" ? details.file?.csv : undefined,
  };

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
        // A list added after the clues were picked, such as visits next to
        // orders brought from the first page, starts with a count of its
        // rows, as it would have with the others.
        setMeasures((ms) => {
          const more: Measure[] = [];
          for (let i = 1; i < ls.length; i++) if (!ms.some((m) => m.log === i)) more.push({ log: i, agg: "count", column: "", name: "" });
          return more.length > 0 ? [...ms, ...more] : ms;
        });
      }
      if (details) {
        const dt = res.tables[sources.length];
        if (dt) {
          const who = lined(detailsWho, dt.columns);
          setDetailsWho(who);
          // Fresh details start with the columns that look like kinds, such
          // as a category or branch: their values repeat across the rows.
          setDetailsCols((cs) => {
            const kept = cs.filter((c) => dt.columns.includes(c));
            if (kept.length > 0 || dt.rows.length < 3) return kept;
            return dt.columns.filter((c, i) => !who.includes(c) && new Set(dt.rows.map((r) => r.cells[i] ?? "")).size <= dt.rows.length * 0.7);
          });
        }
      }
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

  // What mimir made from the lists is checked again on each step that shows
  // it, and whenever what it answers or how far it looks changes there.
  const showsCheck = part === "clean" || part === "split" || part === "train";
  const runCheck = () => check.mutate({ spec, historyMonths: Number(months), ...tablesIn() });
  useEffect(() => {
    if (showsCheck && tables.length > 0) runCheck();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [part, recent, longer, usual, months, question.ahead, question.period, question.count, question.skip, question.rest]);

  // A part after the lists needs the lists read; after a reload the files
  // are gone, so it starts again from the lists.
  useEffect(() => {
    if (part !== "lists" && tables.length === 0 && !peek.isPending) setPart("lists");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [part, tables.length]);

  // Changing where a list comes from means reading it again.
  const keyOf = (s: Source) => `${s.place}:${s.connId}:${s.datasetId}:${s.file?.name ?? ""}:${s.file?.csv.length ?? 0}:${s.query}`;
  const sourceKey = [...sources.map(keyOf), details ? keyOf(details) : "-"].join("|");
  const firstKey = useRef(sourceKey);
  useEffect(() => {
    if (sourceKey === firstKey.current) return;
    firstKey.current = sourceKey;
    if (!example) setTables([]);
  }, [sourceKey, example]);

  const fillExample = async () => {
    const res = await exampleData.mutateAsync({});
    const ex = res.spec!;
    setSources(res.logCsvs.map((csv, i) => ({ ...blank(ex.logs[i]?.name ?? ""), place: "upload", file: { name: res.logNames[i] ?? `rows-${i + 1}.csv`, csv } })));
    setDetails({ ...blank("companies"), place: "upload", file: { name: res.detailsName, csv: res.detailsCsv } });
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
    setOpen(0);
    setTables([]);
    const csvs = [...res.logCsvs, res.detailsCsv];
    peek.mutate({ csvs });
  };
  const saveExample = async () => {
    const res = await exampleData.mutateAsync({});
    res.logCsvs.forEach((csv, i) => download(res.logNames[i] ?? `rows-${i + 1}.csv`, "text/csv", csv));
    download(res.detailsName, "text/csv", res.detailsCsv);
  };
  const clearExample = () => { setSources([blank(search.start ? start.rows : "")]); setDetails(null); setExample(false); setLogs([]); setMeasures([]); setTables([]); setOpen(0); };

  const sourceReady = (s: Source) => s.place === "upload" ? !!s.file : s.place === "dataset" ? !!s.datasetId : !!s.connId && s.query.trim() !== "";
  const sourcesReady = sources.every(sourceReady) && (!details || sourceReady(details));
  // Each table is a file, a query on the shared database, or read from
  // where it says; the lists are parallel, with nothing for the others.
  const lookAt = () => peek.mutate(shared ? { connection: { connectionId: shared }, queries: all.map((s) => s.query) }
    : allFiles ? { csvs: all.map((s) => s.file!.csv) }
    : {
      csvs: all.map((s) => (s.place === "upload" && s.file?.csv) || new Uint8Array()),
      queries: all.map((s) => (onConnection(s.place) ? s.query : "")),
      sources: all.map((s) => fromOf(s) ?? { connectionId: "", datasetId: "" }),
    });
  // A handed table is read straight away.
  const readHanded = useRef(false);
  useEffect(() => {
    if (!handed || readHanded.current) return;
    readHanded.current = true;
    lookAt();
    // Only once, for the table handed over when the page opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const read = tables.length > 0;
  const logReady = (i: number) => !!logs[i] && logs[i].who.some(Boolean) && !!logs[i].when;
  const listsReady = read && logs.length === sources.length && sources.every((_, i) => logReady(i)) && (!details || detailsCols.length === 0 || detailsWho.some(Boolean));
  const cluesReady = measures.length > 0 && measures.every((m) => m.agg === "count" || (m.column && m.from !== ""));
  const questionReady = question.kind !== "number" || !!question.column;
  const numbersIn = (log: number) => numberColumns(columns(log), rowsOf(log), [...(logs[log]?.who ?? []), logs[log]?.when ?? ""]);
  // pickKind changes what the model answers, wherever it is changed.
  const pickKind = (kind: Kind) => {
    setQuestion((q) => ({ ...q, kind, column: kind === "number" ? q.column || numbersIn(q.log)[0] || "" : q.column, none: kind === "yes_no" && q.none }));
    void goTo({ search: (cur) => ({ ...cur, kind }), replace: true });
  };
  // pickAim picks the question that fits what the answer is for.
  const pickAim = (a: Aim) => {
    setAim(a);
    if (a === "plan") pickKind(numbersIn(question.log).length > 0 ? "number" : "count");
    else { pickKind("yes_no"); setQuestion((q) => ({ ...q, none: a === "stop" })); }
  };
  const found = checked?.findings;
  const teachable = !!found && !found.problem;
  // fromDB says some list is read from a place again each time it learns.
  const fromDB = all.some((s) => s.place !== "upload");
  const error = peek.error ?? check.error ?? create.error ?? exampleData.error;
  const rowsName = (i: number) => nameOf(sources[i]) || t("rows");
  const listName = (i: number) => nameOf(sources[i]) || (i === 0 ? t("Your first list") : t("List {n}", { n: i + 1 }));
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
  const removeList = (i: number) => {
    setSources((ss) => ss.filter((_, j) => j !== i));
    setLogs((ls) => ls.filter((_, j) => j !== i));
    setMeasures((ms) => ms.filter((m) => m.log !== i).map((m) => ({ ...m, log: m.log > i ? m.log - 1 : m.log })));
    setQuestion((q) => ({ ...q, log: 0 }));
    setOpen(0); setClueList(0);
    setTables([]);
  };
  const removeDetails = () => { setDetails(null); setDetailsCols([]); setTables([]); setOpen(0); setClueList(0); };

  const clueName = (m: Measure) => m.name.trim() || (m.agg === "count"
    ? t("How many {rows}", { rows: rowsName(m.log) })
    : m.from !== undefined ? t("Days from {from} to {to}", { from: m.from || "…", to: m.column || "…" })
    : t("{what}: {column}", { what: aggs().find((a) => a.value === m.agg)?.label ?? "", column: m.column || "…" }));
  // clueNames lists, in words, every clue the model learns from: the ones
  // picked on the Prepare step and the ones always included.
  const clueNames = [
    ...measures.map(clueName),
    ...keep,
    ...(details ? detailsCols : []),
    t("Days since the last one"),
    t("Usual days between them"),
    ...(!question.period ? [] : question.rest ? [t("Days left in the period")] : [t("Days until the period starts"), t("Days in the period")]),
  ];

  const teach = () => create.mutate({ name: name.trim(), history: spec, teach: true, historyMonths: Number(months), repeatSeconds: fromDB && weekly ? week : 0n, ...tablesIn() });
  const saveForLater = () => create.mutate({ name: name.trim(), history: spec, teach: false, historyMonths: Number(months), repeatSeconds: week, ...tablesIn() });

  // Which steps can be opened: every one before the open one, and after it
  // as far as everything before is ready.
  const reach: Record<Part, boolean> = { lists: true, ask: listsReady, clean: listsReady && questionReady, split: listsReady && questionReady && teachable, prepare: listsReady && questionReady && teachable, train: listsReady && questionReady && teachable && cluesReady };
  const goStep = (id: StepId) => {
    const p = id === "collect" ? "lists" : (parts.find((x) => stepOf[x] === id) as Part | undefined);
    return p && reach[p] ? () => setPart(p) : undefined;
  };
  const sentence = listsReady && main.length > 0 ? questionWords(spec) : "";
  const about = [sentence, count(sources.length + (details ? 1 : 0), "list")].filter(Boolean).join(" · ");
  const errorNote = error && <Note tone="look" title={t("That did not work.")}>{message(error)}</Note>;
  const answerKinds = kinds();

  // ---- 1. Collect: the lists.
  if (part === "lists") {
    const openSource = open < 0 ? details : sources[open];
    const setOpenSource = (f: (s: Source) => Source) => (open < 0 ? setDetails((d) => d && f(d)) : setSources((ss) => ss.map((x, j) => (j === open ? f(x) : x))));
    const tableAt = open < 0 ? detailsAt : open;
    const sourceText = (s: Source) => s.place === "upload" ? (s.file ? s.file.name : t("No file yet"))
      : s.place === "dataset" ? (tableSets.find((d) => d.value === s.datasetId)?.label ?? t("No data picked yet"))
      : s.query.trim() ? (s.place === "database" ? t("A query on the database") : s.query.trim()) : t("No query yet");
    const placeIcon = (p: Place) => p === "upload" ? <IconFile size={18} /> : p === "dataset" ? <IconTable size={18} /> : p === "storage" ? <IconCloud size={18} /> : p === "webapi" ? <IconApi size={18} /> : <IconDatabase size={18} />;
    const rowsText = (i: number) => tables[i] ? count(tables[i].columns.length, "column") : "";
    return (
      <StepPage step="collect" about={about} goTo={goStep} title={t("Put your data together")}
        intro={t("Add your raw lists, as your systems keep them, one row per thing that happened. mimir puts them together and works out how to learn from them.")}
        back={{ to: { to: "/models/build" } }}
        next={read
          ? { label: t("Next: what to know"), disabled: !listsReady, onClick: () => setPart("ask"), why: listsReady ? t("You can change or add lists later.") : t("Say who and when for every list first.") }
          : { label: t("Read the lists"), disabled: !sourcesReady, loading: peek.isPending, onClick: lookAt, why: sourcesReady ? t("mimir reads the first rows of each list.") : t("Say where every list comes from first.") }}>
        {errorNote}
        {example ? (
          <Note tone="good" title={t("Using made-up example data.")}>
            {t("Two years of invoices and sales visits for 150 made-up companies, and a list of the companies with their category and branch. Some buy more over time, some less, and some stop.")}
            <Acts>
              <Button size="sm" variant="default" onClick={clearExample}>{t("Clear the example")}</Button>
              <Anchor component="button" type="button" size="sm" onClick={() => void saveExample()}><Group gap={4} component="span"><IconDownload size={14} />{t("Download the example files")}</Group></Anchor>
            </Acts>
          </Note>
        ) : null}
        <Side min={300}>
          <Pane title={t("Your lists")} intro={details ? t("{lists} of things that happened, and one list of details.", { lists: count(sources.length, "list") }) : t("{lists} of things that happened.", { lists: count(sources.length, "list") })}
            end={!example && (
              <Line title={t("Want to see it work first?")} text={t("Fill in made-up invoices, visits and companies, and go through the steps before you bring your own.")}>
                <Button variant="light" leftSection={<IconSparkles size={18} />} loading={exampleData.isPending} onClick={() => void fillExample()}>{t("Use example data")}</Button>
              </Line>
            )}>
            <Lines label={t("Your lists")}>
              {sources.map((s, i) => (
                <Entry key={i} on={open === i} onPick={() => setOpen(i)} icon={placeIcon(s.place)}
                  title={listName(i)} text={rowsText(i) || sourceText(s)}
                  right={read && !logReady(i) ? <Tag tone="look">{t("Needs a look")}</Tag> : !sourceReady(s) ? <Tag>{t("Not ready")}</Tag> : undefined} />
              ))}
              {details && (
                <Entry on={open < 0} onPick={() => setOpen(-1)} icon={placeIcon(details.place)} title={t("Details about each one")} text={rowsText(detailsAt) || sourceText(details)}
                  right={!sourceReady(details) ? <Tag>{t("Not ready")}</Tag> : undefined} />
              )}
            </Lines>
            <Acts>
              {sources.length < maxLists && <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => { setSources((ss) => [...ss, blank("", ss[ss.length - 1])]); setOpen(sources.length); }}>{t("Add another list")}</Button>}
              {!details && <Button variant="default" leftSection={<IconLink size={16} />} onClick={() => { setDetails(blank("details", sources[0])); setOpen(-1); }}>{t("Add details")}</Button>}
            </Acts>
            <Says>{sources.length < maxLists
              ? t("Another list that helps? Such as repairs next to readings, or visits next to invoices. It must name the same ids. Details are one row per id, such as its category or branch.")
              : t("Details are one row per id, such as its category or branch.")}</Says>
          </Pane>
          {openSource && (
            <Pane title={open < 0 ? t("Details about each one") : listName(open)}
              intro={open < 0 ? t("A list with one row per id, such as its category or branch.") : t("One row per thing that happened, as it is in your system: a reading, a ticket, a visit, an invoice. There's no need to add up or rename anything.")}
              actions={(open > 0 || open < 0) && <Button variant="subtle" color="red" size="sm" leftSection={<IconTrash size={16} />} onClick={() => (open < 0 ? removeDetails() : removeList(open))}>{t("Take this list out")}</Button>}>
              {open >= 0 && (
                <TextInput label={open === 0 ? t("What is one row?") : t("What is one row of this history?")} description={t("In the plural, such as readings, tickets, visits or invoices. It names the columns mimir makes.")}
                  value={openSource.name} placeholder={guessName(openSource) || t("Taken from the table or file you pick")} onChange={(e) => { const v = e.currentTarget.value; setOpenSource((x) => ({ ...x, name: v })); }} />
              )}
              <Select label={t("Where is it?")} description={placesFor.find((pl) => pl.value === openSource.place)?.text} allowDeselect={false}
                data={placesFor.map((pl) => ({ value: pl.value, label: pl.title }))} value={openSource.place} leftSection={placeIcon(openSource.place)}
                onChange={(v) => { if (!v) return; const pl = v as Place; setOpenSource((x) => ({ ...x, place: pl, connId: pl === x.place ? x.connId : "", query: pl === x.place ? x.query : "" })); setExample(false); }} />
              {onConnection(openSource.place) && (
                <ConnectionPicker only={[openSource.place as "database" | "storage" | "webapi"]} value={openSource.connId} onChange={(id) => setOpenSource((x) => ({ ...x, connId: id }))} />
              )}
              {openSource.place === "database" && (openSource.connId
                ? <QueryEditor connectionId={openSource.connId} label={open < 0 ? t("Where the details come from") : t("Where its rows come from")} minRows={open < 0 ? 2 : 3} query={openSource.query}
                    onQuery={(q) => setOpenSource((x) => ({ ...x, query: q }))} keepLearning={open >= 0 && weekly} stacked
                    description={open < 0 ? undefined : t("Pick the table, and keep only the rows that count, such as not cancelled. No adding up: mimir does that.")} />
                : <Says>{t("Pick a connection above first.")}</Says>)}
              {(openSource.place === "storage" || openSource.place === "webapi") && openSource.connId && (
                <TextInput label={openSource.place === "storage" ? t("Which file?") : t("Which address?")}
                  description={openSource.place === "storage" ? t("The path of a .csv file in the storage, such as exports/visits.csv. mimir reads it again each time it learns.") : t("The part after the app's address that answers with the rows, such as /v1/visits.")}
                  value={openSource.query} onChange={(e) => { const v = e.currentTarget.value; setOpenSource((x) => ({ ...x, query: v })); }} />
              )}
              {openSource.place === "dataset" && (tableSets.length === 0
                ? <Says>{t("No tables of examples yet.")}</Says>
                : <Select label={t("Which data?")} description={t("Data you added to mimir before. It is read as it is each time the model learns.")} data={tableSets} value={openSource.datasetId || null} allowDeselect={false}
                    onChange={(v) => setOpenSource((x) => ({ ...x, datasetId: v ?? "" }))} searchable />)}
              {openSource.place === "upload" && (
                <CsvDrop file={openSource.file} onFile={(f) => { setOpenSource((x) => ({ ...x, file: f })); setExample(false); }} hint={open < 0 ? t("One row per id, with its details") : t("A CSV with one row per thing that happened")} />
              )}
            </Pane>
          )}
        </Side>

        {read && tables[tableAt] && (open >= 0 ? (
          <Pane title={t("How mimir reads {list}", { list: listName(open) })} intro={t("mimir found who and when by itself. Change one if it is wrong.")}>
            <Grid min={220}>
              {open === 0 ? (
                <MultiSelect label={t("Who or what is each answer about?")} description={main.length > 1 ? t("One answer for each {who} together.", { who }) : t("Pick more than one when it is about things together, such as each product at each place.")}
                  data={columns(0)} value={main} onChange={pickMain} maxValues={maxWho} />
              ) : main.length > 1 ? (
                <Stack gap={4}><Text size="sm" fw={600}>{t("Who or what is each of the {rows} about?", { rows: rowsName(open) })}</Text><WhoIn main={main} columns={columns(open)} value={logs[open]?.who ?? []} onChange={(v) => setLogs((ls) => ls.map((l, j) => (j === open ? { ...l, who: v } : l)))} /></Stack>
              ) : (
                <Select label={t("Who or what is each of the {rows} about?", { rows: rowsName(open) })} description={t("The same ids as in the {rows}.", { rows: rowsName(0) })} data={columns(open)} value={logs[open]?.who[0] || null} allowDeselect={false}
                  onChange={(v) => setLogs((ls) => ls.map((l, j) => (j === open ? { ...l, who: [v ?? ""] } : l)))} />
              )}
              <Select label={t("Which column says when each row happened?")} description={t("With the dates, mimir can look back from any day and check what came after it.")} data={columns(open)} value={logs[open]?.when || null} allowDeselect={false}
                onChange={(v) => setLogs((ls) => ls.map((l, j) => (j === open ? { ...l, when: v ?? "" } : l)))} />
            </Grid>
            {logReady(open)
              ? <Note tone="good" title={t("mimir understands it.")}>{t("Each row is something that happened to one {who}, on a date.", { who })}</Note>
              : <Note tone="look">{t("Pick who it is about and when it happened.")}</Note>}
            <Small>{t("The first rows")}</Small>
            <Wide label={t("The first rows of {list}", { list: listName(open) })}>
              <RawTable table={tables[open]!} roles={{
                ...Object.fromEntries((open === 0 ? main : logs[open]?.who ?? []).filter(Boolean).map((c) => [c, t("who")])), [logs[open]?.when ?? ""]: t("when"),
                ...Object.fromEntries((open === 0 ? keep : []).map((c) => [c, t("clue")])),
                ...Object.fromEntries(measures.filter((m) => m.log === open && m.column).map((m) => [m.column, aggs().find((a) => a.value === m.agg)?.label ?? ""])),
              }} />
            </Wide>
          </Pane>
        ) : (
          <Pane title={t("How mimir reads the details")} intro={t("Say which column names each one. You pick which details to learn from on the Prepare step.")}>
            {main.length > 1
              ? <WhoIn main={main} columns={columns(detailsAt)} value={detailsWho} onChange={setDetailsWho} />
              : <Select label={t("Its id column")} data={columns(detailsAt)} value={detailsWho[0] ?? null} onChange={(v) => setDetailsWho([v ?? ""])} allowDeselect={false} />}
            <Small>{t("The first rows")}</Small>
            <Wide label={t("The first rows of the details")}>
              <RawTable table={tables[detailsAt]!} roles={{ ...Object.fromEntries(detailsWho.filter(Boolean).map((c) => [c, t("who")])), ...Object.fromEntries(detailsCols.map((c) => [c, t("clue")])) }} />
            </Wide>
          </Pane>
        ))}
      </StepPage>
    );
  }

  // ---- 1. Collect: the question.
  if (part === "ask") {
    const aimNow = aims().find((a) => a.value === aim);
    return (
      <StepPage step="collect" about={about} goTo={goStep} title={t("What do you want to know?")}
        intro={t("Pick how you want to know it, and for how long. mimir finds the answers in what happened before.")}
        back={{ onClick: () => setPart("lists") }}
        next={{ label: t("Next: clean"), disabled: !questionReady, onClick: () => { setChecked(undefined); setPart("clean"); }, why: questionReady ? t("You can change this later.") : t("Pick the column to add up first.") }}>
        {errorNote}
        <Pane title={t("What will you do with the answer?")} intro={t("Think of this first. mimir picks the question that fits it, and you can change it below.")}>
          <div role="radiogroup" aria-label={t("What will you do with the answer?")}>
            <Grid min={200}>
              {aims().map((a) => <Pick key={a.value} on={aim === a.value} onPick={() => pickAim(a.value)} title={a.title} text={a.text} />)}
            </Grid>
          </div>
          {aimNow && <Note tone="tip" title={t("mimir picked: {kind}.", { kind: kindOf(question.kind).title })}>{aimNow.why}</Note>}
        </Pane>
        <Pane title={sentence || kindOf(question.kind).title} intro={t("Read it as a sentence and change the parts in boxes.")}>
          <div role="radiogroup" aria-label={t("What should this model answer?")}>
            <Grid min={180}>
              {answerKinds.map((k) => <Pick key={k.value} on={question.kind === k.value} onPick={() => pickKind(k.value)} icon={k.icon} title={k.title} text={k.hint} />)}
            </Grid>
          </div>
          <Paper p="md" radius="md" className="k-box">
            <Group gap="xs" align="center" wrap="wrap">
              {question.kind === "yes_no" && <Text fw={550}>{t("Will each {who} have", { who })}</Text>}
              {question.kind === "yes_no" && (
                <Select w={130} data={[{ value: "some", label: t("any") }, { value: "none", label: t("no") }]} value={question.none ? "none" : "some"} allowDeselect={false}
                  onChange={(v) => setQuestion((q) => ({ ...q, none: v === "none" }))} aria-label={t("Any, or none")} />
              )}
              {question.kind === "number" && <Text fw={550}>{t("How much")}</Text>}
              {question.kind === "number" && (
                <Select miw={150} data={numbersIn(question.log)} value={question.column || null} placeholder={t("Pick a column")}
                  onChange={(v) => setQuestion((q) => ({ ...q, column: v ?? "" }))} aria-label={t("The column to add up")} />
              )}
              {question.kind === "number" && <Text fw={550}>{t("will each {who} have", { who })}</Text>}
              {question.kind === "count" && <Text fw={550}>{t("How many")}</Text>}
              {question.kind !== "number" ? (
                <Select miw={150} data={sources.map((_, i) => ({ value: String(i), label: rowsName(i) }))} value={String(question.log)} allowDeselect={false}
                  onChange={(v) => setQuestion((q) => ({ ...q, log: Number(v), where: undefined }))} aria-label={t("Which rows")} />
              ) : sources.length > 1 && (
                <Select miw={150} data={sources.map((_, i) => ({ value: String(i), label: t("in the {rows}", { rows: rowsName(i) }) }))} value={String(question.log)} allowDeselect={false}
                  onChange={(v) => setQuestion((q) => ({ ...q, log: Number(v), column: "", where: undefined }))} aria-label={t("Which rows")} />
              )}
              {question.kind === "count" && <Text fw={550}>{t("will each {who} have", { who })}</Text>}
              <Text fw={550}>{t("in")}</Text>
              <Select miw={180} allowDeselect={false} aria-label={t("Which time")} value={!question.period ? "days" : question.rest ? "rest" : "next"}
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
                <Select miw={130} allowDeselect={false} aria-label={t("Which period")} value={question.period}
                  data={periods.map((p) => ({ value: p, label: periodName(p, question.rest ? 1 : question.count) }))}
                  onChange={(v) => setQuestion((q) => ({ ...q, period: v ?? "month" }))} />
              )}
              {question.period && <Text fw={550}>?</Text>}
            </Group>
          </Paper>
          {question.period && (
            <Stack gap="xs">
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
              <Note tone="info">{(() => { const [a, b] = spanOn(spanOf(question), new Date()); const v = { today: dateWords(new Date()), from: dateWords(a), to: dateWords(b), period: periodName(question.period), periods: periodName(question.period, 2) }; return question.rest ? t("Asked today, {today}, it answers for {from} to {to}. It follows the calendar, so on any day it answers up to the end of the {period}.", v) : t("Asked today, {today}, it answers for {from} to {to}. It follows the calendar, so the answer always covers whole {periods}, whatever day it is asked.", v); })()}
                {question.period === "week" && <> {t("A week runs from Monday to Sunday.")}</>}
                {question.period === "semester" && <> {t("A half year runs from January to June or from July to December.")}</>}
                {question.period === "quarter" && <> {t("A quarter runs from January to March, April to June, July to September or October to December.")}</>}
              </Note>
            </Stack>
          )}
          <CondEditor cond={question.where} columns={columns(question.log)} label={t("Count only rows where")}
            onChange={(c) => setQuestion((q) => ({ ...q, where: c }))} />
          <Note tone="info">{question.kind === "yes_no"
            ? t("One model answers one question. Want to know how much as well? Teach this one, then build a second model from the same history and pick How much? there.")
            : t("One model answers one question. Want a yes or no as well, such as whether they buy at all? Teach this one, then build a second model from the same history and pick Yes or no there.")}</Note>
        </Pane>
      </StepPage>
    );
  }

  const checking = check.isPending && !checked;
  const waitNote = checking && <Pane><Says>{t("Building the examples…")}</Says></Pane>;

  // ---- 2. Clean: what mimir checked.
  if (part === "clean") {
    const skipped = (found?.skipped ?? []).reduce((n, x) => n + x, 0);
    const things = (found?.leaks.length ? 1 : 0) + (skipped > 0 ? 1 : 0);
    return (
      <StepPage step="clean" about={about} goTo={goStep}
        title={!found ? t("Looking at your lists") : found.problem ? (found.fixes.length > 0 || found.readyOn ? t("There isn't enough history yet") : t("It can't be taught yet")) : things === 0 ? t("Nothing to clean up") : things === 1 ? t("1 thing to look at") : t("{n} things to look at", { n: things })}
        intro={t("mimir read every row of every list and checked what it made from them.")}
        back={{ onClick: () => setPart("ask") }}
        next={{ label: t("Next: split"), disabled: !teachable, loading: check.isPending, onClick: () => setPart("split"), why: teachable ? t("You can also go on as it is. mimir will still learn.") : found?.problem ? t("Make one of the changes above first.") : undefined }}>
        {errorNote}
        {waitNote}
        {found?.problem && (
          <Pane title={t("What to do")} intro={found.problem}>
            <Lines>
              {found.fixes.map((f) => (
                <Line key={f.kind} title={f.kind === "longer" ? t("Look back {n} days instead of {m}", { n: f.days, m: Number(longer) }) : t("Answer for the next {n} days instead of {m}", { n: f.days, m: question.ahead })}
                  text={f.dates === 1 ? t("Gives 1 past date to learn from.") : t("Gives {n} past dates to learn from.", { n: f.dates })}>
                  <Button variant="light" onClick={() => (f.kind === "longer" ? (setLonger(f.days), Number(recent) >= f.days && setRecent(Math.max(7, Math.floor(f.days / 3)))) : setQuestion((q) => ({ ...q, ahead: f.days })))}>
                    {f.kind === "longer" ? t("Look back {n} days", { n: f.days }) : t("Use {n} days", { n: f.days })}
                  </Button>
                </Line>
              ))}
              {found.readyOn && (
                <Line title={t("Bring older rows, or wait")} text={fromDB
                  ? t("Save it now: it reads the history every week and you can teach it once there is enough, around {date}.", { date: found.readyOn })
                  : t("At this pace there will be enough history around {date}.", { date: found.readyOn })}>
                  {fromDB && <Button variant="default" loading={create.isPending} onClick={saveForLater}>{t("Save for later")}</Button>}
                </Line>
              )}
            </Lines>
            {fromDB && found.readyOn && <TextInput label={t("Name")} placeholder={kindOf(question.kind).title} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />}
          </Pane>
        )}
        {found && !found.problem && found.leaks.length > 0 && (
          <Pane title={t("This may give the answer away")}>
            <Note tone="look">{t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: found.leaks.join(", ") })}</Note>
            <Acts><Button variant="light" onClick={() => setPart("prepare")}>{t("Change the clues")}</Button></Acts>
          </Pane>
        )}
        {found && (
          <Pane title={t("Checked for you")}>
            <Lines>
              {found.rows.map((n, i) => (found.skipped[i] ?? 0) > 0
                ? <Note key={i} tone="look">{t("{n} of the {rows} read; {m} had no id or no date and were left out.", { n: n.toLocaleString(), rows: rowsName(i), m: (found.skipped[i] ?? 0).toLocaleString() })}</Note>
                : <Note key={i} tone="good">{t("All {n} of the {rows} read.", { n: n.toLocaleString(), rows: rowsName(i) })}</Note>)}
              {!found.problem && <Note tone="good">{t("The history runs from {from} to {to}: enough to look back {longer} days and then answer for {span}.", { from: found.from, to: found.to, longer: Number(longer), span: spanWords(spanOf(question)) })}</Note>}
              {details && <Note tone="info">{t("{n} ids found in the details table.", { n: found.detailRows.toLocaleString() })}</Note>}
            </Lines>
          </Pane>
        )}
      </StepPage>
    );
  }

  // ---- 3. Split: the examples, and the test.
  if (part === "split") {
    return (
      <StepPage step="split" about={about} goTo={goStep} title={t("Can it guess what comes next?")}
        intro={t("A test is only fair if it asks about a time that mimir has not seen. mimir makes its examples so that it never learns from the future.")}
        back={{ onClick: () => setPart("clean") }}
        next={{ label: t("Next: prepare"), disabled: !teachable, loading: check.isPending, onClick: () => setPart("prepare"), why: t("You can change this later.") }}>
        {errorNote}
        {waitNote}
        {found && !found.problem && (
          <>
            <Side min={300}>
              <Pane title={t("How mimir makes the examples")}>
                <Says>{t("mimir steps through your history one week at a time. On each date it describes every {who} only from rows before that date, and writes down what happened in {span}, counted from that date. That way the model never learns from the future.", { who, span: spanWords(spanOf(question)) })}</Says>
                <Note tone="tip">{question.period ? t("The latest dates aren't used as answers yet: the {periods} after them haven't finished.", { periods: periodName(question.period, 2) }) : t("The last {n} days aren't used as answers yet: what happens after them isn't known.", { n: question.ahead })}</Note>
              </Pane>
              <Pane title={t("How many examples you get")} intro={t("Each example is one {who} on one past date.", { who })}>
                <Facts items={[
                  [t("Ids"), found.entities.toLocaleString()],
                  [found.stepDays === 7 ? t("Past dates, a week apart") : t("Past dates, {n} days apart", { n: found.stepDays }), found.dates.toLocaleString()],
                  [t("Examples"), Number(found.examples).toLocaleString()],
                  [question.kind === "yes_no" ? t("Answered yes") : t("Had any {rows}", { rows: rowsName(question.log) }), percent(found.happened)],
                ]} />
              </Pane>
            </Side>
            {checked?.sample && (
              <Pane title={t("Some of the examples")} intro={t("The columns between the date and the last one are the clues mimir learns from. The last column, in orange, is the answer it learns to predict. Scroll sideways to see every clue.")}>
                <Wide label={t("Some of the examples")}><BuiltTable table={checked.sample} spec={spec} answer={found.answer} /></Wide>
              </Pane>
            )}
          </>
        )}
        {found?.problem && <Note tone="look">{found.problem}</Note>}
        <Fold title={t("How much history it learns from")} names={t("Older rows can mislead when things changed.")}>
          <Select label={t("Learn from")} data={historyChoices} value={months} onChange={(v) => setMonths(v ?? "0")} allowDeselect={false} description={t("Older rows can mislead when things changed.")} maw={360} />
        </Fold>
      </StepPage>
    );
  }

  // ---- 4. Prepare: the clues.
  if (part === "prepare") {
    const onList = clueList >= 0 ? clueList : -1;
    const shown = measures.map((m, k) => ({ m, k })).filter(({ m }) => onList >= 0 && m.log === onList);
    const cluesIn = (i: number) => measures.filter((m) => m.log === i).length + (i === 0 ? keep.length : 0);
    const addClue = (m: Omit<Measure, "log">) => setMeasures((ms) => [...ms, { ...m, log: Math.max(0, onList) }]);
    return (
      <StepPage step="prepare" about={about} goTo={goStep} title={t("What could be the reason why?")}
        intro={t("These are the clues. mimir works them out for every {who} on every past date, and only looks back.", { who })}
        back={{ onClick: () => setPart("split") }}
        next={{ label: t("Next: train"), disabled: !cluesReady, onClick: () => setPart("train"), why: cluesReady ? t("mimir picked these for you. You can go on.") : t("Finish the clue that is not filled in first.") }}>
        {errorNote}
        <Side min={300}>
          <Pane title={t("Your lists")} intro={t("Each list gives its own clues.")} grow={1}>
            <Lines label={t("Your lists")}>
              {sources.map((_, i) => <Entry key={i} on={onList === i} onPick={() => setClueList(i)} icon={<IconCalendarEvent size={18} />} title={listName(i)} text={count(cluesIn(i), "clue")} />)}
              {details && tables[detailsAt] && <Entry on={onList < 0} onPick={() => setClueList(-1)} icon={<IconList size={18} />} title={t("Details about each one")} text={count(detailsCols.length, "clue")} />}
            </Lines>
          </Pane>
          <Pane title={onList < 0 ? t("Clues from the details") : t("Clues from {list}", { list: listName(onList) })} grow={2}
            intro={onList < 0 ? t("Tick the details mimir should learn from.") : cluesHint(question.kind, who)}>
            {onList >= 0 ? (
              <>
                <Lines>
                  {shown.map(({ m, k }) => (
                    <MeasureRow key={k} m={m} logs={sources.map((_, i) => rowsName(i))} columns={columns(m.log)} columnsIn={columns} share={m.agg === "avg" && yesNoColumn(columns(m.log), rowsOf(m.log), m.column)}
                      onChange={(x) => setMeasures((ms) => ms.map((y, j) => (j === k ? x : y)))} onRemove={measures.length > 1 ? () => setMeasures((ms) => ms.filter((_, j) => j !== k)) : undefined} />
                  ))}
                </Lines>
                {shown.length === 0 && <Says>{t("No clues from this list yet. Add one below.")}</Says>}
                {onList === 0 && (
                  <Stack gap={4}>
                    <Small>{t("More clues: what else describes each {who}?", { who })}</Small>
                    <Says>{t("Optional. Tick the columns of the {rows} that describe each {who}, such as a category. mimir learns from them along with the clues above, using the latest value from before each date.", { rows: rowsName(0), who })}</Says>
                    <Chip.Group multiple value={keep} onChange={setKeep}>
                      <Group gap="xs">{columns(0).filter((c) => !main.includes(c) && c !== logs[0]?.when).map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace">{c}</Chip>)}</Group>
                    </Chip.Group>
                  </Stack>
                )}
                <Note tone="good" title={count(clueNames.length, "clue") + "."}>{t("Two clues are always included: how many days since the last row of each {who}, and how many days usually pass between their rows.", { who })}</Note>
              </>
            ) : (
              <>
                <Chip.Group multiple value={detailsCols} onChange={setDetailsCols}>
                  <Group gap="xs">{columns(detailsAt).filter((c) => !detailsWho.includes(c)).map((c) => <Chip key={c} value={c} size="sm" variant="outline" ff="monospace">{c}</Chip>)}</Group>
                </Chip.Group>
                <Note tone="look">{t("These are today's values, used for every past date too. Leave out anything that changes because of what you predict, such as an \"account closed\" flag.")}</Note>
              </>
            )}
          </Pane>
        </Side>
        {onList >= 0 && (
          <Pane title={t("Know something that matters?")} intro={t("Make your own clue from any column of {list}.", { list: listName(onList) })}>
            <Acts>
              <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => addClue({ agg: "sum", column: "", name: "" })}>{t("Add up a column")}</Button>
              <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => addClue({ agg: "count", column: "", name: "", where: { column: "", value: "", not: false } })}>{t("Count only some rows")}</Button>
              <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => addClue({ agg: "avg", column: "", from: "", name: "" })}>{t("Days between two dates")}</Button>
            </Acts>
          </Pane>
        )}
        <Fold title={t("How far back it looks")} names={t("Side by side, a short stretch and a longer one show whether a {who} is more active lately or going quiet.", { who })}>
          <Says>{t("Shorter for those with rows every few days, longer for those with rows every month or two.")}</Says>
          <Grid min={200}>
            <NumberInput label={t("Recent: the last … days")} description={t("7 to 180; usually 30.")} min={7} max={180} value={recent} onChange={setRecent} />
            <NumberInput label={t("Longer: the last … days")} description={t("Up to 365; usually 90.")} min={8} max={365} value={longer} onChange={setLonger} />
            <NumberInput label={t("Usual: over … days")} description={t("For the usual days between rows. 30 to 730.")} min={30} max={730} value={usual} onChange={setUsual} />
          </Grid>
        </Fold>
      </StepPage>
    );
  }

  // ---- 5. Train.
  return (
    <StepPage step="train" about={about} goTo={goStep} title={t("Ready to learn?")}
      intro={t("mimir makes one model for this question. You can close this page while it studies.")}
      back={{ onClick: () => setPart("prepare") }}
      next={{ label: t("Teach it now"), disabled: !teachable, loading: create.isPending || check.isPending, onClick: teach, why: found?.problem ? found.problem : t("You can stop it any time.") }}>
      {errorNote}
      {waitNote}
      <Side min={300}>
        <Pane title={t("What it will learn")} intro={sentence}>
          {found && !found.problem && <Facts items={[[t("Examples"), Number(found.examples).toLocaleString()], [t("Ids"), found.entities.toLocaleString()]]} />}
          <Small>{t("To answer this, mimir learns from these clues about each {who}:", { who })}</Small>
          <Group gap={6}>{clueNames.map((c, i) => <Tag key={i}>{c}</Tag>)}</Group>
          <Anchor component="button" type="button" size="sm" className="self-start" onClick={() => setPart("prepare")}>{t("Change the clues")}</Anchor>
        </Pane>
        <Pane title={t("How it learns")} intro={t("It practices on your past, where the answer is already known.")}>
          <Lines>
            <Line icon={<b>1</b>} title={t("It goes back to one week in the past.")} />
            <Line icon={<b>2</b>} title={t("It looks at the clues of that day, and guesses.")} />
            <Line icon={<b>3</b>} title={t("Then it looks at what really happened.")} />
            <Line icon={<b>4</b>} title={t("It learns from the mistake, and takes the next week.")} />
          </Lines>
        </Pane>
      </Side>
      {found?.problem && <Note tone="look">{found.problem}</Note>}
      {found && !found.problem && found.leaks.length > 0 && <Note tone="look" title={t("This may give the answer away")}>{t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: found.leaks.join(", ") })}</Note>}
      <Pane title={t("Its name, and learning again")}>
        <Grid min={260}>
          <TextInput label={t("Name")} placeholder={kindOf(question.kind).title} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
          {fromDB && <Switch label={t("Learn again every week from fresh rows")} checked={weekly} onChange={(e) => setWeekly(e.currentTarget.checked)}
            description={t("So it learns from new rows and from those that change.")} />}
        </Grid>
        <Says>{t("mimir picks the algorithm that fits examples like these, and tests it on dates it has not learned from.")}</Says>
      </Pane>
    </StepPage>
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
    <div className="k-box">
      <Group justify="space-between" wrap="nowrap" gap="xs">
        <Text fw={650} className="min-w-0">{m.name.trim() || (aggs().find((a) => a.value === m.agg)?.label ?? "")}</Text>
        {onRemove && <ActionIcon variant="subtle" color="gray" size={36} aria-label={t("Remove")} onClick={onRemove}><IconTrash size={16} /></ActionIcon>}
      </Group>
      <Grid min={150}>
        <Select label={t("What")} data={m.from === undefined ? aggs() : aggs().filter((a) => a.value !== "count")} value={m.agg} allowDeselect={false} onChange={(v) => onChange({ ...m, agg: v ?? "count" })} />
        {m.from !== undefined && <Select label={t("Days from")} data={columns} value={m.from || null} placeholder={t("Pick a date")} onChange={(v) => onChange({ ...m, from: v ?? "" })} />}
        {m.agg !== "count" && <Select label={m.from === undefined ? t("Of the column") : t("to")} data={columns} value={m.column || null} placeholder={t("Pick a column")} onChange={(v) => onChange({ ...m, column: v ?? "" })} />}
        {logs.length > 1 && <Select label={t("In the")} data={logs.map((l, i) => ({ value: String(i), label: l }))} value={String(m.log)} allowDeselect={false} onChange={(v) => moveTo(Number(v))} />}
        <TextInput label={t("Called")} placeholder={t("as it comes")} value={m.name} onChange={(e) => onChange({ ...m, name: e.currentTarget.value })} />
      </Grid>
      {m.from !== undefined && <Text size="xs" c="dimmed">{t("Such as from a due date to a payment date. It is below 0 when the second date comes first, and a row counts once both dates have passed.")}</Text>}
      {share && m.from === undefined && <Text size="xs" c="dimmed">{t("The average of a yes or no column is the share of yes: 0.25 is 1 in 4.")}</Text>}
      <CondEditor cond={m.where} columns={columns} label={t("Only rows where")} onChange={(c) => onChange({ ...m, where: c })} />
    </div>
  );
}

function CondEditor({ cond, columns, label, onChange }: { cond?: Cond; columns: string[]; label: string; onChange: (c?: Cond) => void }) {
  if (!cond) return <Anchor component="button" type="button" size="sm" className="self-start" onClick={() => onChange({ column: "", value: "", not: false })}>{label}…</Anchor>;
  return (
    <Stack gap={4}>
      <Group justify="space-between" wrap="nowrap" gap="xs">
        <Text size="sm" fw={600}>{label}</Text>
        <ActionIcon variant="subtle" color="gray" size={36} aria-label={t("Remove the condition")} onClick={() => onChange(undefined)}><IconTrash size={16} /></ActionIcon>
      </Group>
      <Grid min={140}>
        <Select data={columns} value={cond.column || null} placeholder={t("Pick a column")} onChange={(v) => onChange({ ...cond, column: v ?? "" })} aria-label={t("Column")} />
        <Select data={[{ value: "is", label: t("is") }, { value: "not", label: t("is not") }]} value={cond.not ? "not" : "is"} allowDeselect={false} onChange={(v) => onChange({ ...cond, not: v === "not" })} aria-label={t("Is or is not")} />
        <TextInput value={cond.value} onChange={(e) => onChange({ ...cond, value: e.currentTarget.value })} aria-label={t("Value")} placeholder={t("such as cancelled")} />
      </Grid>
    </Stack>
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
