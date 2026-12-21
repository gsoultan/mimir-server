import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Card, Group, Loader, NumberInput, Progress, Select, Stack, Switch, Table, Tabs, Text, TextInput, ThemeIcon, Tooltip, UnstyledButton } from "@mantine/core";
import { IconAlertCircle, IconArrowLeft, IconDatabase, IconTable, IconUpload, IconArrowRight, IconCheck, IconCircleCheck, IconCircleDashed, IconCube, IconPlus, IconRefresh, IconSparkles, IconTrash } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { SolutionService, type CheckSolutionResponse, type ModelFit, type SolutionResult, type SolutionSteps, type TrySolutionResponse } from "../../../api/gen/mimir/v1/solution_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listConnections, listDatasets, listModels, listSolutions, listVisitForecasts, whoAmI } from "../../../api/queries";
import { Choices } from "../../../components/Choices";
import { ConnectionPicker } from "../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../components/CsvDrop";
import { Page } from "../../../components/Page";
import { QueryEditor } from "../../../components/QueryBuilder";
import { ListSource, listOf, listReady, listRows, newList, useListColumns, type ExtraList } from "../../../components/ListSource";
import { daysOffHeader, daysOffListName, ownerColumns, ownerNameColumns, peopleListName, PlanDays, PlanOrder, PlanPeople } from "../../../components/PlanSteps";
import { hasListName, RecommendFrom } from "../../../components/RecommendFrom";
import { below, emptyResult, guess, ResultShape, resultMissing, shapeIcon, type Result } from "../../../components/ResultShape";
import { chanceColumns, Long, shapeTitle, shown, SolutionResultView } from "../../../components/SolutionResult";
import { t } from "../../../i18n";
import { CombineSteps, sendable, stepColumns, StepsWarning, stepsReady } from "../../../components/solution/CombineSteps";
import { joinColumns, joinLists, joinReady, Joins, joinsFor, joinsOf } from "../../../components/solution/Joins";
import { columnsOf, condProblem, renameColumn, stepName, condsFor, condsOf, fromTry, stepsFor, uniqueColumns, stepsOf, type Column, type Cond, type Join, type Match, type Step } from "../../../components/solution/model";
import { OnlyWhen } from "../../../components/solution/OnlyWhen";
import { forecastModels, fromOrders } from "../../../lib/forecasts";
import { weekdays } from "../../../lib/visits";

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
// only are the conditions a row must meet for the question to be asked
// about it.
type Question = { key: number; label: string; by: string; matches: Record<string, string>; only?: Cond[]; onlyMatch?: Match };
type Candidate = { by: string; name: string; group: string };

let nextKey = 1;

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
      key: nextKey++, label: q.label, matches: { ...q.matches }, only: condsOf(q.onlyWhen), onlyMatch: (q.match || "all") as Match,
      by: q.solutionId ? `solution:${q.solutionId}` : q.forecastId ? `forecast:${q.forecastId}` : `model:${q.modelId}`,
    })));
  // The answer names each question's steps and result last followed.
  const renamed = useRef(new Map<number, string[]>());
  const [combines, setCombines] = useState<Step[]>(() => stepsOf(editing?.steps?.combines ?? []));
  // Other lists whose columns join each row, by a key.
  const [joins, setJoins] = useState<Join[]>(() => joinsOf(editing?.steps?.joins ?? [], editing?.steps?.lists ?? []));
  const [showProblems, setShowProblems] = useState(false);
  const [result, setResult] = useState<Result>(() => resultOf(editing?.steps?.result));
  const [tried, setTried] = useState<TrySolutionResponse>();
  const setPlan = (p: Partial<Result>) => setResult((r) => ({ ...r, ...p }));
  const [schedule, setSchedule] = useState<Schedule>(() => {
    const sc = editing?.steps?.schedule;
    return { every: sc?.every ?? "", at: sc?.at || "06:00", weekday: sc?.weekday ?? 1, after: sc?.after ?? "", timeZone: sc?.timeZone || Intl.DateTimeFormat().resolvedOptions().timeZone };
  });
  // A plan's people and days off can come from lists of their own.
  const savedLists = new Map((editing?.steps?.lists ?? []).map((l) => [l.name, listOf(l)]));
  const [peopleL, setPeopleL] = useState<ExtraList>(() => savedLists.get(peopleListName) ?? newList(peopleListName, "upload"));
  const [offL, setOffL] = useState<ExtraList>(() => savedLists.get(daysOffListName) ?? newList(daysOffListName, "typed"));
  // More rows put under the list's, such as leads from another solution.
  const [moreL, setMoreL] = useState<ExtraList>(() => savedLists.get(moreListName) ?? newList(moreListName, "solution"));
  // Recommendations from what similar ones have read a list of who has
  // what, such as order lines.
  const [hasL, setHasL] = useState<ExtraList>(() => savedLists.get(hasListName) ?? newList(hasListName, "upload"));
  const fromSimilar = (result.shape === "recommend" || result.shape === "plan") && !!result.fromList;
  const [adding, setAdding] = useState(!!editing?.steps?.adds.length);
  const [mainKind, setMainKind] = useState(editing?.steps?.mainKind ?? "");
  const [moreKind, setMoreKind] = useState(editing?.steps?.adds[0]?.kind ?? "");
  const moreInfo = useListColumns(adding ? moreL : undefined, []);
  const planOn = result.shape === "plan";
  // A plan picked for a list that says whose each row is, such as a
  // salesperson_id, takes its people from that column: nothing more to
  // upload. Only when the plan is picked, so a saved one stays as it is.
  const wasPlan = useRef(planOn);
  useEffect(() => {
    if (planOn && !wasPlan.current && !result.peopleFromRows && !result.peopleList && !result.people.some((p) => p.name.trim())) {
      const owner = guess(listColumns, ...ownerColumns);
      if (owner) setResult((r) => ({ ...r, peopleFromRows: true, matchColumn: r.matchColumn || owner, peopleName: r.peopleName || guess(listColumns, ...ownerNameColumns) }));
    }
    wasPlan.current = planOn;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [planOn]);
  const listsReady = joins.every((j) => joinReady(j) || (!j.bring.length && !listReady(j.src, []))) && (!adding || listReady(moreL, [])) && (!planOn || ((!result.peopleList || listReady(peopleL, [])) && (!result.daysOffList || listReady(offL, daysOffHeader)))) && (!fromSimilar || listReady(hasL, []));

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
  const mainColumns = fit?.columns ?? [];
  const kinded = adding && (mainKind.trim() !== "" || moreKind.trim() !== "");
  const listColumns = adding
    ? [...new Set([...mainColumns, ...moreInfo.columns, ...(kinded ? ["Kind"] : [])])]
    : mainColumns;

  // Columns a combined answer can read: the list's and every answer's.
  // The first answer takes the question's name; the rest add theirs.
  const namesOf = (q: Question) => {
    const label = q.label.trim();
    if (!label) return [];
    return [label, ...(fits.get(q.by)?.adds ?? []).map((a) => `${label} ${a}`)];
  };
  const answerColumns = [...new Set(questions.flatMap(namesOf))];
  // A route with no place columns picked yet takes the ones the list has.
  useEffect(() => {
    if (!planOn || !result.route || (result.lat && result.lon) || listColumns.length === 0) return;
    setResult((r) => ({ ...r, lat: r.lat || guess(listColumns, "lat", "latitude"), lon: r.lon || guess(listColumns, "lon", "lng", "long", "longitude"), minutesColumn: r.minutesColumn || guess(listColumns, "minutes", "visit_minutes", "duration") }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [listColumns.join(","), planOn, result.route]);
  // What each column holds, so conditions offer only comparisons that
  // fit and values to pick: the check says for the list's columns, the
  // preview for the answers and other lists'.
  const kinds = columnsOf(fit?.kinds ?? []);
  const listInfo: Column[] = listColumns.map((name) => kinds.find((k) => k.name === name) ?? { name, kind: "", values: [], from: "list" });
  const joined = joinColumns(joins.filter(joinReady), listColumns);
  const answerInfo = (q: Question): Column[] => namesOf(q).map((name, i) => {
    const answers = fits.get(q.by)?.answers;
    const kind = / (chance|confidence)$/i.test(name) || (i === 0 && answers === "chance") ? "chance" : i === 0 && answers === "number" ? "number" : i > 0 && / (why|suggestions)$/i.test(name) ? "words" : "";
    return { name, kind, values: [], from: "answer" };
  });
  // Two questions with the same name, or an answer named like one of the
  // list's columns, still give one column: a pick list can't show a name
  // twice.
  const questionColumns = (i: number) => fromTry(uniqueColumns([...listInfo, ...joined, ...questions.slice(0, i).flatMap(answerInfo)]), tried);
  const baseColumns = questionColumns(questions.length);
  const allInfo = stepColumns(baseColumns, combines);
  const combineNames = allInfo.filter((c) => c.from === "step").map((c) => c.name);
  const allColumns = allInfo.map((c) => c.name);
  const onlyOk = (q: Question, i: number) => (q.only ?? []).every((c) => !condProblem(c, questionColumns(i)));

  // A renamed step renames its column in the steps after it and in the
  // result, as a renamed question does. A step that changes a column
  // keeps the name of the column it changes.
  const renamedSteps = useRef(new Map<number, string>());
  const changeCombines = (next: Step[]) => {
    const pairs: [string, string][] = [];
    for (const s of next) {
      const old = combines.find((x) => x.key === s.key);
      if (!old || s.kind === "keep" || old.kind === "keep" || s.replace) continue;
      const was = renamedSteps.current.get(s.key) ?? old.name.trim(), now = s.name.trim();
      const taken = new Set([...baseColumns.map((c) => c.name), ...next.filter((x) => x.key !== s.key).map(stepName)]);
      if (!now || taken.has(now)) { if (was) renamedSteps.current.set(s.key, was); continue; }
      renamedSteps.current.set(s.key, now);
      if (was && was !== now) pairs.push([was, now]);
    }
    const follow = <T,>(v: T) => pairs.reduce((acc, [a, b]) => renameColumn(acc, a, b), v);
    setCombines(pairs.length ? next.map((s) => pairs.some(([, b]) => stepName(s) === b && !("replace" in s && s.replace)) ? s : follow(s)) : next);
    if (pairs.length) setResult(follow);
  };

  const steps = () => ({
    questions: questions.map((q) => {
      const [kind, ref] = split(q.by);
      return {
        label: q.label.trim(), matches: Object.fromEntries(Object.entries(q.matches).filter(([, v]) => v)),
        modelId: kind === "model" ? ref : "", solutionId: kind === "solution" ? ref : "", forecastId: kind === "forecast" ? ref : "",
        // Conditions still being filled in are skipped, so they don't stop
        // the preview; saving waits for them.
        onlyWhen: condsFor((q.only ?? []).filter((c) => !condProblem(c, questionColumns(questions.indexOf(q))))), match: q.onlyMatch ?? "all",
      };
    }),
    // A step still being filled in is skipped the same way.
    combines: stepsFor(sendable(combines, baseColumns)),
    joins: joinsFor(joins),
    schedule: schedule.every || schedule.after ? schedule : undefined,
    adds: adding ? [{ list: moreListName, kind: moreKind.trim() }] : [],
    mainKind: adding ? mainKind.trim() : "",
    lists: [
      ...joinLists(joins),
      ...(adding ? [{ name: moreListName, rows: listRows(moreL, []) }] : []),
      ...(planOn && result.peopleList ? [{ name: peopleListName, rows: listRows(peopleL, []) }] : []),
      ...(planOn && result.daysOffList ? [{ name: daysOffListName, rows: listRows(offL, daysOffHeader) }] : []),
      ...(fromSimilar ? [{ name: hasListName, rows: listRows(hasL, []) }] : []),
    ],
    result: {
      ...result, sums: result.sums.filter((x) => x.how === "count" || x.column), rules: result.rules.filter((r) => r.column),
      people: planOn && (result.peopleList || result.peopleFromRows) ? [] : result.people.filter((p) => p.name.trim()).map((p) => ({ ...p, name: p.name.trim(), off: [] })),
      // Only a plan reads these; the other results leave them empty.
      ...(planOn && result.peopleFromRows ? { peopleList: "" } : {}),
      ...(planOn ? {} : { peopleFromRows: false, peopleList: "", daysOffList: "", ignoreCompanyDaysOff: false, must: "", route: false, capPerDay: 0, capColumn: "", capValue: "" }),
      ...(planOn && !result.route ? { ...(fromSimilar && result.nearKm ? {} : { lat: "", lon: "" }), minutesColumn: "", opens: "", closes: "" } : {}),
      // Only a recommendation from similar ones reads these.
      ...(fromSimilar ? (result.shape === "plan" ? {} : { by: "", ...(result.nearKm ? {} : { lat: "", lon: "" }) }) : { fromList: "", fromKey: "", fromAmount: "", same: "", nearKm: "", keepOwned: false, minShare: 0, say: [], reorderItem: "", reorderBy: "", reorderTop: 0 }),
      ...(!planOn && !fromSimilar ? { lat: "", lon: "" } : {}),
    },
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
  // A solution needs a question, or a step that puts the list's columns
  // together, and every step complete.
  const stepsOk = stepsReady(combines, baseColumns) && questions.every(onlyOk);
  // A result setting can name a column that's gone, such as the answer
  // of a question that was removed or renamed. Until the list's columns
  // are read, every name is taken on trust.
  // A recommendation from similar ones takes what to recommend from its
  // own list, and its distance may be a number.
  const resultCols = [result.key, result.main, result.by, result.groupBy, fromSimilar ? "" : result.item, result.date, result.must, result.lat, result.lon, result.capColumn,
    fromSimilar ? result.same : "", fromSimilar && result.nearKm && !Number.isFinite(Number(result.nearKm)) ? result.nearKm : "",
    ...result.keep, ...result.using, ...result.sums.map((x) => x.column), ...result.rules.map((x) => x.column)].filter((c) => c.trim());
  const gone = listColumns.length === 0 ? undefined : resultCols.find((c) => !allColumns.some((a) => a.toLowerCase() === c.trim().toLowerCase()));
  const resultNeeds = gone ? t("The result still uses {name}, which isn't a column anymore. Pick another one or take it out.", { name: `"${gone}"` }) : missing;
  const ready = hasRows && name.trim() !== "" && (questions.length > 0 || combines.length > 0 || fromSimilar) && questions.every((q) => q.label.trim() && q.by) && !missing && !gone && listsReady && stepsOk;
  // "a machine" reads "each machine" in the second step.
  const rowWord = about.trim().replace(/^(a|an|the)\s+/i, "") || t("row");
  // Tables mimir made for itself, such as the examples an order forecast
  // teaches its models with, aren't lists to answer about.
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE && (!d.madeFor || d.id === datasetId)).map((d) => ({ value: d.id, label: d.name }));

  // The steps, one screen each. A plan by day adds three of its own.
  const plan = result.shape === "plan";
  const stepsShown = [
    { title: t("Your list"), hint: t("The rows to answer about") },
    { title: t("Questions"), hint: t("What to ask about each row") },
    { title: t("Put together"), hint: t("Math and rules, optional") },
    { title: t("Result"), hint: t("How the answers come out") },
    ...(plan ? [
      { title: t("Who"), hint: t("The people who do the work") },
      { title: t("Which days"), hint: t("Days and days off") },
      { title: t("Order"), hint: t("What goes first, routes") },
    ] : []),
  ];
  const [active, setActive] = useState(editing ? 3 : 0);
  const last = stepsShown.length - 1;
  const at = Math.min(active, last);
  // What each step still needs, or "". Next and "Save and run" never go
  // grey: pressed while something is missing, they say what and where.
  const noRows = source === "upload" ? t("Upload a file with your rows to go on.")
    : source === "dataset" ? t("Pick a table with your rows to go on.")
    : connId && query.trim() ? t("Press Read the list to go on.")
    : t("Pick a connection and write the query to go on.");
  const peopleMissing = missing === t("Add the people who do the work.") || missing === t("Pick the column that says whose each row is, such as salesperson_id.");
  const needsAt = (i: number): string => {
    switch (i) {
      case 0:
        if (!hasRows) return noRows;
        if (!about.trim()) return t("Fill in Each row is to go on.");
        if (!name.trim()) return t("Give the solution a name to go on.");
        if (!joins.every((j) => joinReady(j) || (!j.bring.length && !listReady(j.src, [])))) return t("A list you add columns from isn't finished. Pick its rows and the columns to bring, or remove it.");
        if (adding && !listReady(moreL, [])) return t("Pick the list to add more rows from, or turn that off.");
        return "";
      case 1:
        if (questions.some((q) => !q.label.trim() || !q.by)) return t("Give each question a name and pick what answers it.");
        if (!questions.every(onlyOk)) return t("A question's \"Only ask when\" isn't finished. Look for the orange mark.");
        return "";
      case 2:
        if (!stepsReady(combines, baseColumns)) return t("A step that puts the answers together isn't finished. Look for the orange mark.");
        return "";
      case 3:
        // Only a recommendation from what similar ones have needs no
        // question: it counts.
        if (questions.length === 0 && combines.length === 0 && !fromSimilar) return t("Ask at least one question in step 2, or add a step in step 3 that puts the columns together. Or pick Recommendations and What similar ones have, which needs neither.");
        if (fromSimilar && !listReady(hasL, [])) return t("Pick the list of what each one has, such as order lines.");
        return plan ? (gone ? resultNeeds : "") : resultNeeds;
      case 4: return result.peopleList && !listReady(peopleL, []) ? t("Pick the list of people who do the work.") : peopleMissing ? missing : "";
      case 5: return result.daysOffList && !listReady(offL, daysOffHeader) ? t("Pick the list of days off, or type them.") : "";
      case 6: return peopleMissing ? "" : missing;
    }
    return "";
  };
  const stepDone = stepsShown.map((_, i) => !needsAt(i));
  const needs = needsAt(at);
  // The first step with something missing, for "Save and run".
  const firstOpen = stepDone.indexOf(false);
  const unready = ready ? undefined : firstOpen >= 0 ? { at: firstOpen, text: needsAt(firstOpen) } : { at, text: t("Something is still missing. Check each step for an orange mark.") };
  // The step whose Next or Save was pressed while something was missing.
  const [askedAt, setAskedAt] = useState(-1);
  const go = (i: number) => { setAskedAt(-1); setActive(i); };
  const ask = () => { setAskedAt(at); setShowProblems(true); };
  const shown = askedAt !== at ? undefined : at < last ? (needs ? { at, text: needs } : undefined) : unready;

  // The preview tries the steps on 20 rows a moment after each change.
  const previewKey = ready || (hasRows && (questions.length > 0 || sendable(combines, baseColumns).length > 0 || fromSimilar) && questions.every((q) => q.label.trim() && q.by) && !missing)
    ? JSON.stringify([rowsKey, steps(), listKey(peopleL), listKey(offL), listKey(moreL), listKey(hasL)], (_, v) => v instanceof Uint8Array ? v.length : typeof v === "bigint" ? String(v) : v)
    : "";
  useEffect(() => {
    if (!previewKey || !listsReady) return;
    const timer = setTimeout(() => trySol.mutate({ rows, solutionId: savedRows ? id : "", steps: steps() }), 700);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [previewKey, listsReady]);

  const ShapeIcon = shapeIcon(result.shape);
  return (
    <Page wide
      title={editing ? t("Change {name}", { name: editing.name }) : t("Build your own")}
      crumbs={editing
        ? [{ label: t("Solutions"), to: "/solutions" }, { label: editing.name, to: `/solutions/${editing.id}` }, { label: t("Change") }]
        : [{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution"), to: "/solutions/new" }, { label: t("Build your own") }]}
      intro={t("A list of anything, your models' answers about each row, and how to put them together. Nothing here assumes sales: machines, invoices, students and shipments all work the same way.")}
    >
      {saveError && <Alert color="red" icon={<IconAlertCircle />}>{message(saveError)}</Alert>}
      <Card withBorder padding="md" radius="lg" className="sm:hidden">
        <Group justify="space-between" mb={6}>
          <Text fw={650}>{stepsShown[at]!.title}</Text>
          <Text size="sm" c="dimmed">{t("Step {n} of {m}", { n: at + 1, m: stepsShown.length })}</Text>
        </Group>
        <Progress value={((at + 1) / stepsShown.length) * 100} size="sm" aria-label={t("Step {n} of {m}", { n: at + 1, m: stepsShown.length })} />
      </Card>
      <Card withBorder padding="md" radius="lg" className="hidden sm:block">
        <StepTrack steps={stepsShown.map((st) => st.title)} at={at} needs={stepsShown.map((_, i) => needsAt(i))} canJump={hasRows} onPick={go} />
      </Card>
      {/* The list takes the whole width: its query and rows need the room,
          and the side cards have nothing to show before a question. */}
      <div className={`grid grid-cols-[minmax(0,1fr)] items-start gap-5 ${at === 0 ? "" : "lg:grid-cols-[minmax(0,1.5fr)_minmax(0,1fr)]"}`}>
        <Card withBorder padding="lg" radius="lg">
          <Stack gap="lg">
            {at === 0 && (
              <StepBody n={1} title={about.trim() ? t("Each row is {about}", { about: about.trim() }) : t("What is each row about?")}
                hint={t("Your models already learned from past examples. Here you bring the rows you want answers about now, such as today's customers or this month's invoices: one row for each.")}>
                <Stack gap="sm">
                  <div className="grid items-start gap-3 sm:grid-cols-2">
                    <TextInput {...below} withAsterisk label={t("Each row is")} error={showProblems && !about.trim() ? t("Fill in Each row is to go on.") : undefined} description={t("A word for one row, used in the steps that follow.")} placeholder={t("a machine, an invoice, a student…")} value={about} onChange={(e) => setAbout(e.currentTarget.value)} maxLength={80} />
                    <TextInput {...below} withAsterisk label={t("Solution name")} error={showProblems && !name.trim() ? t("Give the solution a name to go on.") : undefined} description={t("What the solution is called in your list of solutions.")} placeholder={t("Machine health")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
                  </div>
                  <Choices label={t("Where the rows come from")} value={source} onChange={(v) => setSource(v as Source)} data={[
                    { value: "upload", label: t("Upload a file"), icon: IconUpload, hint: t("CSV or Excel") },
                    ...(canConnect || source === "query" ? [{ value: "query", label: t("From a database"), icon: IconDatabase, hint: t("Read fresh each run") }] : []),
                    { value: "dataset", label: t("A table already here"), icon: IconTable, hint: t("In mimir's data") },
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
                      <ConnectionPicker only={["database", "webapi"]} value={connId} onChange={(cid) => changeQuery(cid, query)} />
                      <Group gap={8} wrap="nowrap" c="dimmed"><IconRefresh size={16} className="shrink-0" /><Text size="sm" c="dimmed">{t("The list is read again every time the solution runs, so it always answers about the rows as they are then.")}</Text></Group>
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
                      <Text size="xs" c="dimmed" truncate className="min-w-0 flex-1">{fit.columns.join(", ")}</Text>
                    </Group>
                  )}
                  <Joins joins={joins} onChange={setJoins} columns={listColumns} canConnect={canConnect} self={id}
                    taken={[moreListName, peopleListName, daysOffListName]} />
                  <Card withBorder radius="md" padding="md">
                    <Stack gap="sm">
                      <Switch checked={adding} onChange={(e) => setAdding(e.currentTarget.checked)} label={t("Add more rows from another list")}
                        description={t("Such as new leads from another solution under your customers. Columns with the same name line up; the rest stay empty.")} />
                      {adding && <>
                        <ListSource value={moreL} onChange={setMoreL} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={id}
                          hint={t("A .csv or .xlsx file with a header row.")} />
                        <div className="grid items-start gap-3 sm:grid-cols-2">
                          <TextInput {...below} label={t("Rows of your list are")} description={t("Optional: a word for them in a Kind column, such as customer.")} placeholder="customer" value={mainKind} onChange={(e) => setMainKind(e.currentTarget.value)} maxLength={60} />
                          <TextInput {...below} label={t("Added rows are")} description={t("Optional: a word for them, such as lead. Rules and the daily cap can use it.")} placeholder="lead" value={moreKind} onChange={(e) => setMoreKind(e.currentTarget.value)} maxLength={60} />
                        </div>
                      </>}
                    </Stack>
                  </Card>
                </Stack>
              </StepBody>
            )}

            {at === 1 && (
              <StepBody n={2} title={t("Ask about each {about}", { about: rowWord })}
                hint={t("Each question is answered by one of your models or another of your solutions. A later question can use an earlier answer.")}>
                <Stack gap="sm">
                  {questions.map((q, i) => (
                    <QuestionCard key={q.key} q={q} index={i} fits={fits} candidates={candidates} listColumns={[...listColumns, ...joined.map((c) => c.name), ...questions.slice(0, i).flatMap(namesOf)]} hasFit={!!fit}
                      columns={questionColumns(i)} showProblems={showProblems}
                      onChange={(next) => {
                        setQuestions((qs) => qs.map((x) => x.key === q.key ? next : x));
                        // A renamed question renames its answers everywhere
                        // they're used: later questions, steps and the result.
                        // Typing goes through names in between: an empty one,
                        // or one another column has, waits for the next.
                        const was = renamed.current.get(q.key) ?? namesOf(q), now = namesOf(next);
                        const taken = new Set([...listColumns, ...joined.map((c) => c.name), ...combineNames, ...questions.filter((x) => x.key !== q.key).flatMap(namesOf)]);
                        if (!now[0] || taken.has(now[0])) { if (was[0]) renamed.current.set(q.key, was); return; }
                        renamed.current.set(q.key, now);
                        if (!was[0] || was[0] === now[0]) return;
                        const pairs = was.flatMap((w, k) => now[k] ? [[w, now[k]] as const] : []);
                        const follow = <T,>(v: T) => pairs.reduce((acc, [a, b]) => renameColumn(acc, a, b), v);
                        setQuestions((qs) => qs.map((x) => x.key === q.key ? x : { ...x, only: follow(x.only), matches: follow(x.matches) }));
                        setCombines(follow);
                        setResult(follow);
                      }}
                      onRemove={() => setQuestions((qs) => qs.filter((x) => x.key !== q.key))} />
                  ))}
                  <Group>
                    <Button variant="default" leftSection={<IconPlus size={16} />}
                      onClick={() => setQuestions((qs) => [...qs, { key: nextKey++, label: "", by: "", matches: {} }])}>{t("Add a question")}</Button>
                  </Group>
                  {questions.length === 0 && (
                    <Text size="sm" c="dimmed">{t("No model yet? You can still recommend what similar ones have, such as the products that customers of the same kind nearby buy: go on to step 4 and pick Recommendations.")}</Text>
                  )}
                </Stack>
              </StepBody>
            )}

            {at === 2 && (
              <StepBody n={3} title={t("Put the answers together")}
                hint={t("Optional. Work out a number with math, make a decision with if and otherwise, or keep only the rows that matter. Each one is a column the next steps, the result, downloads and the API see.")}>
                <Stack gap="sm">
                  {showProblems && <StepsWarning steps={combines} columns={baseColumns} />}
                  {combines.length === 0 && <Text size="sm" c="dimmed">{t("Nothing to put together yet. You can skip this step.")}</Text>}
                  <CombineSteps steps={combines} onChange={changeCombines} columns={baseColumns} tried={tried} showProblems={showProblems} />
                </Stack>
              </StepBody>
            )}

            {at === 3 && (
              <StepBody n={4} title={t("Show the result as: {shape}", { shape: shapeTitle(result.shape).toLowerCase() })}
                hint={t("Pick how the answers come out, and watch the preview change. Every result downloads as Excel, CSV, JSON or a PDF report, and apps get it by API.")}>
                <ResultShape value={result} onChange={setResult} listColumns={listColumns} answers={[...answerColumns, ...combineNames]} all={allColumns}
                  recommendFrom={<RecommendFrom r={result} set={setPlan} listColumns={listColumns} all={allColumns} list={hasL} onList={setHasL} canConnect={canConnect} self={id} forPlan={result.shape === "plan"} />} />
              </StepBody>
            )}

            {plan && at === 4 && (
              <StepBody n={5} title={t("Who does the work")} hint={t("The people the plan is for, and which rows each of them can take.")}>
                <PlanPeople r={result} set={setPlan} all={allColumns} list={peopleL} onList={setPeopleL} canConnect={canConnect} self={id} />
              </StepBody>
            )}
            {plan && at === 5 && (
              <StepBody n={6} title={t("Which days")} hint={t("The days to plan, and the days people are away.")}>
                <PlanDays r={result} set={setPlan} all={allColumns} list={offL} onList={setOffL} canConnect={canConnect} self={id} />
              </StepBody>
            )}
            {plan && at === 6 && (
              <StepBody n={7} title={t("Order and routes")} hint={t("What is planned first, how much fits in a day, and the drive between stops.")}>
                <PlanOrder r={result} set={setPlan} all={allColumns} people={peopleL} />
              </StepBody>
            )}

            {at === last && <ScheduleCard value={schedule} onChange={setSchedule} solutions={built.solutions.filter((x) => x.id !== id).map((x) => ({ value: x.id, label: x.name }))} />}
            {at >= 3 && resultNeeds && <Alert variant="light" color="orange" icon={<IconAlertCircle />}>{resultNeeds}</Alert>}
            {shown && !(at >= 3 && shown.text === resultNeeds) && (
              <Alert variant="light" color="orange" icon={<IconAlertCircle />} title={at < last ? t("Not ready for the next step yet") : t("Not ready to save yet")}>
                <Stack gap="xs" align="flex-start">
                  <Text size="sm">{shown.text}</Text>
                  {shown.at !== at && <Button size="xs" variant="light" color="orange" onClick={() => go(shown.at)}>{t("Go to step {n}", { n: shown.at + 1 })}</Button>}
                </Stack>
              </Alert>
            )}
            <Group justify="space-between" pt="xs" className="border-t border-[var(--mantine-color-default-border)]">
              <Button variant="default" leftSection={<IconArrowLeft size={16} />} disabled={at === 0} onClick={() => go(at - 1)}>{t("Back")}</Button>
              <Group gap="xs">
                <Text size="sm" c="dimmed">{t("Step {n} of {m}", { n: at + 1, m: stepsShown.length })}</Text>
                {at < last
                  ? <Button rightSection={<IconArrowRight size={16} />} onClick={() => needs ? ask() : go(at + 1)}>{t("Next")}</Button>
                  : <Button loading={saving} onClick={() => ready ? save() : ask()}>{t("Save and run")}</Button>}
              </Group>
            </Group>
          </Stack>
        </Card>

        {at > 0 && <Stack gap="md" className="lg:sticky lg:top-4">
          {at === 1 && (
            <Card withBorder padding="lg" radius="lg">
              <Text fw={650}>{t("How it fits together")}</Text>
              <Text size="sm" c="dimmed" mb="sm">{fit ? t("We checked each model against your list.") : t("Bring a list to check your models against it.")}</Text>
              <Stack gap="xs">
                {questions.filter((q) => q.by).map((q) => {
                  const f = fits.get(q.by);
                  const missingCols = (f?.missing ?? []).filter((m) => !q.matches[m]);
                  const ok = f?.fits && missingCols.length === 0;
                  return (
                    <Group key={q.key} justify="space-between" wrap="nowrap" gap="xs">
                      <Text size="sm" className="min-w-0" truncate>{q.label || f?.modelName}</Text>
                      {f && (ok
                        ? <Group gap={4} wrap="nowrap"><IconCircleCheck size={16} color="var(--mantine-color-teal-6)" /><Text size="xs" c="dimmed">{t("{n} of {m} columns", { n: f.reads.length, m: f.reads.length })}</Text></Group>
                        : <Text size="xs" c={f.fits ? "orange" : "red"}>{f.fits ? t("{n} missing", { n: missingCols.length }) : t("Doesn't fit")}</Text>)}
                    </Group>
                  );
                })}
                {questions.length === 0 && <Text size="sm" c="dimmed">{t("Add a question to see how it fits.")}</Text>}
              </Stack>
            </Card>
          )}
          <Card withBorder padding="lg" radius="lg">
            <Group justify="space-between" wrap="nowrap" mb="sm">
              <Group gap="xs" wrap="nowrap">
                <ThemeIcon variant="light" size={30} radius="md"><ShapeIcon size={18} /></ThemeIcon>
                <div>
                  <Text fw={650}>{t("Preview")}</Text>
                  <Text size="xs" c="dimmed">{t("{shape}, on the first 20 rows", { shape: shapeTitle(result.shape) })}</Text>
                </div>
              </Group>
              {trySol.isPending && <Loader size="xs" />}
            </Group>
            {!previewKey ? (
              <Text size="sm" c="dimmed">{!hasRows ? t("Bring a list, ask a question, and the result shows here as you build it.") : missing || t("Ask a question to see the result here.")}</Text>
            ) : trySol.error ? (
              <Alert color="red" variant="light" icon={<IconAlertCircle />}>{message(trySol.error)}</Alert>
            ) : tried ? (
              <Tried tried={tried} result={steps().result} steps={steps() as unknown as SolutionSteps} />
            ) : (
              <Text size="sm" c="dimmed">{t("Trying it on 20 rows…")}</Text>
            )}
          </Card>
        </Stack>}
      </div>
    </Page>
  );
}


// StepTrack is the row of steps across the top: one equal column each,
// the number in a circle and the name under it, joined by a line. It never
// wraps, however many steps there are.
// needs says what each step still misses, or "": an earlier step that
// misses something turns orange and says what on hover.
function StepTrack({ steps, at, needs, canJump, onPick }: { steps: string[]; at: number; needs: string[]; canJump: boolean; onPick: (i: number) => void }) {
  return (
    <ol className="grid list-none p-0 m-0" style={{ gridTemplateColumns: `repeat(${steps.length}, minmax(0, 1fr))` }} aria-label={t("Steps")}>
      {steps.map((name, i) => {
        const current = i === at, past = i < at, warn = past && !!needs[i];
        // A later step opens only once every step before it is done.
        const reach = i <= at || (canJump && needs.slice(0, i).every((n) => !n));
        return (
          <li key={name} className="relative flex flex-col items-center">
            {i > 0 && <span aria-hidden className={`absolute top-4 right-1/2 h-0.5 w-full -translate-y-1/2 ${i <= at ? "bg-[var(--mantine-color-teal-6)]" : "bg-[var(--mantine-color-default-border)]"}`} />}
            <Tooltip label={needs[i]} disabled={!warn} multiline w={260} withArrow>
            <UnstyledButton onClick={() => reach && onPick(i)} disabled={!reach} aria-current={current ? "step" : undefined} aria-description={warn ? needs[i] : undefined}
              className="relative z-[1] flex flex-col items-center gap-1.5 px-1 disabled:cursor-default">
              <span className={`flex h-8 w-8 items-center justify-center rounded-full text-sm font-bold transition-colors ${
                current ? "border-2 border-[var(--mantine-color-teal-6)] bg-[var(--mantine-color-body)] text-[var(--mantine-color-teal-7)]"
                : warn ? "bg-[var(--mantine-color-orange-6)] text-white"
                : past ? "bg-[var(--mantine-color-teal-6)] text-white"
                : "bg-[var(--mantine-color-default-hover)] text-[var(--mantine-color-dimmed)]"}`}>
                {past && !warn ? <IconCheck size={16} /> : i + 1}
              </span>
              <Text size="xs" fw={current ? 700 : 500} c={current ? undefined : "dimmed"} ta="center" lh={1.25} className="max-w-full">{name}</Text>
            </UnstyledButton>
            </Tooltip>
          </li>
        );
      })}
    </ol>
  );
}

type Schedule = { every: string; at: string; weekday: number; after: string; timeZone: string };

// ScheduleCard says when a solution runs again on its own: on the clock,
// after another solution, or only when asked.
function ScheduleCard({ value: sc, onChange, solutions }: { value: Schedule; onChange: (s: Schedule) => void; solutions: { value: string; label: string }[] }) {
  const set = (p: Partial<Schedule>) => onChange({ ...sc, ...p });
  return (
    <Card withBorder radius="md" padding="md" className="bg-[var(--mantine-color-default-hover)]">
      <Stack gap="sm">
        <div>
          <Group gap="xs"><Text fw={650}>{t("Keep it up to date")}</Text><Badge variant="light" color="gray" size="sm">{t("Optional")}</Badge></Group>
          <Text size="sm" c="dimmed">{t("Run it again on its own, so its result is fresh when people open it. A list from a database is read again on every run.")}</Text>
          <Text size="sm" c="dimmed">{t("Leave it on When I ask to run it only when you press run.")}</Text>
        </div>
        <Choices label={t("Keep it up to date")} value={sc.every} onChange={(every) => set({ every })} min={130} data={[
          { value: "", label: t("When I ask") }, { value: "hour", label: t("Every hour") }, { value: "day", label: t("Every day") }, { value: "week", label: t("Every week") },
        ]} />
        <div className="grid items-start gap-3 sm:grid-cols-2">
          {sc.every === "week" && (
            <Select {...below} label={t("On")} description={t("The day of the week it runs.")} allowDeselect={false} data={weekdays.map((d, i) => ({ value: String(i), label: d }))}
              value={String(sc.weekday)} onChange={(v) => set({ weekday: Number(v ?? 1) })} />
          )}
          {(sc.every === "day" || sc.every === "week") && (
            <TextInput {...below} type="time" label={t("At")} description={t("In your time zone: {zone}.", { zone: sc.timeZone })} value={sc.at} onChange={(e) => set({ at: e.currentTarget.value })} />
          )}
          {sc.every === "hour" && (
            <NumberInput {...below} label={t("Minutes past the hour")} description={t("Such as 0 for on the hour.")} min={0} max={59} value={Number(sc.at.split(":")[1] ?? 0)}
              onChange={(v) => set({ at: `00:${String(typeof v === "number" ? v : 0).padStart(2, "0")}` })} />
          )}
          <Select {...below} label={t("Also run after")} description={t("Optional: each time this other solution finishes, this one runs with its fresh result.")} placeholder={t("No other solution")} clearable searchable
            data={solutions} value={sc.after || null} onChange={(v) => set({ after: v ?? "" })} nothingFoundMessage={t("No other solutions yet.")} />
        </div>
      </Stack>
    </Card>
  );
}

// StepBody is one step's screen: its number, what it does and its fields.
function StepBody({ n, title, hint, children }: { n: number; title: string; hint: string; children?: ReactNode }) {
  return (
    <Stack gap="md">
      <Group align="flex-start" wrap="nowrap" gap="md">
        <ThemeIcon size={34} radius="xl" variant="light" className="shrink-0"><Text fw={700}>{n}</Text></ThemeIcon>
        <div className="min-w-0">
          <Text fw={650} fz="lg">{title}</Text>
          <Text size="sm" c="dimmed">{hint}</Text>
        </div>
      </Group>
      {children}
    </Stack>
  );
}

const answerWords = (a: string) => a === "label" ? t("Picks a label") : a === "chance" ? t("A chance, yes or no") : a === "number" ? t("A number") : a === "ranked" ? t("A ranked list") : a === "several" ? t("Several numbers") : a === "details" ? t("Details from text")
  : a === "solution" ? t("Another solution's answers") : a === "forecast" ? t("Expected order, chance and amount") : "";

const split = (by: string) => { const i = by.indexOf(":"); return [by.slice(0, i), by.slice(i + 1)] as const; };
// kindIcon marks what answers a question: a model, or a solution.
const kindIcon = (c?: Candidate) => !c ? <IconCube size={16} /> : c.group === t("Models") ? <IconCube size={16} /> : <IconSparkles size={16} />;

function QuestionCard({ q, index, fits, candidates, listColumns, hasFit, columns, showProblems, onChange, onRemove }: {
  q: Question; index: number; fits: Map<string, ModelFit>; candidates: Candidate[]; listColumns: string[]; hasFit: boolean;
  columns: Column[]; showProblems: boolean;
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
        <OnlyWhen conds={q.only ?? []} match={q.onlyMatch ?? "all"} columns={columns} showProblems={showProblems} onChange={(only, onlyMatch) => onChange({ ...q, only, onlyMatch })} />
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

// The name of the list whose rows are added under the main list's.
const moreListName = "More rows";

// listKey says when a list changed, without its file's bytes.
const listKey = (l: ExtraList) => JSON.stringify({ ...l, file: l.file ? `${l.file.name}:${l.file.csv.length}` : "" });

// resultOf is a saved result's settings, ready to change.
function resultOf(r?: SolutionResult): Result {
  const out = emptyResult();
  if (!r) return out;
  return {
    ...out, shape: r.shape || "table", key: r.key, main: r.main, keep: [...r.keep], by: r.by, ascending: r.ascending, top: r.top, groupBy: r.groupBy,
    sums: r.sums.map((x) => ({ name: x.name, how: x.how, column: x.column })), rules: r.rules.map((x) => ({ label: x.label, column: x.column, op: x.op, value: x.value })),
    people: r.people.map((p) => ({ name: p.name, match: p.match, limit: p.limit, lat: p.lat, lon: p.lon, start: p.start, end: p.end })), matchColumn: r.matchColumn, start: r.start,
    days: r.days || out.days, weekdays: r.weekdays.length ? [...r.weekdays] : out.weekdays, perDay: r.perDay || out.perDay,
    item: r.item, date: r.date, every: r.every || out.every, ahead: r.ahead || out.ahead, value: r.value, count: r.count || out.count, using: [...r.using],
    peopleFromRows: r.peopleFromRows, peopleList: r.peopleList, peopleName: r.peopleName, peopleMatch: r.peopleMatch, peopleLat: r.peopleLat, peopleLon: r.peopleLon, peopleStart: r.peopleStart, peopleEnd: r.peopleEnd, peopleLimit: r.peopleLimit,
    daysOffList: r.daysOffList, daysOffPerson: r.daysOffPerson, daysOffDate: r.daysOffDate, daysOffEnd: r.daysOffEnd, ignoreCompanyDaysOff: r.ignoreCompanyDaysOff,
    must: r.must, route: r.route, lat: r.lat, lon: r.lon, minutes: r.minutes || out.minutes, minutesColumn: r.minutesColumn, opens: r.opens, closes: r.closes, speedKmh: r.speedKmh, roadFactor: r.roadFactor,
    capColumn: r.capColumn, capValue: r.capValue, capPerDay: r.capPerDay,
    fromList: r.fromList, fromKey: r.fromKey, fromAmount: r.fromAmount, same: r.same, nearKm: r.nearKm, keepOwned: r.keepOwned, minShare: r.minShare,
    say: r.say.map((l) => ({ what: l.what, op: l.op, value: l.value, text: l.text })), reorderItem: r.reorderItem, reorderBy: r.reorderBy, reorderTop: r.reorderTop,
  };
}

// Tried shows a try: the result as it will look, and every answer for
// each row tried.
function Tried({ tried, result, steps }: { tried: TrySolutionResponse; result: Result; steps: SolutionSteps }) {
  const [tab, setTab] = useState<string | null>("result");
  return (
    <Tabs value={tab} onChange={setTab}>
      <Tabs.List mb="md">
        <Tabs.Tab value="result">{t("The result")}</Tabs.Tab>
        <Tabs.Tab value="rows">{tried.rows.length === 1 ? t("1 row answered") : t("{n} rows answered", { n: tried.rows.length })}</Tabs.Tab>
      </Tabs.List>
      <Tabs.Panel value="result">
        <SolutionResultView result={result as unknown as SolutionResult} steps={steps} data={{ columns: tried.resultColumns, rows: tried.result.map((r) => r.values), notes: tried.notes }} />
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
  const values = tried.rows.map((r) => r.values);
  const chances = chanceColumns(tried.columns, values);
  return (
    <Table.ScrollContainer minWidth={360} maxHeight={480}>
      <Table fz="xs" striped stickyHeader>
        <Table.Thead><Table.Tr>{show.map((i) => <Table.Th key={i} className="whitespace-nowrap">{tried.columns[i]}</Table.Th>)}</Table.Tr></Table.Thead>
        <Table.Tbody>
          {tried.rows.map((r, j) => (
            <Table.Tr key={j}>{show.map((i) => {
              const v = shown(tried.columns[i], r.values[i], chances.has(i));
              return <Table.Td key={i} className={i >= own ? "font-semibold" : undefined}>{v === r.values[i] ? <Long text={v ?? ""} lines={1} /> : v}</Table.Td>;
            })}</Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}
