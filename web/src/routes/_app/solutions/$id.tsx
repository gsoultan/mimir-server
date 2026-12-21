import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Button, Card, Group, Menu, Popover, Progress, SimpleGrid, Stack, Text, TextInput, Title, Tooltip } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconApi, IconDots, IconPencil, IconPin, IconPinFilled, IconPlayerPlay, IconPlayerStop, IconSearch, IconTrash } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { SolutionService, type SolutionResult, type SolutionSchedule } from "../../../api/gen/mimir/v1/solution_pb";
import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listSolutionRuns, listSolutions, whoAmI } from "../../../api/queries";
import { HowItWorks } from "../../../components/HowItWorks";
import { MenuLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { shapeTitle, SolutionResultView } from "../../../components/SolutionResult";
import { DownloadMenu, resultsURL, RunOnList, SolutionRuns } from "../../../components/SolutionRuns";
import { TrySolutionAPI } from "../../../components/TrySolutionAPI";
import { StatTile, StatusPill } from "../../../components/ui";
import { ago } from "../../../lib/format";
import { builtSteps } from "../../../lib/builtSteps";
import { weekdays } from "../../../lib/visits";
import { builtStatus, builtWaiting, usePins } from "../../../lib/solutions";
import { t } from "../../../i18n";
export const Route = createFileRoute("/_app/solutions/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getSolution(params.id)),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/solutions">{t("Back to solutions")}</Link>
    </Alert>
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

  return (
    <Page
      title={s.name}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: s.name }]}
      badge={<StatusPill tone={st.tone}>{st.text}</StatusPill>}
      intro={<>
        {s.about ? t("Each row is {about}", { about: s.about }) : t("Your own list")}
        {" · "}{s.source === "query" ? t("rows read fresh from {name} each run", { name: s.sourceDetail }) : s.source === "dataset" ? t("rows from {name}", { name: s.sourceDetail }) : t("rows from an uploaded file")}
        {" · "}{qs.length === 1 ? t("1 question") : t("{n} questions", { n: qs.length })}
        {scheduleWords(s.steps?.schedule, (id) => others.data?.solutions.find((x) => x.id === id)?.name) && <>{" · "}{scheduleWords(s.steps?.schedule, (id) => others.data?.solutions.find((x) => x.id === id)?.name)}</>}
        {" · "}{t("made by {who} {when}", { who: s.createdBy, when: ago(s.createTime) })}
      </>}
      actions={
        <Group gap="xs">
          <Tooltip label={pinned ? t("Unpin from the menu") : t("Pin to the menu")}>
            <ActionIcon size={36} variant={pinned ? "light" : "default"} aria-pressed={pinned} loading={pins.busy}
              aria-label={pinned ? t("Unpin {name} from the menu", { name: s.name }) : t("Pin {name} to the menu", { name: s.name })}
              onClick={() => pins.toggle("own", s.id)}>{pinned ? <IconPinFilled size={18} /> : <IconPin size={18} />}</ActionIcon>
          </Tooltip>
          <HowItWorks kind="own" custom={builtSteps(s)} />
          <Button variant="default" leftSection={<IconApi size={18} />} onClick={() => setTryAPI(true)}>{t("Try the API")}</Button>
          {result && result.resultBytes > 0n && <DownloadMenu url={resultsURL(s.id)} shaped={shaped} />}
          {canChange && (busy
            ? <Button variant="default" color="red" leftSection={<IconPlayerStop size={18} />} loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop")}</Button>
            : <Button variant="default" leftSection={<IconPlayerPlay size={18} />} loading={run.isPending} onClick={() => run.mutate({ id })}>{t("Run again")}</Button>)}
          {canChange && (
            <Menu position="bottom-end" withinPortal>
              <Menu.Target><ActionIcon size={36} variant="default" aria-label={t("More for {name}", { name: s.name })}><IconDots size={18} /></ActionIcon></Menu.Target>
              <Menu.Dropdown>
                <MenuLink to="/solutions/build" search={{ id }} leftSection={<IconPencil size={16} />} disabled={running}>{t("Change")}</MenuLink>
                <Menu.Item color="red" leftSection={<IconTrash size={16} />} disabled={running}
                  onClick={() => window.confirm(t("Delete {name} and its results?", { name: s.name })) && remove.mutate({ id })}>{t("Delete")}</Menu.Item>
              </Menu.Dropdown>
            </Menu>
          )}
        </Group>
      }
    >
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      {latest?.error && !busy && <Alert color="red" icon={<IconAlertCircle />} title={t("The last run stopped")}>{latest.error}{older && " " + t("The result below is from the run before.")}</Alert>}
      {busy && latest && (
        <Card withBorder padding="md">
          <Group justify="space-between" mb={6}>
            <Text size="sm" fw={600}>{latest.status === JobStatus.QUEUED ? t("Waiting to run") : t("Answering your rows")}</Text>
            {latest.rows > 0n && <Text size="sm" c="dimmed" className="tabular-nums">{t("{done} of {rows}", { done: latest.done.toLocaleString(), rows: latest.rows.toLocaleString() })}</Text>}
          </Group>
          <Progress value={latest.rows > 0n ? (Number(latest.done) / Number(latest.rows)) * 100 : 0} animated aria-label={t("How far it is")} />
        </Card>
      )}
      {result && (
        <SimpleGrid cols={{ base: 2, sm: 4 }} spacing={{ base: "xs", sm: "md" }}>
          <StatTile value={Number(result.done).toLocaleString()} label={t("rows answered")} hint={t("of {n}", { n: Number(result.rows).toLocaleString() })} />
          <StatTile value={Number(result.failed).toLocaleString()} label={t("rows that need a look")} hint={result.failed > 0n ? t("The problem column says why") : undefined} />
          <StatTile value={Number(result.results).toLocaleString()} label={result.results === 1n ? t("row in the result") : t("rows in the result")} hint={shapeTitle(shape)} />
          <StatTile value={result.keys > 0n ? Number(result.keys).toLocaleString() : "–"} label={t("ids to look up")} hint={result.endTime ? t("Last {endTime}", { endTime: ago(result.endTime) }) : undefined} />
        </SimpleGrid>
      )}
      <Card withBorder padding="lg" radius="lg">
        <Group justify="space-between" mb="md" gap="xs">
          <div>
            <Title order={3} fz="lg">{shapeTitle(shape)}</Title>
            {data.sample.length > 0 && result && (
              <Text size="sm" c="dimmed">
                {BigInt(data.sample.length) < result.results
                  ? t("The first {n} of {total} rows. Download them all, or look one up by its id.", { n: data.sample.length, total: result.results.toLocaleString() })
                  : t("Made {when} from {source}.", { when: ago(result.endTime), source: result.source === "upload" ? t("a list sent to it") : t("its saved list") })}
              </Text>
            )}
          </div>
          {result && result.keys > 0n && <IdLookup solutionId={s.id} keyName={s.steps?.result?.key ?? ""} result={s.steps?.result} />}
        </Group>
        {!result || (data.sample.length === 0 && result.results === 0n && shape === "table")
          ? <Text c="dimmed">{busy ? t("Answering your rows. Results show here when it's done.") : t("No results yet. Run it to answer your rows.")}</Text>
          : <>
            <SolutionResultView result={s.steps?.result} data={{ columns: result.columns, rows: (allRows || !cut ? data.sample : data.sample.slice(0, 25)).map((r) => r.values), notes: result.notes }} steps={s.steps} />
            {cut && data.sample.length > 25 && (
              <Group justify="center" mt="sm">
                <Button variant="subtle" onClick={() => setAllRows((v) => !v)}>{allRows ? t("Show fewer") : t("Show {n} rows", { n: data.sample.length })}</Button>
              </Group>
            )}
          </>}
      </Card>
      <div className="grid gap-4 lg:grid-cols-[minmax(0,1fr)_auto]">
        <SolutionRuns solutionId={s.id} shaped={shaped} latest={latest} />
        {canChange && <div className="lg:pt-10"><RunOnList solutionId={s.id} onStarted={() => void refresh()} /></div>}
      </div>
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
