import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Card, Code, CopyButton, Group, List, Loader, Menu, Modal, Pagination, SimpleGrid, Stack, Table, Text, ThemeIcon } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconBox, IconCheck, IconChevronDown, IconCopy, IconHistory, IconLayoutGrid, IconListCheck, IconListSearch, IconPlus, IconRefresh, IconTrash } from "@tabler/icons-react";
import { keepPreviousData, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useRef, useState, type ReactNode } from "react";

import { message } from "../../../api/client";
import { DatasetKind, DatasetService, type Dataset, type DatasetUse, type SourceQuery } from "../../../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, datasetRows, getDataset } from "../../../api/queries";
import type { RowMatch } from "../../../api/gen/mimir/v1/training_pb";
import { DataProfile, ProfileTabs, type FixTools, type NewFix } from "../../../components/DataProfile";
import { fromSource, kindText, madeByMimir, OriginBadge, refreshable, rowsText, UseLink, useKinds } from "../../../components/Datasets";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { TextExamples } from "../../../components/TextExamples";
import { MediaFolders } from "../../../components/MediaFolders";
import { Page } from "../../../components/Page";
import { SampleNote, sampled } from "../../../components/SampleCard";
import { ago, bytes } from "../../../lib/format";
import { columnKinds, count } from "../../../lib/templates";
import { locale, t } from "../../../i18n";
import { Pills } from "../../../components/kit";
import { z } from "zod";

export const Route = createFileRoute("/_app/datasets/$id")({
  validateSearch: z.object({ tab: z.enum(["inside", "source", "versions", "uses"]).optional() }),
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
  // What reads its versions shows as reading the dataset itself.
  const uses = [...data.uses, ...data.versionUses.filter((u) => !data.uses.some((o) => o.kind === u.kind && o.id === u.id))];
  const facts = [kindText[d.kind], rowsText(d), d.sizeBytes > 0n ? bytes(d.sizeBytes) : ""].filter(Boolean).join(" · ");
  const table = d.kind === DatasetKind.TABLE && !d.versionOf;
  const text = d.kind === DatasetKind.TEXT && !d.versionOf;
  // Photos that are all in no folder teach nothing yet.
  const teach = d.versionOf || d.rows === 0n ? undefined : d.kind === DatasetKind.PHOTOS ? "photos" : d.kind === DatasetKind.SOUNDS ? "sounds" : undefined;

  const navigate = useNavigate();
  const tab = Route.useSearch().tab ?? "inside";
  const tabs = [
    { value: "inside" as const, label: t("What's inside") },
    { value: "source" as const, label: t("Where from") },
    ...(data.versions.length > 0 ? [{ value: "versions" as const, label: t("Versions") }] : []),
    { value: "uses" as const, label: uses.length > 0 ? t("Used by ({n})", { n: uses.length }) : t("Used by") },
  ];
  const shown = tabs.some((x) => x.value === tab) ? tab : "inside";

  return (
    <Page
      title={d.name}
      crumbs={[{ label: t("Datasets"), to: "/datasets" }, { label: d.name }]}
      badge={<OriginBadge d={d} />}
      intro={refreshable(d) ? t("{facts} · refreshed {when}", { facts, when: ago(d.refreshTime ?? d.createTime) }) : t("{facts} · saved {when}", { facts, when: ago(d.createTime) })}
      actions={(refreshable(d) || table || text || teach) && (
        <Group gap="xs" wrap="wrap">
          {refreshable(d) && (
            <Button variant="default" leftSection={<IconRefresh size={18} />} loading={refresh.isPending} onClick={() => refresh.mutate({ id: d.id })}>
              {refresh.isPending ? t("Refreshing…") : t("Refresh now")}
            </Button>
          )}
          {table && <UseIt d={d} />}
          {text && <ButtonLink to="/models/finetune" search={{ dataset: d.id }} leftSection={<IconBox size={18} />}>{t("Teach a language model with it")}</ButtonLink>}
          {teach && <ButtonLink to="/models/teach" search={{ data: teach, dataset: d.id }} leftSection={<IconBox size={18} />}>{t("Teach a new model with it")}</ButtonLink>}
        </Group>
      )}
    >
      {refresh.error && <Alert color="red" icon={<IconAlertCircle />}>{message(refresh.error)}</Alert>}
      {d.versionOf && (
        <Alert color="gray" icon={<IconHistory />}>
          {t("These are the rows a training run learned from, kept as they were so you can always see what it learned. They aren't refreshed.")}{" "}
          <AnchorLink to="/datasets/$id" params={{ id: d.versionOf }} fw={650}>{t("Go to the newest rows")}</AnchorLink>
        </Alert>
      )}
      <Pills label={t("Parts of this page")} value={shown} onChange={(v) => navigate({ to: "/datasets/$id", params: { id }, search: { tab: v }, replace: true })} data={tabs} />
      {shown === "inside" && <Inside d={d} />}
      {shown === "source" && <Source d={d} madeFrom={data.madeFromQueries} madeFromDriver={data.madeFromDriver} modelId={data.historyModelId} modelName={data.historyModelName} />}
      {shown === "versions" && <Versions d={d} versions={data.versions} uses={data.versionUses} />}
      {shown === "uses" && <UsedBy d={d} uses={uses} />}
      <Card withBorder radius="lg" padding="lg">
        <Group justify="space-between" wrap="wrap">
          <div className="min-w-0 flex-1 basis-[260px]">
            <Text fw={700}>{t("Delete this dataset")}</Text>
            <Text size="sm" c="dimmed">{d.origin === "history" && uses.some((u) => u.busy) ? t("Its model's latest teaching learned from it, so it stays while that model needs it.") : deleteHint(uses)}</Text>
          </div>
          <Button color="red" variant="light" leftSection={<IconTrash size={16} />} disabled={uses.some((u) => u.busy)} onClick={() => setDeleting(true)}>{t("Delete…")}</Button>
        </Group>
      </Card>
      {deleting && <DeleteDataset d={d} uses={uses} versions={data.versions.length} onClose={() => setDeleting(false)} />}
    </Page>
  );
}

// UseIt starts something new on the dataset: a model, a solution or a
// scored list, each reading its newest rows.
function UseIt({ d }: { d: Dataset }) {
  const navigate = useNavigate();
  return (
    <Menu position="bottom-end" radius="md" shadow="md" width={250}>
      <Menu.Target>
        <Button leftSection={<IconPlus size={18} />} rightSection={<IconChevronDown size={16} />}>{t("Use it")}</Button>
      </Menu.Target>
      <Menu.Dropdown>
        <Menu.Item onClick={() => navigate({ to: "/models/teach", search: { data: "table", dataset: d.id } })} leftSection={<IconBox size={16} />}>{t("Teach a new model with it")}</Menu.Item>
        <Menu.Item onClick={() => navigate({ to: "/solutions/build", search: { dataset: d.id } })} leftSection={<IconLayoutGrid size={16} />}>{t("Build a solution on it")}</Menu.Item>
        <Menu.Item onClick={() => navigate({ to: "/scoring", search: { dataset: d.id } })} leftSection={<IconListCheck size={16} />}>{t("Score it with a model")}</Menu.Item>
      </Menu.Dropdown>
    </Menu>
  );
}

// Versions lists the rows each training run learned from, kept when the
// dataset was refreshed.
function Versions({ d, versions, uses }: { d: Dataset; versions: Dataset[]; uses: DatasetUse[] }) {
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700}>{t("Versions")}</Text>
      <Text size="sm" c="dimmed" mb="sm">{t("A refresh replaces the rows, so models and solutions get the newest. The rows a run already learned from are kept here while that run is, so you can always see what it learned.")}</Text>
      <Stack gap={0} hiddenFrom="sm" className="row-list">
        <div className="py-2.5">
          <Group gap={6}><Text size="sm" fw={650}>{when(d.refreshTime ?? d.createTime)}</Text><Badge size="sm" variant="light" color="teal">{t("Now")}</Badge></Group>
          <Text size="sm" c="dimmed">{t("What models and solutions read now")}</Text>
        </div>
        {versions.map((v) => {
          const runs = uses.filter((u) => u.datasetId === v.id && u.kind === "training_run");
          return (
            <Group key={v.id} justify="space-between" wrap="nowrap" align="flex-start" className="py-2.5">
              <div className="min-w-0">
                <Text size="sm">{when(v.refreshTime ?? v.createTime)}</Text>
                {runs.length === 0 ? <Text size="sm" c="dimmed">{t("No run any more")}</Text> : runs.map((u) => <div key={u.id} className="truncate"><UseLink u={u} /></div>)}
              </div>
              <ButtonLink to="/datasets/$id" params={{ id: v.id }} size="compact-sm" variant="subtle" className="shrink-0">{t("See rows")}</ButtonLink>
            </Group>
          );
        })}
      </Stack>
      <Table.ScrollContainer minWidth={300} visibleFrom="sm">
        <Table verticalSpacing={8} fz="sm">
          <Table.Thead>
            <Table.Tr>
              <Table.Th>{t("Rows read")}</Table.Th>
              <Table.Th ta="right">{t("Rows")}</Table.Th>
              <Table.Th>{t("Learned by")}</Table.Th>
              <Table.Th />
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            <Table.Tr>
              <Table.Td><Group gap={6} wrap="nowrap"><Text size="sm" fw={650}>{when(d.refreshTime ?? d.createTime)}</Text><Badge size="sm" variant="light" color="teal">{t("Now")}</Badge></Group></Table.Td>
              <Table.Td ta="right">{Number(d.rows).toLocaleString()}</Table.Td>
              <Table.Td c="dimmed">{t("What models and solutions read now")}</Table.Td>
              <Table.Td />
            </Table.Tr>
            {versions.map((v) => {
              const runs = uses.filter((u) => u.datasetId === v.id && u.kind === "training_run");
              return (
                <Table.Tr key={v.id}>
                  <Table.Td>{when(v.refreshTime ?? v.createTime)}</Table.Td>
                  <Table.Td ta="right">{Number(v.rows).toLocaleString()}</Table.Td>
                  <Table.Td>{runs.length === 0 ? <Text size="sm" c="dimmed">{t("No run any more")}</Text> : <Stack gap={2}>{runs.map((u) => <UseLink key={u.id} u={u} />)}</Stack>}</Table.Td>
                  <Table.Td ta="right"><ButtonLink to="/datasets/$id" params={{ id: v.id }} size="compact-sm" variant="subtle">{t("See rows")}</ButtonLink></Table.Td>
                </Table.Tr>
              );
            })}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Card>
  );
}

// when reads a time as a day and an hour, in the person's own zone.
function when(ts: Dataset["createTime"]) {
  if (!ts) return "";
  return new Date(Number(ts.seconds) * 1000).toLocaleString(locale, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}

// Source says where the rows came from and, for a database or storage,
// that they are a copy as it was when last read.
function Source({ d, madeFrom, madeFromDriver, modelId, modelName }: { d: Dataset; madeFrom: SourceQuery[]; madeFromDriver: string; modelId?: string; modelName?: string }) {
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
  if (refreshable(d)) facts.push([t("Last read"), d.refreshTime ? ago(d.refreshTime) : ago(d.createTime)]);
  if (d.target) facts.push([t("Answer column"), d.target]);
  if (d.sample && sampled(d.sample)) facts.push([t("Rows kept"), t("{kept} of the {seen} the query gave", { kept: d.sample.kept.toLocaleString(), seen: d.sample.seen.toLocaleString() })]);
  const folders = d.kind === DatasetKind.PHOTOS || d.kind === DatasetKind.SOUNDS;
  if (d.skipped > 0n && !folders) facts.push([t("Left out"), t("{rows} with no answer or a missing photo", { rows: count(d.skipped, "row") })]);
  const intro =
    d.origin === "query" ? t("These rows are a copy of what the query gave when it was last read. The database may have changed since: read it again to bring them up to date. Models that learned from them only change when they learn again.")
    : d.origin === "storage" ? t("These rows are a copy of the files as they were when last read. Read them again to pick up changes.")
    : d.origin === "made_up" ? t("These rows were made up to look like a real table, for when there were too few real ones.")
    : d.origin === "history" && d.versionOf ? t("A model from your history built these rows from it when it learned.")
    : d.origin === "history" ? t("Built from the history a model learns from. mimir builds these rows again each time that model learns, or when you press Refresh now, so whatever reads them gets the newest.")
    : d.origin === "forecast" ? t("An order forecast saved these rows from its orders and visits when it learned. It saves new ones each time it learns again.")
    : d.origin === "model_copy" ? t("A model saved its own copy of these examples when it learned again, so the model or run that shared them was left as it was.")
    : d.origin === "built_in" ? t("A set that comes with mimir.")
    : d.kind === DatasetKind.PHOTOS ? t("Uploaded from a file. Nothing in that file is lost: each photo you move or leave out below can be put back.")
    : d.kind === DatasetKind.SOUNDS ? t("Uploaded from a file. Nothing in that file is lost: each sound you move or leave out below can be put back.")
    : d.kind === DatasetKind.TEXT ? t("Uploaded from a file. Nothing in that file is lost: whatever you fix below can be taken back.")
    : t("Uploaded from a file. These rows stay as they are until someone adds more.");
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700}>{t("Where it comes from")}</Text>
      <Text size="sm" c="dimmed">{intro}</Text>
      {modelId && (
        <Group gap={8} mt="sm" wrap="nowrap" className="min-w-0">
          <IconHistory size={16} className="shrink-0 opacity-60" />
          <Text size="sm" className="min-w-0">{t("The model it's built for:")}{" "}<AnchorLink to="/models/$id" params={{ id: modelId }} fw={650}>{modelName}</AnchorLink></Text>
        </Group>
      )}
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
      {d.sample && sampled(d.sample) && <div className="mt-3"><SampleNote s={d.sample} /></div>}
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
  // What people use first; the runs that learned from it last.
  const kinds = Object.entries(useKinds).filter(([k]) => uses.some((u) => u.kind === k)).sort(([a], [b]) => Number(a === "training_run") - Number(b === "training_run"));
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700}>{t("What uses it")}</Text>
      <Text size="sm" c="dimmed" mb={uses.length ? "sm" : 0}>{uses.length === 0
        ? (madeByMimir(d) ? t("Nothing uses it any more, so it can go.") : d.kind === DatasetKind.TEXT ? t("Nothing uses it yet. Pick it when you teach a language model.") : t("Nothing uses it yet. Pick it when you teach a model, build a solution or score a list."))
        : t("These read it now, or learned from it.")}</Text>
      <Stack gap="md">
        {kinds.map(([kind, k]) => (
          <div key={kind} className="min-w-0">
            <Text size="xs" fw={650} c="dimmed" tt="uppercase" mb={6}>{groupLabel[kind] ?? k.label}</Text>
            <Stack gap={8}>
              {uses.filter((u) => u.kind === kind).map((u) => (
                <Group key={u.id} gap="sm" wrap="nowrap" className="min-w-0">
                  <ThemeIcon variant="light" color="gray" size={30} radius="md"><k.icon size={16} /></ThemeIcon>
                  <div className="min-w-0 flex-1 truncate"><UseLink u={u} /></div>
                  {u.busy && <Badge size="xs" color="violet" variant="light" className="shrink-0">{u.kind === "training_run" && !forecastBusy && d.origin !== "history" ? t("Running") : t("In use")}</Badge>}
                </Group>
              ))}
            </Stack>
          </div>
        ))}
      </Stack>
    </Card>
  );
}

const groupLabel: Record<string, string> = {
  model: t("Models · learn from it"),
  solution: t("Solutions · run on it"),
  training_run: t("Training runs"),
  scoring: t("Scored lists"),
  visit_plan: t("Visit plans"),
  visit_forecast: t("Order forecasts"),
  benchmark: t("Benchmarks"),
};

// Inside shows what the dataset holds: its columns and a page of rows, the
// start of its text, or its answers for photos and sounds.
function Inside({ d }: { d: Dataset }) {
  const [page, setPage] = useState(1);
  const [view, setView] = useState("rows");
  // match picks the rows behind something the profile found.
  const [match, setMatch] = useState<{ match: Pick<RowMatch, "finding" | "column" | "values">; title: string }>();
  const examples = useRef<HTMLDivElement>(null);
  const queryClient = useQueryClient();
  const table = d.kind === DatasetKind.TABLE || d.kind === DatasetKind.PHOTO_TABLE;
  const text = d.kind === DatasetKind.TEXT;
  const folders = d.kind === DatasetKind.PHOTOS || d.kind === DatasetKind.SOUNDS;
  const rows = useQuery({ ...datasetRows(d.id, (page - 1) * perPage, perPage, match?.match), enabled: table, placeholderData: keepPreviousData });
  const fix = useMutation(DatasetService.method.fixDataset, {
    onSuccess: async (res, req) => {
      setMatch(undefined);
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      const nd = res.dataset ?? d;
      const back = (req.fixes?.length ?? 0) < d.fixes.length;
      // Hiding private details in a text leaves it as many examples.
      if (text && nd.rows === d.rows) notifications.show({ color: "teal", message: back ? t("Fix taken back.") : t("Fixed.") });
      else notifications.show({ color: "teal", message: back
        ? t("Fix taken back. {name} now holds {rows}.", { name: d.name, rows: rowsText(nd) })
        : t("Fixed. {name} now holds {rows}.", { name: d.name, rows: rowsText(nd) }) });
    },
  });
  // Only a table or a text of its own can be fixed: not a version, nor rows
  // mimir builds from a history.
  const fixable = (d.kind === DatasetKind.TABLE || text) && !d.versionOf && d.origin !== "history";
  const tools: FixTools | undefined = fixable ? {
    fixes: d.fixes, answer: d.target, busy: fix.isPending,
    onFix: (fixes: NewFix[]) => fix.mutate({ id: d.id, fixes: fixes.map((f) => ({ kind: f.kind, column: f.column, values: f.values })) }),
    onShow: (m, title) => {
      setMatch({ match: m, title });
      setPage(1);
      setView("rows");
      // A text shows its examples below what was found in them.
      examples.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    },
  } : undefined;
  const total = Number(rows.data?.total ?? 0);
  const pages = Math.max(1, Math.ceil(total / perPage));
  const kinds = new Map(d.columns.map((c) => [c.name, c.kind]));

  return (
    <section>
      <Group justify="space-between" align="flex-end" wrap="wrap" gap="xs">
        <span />
        {table && <ProfileTabs value={view} onChange={setView} />}
      </Group>
      <Text size="sm" c="dimmed" mb="sm">
        {table && view === "profile" ? t("A profile of every row: what's in each column, what's odd, and how the rows move over time.")
          : table ? t("Its columns and rows, as saved. The answer column is the one models learn to answer.")
          : text ? t("The writing a language model learns from, and what's worth fixing in it first.")
          : folders && d.versionOf ? t("Each folder is an answer. They are kept as they were when the run learned from them.")
          : d.kind === DatasetKind.PHOTOS && d.rows === 0n ? t("Each folder is an answer a model learns. Your photos aren't in any yet.")
          : d.kind === DatasetKind.PHOTOS ? t("Each folder is an answer. Is a photo in the wrong one? Tap it, then pick where it belongs.")
          : d.kind === DatasetKind.SOUNDS ? t("Each folder is an answer. Is a sound in the wrong one? Tick it, then pick where it belongs.")
          : t("Photos and sounds aren't shown here. These are the answers they are sorted into.")}
      </Text>
      {fix.error && <Alert color="red" icon={<IconAlertCircle />} mb="sm" withCloseButton onClose={() => fix.reset()}>{message(fix.error)}</Alert>}
      {match && table && view === "rows" && (
        <Alert color="blue" variant="light" icon={<IconListSearch />} mb="sm">
          {t("Only the rows behind “{title}”", { title: match.title })}{" "}
          <Anchor component="button" type="button" size="sm" fw={650} onClick={() => { setMatch(undefined); setPage(1); }}>{t("Show every row")}</Anchor>
        </Alert>
      )}
      {table && view === "profile" ? <DataProfile datasetId={d.id} tools={tools} /> : folders ? <MediaFolders d={d} /> : text ? (
        <Stack gap="md">
          <DataProfile datasetId={d.id} tools={tools} />
          <div ref={examples} className="scroll-mt-20">
            <TextExamples key={match?.match.finding ?? ""} d={d} finding={match?.match.finding ?? ""} title={match?.title ?? ""} onAll={() => setMatch(undefined)} />
          </div>
        </Stack>
      ) : !table ? (
        <Card withBorder radius="lg" padding="lg">
          {d.labels.length === 0 ? <Text size="sm" c="dimmed">{t("No answers are listed for it.")}</Text>
            : <Group gap={6}>{d.labels.map((l) => <Badge key={l} variant="light" color="gray">{l}</Badge>)}</Group>}
        </Card>
      ) : rows.error ? (
        <Alert color="red" icon={<IconAlertCircle />}>{message(rows.error)}</Alert>
      ) : !rows.data ? (
        <Card withBorder radius="lg" padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the rows…")}</Text></Group></Card>
      ) : (
        <Card withBorder radius="lg" padding={0}>
          <Table.ScrollContainer minWidth={Math.min(1200, Math.max(320, rows.data.columns.length * 130))}>
            <Table striped highlightOnHover verticalSpacing={6} fz="sm" style={{ opacity: rows.isPlaceholderData ? 0.6 : 1 }}>
              <Table.Thead>
                <Table.Tr>
                  <Table.Th w={56} c="dimmed">#</Table.Th>
                  {rows.data.columns.map((c, i) => (
                    <Table.Th key={i} className="whitespace-nowrap align-top">
                      <div className="flex flex-col items-start gap-1">
                        {c}
                        {c === d.target ? <Badge size="xs" color="teal" variant="light">{t("Answer")}</Badge>
                          : kinds.get(c) && columnKinds[kinds.get(c)!] && <Badge size="xs" color={columnKinds[kinds.get(c)!]!.color} variant="light">{columnKinds[kinds.get(c)!]!.label}</Badge>}
                      </div>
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
            <Text size="sm" c="dimmed">{total === 0 ? (match ? t("No rows match any more.") : t("It has no rows.")) : t("Rows {from} to {to} of {total}", { from: ((page - 1) * perPage + 1).toLocaleString(), to: Math.min(page * perPage, total).toLocaleString(), total: total.toLocaleString() })}</Text>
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
function DeleteDataset({ d, uses, versions, onClose }: { d: Dataset; uses: DatasetUse[]; versions: number; onClose: () => void }) {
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
    d.origin === "history" && !d.versionOf && t("The model it was built for keeps working, and builds its rows again the next time it learns."),
  ].filter((x): x is string => Boolean(x));

  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Delete {name}?", { name: d.name })}</Text>} radius="lg" centered>
      <Stack gap="md">
        {remove.error && <Alert color="red" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Text size="sm">{versions === 0 ? t("Its {rows} are deleted from this server for good.", { rows: rowsText(d) })
          : versions === 1 ? t("Its {rows} and its earlier version are deleted from this server for good.", { rows: rowsText(d) })
          : t("Its {rows} and its {n} earlier versions are deleted from this server for good.", { rows: rowsText(d), n: versions })}</Text>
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

