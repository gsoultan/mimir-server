import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Button, Group, Loader, Select, Stack, Switch, Text, TextInput, ThemeIcon, Tooltip } from "@mantine/core";
import { IconAlertCircle, IconArrowLeft, IconArrowRight, IconCube, IconDatabase, IconListDetails, IconMessageQuestion, IconPlus, IconPuzzle, IconRowInsertBottom, IconSparkles, IconTable, IconTrash, IconUpload } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { SolutionService, type CheckSolutionResponse, type ModelFit, type SolutionResult, type TrySolutionResponse } from "../../../api/gen/mimir/v1/solution_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listConnections, listDatasets, listModels, listSolutions, listVisitForecasts, whoAmI } from "../../../api/queries";
import { Choices } from "../../../components/Choices";
import { ConnectionPicker } from "../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../components/CsvDrop";
import { Page } from "../../../components/Page";
import { QueryEditor } from "../../../components/QueryBuilder";
import { ListPart, listOf, listReady, listRows, listSays, newList, useListColumns, useListTitle, type ExtraList } from "../../../components/ListSource";
import { daysOffHeader, daysOffListName, ownerColumns, ownerNameColumns, peopleListName } from "../../../components/PlanSteps";
import { hasListName } from "../../../components/RecommendFrom";
import { below, emptyResult, guess, resultMissing, type Result } from "../../../components/ResultShape";
import { t } from "../../../i18n";
import { CombineSteps, sendable, stepColumns, stepsReady } from "../../../components/solution/CombineSteps";
import { joinColumns, joinLists, joinReady, Joins, joinsFor, joinsOf } from "../../../components/solution/Joins";
import { columnsOf, condProblem, renameColumn, stepName, condsFor, condsOf, fromTry, stepsFor, uniqueColumns, stepsOf, type Column, type Cond, type Join, type Match, type Step } from "../../../components/solution/model";
import { OnlyWhen } from "../../../components/solution/OnlyWhen";
import { Preview } from "../../../components/solution/Preview";
import { ResultForm, type Schedule } from "../../../components/solution/ResultForm";
import { openSection, Section, ShowProblems, StepHead, StepTrack, Two } from "../../../components/solution/Section";
import { forecastModels, fromOrders } from "../../../lib/forecasts";

// The builder: the four steps of a solution, about anything. It makes a
// new one, or changes the one ?id names.
export const Route = createFileRoute("/_app/solutions/build")({
  validateSearch: z.object({ id: z.string().optional(), dataset: z.string().optional() }),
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
  const { id, dataset: given } = Route.useSearch();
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
  const [source, setSource] = useState<Source>(editing?.source === "dataset" || editing?.source === "query" ? editing.source : !editing && given ? "dataset" : "upload");
  const [file, setFile] = useState<CsvFile>();
  const [datasetId, setDatasetId] = useState(editing?.datasetId ?? given ?? "");
  // A query is read once Read the list is pressed: read is the connection
  // and query last read, so typing doesn't read the list on every key.
  const [connId, setConnId] = useState(editing?.connectionId ?? "");
  const [query, setQuery] = useState(editing?.query ?? "");
  const [read, setRead] = useState<{ connId: string; query: string } | undefined>(editing?.source === "query" ? { connId: editing.connectionId, query: editing.query } : undefined);
  const [editQuery, setEditQuery] = useState(false);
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
  // How many times Next or Save was pressed while something was missing.
  const [asked, setAsked] = useState(0);
  const showProblems = asked > 0;
  const [result, setResult] = useState<Result>(() => resultOf(editing?.steps?.result));
  // A try, and the result settings it was made with.
  const [shot, setShot] = useState<{ tried: TrySolutionResponse; result: Result; shaped: boolean }>();
  const tried = shot?.tried;
  const setPlan = (p: Partial<Result>) => setResult((r) => ({ ...r, ...p }));
  const [schedule, setSchedule] = useState<Schedule>(() => {
    const sc = editing?.steps?.schedule;
    return { every: sc?.every ?? "", at: sc?.at || "06:00", weekday: sc?.weekday ?? 1, day: sc?.day ?? 0, month: sc?.month ?? 0, after: sc?.after ?? "", timeZone: sc?.timeZone || Intl.DateTimeFormat().resolvedOptions().timeZone };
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
  const moreTitle = useListTitle(moreL);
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
  const joinsOk = joins.every((j) => joinReady(j) || (!j.bring.length && !listReady(j.src, [])));
  const moreOk = !adding || listReady(moreL, []);
  const resultListsOk = (!planOn || ((!result.peopleList || result.peopleFromRows || listReady(peopleL, [])) && (!result.daysOffList || listReady(offL, daysOffHeader)))) && (!fromSimilar || listReady(hasL, []));
  const listsReady = joinsOk && moreOk && resultListsOk;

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
    setFit(undefined); setShot(undefined);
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
    return { name, kind, values: [], from: "answer", expected: kind === "number" && q.by.startsWith("forecast:") };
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

  const changeQuestion = (q: Question, next: Question) => {
    setQuestions((qs) => qs.map((x) => x.key === q.key ? next : x));
    // A renamed question renames its answers everywhere they're used:
    // later questions, steps and the result. Typing goes through names in
    // between: an empty one, or one another column has, waits for the next.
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
  };

  // plain leaves the result as every row: how a try goes while the
  // result still misses something, so the answers show all the same.
  const steps = (plain = false) => ({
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
      ...(plain ? [] : [
        ...(planOn && result.peopleList && !result.peopleFromRows ? [{ name: peopleListName, rows: listRows(peopleL, []) }] : []),
        ...(planOn && result.daysOffList ? [{ name: daysOffListName, rows: listRows(offL, daysOffHeader) }] : []),
        ...(fromSimilar ? [{ name: hasListName, rows: listRows(hasL, []) }] : []),
      ]),
    ],
    result: plain ? emptyResult() : {
      ...result, sums: result.sums.filter((x) => x.how === "count" || x.column), rules: result.rules.filter((r) => r.column),
      people: planOn && (result.peopleList || result.peopleFromRows) ? [] : result.people.filter((p) => p.name.trim()).map((p) => ({ ...p, name: p.name.trim(), off: [] })),
      // Only a plan reads these; the other results leave them empty.
      ...(planOn && result.peopleFromRows ? { peopleList: "" } : {}),
      ...(planOn ? {} : { peopleFromRows: false, peopleList: "", daysOffList: "", ignoreCompanyDaysOff: false, must: "", route: false, capPerDay: 0, capColumn: "", capValue: "" }),
      ...(planOn && !result.route ? { ...(fromSimilar && result.nearKm ? {} : { lat: "", lon: "" }), minutesColumn: "", opens: "", closes: "" } : {}),
      // Only a recommendation from similar ones reads these.
      ...(fromSimilar ? (result.shape === "plan" ? {} : { by: "", ...(result.nearKm ? {} : { lat: "", lon: "" }) }) : { fromList: "", fromKey: "", fromAmount: "", same: "", nearKm: "", keepOwned: false, minShare: 0, say: [], reorderItem: "", reorderBy: "", reorderTop: 0 }),
      ...(!planOn && !fromSimilar ? { lat: "", lon: "" } : {}),
      // Names only go with an id and an item.
      keyName: result.key ? result.keyName : "", itemName: result.item && (fromSimilar || result.shape === "recommend") ? result.itemName : "",
    },
  });
  const trySol = useMutation(SolutionService.method.trySolution);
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
  const resultCols = [result.key, result.key ? result.keyName : "", !fromSimilar && result.shape === "recommend" ? result.itemName : "", result.main, result.by, result.groupBy, fromSimilar ? "" : result.item, result.date, result.must, result.lat, result.lon, result.capColumn,
    fromSimilar ? result.same : "", fromSimilar && result.nearKm && !Number.isFinite(Number(result.nearKm)) ? result.nearKm : "",
    ...result.keep, ...result.using, ...result.sums.map((x) => x.column), ...result.rules.map((x) => x.column)].filter((c) => c.trim());
  const gone = listColumns.length === 0 ? undefined : resultCols.find((c) => !allColumns.some((a) => a.toLowerCase() === c.trim().toLowerCase()));
  const resultNeeds = gone ? t("The result still uses {name}, which isn't a column anymore. Pick another one or take it out.", { name: `"${gone}"` }) : missing;
  const ready = hasRows && name.trim() !== "" && (questions.length > 0 || combines.length > 0 || fromSimilar) && questions.every((q) => q.label.trim() && q.by) && !missing && !gone && listsReady && stepsOk;
  // Tables mimir made for itself, such as the examples an order forecast
  // teaches its models with, aren't lists to answer about.
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE && (!d.madeFor || d.id === datasetId)).map((d) => ({ value: d.id, label: d.name }));

  // The steps, one screen each.
  const stepNames = [t("Your list"), t("Questions"), t("Put together"), t("Result")];
  const [active, setActive] = useState(editing ? 3 : 0);
  const last = stepNames.length - 1;
  const at = Math.min(active, last);
  // What each step still needs, or "". Next and "Save and run" never go
  // grey: pressed while something is missing, they say what and where.
  const noRows = source === "upload" ? t("Upload a file with your rows to go on.")
    : source === "dataset" ? t("Pick a table with your rows to go on.")
    : connId && query.trim() ? t("Press Read the list to go on.")
    : t("Pick a connection and write the query to go on.");
  const needsAt = (i: number): string => {
    switch (i) {
      case 0:
        if (!hasRows) return noRows;
        if (!about.trim()) return t("Fill in Each row is to go on.");
        if (!name.trim()) return t("Give the solution a name to go on.");
        if (!joinsOk) return t("A list you add columns from isn't finished. Pick its rows and the columns to bring, or remove it.");
        if (!moreOk) return t("Pick the list to add more rows from, or turn that off.");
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
        if (planOn && result.peopleList && !result.peopleFromRows && !listReady(peopleL, [])) return t("Pick the list of people who do the work.");
        if (planOn && result.daysOffList && !listReady(offL, daysOffHeader)) return t("Pick the list of days off, or type them.");
        return resultNeeds;
    }
    return "";
  };
  const stepDone = stepNames.map((_, i) => !needsAt(i));
  const needs = needsAt(at);
  // The first step with something missing, for "Save and run".
  const firstOpen = stepDone.indexOf(false);
  const unready = ready ? undefined : firstOpen >= 0 ? { at: firstOpen, text: needsAt(firstOpen) } : { at, text: t("Something is still missing. Check each step for an orange mark.") };
  // The step whose Next or Save was pressed while something was missing.
  const [askedAt, setAskedAt] = useState(-1);
  const go = (i: number) => { setAskedAt(-1); setAsked(0); setActive(i); window.scrollTo({ top: 0 }); };
  const ask = () => { setAskedAt(at); setAsked((n) => n + 1); };
  const shownNeed = askedAt !== at ? undefined : at < last ? (needs ? { at, text: needs } : undefined) : unready;

  // The preview tries the steps on 20 rows a moment after each change.
  // While the result misses something it tries them as every row, so the
  // answers show from the first question on.
  const asks = questions.length > 0 || sendable(combines, baseColumns).length > 0;
  const whole = !resultNeeds && resultListsOk;
  const canTry = hasRows && joinsOk && moreOk && questions.every((q) => q.label.trim() && q.by) && (asks || (fromSimilar && whole));
  const previewKey = canTry
    ? JSON.stringify([rowsKey, steps(!whole), whole && listKey(peopleL), whole && listKey(offL), listKey(moreL), whole && listKey(hasL)], (_, v) => v instanceof Uint8Array ? v.length : typeof v === "bigint" ? String(v) : v)
    : "";
  useEffect(() => {
    if (!previewKey) { setShot(undefined); return; }
    const timer = setTimeout(() => {
      const made = { result, shaped: whole };
      trySol.mutate({ rows, solutionId: savedRows ? id : "", steps: steps(!whole) }, { onSuccess: (tried) => setShot({ tried, ...made }) });
    }, 700);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [previewKey]);

  // What the preview shows: the answered rows, or the list as it is.
  const sample = useMemo(() => fit ? { columns: fit.columns, rows: fit.sample.map((r) => r.values) } : undefined, [fit]);
  const answered = useMemo(() => tried && { columns: tried.columns, rows: tried.rows.map((r) => r.values) }, [tried]);
  const shaped = useMemo(() => shot?.shaped ? { columns: shot.tried.resultColumns, rows: shot.tried.result.map((r) => r.values) } : undefined, [shot]);
  const added = new Set(allInfo.filter((c) => c.from !== "list").map((c) => c.name));
  const lastStep = at === last;
  // Empty of a recommendation's names, the setting to open for them.
  const namesAt = shot?.shaped && shot.result.shape === "recommend" && shot.result.keyName ? "item-names" : "names";
  const others = built.solutions.filter((x) => x.id !== id).map((x) => ({ value: x.id, label: x.name }));
  const footNote = shownNeed && (
    <Alert variant="light" color="orange" icon={<IconAlertCircle />} m="md" mb={0} title={at < last ? t("Not ready for the next step yet") : t("Not ready to save yet")}>
      <Stack gap="xs" align="flex-start">
        <Text size="sm">{shownNeed.text}</Text>
        {shownNeed.at !== at && <Button size="xs" variant="light" color="orange" onClick={() => go(shownNeed.at)}>{t("Go to step {n}", { n: shownNeed.at + 1 })}</Button>}
      </Stack>
    </Alert>
  );
  const small = t("Step {n} of {m}", { n: at + 1, m: stepNames.length });
  return (
    <Page wide
      title={editing ? t("Change {name}", { name: editing.name }) : t("Put together a solution")}
      intro={editing ? undefined : t("Four small steps. You can try it at any time, and nothing runs until you save.")}
      crumbs={editing
        ? [{ label: t("Solutions"), to: "/solutions" }, { label: editing.name, to: `/solutions/${editing.id}` }, { label: t("Change") }]
        : [{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution"), to: "/solutions/new" }, { label: t("Build your own") }]}
    >
      {saveError && <Alert color="red" icon={<IconAlertCircle />}>{message(saveError)}</Alert>}
      <StepTrack steps={stepNames} at={at} needs={stepNames.map((_, i) => needsAt(i))} canJump={hasRows} onPick={go} />
      <ShowProblems.Provider value={asked}>
        <div className="halves">
          <div className="halves-in">
            <section className="half half-form" aria-label={stepNames[at]}>
              {at === 0 && <>
                <StepHead icon={IconListDetails} small={small} title={t("Your list")} hint={t("Bring the rows you want answers about, one row for each.")} />
                <Stack gap="md" className="sized px-[var(--k-pad)] pb-[var(--k-pad)]">
                  <Two>
                    <TextInput {...below} withAsterisk label={t("Each row is")} error={showProblems && !about.trim() ? t("Fill in Each row is to go on.") : undefined} placeholder={t("a machine, an invoice, a student…")} value={about} onChange={(e) => setAbout(e.currentTarget.value)} maxLength={80} />
                    <TextInput {...below} withAsterisk label={t("Solution name")} error={showProblems && !name.trim() ? t("Give the solution a name to go on.") : undefined} placeholder={t("Machine health")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
                  </Two>
                  <div>
                    <Text size="sm" fw={500} mb={4}>{t("Where the rows come from")}</Text>
                    <Choices label={t("Where the rows come from")} min={88} value={source} onChange={(v) => setSource(v as Source)} data={[
                      { value: "upload", label: t("Upload"), icon: IconUpload },
                      ...(canConnect || source === "query" ? [{ value: "query", label: t("Database"), icon: IconDatabase }] : []),
                      { value: "dataset", label: t("Table here"), icon: IconTable },
                    ]} />
                  </div>
                  {source === "upload" && (
                    <CsvDrop file={file} onFile={setFile} sheets hint={editing?.source === "upload" ? t("Keeps the file you uploaded before. Drop a new one to replace it.") : t("A .csv or .xlsx file with a header row.")} />
                  )}
                  {source === "dataset" && (
                    <Select {...below} aria-label={t("Pick a table")} placeholder={t("Pick a table")} data={tables} value={datasetId || null} onChange={(v) => setDatasetId(v ?? "")} searchable
                      description={t("One with the rows you want answers about, not the examples a model learned from.")}
                      nothingFoundMessage={t("No tables yet.")} />
                  )}
                  {source === "query" && (read && !editQuery && !check.error ? (
                    <div className="soft">
                      <Group gap="sm" wrap="nowrap">
                        <ThemeIcon size={36} radius="md" bg="var(--mimir-surface)" c="var(--mantine-color-text)" className="shrink-0"><IconDatabase size={18} /></ThemeIcon>
                        <div className="min-w-0 flex-1">
                          <Text size="sm" fw={650} className="break-words" lh={1.35}>{conns.data?.connections.find((c) => c.id === connId)?.name ?? t("A database")}</Text>
                          <Text size="xs" c="dimmed">{t("read again on every run")}</Text>
                        </div>
                        <Button variant="default" size="xs" className="shrink-0" onClick={() => setEditQuery(true)}>{t("Change")}</Button>
                      </Group>
                      <pre className="query">{query}</pre>
                    </div>
                  ) : (
                    <Stack gap="sm">
                      <ConnectionPicker only={["database", "webapi"]} value={connId} onChange={(cid) => { setEditQuery(true); changeQuery(cid, query); }} />
                      {connId && (connKind === "webapi" ? (
                        <TextInput label={t("Path")} description={t("Added to the connection's address. The answer can be JSON or CSV; mimir finds the list of rows in it.")} placeholder="/customers?active=true"
                          value={query} onChange={(e) => changeQuery(connId, e.currentTarget.value)} classNames={{ input: "font-mono" }} />
                      ) : (
                        <QueryEditor connectionId={connId} query={query} onQuery={(q) => changeQuery(connId, q)} stacked
                          description={t("One row for each thing you want answers about, with the columns your models read.")}
                          placeholder="SELECT customer_id, last_order_days, orders_last_year FROM customers WHERE active" />
                      ))}
                      <Group justify="space-between">
                        <Text size="xs" c="dimmed">{t("The list is read again on every run.")}</Text>
                        <Button disabled={!connId || !query.trim()} variant={read ? "default" : "filled"} loading={check.isPending}
                          onClick={() => { setRead({ connId, query: query.trim() }); setEditQuery(false); }}>{read ? t("Done") : t("Read the list")}</Button>
                      </Group>
                    </Stack>
                  ))}
                  {check.isPending && <Group gap="xs"><Loader size="xs" /><Text size="sm" c="dimmed">{t("Reading the list…")}</Text></Group>}
                  {check.error && <Alert color="red" icon={<IconAlertCircle />}>{message(check.error)}</Alert>}
                </Stack>
                <div className="border-t border-[var(--mimir-line)]">
                  <Joins joins={joins} onChange={setJoins} columns={listColumns} canConnect={canConnect} self={id}
                    taken={[moreListName, peopleListName, daysOffListName]} />
                  <Section icon={IconRowInsertBottom} title={t("More rows from another list")} tag={t("Optional")} need={!moreOk}
                    says={!adding ? t("Off") : moreOk ? listSays(moreTitle, moreInfo) || t("On") : t("Pick the list to add")}>
                    <Stack gap="md">
                      <Switch checked={adding} onChange={(e) => setAdding(e.currentTarget.checked)} label={t("Add more rows from another list")}
                        description={t("Such as new leads from another solution under your customers. Columns with the same name line up; the rest stay empty.")} />
                      {adding && <>
                        <ListPart info={moreInfo} value={moreL} onChange={setMoreL} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={id}
                          hint={t("A .csv or .xlsx file with a header row.")} />
                        <Two>
                          <TextInput {...below} label={t("Rows of your list are")} description={t("Optional: a word for them in a Kind column.")} placeholder={t("customer")} value={mainKind} onChange={(e) => setMainKind(e.currentTarget.value)} maxLength={60} />
                          <TextInput {...below} label={t("Added rows are")} description={t("Optional: rules and the daily cap can use it.")} placeholder={t("lead")} value={moreKind} onChange={(e) => setMoreKind(e.currentTarget.value)} maxLength={60} />
                        </Two>
                      </>}
                    </Stack>
                  </Section>
                </div>
              </>}

              {at === 1 && <>
                <StepHead icon={IconMessageQuestion} small={small} title={t("Questions")} hint={t("Ask about each row. A model or another solution gives the answer, and a later question can use an earlier one.")} />
                <div className="border-t border-[var(--mimir-line)]">
                  {questions.map((q, i) => (
                    <QuestionSection key={q.key} q={q} index={i} fits={fits} candidates={candidates} listColumns={[...listColumns, ...joined.map((c) => c.name), ...questions.slice(0, i).flatMap(namesOf)]} hasFit={!!fit}
                      columns={questionColumns(i)} showProblems={showProblems} only={onlyOk(q, i)}
                      onChange={(next) => changeQuestion(q, next)}
                      onRemove={() => setQuestions((qs) => qs.filter((x) => x.key !== q.key))} />
                  ))}
                  <div className="sec">
                    <button type="button" className="sec-head" onClick={() => setQuestions((qs) => [...qs, { key: nextKey++, label: "", by: "", matches: {} }])}>
                      <span className="sec-ic"><IconPlus size={18} /></span>
                      <Text size="sm" fw={650} c="var(--mantine-primary-color-light-color)" component="span">{questions.length ? t("Add another question") : t("Add a question")}</Text>
                    </button>
                  </div>
                  {questions.length === 0 && (
                    <Text size="sm" c="dimmed" px={20} pb={16}>{t("No model yet? Go on to step 4 and pick Recommendations: it can go by what similar ones have, with no question.")}</Text>
                  )}
                </div>
              </>}

              {at === 2 && <>
                <StepHead icon={IconPuzzle} small={small} title={t("Put together")} hint={t("Optional. Turn the answers into a number, a decision, or fewer rows.")} />
                <CombineSteps steps={combines} onChange={changeCombines} columns={baseColumns} tried={tried} showProblems={showProblems} />
              </>}

              {lastStep && (
                <ResultForm r={result} set={setPlan} info={allInfo} listColumns={listColumns} answers={[...answerColumns, ...combineNames]}
                  has={hasL} onHas={setHasL} people={peopleL} onPeople={setPeopleL} off={offL} onOff={setOffL} canConnect={canConnect} self={id}
                  schedule={schedule} onSchedule={setSchedule} solutions={others} />
              )}

              {footNote}
              <Group justify="space-between" wrap="nowrap" gap="xs" className={`px-[var(--k-pad)] py-4 [&_button]:max-sm:!px-3.5 [&_[data-position=left]]:max-[400px]:hidden ${footNote ? "" : "border-t border-[var(--mimir-line)]"}`}>
                <Button variant="default" leftSection={<IconArrowLeft size={16} />} disabled={at === 0} onClick={() => go(at - 1)}>{t("Back")}</Button>
                {at < last
                  ? <Button rightSection={<IconArrowRight size={16} />} onClick={() => needs ? ask() : go(at + 1)}>{t("Next")}</Button>
                  : <Button loading={saving} onClick={() => ready ? save() : ask()}>{t("Save and run")}</Button>}
              </Group>
            </section>

            <Preview hint={lastStep || at === 2 ? t("On the first 20 rows") : at === 1 && asks ? t("Answers for the first 20 rows") : t("The first 20 rows of your list")}
              result={shot?.result ?? result} shaped={lastStep ? shaped : undefined} answered={at === 0 ? sample : answered ?? sample} notes={shot?.tried.notes}
              chances={allInfo.filter((c) => c.kind === "chance").map((c) => c.name)} added={(c) => added.has(c)}
              pending={trySol.isPending || check.isPending} error={at > 0 && canTry && trySol.error ? message(trySol.error) : undefined}
              note={lastStep && fit ? (questions.length === 0 && combines.length === 0 && !fromSimilar ? t("These are your rows as they are. Ask a question in step 2 to get answers.") : needsAt(3)) || undefined : undefined}
              empty={t("Bring a list and its first rows show here.")}
              onNames={lastStep ? () => openSection(namesAt) : undefined} />
          </div>
        </div>
      </ShowProblems.Provider>
    </Page>
  );
}

const answerWords = (a: string) => a === "label" ? t("A label") : a === "chance" ? t("A chance") : a === "number" ? t("A number") : a === "ranked" ? t("A ranked list") : a === "several" ? t("Several numbers") : a === "details" ? t("Details from text")
  : a === "solution" ? t("Its answers") : a === "forecast" ? t("Chance and amount") : "";

const split = (by: string) => { const i = by.indexOf(":"); return [by.slice(0, i), by.slice(i + 1)] as const; };

// QuestionSection is one question: what is asked, what answers it, how
// the list's columns match what it reads, and which rows it is asked for.
function QuestionSection({ q, index, fits, candidates, listColumns, hasFit, columns, showProblems, only, onChange, onRemove }: {
  q: Question; index: number; fits: Map<string, ModelFit>; candidates: Candidate[]; listColumns: string[]; hasFit: boolean;
  // only is whether its "only when" is complete.
  columns: Column[]; showProblems: boolean; only: boolean;
  onChange: (q: Question) => void; onRemove: () => void;
}) {
  const f = fits.get(q.by);
  const candidate = candidates.find((c) => c.by === q.by);
  const isModel = !candidate || candidate.group === t("Models");
  const I = isModel ? IconCube : IconSparkles;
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
  const missing = f?.missing ?? [], matched = missing.filter((m) => q.matches[m]).length, left = missing.length - matched;
  const says = !q.by ? t("Pick what answers it") : [t("Answered by {name}", { name: candidate?.name ?? f?.modelName ?? "" }), left === 1 ? t("1 column to match") : left > 1 ? t("{n} columns to match", { n: left }) : ""].filter(Boolean).join(", ");
  return (
    <Section icon={I} title={q.label.trim() || t("Question {n}", { n: index + 1 })} says={says} tag={f?.answers ? answerWords(f.answers) : undefined}
      start={!q.by} need={!!q.by && !!f && !f.fits || (showProblems && (!q.by || !q.label.trim() || !only))}>
      <Stack gap="md">
        <Two>
          <TextInput label={t("Question")} placeholder={t("Will it fail in the next 7 days?")} value={q.label} maxLength={80} onChange={(e) => onChange({ ...q, label: e.currentTarget.value })} />
          <Select label={t("Answered by")} placeholder={t("A model or solution")} searchable value={q.by || null} onChange={pick} data={groups} nothingFoundMessage={t("Nothing matches.")} leftSection={<I size={16} />} />
        </Two>
        {f && !f.fits && <Text size="sm" c="red">{f.why}</Text>}
        {f && f.fits && (f.found.length > 0 || missing.length > 0) && (
          <div>
            <Group justify="space-between" gap="xs" mb={missing.length ? 6 : 0}>
              <Text size="sm" fw={500}>{t("Columns it reads")}</Text>
              <Text size="xs" c="dimmed">{[t("{n} found", { n: f.found.length }), matched ? t("{n} matched", { n: matched }) : "", left ? t("{n} left out", { n: left }) : ""].filter(Boolean).join(", ")}</Text>
            </Group>
            {missing.length > 0 && (
              <div className="soft">
                <Stack gap={10}>
                  {missing.map((m) => (
                    <div key={m} className="line-pair">
                      <Text size="sm" ff="monospace" className="break-words">{m}</Text>
                      <IconArrowRight size={16} color="var(--mimir-faint)" />
                      <Select size="sm" placeholder={t("Leave empty")} clearable searchable data={[...new Set(listColumns)]} value={q.matches[m] || null} className="min-w-0"
                        aria-label={t("Column for {name}", { name: m })} onChange={(v) => onChange({ ...q, matches: { ...q.matches, [m]: v ?? "" } })} />
                    </div>
                  ))}
                  <Text size="xs" c="dimmed">{t("Your list has no columns with these names. Match each to one of yours; left empty, the answers get less sure.")}</Text>
                </Stack>
              </div>
            )}
          </div>
        )}
        <OnlyWhen conds={q.only ?? []} match={q.onlyMatch ?? "all"} columns={columns} showProblems={showProblems} onChange={(only, onlyMatch) => onChange({ ...q, only, onlyMatch })} tools={
          <Tooltip label={t("Remove this question")}>
            <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this question")} onClick={onRemove}><IconTrash size={16} /></ActionIcon>
          </Tooltip>} />
      </Stack>
    </Section>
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
    ...out, shape: r.shape || "table", key: r.key, keyName: r.keyName, itemName: r.itemName, main: r.main, keep: [...r.keep], by: r.by, ascending: r.ascending, top: r.top, groupBy: r.groupBy,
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
