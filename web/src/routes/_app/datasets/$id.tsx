import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Code, CopyButton, Group, List, Loader, Modal, Pagination, ScrollArea, SimpleGrid, Stack, Table, Text, ThemeIcon, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconCopy, IconRefresh, IconTrash } from "@tabler/icons-react";
import { keepPreviousData, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";

import { message } from "../../../api/client";
import { DatasetKind, DatasetService, type Dataset, type DatasetUse, type SourceQuery } from "../../../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, datasetRows, getDataset } from "../../../api/queries";
import { DataProfile, ProfileTabs } from "../../../components/DataProfile";
import { fromSource, kindText, madeByMimir, OriginBadge, rowsText, UseLink, useKinds } from "../../../components/Datasets";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { ago, bytes } from "../../../lib/format";
import { columnKinds, count } from "../../../lib/templates";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/datasets/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getDataset(params.id)),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/datasets">{t("Back to datasets")}</Link>
    </Alert>
  ),
  component: DatasetPage,
});

const perPage = 25;

function DatasetPage() {
  const { id } = Route.useParams();
  const { data } = useSuspenseQuery(getDataset(id));
  const d = data.dataset!;
  const queryClient = useQueryClient();
  const [deleting, setDeleting] = useState(false);
  const refresh = useMutation(DatasetService.method.refreshDataset, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ message: t("{name} now holds the latest {rows}.", { name: d.name, rows: rowsText(res.dataset ?? d) }) });
    },
  });
  const facts = [kindText[d.kind], rowsText(d), d.sizeBytes > 0n ? bytes(d.sizeBytes) : ""].filter(Boolean).join(" · ");

  return (
    <Page
      title={d.name}
      crumbs={[{ label: t("Datasets"), to: "/datasets" }, { label: d.name }]}
      badge={<OriginBadge d={d} />}
      intro={t("{facts} · saved {when}", { facts, when: ago(d.createTime) })}
      actions={fromSource(d) && (
        <Button variant="default" leftSection={<IconRefresh size={18} />} loading={refresh.isPending} onClick={() => refresh.mutate({ id: d.id })}>{t("Read again")}</Button>
      )}
    >
      {refresh.error && <Alert color="red" icon={<IconAlertCircle />}>{message(refresh.error)}</Alert>}
      <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <Source d={d} madeFrom={data.madeFromQueries} madeFromDriver={data.madeFromDriver} />
        <UsedBy d={d} uses={data.uses} />
      </div>
      <Inside d={d} />
      <Card withBorder radius="lg" padding="lg">
        <Group justify="space-between" wrap="wrap">
          <div className="min-w-0 flex-1 basis-[260px]">
            <Text fw={700}>{t("Delete this dataset")}</Text>
            <Text size="sm" c="dimmed">{deleteHint(data.uses)}</Text>
          </div>
          <Button color="red" variant="light" leftSection={<IconTrash size={16} />} disabled={data.uses.some((u) => u.busy)} onClick={() => setDeleting(true)}>{t("Delete…")}</Button>
        </Group>
      </Card>
      {deleting && <DeleteDataset d={d} uses={data.uses} onClose={() => setDeleting(false)} />}
    </Page>
  );
}

// Source says where the rows came from and, for a database or storage,
// that they are a copy as it was when last read.
function Source({ d, madeFrom, madeFromDriver }: { d: Dataset; madeFrom: SourceQuery[]; madeFromDriver: string }) {
  // Short facts sit side by side; queries get their own full-width blocks
  // below, so a long one never squeezes into a narrow column.
  const facts: [string, ReactNode][] = [];
  const queries: [string, string][] = [];
  if (d.origin === "query") {
    facts.push([t("Database"), d.driver]);
    queries.push([t("Query"), d.query]);
  } else if (madeFrom.length > 0) {
    // An order forecast or a model from a history made these rows from
    // what its queries gave.
    facts.push([t("Database"), madeFromDriver]);
    for (const q of madeFrom) queries.push([sourceQueryLabel(q), q.query]);
  } else if (d.origin === "storage" && d.storage) {
    facts.push([t("Bucket"), d.storage.bucket]);
    facts.push([t("Path"), d.storage.path || t("The whole bucket")]);
  }
  if (fromSource(d)) facts.push([t("Last read"), d.refreshTime ? ago(d.refreshTime) : ago(d.createTime)]);
  if (d.target) facts.push([t("Answer column"), d.target]);
  if (d.skipped > 0n) facts.push([t("Left out"), t("{rows} with no answer or a missing photo", { rows: count(d.skipped, "row") })]);
  const intro =
    d.origin === "query" ? t("These rows are a copy of what the query gave when it was last read. The database may have changed since: read it again to bring them up to date. Models that learned from them only change when they learn again.")
    : d.origin === "storage" ? t("These rows are a copy of the files as they were when last read. Read them again to pick up changes.")
    : d.origin === "made_up" ? t("These rows were made up to look like a real table, for when there were too few real ones.")
    : d.origin === "forecast" ? t("An order forecast saved these rows from its orders and visits when it learned. It saves new ones each time it learns again.")
    : d.origin === "model_copy" ? t("A model saved its own copy of these examples when it learned again, so the model or run that shared them was left as it was.")
    : d.origin === "built_in" ? t("A set that comes with mimir.")
    : t("Uploaded from a file. These rows stay as they are until someone adds more.");
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700}>{t("Where it comes from")}</Text>
      <Text size="sm" c="dimmed">{intro}</Text>
      {facts.length > 0 && (
        <SimpleGrid cols={{ base: 2, sm: Math.min(4, facts.length) }} spacing="md" verticalSpacing="sm" mt="md">
          {facts.map(([k, v], i) => (
            <div key={i} className="min-w-0">
              <Text size="xs" c="dimmed">{k}</Text>
              <Text size="sm" fw={500} className="break-words">{v}</Text>
            </div>
          ))}
        </SimpleGrid>
      )}
      {queries.length > 0 && (
        <Stack gap="md" mt="md">
          {queries.map(([label, q], i) => <QueryBlock key={i} label={label} query={q} />)}
        </Stack>
      )}
    </Card>
  );
}

// QueryBlock shows one query as written, with its own line breaks and a
// sideways scroll instead of wrapping. A long one starts folded.
function QueryBlock({ label, query }: { label: string; query: string }) {
  const text = query.trim();
  const lines = text.split("\n").length;
  const long = lines > 12;
  const [open, setOpen] = useState(false);
  return (
    <div className="min-w-0">
      <Group justify="space-between" gap="xs" mb={6} wrap="nowrap">
        <Text size="xs" c="dimmed">{label}</Text>
        <Group gap={4} wrap="nowrap">
          {long && (
            <Button size="compact-xs" variant="subtle" color="gray" onClick={() => setOpen(!open)}>
              {open ? t("Show less") : t("Show all {n} lines", { n: lines })}
            </Button>
          )}
          <CopyButton value={text}>
            {({ copied, copy }) => (
              <Button size="compact-xs" variant="subtle" color="gray" leftSection={copied ? <IconCheck size={14} /> : <IconCopy size={14} />} onClick={copy}>
                {copied ? t("Copied") : t("Copy")}
              </Button>
            )}
          </CopyButton>
        </Group>
      </Group>
      <Code block fz="xs" className="whitespace-pre" style={{ maxHeight: long && !open ? 260 : undefined, overflow: "auto", lineHeight: 1.6, border: "1px solid var(--mimir-line)" }}>{text}</Code>
    </div>
  );
}

// sourceQueryLabel names one of the queries a forecast's rows came from.
function sourceQueryLabel(q: SourceQuery) {
  switch (q.what) {
    case "orders": return t("Orders query");
    case "visits": return t("Visits query");
    case "promos": return t("Promos query");
    case "days_off": return t("Days off query");
    case "details": return t("Details query");
    default: return q.name ? t("Query for {name}", { name: q.name }) : t("History query");
  }
}

function UsedBy({ d, uses }: { d: Dataset; uses: DatasetUse[] }) {
  const forecastBusy = uses.some((u) => u.busy && u.kind === "visit_forecast");
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700}>{t("Used by")}</Text>
      <Text size="sm" c="dimmed" mb={uses.length ? "sm" : 0}>{uses.length === 0
        ? (madeByMimir(d) ? t("Nothing uses it any more, so it can go.") : t("Nothing uses it yet. Pick it when you teach a model, build a solution or score a list."))
        : t("These read it now, or learned from it.")}</Text>
      <Stack gap="sm">
        {uses.map((u) => {
          const k = useKinds[u.kind] ?? useKinds.model!;
          return (
            <Group key={u.kind + u.id} wrap="nowrap" align="flex-start">
              <ThemeIcon variant="light" size={34} radius="md"><k.icon size={18} /></ThemeIcon>
              <div className="min-w-0">
                <Group gap={6}><UseLink u={u} /><Badge size="xs" variant="default">{k.label}</Badge>{u.busy && <Badge size="xs" color="violet" variant="light">{u.kind === "training_run" && !forecastBusy ? t("Running") : t("In use")}</Badge>}</Group>
              </div>
            </Group>
          );
        })}
      </Stack>
    </Card>
  );
}

// Inside shows what the dataset holds: its columns and a page of rows, the
// start of its text, or its answers for photos and sounds.
function Inside({ d }: { d: Dataset }) {
  const [page, setPage] = useState(1);
  const [view, setView] = useState("rows");
  const table = d.kind === DatasetKind.TABLE || d.kind === DatasetKind.PHOTO_TABLE;
  const readable = table || d.kind === DatasetKind.TEXT;
  const rows = useQuery({ ...datasetRows(d.id, (page - 1) * perPage, perPage), enabled: readable, placeholderData: keepPreviousData });
  const total = Number(rows.data?.total ?? 0);
  const pages = Math.max(1, Math.ceil(total / perPage));
  const kinds = new Map(d.columns.map((c) => [c.name, c.kind]));

  return (
    <section>
      <Group justify="space-between" align="flex-end" wrap="wrap" gap="xs">
        <Title order={2}>{t("What's inside")}</Title>
        {table && <ProfileTabs value={view} onChange={setView} />}
      </Group>
      <Text size="sm" c="dimmed" mb="sm">
        {table && view === "profile" ? t("A profile of every row: what's in each column, what's odd, and how the rows move over time.")
          : table ? t("Its columns and rows, as saved. The answer column is the one models learn to answer.")
          : d.kind === DatasetKind.TEXT ? t("The start of the writing a language model learns from.")
          : t("Photos and sounds aren't shown here. These are the answers they are sorted into.")}
      </Text>
      {table && view === "profile" ? <DataProfile datasetId={d.id} /> : !readable ? (
        <Card withBorder radius="lg" padding="lg">
          {d.labels.length === 0 ? <Text size="sm" c="dimmed">{t("No answers are listed for it.")}</Text>
            : <Group gap={6}>{d.labels.map((l) => <Badge key={l} variant="light" color="gray">{l}</Badge>)}</Group>}
        </Card>
      ) : rows.error ? (
        <Alert color="red" icon={<IconAlertCircle />}>{message(rows.error)}</Alert>
      ) : !rows.data ? (
        <Card withBorder radius="lg" padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the rows…")}</Text></Group></Card>
      ) : d.kind === DatasetKind.TEXT ? (
        <Card withBorder radius="lg" padding="lg">
          <ScrollArea.Autosize mah={420}><Text size="sm" className="whitespace-pre-wrap break-words" ff="monospace">{rows.data.text}</Text></ScrollArea.Autosize>
          {rows.data.textCut && <Text size="xs" c="dimmed" mt="sm">{t("Only the start is shown.")}</Text>}
        </Card>
      ) : (
        <Card withBorder radius="lg" padding={0}>
          <Table.ScrollContainer minWidth={Math.min(1200, Math.max(320, rows.data.columns.length * 130))}>
            <Table striped highlightOnHover verticalSpacing={6} fz="sm" style={{ opacity: rows.isPlaceholderData ? 0.6 : 1 }}>
              <Table.Thead>
                <Table.Tr>
                  <Table.Th w={56} c="dimmed">#</Table.Th>
                  {rows.data.columns.map((c, i) => (
                    <Table.Th key={i} className="whitespace-nowrap">
                      {c}
                      {c === d.target ? <Badge ml={6} size="xs" color="teal" variant="light">{t("Answer")}</Badge>
                        : kinds.get(c) && columnKinds[kinds.get(c)!] && <Badge ml={6} size="xs" color={columnKinds[kinds.get(c)!]!.color} variant="light">{columnKinds[kinds.get(c)!]!.label}</Badge>}
                    </Table.Th>
                  ))}
                </Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {rows.data.rows.map((r, i) => (
                  <Table.Tr key={i}>
                    <Table.Td c="dimmed">{((page - 1) * perPage + i + 1).toLocaleString()}</Table.Td>
                    {rows.data.columns.map((_, j) => <Table.Td key={j} className="max-w-[260px] truncate" title={r.values[j]}>{r.values[j] ?? ""}</Table.Td>)}
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Table.ScrollContainer>
          <Group justify="space-between" px="md" py="sm" wrap="wrap" style={{ borderTop: "1px solid var(--mimir-line)" }}>
            <Text size="sm" c="dimmed">{total === 0 ? t("It has no rows.") : t("Rows {from} to {to} of {total}", { from: ((page - 1) * perPage + 1).toLocaleString(), to: Math.min(page * perPage, total).toLocaleString(), total: total.toLocaleString() })}</Text>
            {pages > 1 && <Pagination size="sm" total={pages} value={page} onChange={setPage} siblings={1} boundaries={1} />}
          </Group>
        </Card>
      )}
    </section>
  );
}

function deleteHint(uses: DatasetUse[]) {
  const forecast = uses.find((u) => u.busy && u.kind === "visit_forecast");
  if (forecast) return t("{name} needs it for its latest teaching, so it stays until that forecast learns again.", { name: forecast.name });
  if (uses.some((u) => u.busy)) return t("A training run is learning from it right now. You can delete it once that run is done.");
  const runs = uses.filter((u) => u.kind === "training_run").length;
  if (uses.length === 0) return t("Nothing uses it, so it can go.");
  if (runs > 0) return t("You'll see what changes before anything is deleted. Its training runs go with it; the models they made stay.");
  return t("You'll see what changes before anything is deleted.");
}

// DeleteDataset says, in plain words, what deleting changes, then deletes.
function DeleteDataset({ d, uses, onClose }: { d: Dataset; uses: DatasetUse[]; onClose: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const of = (kind: string) => uses.filter((u) => u.kind === kind);
  const runs = of("training_run");
  const names = (us: DatasetUse[]) => us.map((u) => u.name).join(", ");
  const remove = useMutation(DatasetService.method.deleteDataset, {
    onSuccess: async () => {
      await navigate({ to: "/datasets" });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ message: t("{name} is deleted.", { name: d.name }) });
    },
  });
  const effects = [
    runs.length > 0 && (runs.length === 1
      ? t("Its training run, {names}, is deleted too, with its progress and notes.", { names: names(runs) })
      : t("Its {n} training runs are deleted too, with their progress and notes.", { n: runs.length })),
    of("model").length > 0 && t("The models that learned from it keep working and answering: {names}. They just can't learn from these rows again.", { names: names(of("model")) }),
    ...of("solution").map((u) => t("The solution {name} stops working until you pick other rows for it under Change.", { name: u.name })),
    ...of("visit_plan").map((u) => t("The visit plan {name} stops working until you give it other customers.", { name: u.name })),
    ...of("scoring").map((u) => t("The scored list {name} keeps its results, but can't be scored again.", { name: u.name })),
    ...of("visit_forecast").map((u) => t("The order forecast {name} keeps working. It saves new tables the next time it learns.", { name: u.name })),
    ...of("benchmark").map((u) => t("The benchmark {name} keeps its own copy of the test rows.", { name: u.name })),
    fromSource(d) && t("The database or storage it was read from isn't touched."),
  ].filter((x): x is string => Boolean(x));

  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Delete {name}?", { name: d.name })}</Text>} radius="lg" centered>
      <Stack gap="md">
        {remove.error && <Alert color="red" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Text size="sm">{t("Its {rows} are deleted from this server for good.", { rows: rowsText(d) })}</Text>
        {effects.length > 0 && (
          <div>
            <Text size="sm" fw={600} mb={4}>{t("What else changes")}</Text>
            <List size="sm" spacing={4}>{effects.map((e) => <List.Item key={e}>{e}</List.Item>)}</List>
          </div>
        )}
        {runs.length > 0 && (
          <Group gap="xs" wrap="wrap">
            <Text size="xs" c="dimmed">{t("Want to keep a run's history? Look at it under Training first.")}</Text>
            <ButtonLink to="/training" size="compact-xs" variant="subtle">{t("Go to training")}</ButtonLink>
          </Group>
        )}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => remove.mutate({ id: d.id, deleteRuns: runs.length > 0 })}>
            {runs.length === 0 ? t("Delete") : runs.length === 1 ? t("Delete it and its run") : t("Delete it and its {n} runs", { n: runs.length })}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}

