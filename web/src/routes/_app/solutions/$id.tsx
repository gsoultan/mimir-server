import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Button, Card, Group, Progress, SimpleGrid, Stack, Table, Text, Title, Tooltip } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconApi, IconDownload, IconPencil, IconPin, IconPinFilled, IconPlayerPlay, IconPlayerStop, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { SolutionService } from "../../../api/gen/mimir/v1/solution_pb";
import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { getSolution, listSolutions, whoAmI } from "../../../api/queries";
import { HowItWorks } from "../../../components/HowItWorks";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { TrySolutionAPI } from "../../../components/TrySolutionAPI";
import { StatTile, StatusPill } from "../../../components/ui";
import { ago } from "../../../lib/format";
import { builtSteps, isAdded } from "../../../lib/builtSteps";
import { builtStatus, builtWaiting, usePins } from "../../../lib/solutions";
import { t } from "../../../i18n";

const solutionResultsURL = (id: string) => `/api/solutions/${id}/results`;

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
  const pins = usePins();
  const refresh = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: getSolution(id).queryKey }),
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
  const busy = builtWaiting(s);
  const st = builtStatus(s);
  const pinned = pins.pinned("own", s.id);
  const qs = s.steps?.questions ?? [];

  // The table shows the list's first two columns, then every answer.
  const own = s.columns.map((c, i) => ({ c, i })).filter((x) => !isAdded(s.steps, x.c));
  const added = s.columns.map((c, i) => ({ c, i })).filter((x) => isAdded(s.steps, x.c));
  const show = [...own.slice(0, 2), ...added];

  return (
    <Page
      title={s.name}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: s.name }]}
      badge={<StatusPill tone={st.tone}>{st.text}</StatusPill>}
      intro={<>
        {s.about ? t("Each row is {about}", { about: s.about }) : t("Your own list")}
        {" · "}{s.source === "dataset" ? t("rows from {name}", { name: s.sourceDetail }) : t("rows from an uploaded file")}
        {" · "}{qs.length === 1 ? t("1 question") : t("{n} questions", { n: qs.length })}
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
          {s.resultBytes > 0n && <Button component="a" href={solutionResultsURL(s.id)} download leftSection={<IconDownload size={18} />}>{t("Download results")}</Button>}
          {canChange && (busy
            ? <Button variant="default" color="red" leftSection={<IconPlayerStop size={18} />} loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop")}</Button>
            : <Button variant="default" leftSection={<IconPlayerPlay size={18} />} loading={run.isPending} onClick={() => run.mutate({ id })}>{t("Run again")}</Button>)}
          {canChange && <ButtonLink variant="default" to="/solutions/build" search={{ id }} leftSection={<IconPencil size={18} />} disabled={s.status === JobStatus.RUNNING}>{t("Change")}</ButtonLink>}
          {canChange && <Button variant="subtle" color="red" leftSection={<IconTrash size={16} />} disabled={s.status === JobStatus.RUNNING} loading={remove.isPending}
            onClick={() => window.confirm(t("Delete {name} and its results?", { name: s.name })) && remove.mutate({ id })}>{t("Delete")}</Button>}
        </Group>
      }
    >
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      {s.error && <Alert color="red" icon={<IconAlertCircle />} title={t("The last run stopped")}>{s.error}</Alert>}
      {s.status === JobStatus.RUNNING && s.rows > 0n && <Progress value={(Number(s.done) / Number(s.rows)) * 100} animated aria-label={t("How far it is")} />}
      {s.rows > 0n && (
        <SimpleGrid cols={3} spacing={{ base: "xs", sm: "md" }}>
          <StatTile value={Number(s.done).toLocaleString()} label={t("rows answered")} hint={t("of {n}", { n: Number(s.rows).toLocaleString() })} />
          <StatTile value={Number(s.failed).toLocaleString()} label={t("rows that need a look")} hint={s.failed > 0n ? t("The problem column says why") : undefined} />
          <StatTile value={String(s.runs)} label={s.runs === 1 ? t("run") : t("runs")} hint={s.endTime ? t("Last {endTime}", { endTime: ago(s.endTime) }) : undefined} />
        </SimpleGrid>
      )}
      <Card withBorder padding="lg" radius="lg">
        <Group justify="space-between" mb="sm">
          <Title order={3} fz="lg">{t("Results")}</Title>
          {data.sample.length > 0 && <Text size="sm" c="dimmed">{t("The first {n} rows. Download the results for all of them.", { n: data.sample.length })}</Text>}
        </Group>
        {data.sample.length === 0
          ? <Text c="dimmed">{busy ? t("Answering your rows. Results show here when it's done.") : t("No results yet. Run it to answer your rows.")}</Text>
          : (
            <Table.ScrollContainer minWidth={560}>
              <Table fz="sm" striped highlightOnHover>
                <Table.Thead><Table.Tr>{show.map(({ c, i }) => <Table.Th key={i} className="whitespace-nowrap">{c}</Table.Th>)}</Table.Tr></Table.Thead>
                <Table.Tbody>
                  {data.sample.map((r, j) => (
                    <Table.Tr key={j}>
                      {show.map(({ c, i }) => <Table.Td key={i} className={isAdded(s.steps, c) ? (c === "problem" ? "text-[var(--mantine-color-red-7)]" : "font-semibold") : undefined}>{r.values[i]}</Table.Td>)}
                    </Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </Table.ScrollContainer>
          )}
      </Card>
      <Stack gap={0}>
        <TrySolutionAPI solution={s} sample={data.sample[0]?.values} opened={tryAPI} onClose={() => setTryAPI(false)} />
      </Stack>
    </Page>
  );
}
