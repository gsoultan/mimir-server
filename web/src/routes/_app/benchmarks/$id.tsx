import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Box, Button, Group, Loader, Modal, Stack, Table, Text } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPlus } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { BenchmarkService, type BenchmarkScore } from "../../../api/gen/mimir/v1/benchmark_pb";
import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { allBenchmarkQueries, getBenchmark } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { Acts, Facts, Note, Pane, Says, Wide } from "../../../components/kit";
import { RunReport } from "../../../components/RunReport";
import { behind, headlineText, howItDid, medal, metricHint, metricTitle, sameRows } from "../../../lib/benchmark";
import { ago } from "../../../lib/format";
import { whyFailed } from "../../../lib/training";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/benchmarks/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getBenchmark(params.id)),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/benchmarks">{t("Back to benchmarks")}</Link>
    </Alert>
  ),
  component: Leaderboard,
});

const waiting = (s: BenchmarkScore) => s.status === JobStatus.QUEUED || s.status === JobStatus.RUNNING;

const sawRows = t("It saw some of these rows while learning, so it likely does worse on new ones. Teach it again for a fair score. The same examples will do.");

function Leaderboard() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery({
    ...getBenchmark(id),
    refetchInterval: (q) => (q.state.data?.scores.some(waiting) ? 1500 : false),
  });
  const b = data.benchmark!;
  const [adding, setAdding] = useState(false);
  const [open, setOpen] = useState<string>();
  const [deleting, setDeleting] = useState(false);
  const refresh = () => queryClient.invalidateQueries({ queryKey: allBenchmarkQueries });
  const score = useMutation(BenchmarkService.method.scoreModels, {
    onSuccess: async () => { await refresh(); setAdding(false); },
  });
  const remove = useMutation(BenchmarkService.method.deleteBenchmark, {
    onSuccess: async () => { await navigate({ to: "/benchmarks" }); await refresh(); notifications.show({ message: t("Benchmark deleted.") }); },
  });
  const shown = data.scores.find((s) => s.modelId === open);
  type Row = (typeof data.scores)[number];
  const result = (s: Row) => waiting(s) ? <Group gap={6}><Loader size={14} /><Text size="sm" c="dimmed">{s.status === JobStatus.QUEUED ? t("Waiting") : t("Scoring")}</Text></Group>
    : s.status === JobStatus.FAILED ? <Text size="sm" c="red">{whyFailed(s.error)}</Text>
      : <Group gap="xs" wrap="wrap"><Text fw={600}>{headlineText(b, s.headline)}</Text>
        {s.report && <Button size="compact-xs" variant="subtle" onClick={() => setOpen(s.modelId)}>{t("How it did")}</Button>}</Group>;
  const report = shown && howItDid(shown);

  return (
    <Page
      title={b.name}
      crumbs={[{ label: t("Your models"), to: "/models" }, { label: t("Who is best?"), to: "/benchmarks" }, { label: b.name }]}
      intro={<>{b.rows.toLocaleString()}{" "}{t("rows kept aside from")}{" "}{b.datasetName || t("deleted examples")}{t(", answering")}{" "}{b.target}{" "}{t("· made by")}{" "}{b.createdBy} {ago(b.createTime)}</>}
      actions={
        <Group gap="xs">
          <Button variant="subtle" color="red" loading={remove.isPending} onClick={() => setDeleting(true)}>{t("Delete this test")}</Button>
        </Group>
      }
    >
      {(score.error ?? remove.error) && <Alert color="red" icon={<IconAlertCircle />}>{message(score.error ?? remove.error)}</Alert>}
      {b.description && <Says>{b.description}</Says>}
      {data.scores.some((s) => s.rank === 1) && (
        <Note tone="good" title={t("{modelName}, the best so far", { modelName: data.scores.find((s) => s.rank === 1)!.modelName })}>{headlineText(b, data.scores.find((s) => s.rank === 1)!.headline)}</Note>
      )}
      <Pane title={t("Leaderboard")} intro={<>{metricHint(b)}{" "}{sameRows(data.scores)}</>}
        end={<Acts>{data.candidates.length > 0 && <Button leftSection={<IconPlus size={18} />} onClick={() => setAdding(true)}>{t("Test one more model")}</Button>}<ButtonLink variant="default" to="/training">{t("Go to training")}</ButtonLink></Acts>}>
        <Facts min={150} items={[[data.scores.length === 1 ? t("model scored") : t("models scored"), String(data.scores.length)], [t("rows in the test"), b.rows.toLocaleString()]]} />
        {data.scores.length === 0 ? (
          <Text size="sm">{t("No model has taken this test yet. Score one, or teach a new model from")}{" "}{b.datasetName || t("these examples")}{" "}{t("and it is scored on its own.")}</Text>
        ) : (
          <Wide label={t("Leaderboard")}>
            <Table highlightOnHover>
              <Table.Thead>
                <Table.Tr>
                  <Table.Th w={60}>{t("Place")}</Table.Th>
                  <Table.Th>{t("Model")}</Table.Th>
                  <Table.Th visibleFrom="md">{metricTitle(b)}</Table.Th>
                  <Table.Th visibleFrom="md">{t("Behind the best")}</Table.Th>
                  <Table.Th visibleFrom="md">{t("Scored")}</Table.Th>
                </Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {data.scores.map((s) => (
                  <Table.Tr key={s.modelId}>
                    <Table.Td>{s.rank > 0 ? <>{medal(s.rank)} {s.rank}</> : "—"}</Table.Td>
                    <Table.Td>
                      <Group gap="xs" wrap="wrap" className="min-w-0">
                        <AnchorLink fw={600} className="break-words min-w-0" to="/models/$id" params={{ id: s.modelId }} c="inherit">{s.modelName}</AnchorLink>
                        {s.stale && <Badge color="yellow" variant="light" h="auto" maw="100%" styles={{ label: { whiteSpace: "normal" } }} title={t("It has learned more since this score")}>{t("Learned since")}</Badge>}
                        {s.learned && <Badge color="yellow" variant="light" h="auto" maw="100%" styles={{ label: { whiteSpace: "normal" } }} title={sawRows}>{t("Saw some of these rows")}</Badge>}
                      </Group>
                      <Text size="xs" c="dimmed" className="break-words">{s.architecture}</Text>
                      {/* On a phone the score sits under the name instead of in its own column. */}
                      <Box hiddenFrom="md" mt={6}>{result(s)}</Box>
                    </Table.Td>
                    <Table.Td visibleFrom="md">{result(s)}</Table.Td>
                    <Table.Td visibleFrom="md"><Text size="sm" c="dimmed">{behind(b, data.scores, s) || "—"}</Text></Table.Td>
                    <Table.Td visibleFrom="md"><Text size="sm" c="dimmed">{s.scoredTime ? ago(s.scoredTime) : "—"}</Text></Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Wide>
        )}
      </Pane>
      <Modal opened={adding} onClose={() => setAdding(false)} title={t("Score a model")} radius="lg" centered>
        <Stack gap="sm">
          <Text size="sm" c="dimmed">{t("These models answer the same kind of question and read the columns this test has.")}</Text>
          {data.candidates.map((c) => (
            <Group key={c.modelId} justify="space-between" wrap="wrap">
              <div className="min-w-0">
                <Text fw={600} className="break-words">{c.modelName}</Text>
                <Text size="xs" c="dimmed">{c.architecture}</Text>
                {c.learned && <Text size="xs" c="dimmed">{t("It saw some of these rows while learning, so it won't get a place. Teach it again first for a fair score. The same examples will do.")}</Text>}
              </div>
              <Button size="compact-sm" className="shrink-0" loading={score.isPending} onClick={() => score.mutate({ benchmarkId: id, modelIds: [c.modelId] })}>{t("Score it")}</Button>
            </Group>
          ))}
        </Stack>
      </Modal>
      <Modal opened={shown !== undefined} onClose={() => setOpen(undefined)} title={shown ? t("How {modelName} did", { modelName: shown.modelName }) : ""} radius="lg" size="lg" centered>
        {shown?.learned && <Alert color="yellow" icon={<IconAlertCircle />} mb="md">{sawRows}</Alert>}
        {report && <RunReport report={report} />}
      </Modal>
      <Note tone="tip">{t("Teaching a new model from")}{" "}{b.datasetName || t("these examples")}{" "}{t("scores it here on its own.")}</Note>
      <Modal opened={deleting} onClose={() => setDeleting(false)} title={t("Delete {name}? Its scores go too; the models stay.", { name: b.name })} centered>
        <Acts>
          <Button variant="default" onClick={() => setDeleting(false)}>{t("Keep it")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => remove.mutate({ id })}>{t("Delete")}</Button>
        </Acts>
      </Modal>
    </Page>
  );
}
