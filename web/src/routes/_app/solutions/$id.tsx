import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Popover, Progress, Stack, Text, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconApi, IconPencil, IconPin, IconPinFilled, IconPlayerPlay, IconPlayerStop, IconSearch, IconTrash } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { SolutionService, type SolutionResult, type SolutionSchedule } from "../../../api/gen/mimir/v1/solution_pb";
import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listSolutionRuns, listSolutions, whoAmI } from "../../../api/queries";
import { Acts, Facts, More, Note, Page, Pane, Says, Side } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { ToneTag } from "../../../components/UseParts";
import { shapeTitle, SolutionResultView } from "../../../components/SolutionResult";
import { DownloadMenu, resultsURL, RunOnList, SolutionRuns } from "../../../components/SolutionRuns";
import { TrySolutionAPI } from "../../../components/TrySolutionAPI";
import { ago } from "../../../lib/format";
import { builtSteps } from "../../../lib/builtSteps";
import { weekdays } from "../../../lib/visits";
import { builtStatus, builtWaiting, usePins } from "../../../lib/solutions";
import { t } from "../../../i18n";
export const Route = createFileRoute("/_app/solutions/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getSolution(params.id)),
  errorComponent: ({ error }) => (
    <Page title={t("Solutions")}>
      <Note tone="look">{message(error)} <Link to="/solutions">{t("Back to solutions")}</Link></Note>
    </Page>
  ),
  component: SolutionPage,
});

function SolutionPage() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canChange = me.permissions.includes("models.write");
  const { data } = useSuspenseQuery({ ...getSolution(id), refetchInterval: (q) => (q.state.data?.solution && builtWaiting(q.state.data.solution) ? 1500 : false) });
  const s = data.solution!;
  const [tryAPI, setTryAPI] = useState(false);
  const [allRows, setAllRows] = useState(false);
  const pins = usePins();
  const refresh = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: getSolution(id).queryKey }),
    queryClient.invalidateQueries({ queryKey: listSolutionRuns(id).queryKey }),
    queryClient.invalidateQueries({ queryKey: listSolutions.queryKey }),
  ]);
  const run = useMutation(SolutionService.method.runSolution, { onSuccess: refresh });
  const cancel = useMutation(SolutionService.method.cancelSolution, { onSuccess: refresh });
  const remove = useMutation(SolutionService.method.deleteSolution, {
    onSuccess: async () => {
      await navigate({ to: "/solutions" });
      queryClient.removeQueries({ queryKey: getSolution(id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: s.name }) });
    },
  });
  const error = run.error ?? cancel.error ?? remove.error;
  const latest = s.latest;
  const result = s.result;
  const busy = builtWaiting(s);
  const running = latest?.status === JobStatus.RUNNING;
  const st = builtStatus(s);
  const pinned = pins.pinned("own", s.id);
  const qs = s.steps?.questions ?? [];
  const shape = s.steps?.result?.shape || "table";
  const shaped = shape !== "table" || (s.steps?.result?.keep ?? []).length > 0;
  // The newest run failed or stopped after an older one finished: the
  // result shown is the older one's.
  // Long lists show 25 rows at first; plans, summaries and
  // recommendations show all they have, since they read as a whole.
  const cut = ["table", "ranked", "alerts", "assign", "timeline", "groups"].includes(shape);
  const older = !!result && !!latest && latest.id !== result.id && !busy;
  const others = useQuery(listSolutions);

  const when = scheduleWords(s.steps?.schedule, (id) => others.data?.solutions.find((x) => x.id === id)?.name);
  const steps = builtSteps(s);
  return (
    <Page
      title={s.name}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: s.name }]}
      badge={<ToneTag tone={st.tone}>{st.text}</ToneTag>}
      intro={<>
        {s.about ? t("Each row is {about}", { about: s.about }) : t("Your own list")}
        {" · "}{s.source === "query" ? t("rows read fresh from {name} each run", { name: s.sourceDetail }) : s.source === "dataset" ? t("rows from {name}", { name: s.sourceDetail }) : t("rows from an uploaded file")}
        {" · "}{qs.length === 1 ? t("1 question") : t("{n} questions", { n: qs.length })}
      </>}
      actions={canChange && <ButtonLink variant="default" to="/solutions/build" search={{ id }} leftSection={<IconPencil size={18} />} disabled={running}>{t("Change it")}</ButtonLink>}
    >
      {error && <Note tone="look">{message(error)}</Note>}
      {latest?.error && !busy && <Note tone="look" title={t("The last run stopped")}>{latest.error}{older && " " + t("The result below is from the run before.")}</Note>}
      <Pane title={shapeTitle(shape)}
          intro={data.sample.length > 0 && result && (BigInt(data.sample.length) < result.results
            ? t("The first {n} of {total} rows. Download them all, or look one up by its id.", { n: data.sample.length, total: result.results.toLocaleString() })
            : t("Made {when} from {source}.", { when: ago(result.endTime), source: result.source === "upload" ? t("a list sent to it") : t("its saved list") }))}
          actions={result && result.keys > 0n && <IdLookup solutionId={s.id} keyName={s.steps?.result?.key ?? ""} result={s.steps?.result} />}
          end={<Acts>
            {result && result.resultBytes > 0n && <DownloadMenu url={resultsURL(s.id)} shaped={shaped} variant="light" />}
            {canChange && <RunOnList solutionId={s.id} onStarted={() => void refresh()} />}
          </Acts>}>
          {!result || (data.sample.length === 0 && result.results === 0n && shape === "table")
            ? <Says>{busy ? t("Answering your rows. Results show here when it's done.") : t("No results yet. Run it to answer your rows.")}</Says>
            : <>
              <SolutionResultView result={s.steps?.result} data={{ columns: result.columns, rows: (allRows || !cut ? data.sample : data.sample.slice(0, 25)).map((r) => r.values), notes: result.notes }} steps={s.steps} />
              {cut && data.sample.length > 25 && <More onClick={() => setAllRows((v) => !v)}>{allRows ? t("Show fewer") : t("Show {n} rows", { n: data.sample.length })}</More>}
            </>}
      </Pane>
      <Pane title={t("Runs by itself")} intro={when || t("Only when someone asks for it.")}
          end={<Acts>
            {canChange && (busy
              ? <Button variant="default" leftSection={<IconPlayerStop size={18} />} loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop")}</Button>
              : <Button leftSection={<IconPlayerPlay size={18} />} loading={run.isPending} onClick={() => run.mutate({ id })}>{t("Do it again now")}</Button>)}
            <Button variant="default" aria-pressed={pinned} loading={pins.busy} leftSection={pinned ? <IconPinFilled size={18} /> : <IconPin size={18} />} onClick={() => pins.toggle("own", s.id)}>
              {pinned ? t("Take out of the menu") : t("Put in the menu")}
            </Button>
          </Acts>}>
          {busy && latest && (
            <div className="k-box">
              <b className="k-name">{latest.status === JobStatus.QUEUED ? t("Waiting to run") : t("Answering your rows")}</b>
              {latest.rows > 0n && <span className="k-says tabular-nums">{t("{done} of {rows}", { done: latest.done.toLocaleString(), rows: latest.rows.toLocaleString() })}</span>}
              <Progress value={latest.rows > 0n ? (Number(latest.done) / Number(latest.rows)) * 100 : 0} animated aria-label={t("How far it is")} />
            </div>
          )}
          {result && (
            <Facts min={130} items={[
              [t("rows answered"), t("{n1} of {n2}", { n1: Number(result.done).toLocaleString(), n2: Number(result.rows).toLocaleString() })],
              [t("rows that need a look"), Number(result.failed).toLocaleString()],
              [result.results === 1n ? t("row in the result") : t("rows in the result"), Number(result.results).toLocaleString()],
              result.keys > 0n && [t("ids to look up"), Number(result.keys).toLocaleString()],
              result.endTime && [t("Last time"), ago(result.endTime)],
            ]} />
          )}
          {result && result.failed > 0n && <Note tone="look">{t("The problem column says why")}</Note>}
        </Pane>
      <Pane title={t("Every time it ran")}>
        <SolutionRuns solutionId={s.id} shaped={shaped} latest={latest} />
      </Pane>
      <Side min={320}>
        <Pane grow={1.6} title={t("How it works")} end={canChange && <Acts>
          <ButtonLink variant="default" to="/solutions/build" search={{ id }} disabled={running}>{t("Change how it works")}</ButtonLink>
          <Button variant="light" color="red" leftSection={<IconTrash size={16} />} disabled={running}
            onClick={() => window.confirm(t("Delete {name} and its results?", { name: s.name })) && remove.mutate({ id })} loading={remove.isPending}>{t("Delete")}</Button>
        </Acts>}>
          {steps.length > 0 && (
            <ol className="m-0 flex flex-col gap-2 pl-5">
              {steps.map((x) => <li key={x.title}><b>{x.title}.</b> <span className="k-says inline">{x.body}</span></li>)}
            </ol>
          )}
          <Facts min={220} items={[[t("Made by"), s.createdBy.includes("@") ? <>{s.createdBy.split("@")[0]}<wbr />@{s.createdBy.split("@").slice(1).join("@")}</> : s.createdBy], [t("Made"), ago(s.createTime)]]} />
        </Pane>
        <Pane title={t("Use it in your app")} intro={t("Ask it about one row or a whole list, or read its newest result, from your own app.")}>
          <Acts>
            <Button variant="default" leftSection={<IconApi size={18} />} onClick={() => setTryAPI(true)}>{t("Try it here")}</Button>
            <ButtonLink variant="default" to="/apps" search={{ tab: "keys" }}>{t("Make a key")}</ButtonLink>
          </Acts>
        </Pane>
      </Side>
      <TrySolutionAPI solution={s} sample={data.sample[0]?.values} opened={tryAPI} onClose={() => setTryAPI(false)} />
    </Page>
  );
}

// IdLookup finds one id's rows in the newest result, as apps do with the
// per-id API.
function IdLookup({ solutionId, keyName, result }: { solutionId: string; keyName: string; result?: SolutionResult }) {
  const [key, setKey] = useState("");
  const [open, setOpen] = useState(false);
  const look = useMutation(SolutionService.method.lookupSolution);
  const res = look.data;
  const found = res?.found[0];
  return (
    <Popover opened={open} onChange={setOpen} position="bottom-end" width={420} withinPortal shadow="md">
      <Popover.Target>
        <Button variant="light" leftSection={<IconSearch size={16} />} onClick={() => setOpen((o) => !o)}>{t("Look up an id")}</Button>
      </Popover.Target>
      <Popover.Dropdown>
        <form onSubmit={(e) => { e.preventDefault(); if (key.trim()) look.mutate({ id: solutionId, keys: [key.trim()] }); }}>
          <Group gap="xs" align="flex-end" wrap="nowrap">
            <TextInput label={t("{column} to find", { column: keyName || t("Id") })} value={key} onChange={(e) => setKey(e.currentTarget.value)} className="flex-1" data-autofocus />
            <Button type="submit" loading={look.isPending} disabled={!key.trim()}>{t("Find")}</Button>
          </Group>
        </form>
        {look.error && <Alert mt="sm" color="red" icon={<IconAlertCircle />}>{message(look.error)}</Alert>}
        {res && !found && <Text mt="sm" size="sm" c="dimmed">{t("{key} isn't in the newest result.", { key: res.missing[0] ?? key })}</Text>}
        {found && result?.shape === "recommend" && (
          // An id's recommendations look as they do in the result.
          <div className="mt-3 max-h-[360px] overflow-auto">
            <SolutionResultView result={result} compact data={{ columns: res!.columns, rows: found.rows.map((row) => res!.columns.map((c) => row.fields[c] ?? "")), notes: "" }} />
          </div>
        )}
        {found && result?.shape !== "recommend" && (
          <Stack gap="xs" mt="sm" mah={360} className="overflow-auto">
            {found.rows.map((row, i) => (
              <Card key={i} withBorder padding="xs" radius="md" className="shrink-0">
                {res!.columns.map((c) => (
                  <Group key={c} justify="space-between" gap="sm" wrap="nowrap">
                    <Text size="xs" c="dimmed" className="shrink-0">{c}</Text>
                    <Text size="sm" fw={c === res!.columns[0] ? 650 : 500} className="truncate text-right">{row.fields[c]}</Text>
                  </Group>
                ))}
              </Card>
            ))}
          </Stack>
        )}
      </Popover.Dropdown>
    </Popover>
  );
}

// scheduleWords says when a solution runs on its own, or "" when only
// when asked.
function scheduleWords(sc: SolutionSchedule | undefined, nameOf: (id: string) => string | undefined): string {
  if (!sc) return "";
  const clock = sc.every === "hour" ? t("runs every hour at {m} past", { m: sc.at.split(":")[1] ?? "00" })
    : sc.every === "day" ? t("runs every day at {time}", { time: sc.at || "06:00" })
    : sc.every === "week" ? t("runs every {day} at {time}", { day: weekdays[sc.weekday] ?? "", time: sc.at || "06:00" }) : "";
  const after = sc.after ? t("runs after {name}", { name: nameOf(sc.after) ?? t("another solution") }) : "";
  return [clock, after].filter(Boolean).join(" · ");
}
