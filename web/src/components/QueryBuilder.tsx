import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Autocomplete, Badge, Button, Checkbox, Code, CopyButton, Group, Loader, Modal, NumberInput, Paper, ScrollArea, Select, Stack, Switch,
  Table, Text, Textarea, TextInput, ThemeIcon,
} from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import {
  IconAlertCircle, IconArrowRight, IconBolt, IconCheck, IconCode, IconColumns, IconCopy, IconFilter, IconGauge, IconKey, IconLink, IconPlayerPlay,
  IconSortDescending, IconSparkles, IconSum, IconTable, IconTrash, IconWand,
} from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useState, type ReactNode } from "react";

import { message } from "../api/client";
import { ConnectionService, type CheckQueryResponse, type DbColumn, type DbTable, type PreviewQueryResponse, type QueryTip } from "../api/gen/mimir/v1/connection_pb";
import { listTables } from "../api/queries";
import { t } from "../i18n";
import { count } from "../lib/templates";

type Filter = { column: string; op: string; value: string; unit: string };
type Join = { table: string; column: string; ref: string; columns: string[] };
type Measure = { fn: string; column: string; joined: boolean; name: string };
// renames are keyed by column, or "j." and the column for the linked table.
type Spec = {
  table: string; columns: string[]; join?: Join; filters: Filter[]; orderBy: string; desc: boolean; limit: number | "";
  renames: Record<string, string>; measures: Measure[];
};

const noSpec: Spec = { table: "", columns: [], filters: [], orderBy: "", desc: true, limit: "", renames: {}, measures: [] };

const kindLabel: Record<string, string> = { number: t("number"), text: t("text"), time: t("date and time"), bool: t("yes or no"), other: t("other"), empty: t("empty") };

// opsFor lists the conditions that fit a column.
function opsFor(kind: string) {
  const ops = [{ value: "eq", label: t("is") }, { value: "ne", label: t("is not") }];
  if (kind === "number") ops.push({ value: "gt", label: t("is more than") }, { value: "ge", label: t("is at least") }, { value: "lt", label: t("is less than") }, { value: "le", label: t("is at most") });
  if (kind === "time") ops.push({ value: "last", label: t("is in the last") }, { value: "gt", label: t("is after") }, { value: "lt", label: t("is before") });
  if (kind === "text") ops.push({ value: "contains", label: t("contains") });
  ops.push({ value: "empty", label: t("is empty") }, { value: "not_empty", label: t("is not empty") });
  return ops;
}

const units = [{ value: "days", label: t("days") }, { value: "months", label: t("months") }, { value: "years", label: t("years") }];

// The ways rows can be added up. Totals and averages need numbers.
const fns = [
  { value: "count", label: t("Count the rows") },
  { value: "count_distinct", label: t("Count different values of") },
  { value: "sum", label: t("Total of") },
  { value: "avg", label: t("Average of") },
  { value: "min", label: t("Smallest") },
  { value: "max", label: t("Largest") },
];

// measureName is what the server calls a measure nobody named.
function measureName(m: Measure) {
  const c = m.column.replace(/[^A-Za-z0-9_]+/g, "_").toLowerCase();
  return c ? `${m.fn}_${c}` : "row_count";
}

function rowsText(n: bigint | number) {
  const v = Number(n);
  if (v < 0) return t("Unknown");
  return v.toLocaleString();
}

// QueryEditor is the box for a database connection's query. People who
// write SQL type it; anyone else opens the query builder, picks a table
// and its columns, sees the rows, and the query comes back here. Beside
// it, how fast the query is and how to make it faster. target is the
// answer column when known; keepLearning says the rows are read again on
// a schedule; names are the column names this query should give, so the
// builder can offer them when renaming.
export function QueryEditor({ connectionId, query, onQuery, target = "", keepLearning = false, label, description, minRows = 3, placeholder, stacked, compact, names }: {
  connectionId: string; query: string; onQuery: (q: string) => void; target?: string; keepLearning?: boolean;
  label?: string; description?: string; minRows?: number; placeholder?: string;
  // stacked puts the speed panel under the query, for narrow places.
  stacked?: boolean;
  // compact is for an optional query: the box and the builder's button,
  // without the speed panel.
  compact?: boolean;
  names?: string[];
}) {
  const [opened, setOpened] = useState(false);
  // The picks stay while the page is open, so the builder opens where it
  // was left. They belong to one connection.
  const [picked, setPicked] = useState<{ connectionId: string; spec: Spec; query: string }>();
  const last = picked?.connectionId === connectionId ? picked : undefined;
  const empty = !query.trim() && !compact;
  return (
    <Stack gap="xs">
      <div className={stacked || compact ? "grid gap-4" : "grid gap-4 lg:grid-cols-[minmax(0,1fr)_300px]"}>
        <Stack gap="xs" className="min-w-0">
          <Group justify="space-between" align="flex-end" wrap="wrap" gap="xs">
            <div className="min-w-0">
              <Text size="sm" fw={500}>{label ?? t("Query")}</Text>
              {description && <Text size="xs" c="dimmed">{description}</Text>}
            </div>
            {!empty && <Button size="compact-sm" variant="light" leftSection={<IconWand size={14} />} onClick={() => setOpened(true)}>{query.trim() ? t("Open the query builder") : t("Build the query")}</Button>}
          </Group>
          {empty && (
            <Paper withBorder radius="md" p="sm" className="border-dashed">
              <Group gap="sm" wrap="wrap" justify="space-between">
                <Group gap="sm" wrap="nowrap" className="min-w-0">
                  <ThemeIcon variant="light" radius="xl" size={34}><IconWand size={18} /></ThemeIcon>
                  <div className="min-w-0">
                    <Text size="sm" fw={650}>{t("Don't know SQL?")}</Text>
                    <Text size="xs" c="dimmed">{t("Pick the table and columns, see the rows, and the query is written for you.")}</Text>
                  </div>
                </Group>
                <Button size="sm" leftSection={<IconWand size={16} />} onClick={() => setOpened(true)}>{t("Build the query")}</Button>
              </Group>
            </Paper>
          )}
          <Textarea aria-label={label ?? t("Query")} placeholder={placeholder} autosize minRows={minRows} value={query}
            onChange={(e) => onQuery(e.currentTarget.value)} classNames={{ input: "font-mono" }} />
        </Stack>
        {!compact && <Speed connectionId={connectionId} query={query} target={target} keepLearning={keepLearning} onQuery={onQuery} />}
      </div>
      {opened && (
        <BuilderModal connectionId={connectionId} title={label} names={names} current={query}
          start={last && last.query === query.trim() ? last.spec : undefined}
          onClose={() => setOpened(false)}
          onUse={(q, spec) => { onQuery(q); setPicked(spec ? { connectionId, spec, query: q.trim() } : undefined); setOpened(false); }} />
      )}
    </Stack>
  );
}

function Section({ icon, title, hint, children }: { icon: ReactNode; title: string; hint?: string; children: ReactNode }) {
  return (
    <Paper withBorder radius="md" p="md">
      <Group gap="xs" mb={hint ? 0 : "xs"} wrap="nowrap">{icon}<Text fw={700}>{title}</Text></Group>
      {hint && <Text size="sm" c="dimmed" mb="xs">{hint}</Text>}
      {children}
    </Paper>
  );
}

function ColumnBadge({ c }: { c: DbColumn }) {
  if (c.key) return <Badge variant="default" leftSection={<IconKey size={11} />}>{t("ID")}</Badge>;
  if (c.refTable) return <Badge variant="default" leftSection={<IconLink size={11} />}>{c.refTable}</Badge>;
  if (c.large) return <Badge variant="light" color="yellow">{t("Large")}</Badge>;
  return null;
}

// specOf turns the picks into what the server builds the SQL from.
function specOf(spec: Spec) {
  const renames = Object.entries(spec.renames).filter(([, name]) => name.trim()).map(([key, name]) => {
    const joined = key.startsWith("j.");
    return { column: joined ? key.slice(2) : key, joined, name: name.trim() };
  });
  return {
    table: spec.table, columns: spec.columns, join: spec.join, orderBy: spec.orderBy, desc: spec.desc, limit: BigInt(spec.limit || 0),
    filters: spec.filters.filter((f) => f.column && f.op), renames,
    measures: spec.measures.filter((m) => m.fn && (m.fn === "count" || m.column)).map((m) => ({ ...m, name: m.name.trim() })),
  };
}

// BuilderModal is the query builder: the picks on one side, the SQL and
// its first rows on the other. start is where the picks were left; when
// there are none and the box already holds SQL, it opens on that SQL so
// it can be tried too.
function BuilderModal({ connectionId, title, names, current, start, onClose, onUse }: {
  connectionId: string; title?: string; names?: string[]; current: string; start?: Spec;
  onClose: () => void; onUse: (q: string, spec?: Spec) => void;
}) {
  const phone = useMediaQuery("(max-width: 48em)", false, { getInitialValueInEffect: false });
  const [spec, setSpec] = useState<Spec>(start ?? noSpec);
  // byHand holds SQL typed in the builder; while it's set the picks wait.
  const [byHand, setByHand] = useState<string | undefined>(!start && current.trim() ? current : undefined);
  const build = useMutation(ConnectionService.method.buildQuery);
  const built = spec.table && (spec.columns.length > 0 || (spec.join?.columns.length ?? 0) > 0 || spec.measures.length > 0) ? build.data?.query ?? "" : "";
  const sql = byHand ?? built;

  // The SQL follows the picks, a moment after the last change.
  useEffect(() => {
    if (byHand !== undefined || !spec.table) return;
    if (spec.columns.length === 0 && (spec.join?.columns.length ?? 0) === 0 && spec.measures.length === 0) return;
    const id = setTimeout(() => build.mutate({ connectionId, spec: specOf(spec) }), 300);
    return () => clearTimeout(id);
    // build is stable enough; only the picks matter.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [spec, connectionId, byHand]);

  const replacing = current.trim() !== "" && current.trim() !== sql.trim();
  return (
    <Modal opened onClose={onClose} fullScreen={phone} size="90rem" radius="lg"
      title={<div><Text fw={700} size="lg">{t("Build the query")}</Text>{title && <Text size="sm" c="dimmed">{t("For: {name}", { name: title })}</Text>}</div>}>
      <div className="grid gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
        <div className="min-w-0">
          {byHand !== undefined ? (
            <Alert color="gray" icon={<IconCode />} title={t("You're writing the SQL yourself")}>
              <Text size="sm">{t("The picks wait while you do. Try the query on the right to see its rows.")}</Text>
              <Button size="xs" variant="light" mt="xs" leftSection={<IconWand size={14} />} onClick={() => setByHand(undefined)}>{t("Pick it instead")}</Button>
            </Alert>
          ) : <Builder connectionId={connectionId} spec={spec} setSpec={setSpec} names={names} />}
        </div>
        <div className="min-w-0">
          <Stack gap="sm" className="lg:sticky lg:top-0">
            <Paper withBorder radius="md" p="md">
              <Group justify="space-between" mb="xs" wrap="nowrap">
                <Group gap="xs" wrap="nowrap"><IconCode size={18} /><Text fw={700}>{t("The query")}</Text></Group>
                {byHand === undefined && sql && <Anchor size="sm" component="button" type="button" onClick={() => setByHand(sql)}>{t("Edit the SQL")}</Anchor>}
              </Group>
              {byHand !== undefined
                ? <Textarea aria-label={t("The query")} autosize minRows={4} maxRows={14} value={byHand} onChange={(e) => setByHand(e.currentTarget.value)} classNames={{ input: "font-mono" }} />
                : build.error ? <Alert color="red" icon={<IconAlertCircle />}>{message(build.error)}</Alert>
                : sql ? <Code block className="whitespace-pre-wrap" fz={12}>{sql}</Code>
                : <Text size="sm" c="dimmed">{t("Pick a table and its columns. The SQL shows here as you go.")}</Text>}
            </Paper>
            <Preview connectionId={connectionId} query={sql} />
          </Stack>
        </div>
      </div>
      <Group justify="space-between" mt="lg" wrap="wrap" gap="xs">
        <Text size="xs" c="dimmed">{replacing ? t("Using it replaces the query that's in the box now.") : t("mimir only reads. It never changes your database.")}</Text>
        <Group gap="xs">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button leftSection={<IconCheck size={16} />} disabled={!sql.trim() || (byHand === undefined && (build.isPending || !!build.error))}
            onClick={() => onUse(sql, byHand === undefined ? spec : undefined)}>{t("Use this query")}</Button>
        </Group>
      </Group>
    </Modal>
  );
}

// Preview runs the query, read-only, and shows its first rows, what each
// column holds and how many rows it gives.
function Preview({ connectionId, query }: { connectionId: string; query: string }) {
  const run = useMutation(ConnectionService.method.previewQuery);
  const [ran, setRan] = useState<{ q: string; res: PreviewQueryResponse }>();
  const q = query.trim();
  const res = ran?.res;
  const stale = !!ran && ran.q !== q;
  const total = Number(res?.rows ?? -1);
  return (
    <Paper withBorder radius="md" p="md">
      <Group justify="space-between" mb="xs" wrap="wrap" gap="xs">
        <Group gap="xs" wrap="nowrap"><IconTable size={18} /><Text fw={700}>{t("The rows")}</Text></Group>
        <Button size="compact-sm" variant={res && !stale ? "default" : "filled"} leftSection={<IconPlayerPlay size={14} />} disabled={!q} loading={run.isPending}
          onClick={() => run.mutate({ connectionId, query: q }, { onSuccess: (r) => setRan({ q, res: r }) })}>{res ? t("Try it again") : t("Try it")}</Button>
      </Group>
      {run.error && !run.isPending ? <Alert color="red" icon={<IconAlertCircle />}>{message(run.error)}</Alert>
        : !res ? <Text size="sm" c="dimmed">{t("Try the query to see its first rows and what each column holds. It only reads, and stops after {seconds} seconds.", { seconds: 30 })}</Text>
        : (
          <Stack gap="xs">
            {stale && <Text size="xs" c="yellow.8">{t("The query changed since. Try it again to see the new rows.")}</Text>}
            <Text size="sm">
              {total < 0
                ? t("At least {rows} rows. Counting them all took too long.", { rows: res.sample.length })
                : total === 1 ? t("1 row, {columns}.", { columns: count(res.columns.length, "column") }) : t("{rows} rows, {columns}.", { rows: total.toLocaleString(), columns: count(res.columns.length, "column") })}
              {total > res.sample.length && <> {t("Here are the first {rows}.", { rows: res.sample.length })}</>}
            </Text>
            <ScrollArea type="auto" offsetScrollbars>
              <Table striped withTableBorder withColumnBorders fz="xs" className="whitespace-nowrap">
                <Table.Thead>
                  <Table.Tr>
                    {res.columns.map((c, i) => (
                      <Table.Th key={i}>
                        <Text size="xs" fw={700} ff="monospace">{c.name}</Text>
                        <Text size="xs" c="dimmed" fw={400}>{kindLabel[c.kind] ?? c.kind}</Text>
                      </Table.Th>
                    ))}
                  </Table.Tr>
                </Table.Thead>
                <Table.Tbody>
                  {res.sample.map((r, i) => (
                    <Table.Tr key={i}>{r.values.map((v, j) => <Table.Td key={j} className="max-w-[220px] overflow-hidden text-ellipsis">{v}</Table.Td>)}</Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </ScrollArea>
          </Stack>
        )}
    </Paper>
  );
}

// Builder picks a table, its columns and what they're called, a linked
// table, conditions, totals and an order.
function Builder({ connectionId, spec, setSpec, names }: { connectionId: string; spec: Spec; setSpec: (f: (s: Spec) => Spec) => void; names?: string[] }) {
  const tables = useQuery(listTables(connectionId));
  const all = tables.data?.tables ?? [];
  const table = all.find((x) => x.name === spec.table);
  const joined = all.find((x) => x.name === spec.join?.table);
  const set = (p: Partial<Spec>) => setSpec((s) => ({ ...s, ...p }));

  if (tables.isPending) return <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the tables…")}</Text></Group>;
  if (tables.error) return <Alert color="red" icon={<IconAlertCircle />}>{message(tables.error)}</Alert>;
  if (all.length === 0) return <Alert color="gray" icon={<IconTable />}>{t("This connection can't read any tables. Check the user's rights, or write the SQL instead.")}</Alert>;

  const pickTable = (name: string) => {
    const tb = all.find((x) => x.name === name);
    // Links to other tables, such as customer_id, are usually wanted; the
    // table's own ID and large columns rarely are.
    const cols = (tb?.columns ?? []).filter((c) => !c.large && (!c.key || !!c.refTable)).map((c) => c.name);
    setSpec(() => ({ ...noSpec, table: name, columns: cols }));
  };
  const toggle = (name: string, on: boolean) => set({ columns: on ? [...spec.columns, name] : spec.columns.filter((c) => c !== name) });
  const rename = (key: string, name: string) => set({ renames: { ...spec.renames, [key]: name } });
  // Links the table has to others, by its foreign keys.
  const links = (table?.columns ?? []).filter((c) => c.refTable && all.some((x) => x.name === c.refTable));
  const filterCols = [...(table?.columns ?? [])];
  const colOf = (name: string) => filterCols.find((c) => c.name === name);
  // Columns that can be added up: the table's, then the linked table's.
  const measureCols = [
    ...(table?.columns ?? []).map((c) => ({ value: c.name, label: c.name, kind: c.kind })),
    ...(joined?.columns ?? []).map((c) => ({ value: `j.${c.name}`, label: `${joined!.name}.${c.name}`, kind: c.kind })),
  ];
  const grouped = spec.measures.length > 0;
  const picks = [...spec.columns.map((c) => spec.renames[c]?.trim() || c), ...(spec.join?.columns ?? []).map((c) => spec.renames[`j.${c}`]?.trim() || c)];
  const orderChoices = [
    ...(grouped ? [] : (table?.columns ?? []).map((c) => c.name)),
    ...(grouped ? spec.columns : []),
    ...spec.measures.map((m) => m.name.trim() || measureName(m)),
  ];
  const nameInput = (key: string, column: string) => names && names.length > 0
    ? <Autocomplete size="xs" w={150} data={names} value={spec.renames[key] ?? ""} onChange={(v) => rename(key, v)} placeholder={column} aria-label={t("Call {column}", { column })} />
    : <TextInput size="xs" w={150} value={spec.renames[key] ?? ""} onChange={(e) => rename(key, e.currentTarget.value)} placeholder={column} aria-label={t("Call {column}", { column })} />;

  return (
    <Stack gap="sm">
      <Section icon={<IconTable size={18} />} title={t("1. Table")} hint={t("Each row of this table becomes one row of data.")}>
        <Select searchable data={all.map((x) => ({ value: x.name, label: tableLabel(x) }))} value={spec.table || null} onChange={(v) => v && pickTable(v)}
          placeholder={t("Pick a table")} allowDeselect={false} aria-label={t("Table")} />
      </Section>
      {table && (
        <>
          <Section icon={<IconColumns size={18} />} title={t("2. Columns")}
            hint={names && names.length > 0
              ? t("Tick what to read. Give a column the name mimir looks for when yours is called something else: {names}.", { names: names.join(", ") })
              : t("Tick what to read, and give a column a new name if you like. Leaving out large columns makes it faster.")}>
            <Stack gap={6}>
              {table.columns.map((c) => {
                const on = spec.columns.includes(c.name);
                return (
                  <Group key={c.name} wrap="wrap" gap="xs" className="min-h-[30px]">
                    <Group wrap="nowrap" gap="sm" className="min-w-[180px] flex-1">
                      <Checkbox checked={on} onChange={(e) => toggle(c.name, e.currentTarget.checked)} aria-label={c.name} />
                      <div className="min-w-0 flex-1">
                        <Text size="sm" ff="monospace" truncate>{c.name}</Text>
                        <Text size="xs" c="dimmed">{kindLabel[c.kind] ?? c.type}</Text>
                      </div>
                      <ColumnBadge c={c} />
                    </Group>
                    {on && <Group gap={6} wrap="nowrap"><IconArrowRight size={14} className="opacity-50" />{nameInput(c.name, c.name)}</Group>}
                  </Group>
                );
              })}
            </Stack>
          </Section>
          <Section icon={<IconLink size={18} />} title={t("3. Add details from another table")} hint={links.length === 0 ? t("This table doesn't link to another one.") : t("Optional. These are the tables this one links to.")}>
            {spec.join && joined ? (
              <Stack gap="xs">
                <Group gap="xs">
                  <Badge variant="light" size="lg" radius="sm">{joined.name}</Badge>
                  <Text size="sm" c="dimmed">{t("linked by")}</Text>
                  <Code>{`${table.name}.${spec.join.column} = ${joined.name}.${spec.join.ref}`}</Code>
                  <ActionIcon variant="subtle" color="gray" ml="auto" aria-label={t("Remove the linked table")}
                    onClick={() => set({ join: undefined, measures: spec.measures.filter((m) => !m.joined) })}><IconTrash size={16} /></ActionIcon>
                </Group>
                <Stack gap={6}>
                  {joined.columns.filter((c) => c.name !== spec.join!.ref).map((c) => {
                    const on = spec.join!.columns.includes(c.name);
                    return (
                      <Group key={c.name} wrap="wrap" gap="xs">
                        <Checkbox size="xs" className="min-w-[180px] flex-1" label={<Text size="sm" ff="monospace">{c.name}</Text>} checked={on}
                          onChange={(e) => set({ join: { ...spec.join!, columns: e.currentTarget.checked ? [...spec.join!.columns, c.name] : spec.join!.columns.filter((x) => x !== c.name) } })} />
                        {on && <Group gap={6} wrap="nowrap"><IconArrowRight size={14} className="opacity-50" />{nameInput(`j.${c.name}`, c.name)}</Group>}
                      </Group>
                    );
                  })}
                </Stack>
              </Stack>
            ) : links.length > 0 && (
              <Group gap="xs">
                {links.map((c) => (
                  <Button key={c.name} size="xs" variant="light" leftSection={<IconLink size={14} />}
                    onClick={() => set({ join: { table: c.refTable, column: c.name, ref: c.refColumn, columns: [] } })}>
                    {t("Add {table} by {column}", { table: c.refTable, column: c.name })}
                  </Button>
                ))}
              </Group>
            )}
          </Section>
          <Section icon={<IconFilter size={18} />} title={t("4. Only rows where")} hint={t("Optional.")}>
            <Stack gap="xs">
              {spec.filters.map((f, i) => {
                const kind = colOf(f.column)?.kind ?? "text";
                const edit = (p: Partial<Filter>) => set({ filters: spec.filters.map((x, j) => j === i ? { ...x, ...p } : x) });
                return (
                  <Group key={i} gap="xs" wrap="wrap">
                    <Select w={170} data={filterCols.map((c) => c.name)} value={f.column || null} onChange={(v) => v && edit({ column: v, op: "eq", value: "" })} placeholder={t("Column")} aria-label={t("Column")} searchable />
                    <Select w={160} data={opsFor(kind)} value={f.op} onChange={(v) => v && edit({ op: v, unit: v === "last" ? "months" : "" })} allowDeselect={false} aria-label={t("Condition")} />
                    {f.op === "last" ? (
                      <>
                        <NumberInput w={80} hideControls min={1} value={f.value} onChange={(v) => edit({ value: String(v) })} aria-label={t("How many")} />
                        <Select w={110} data={units} value={f.unit || "months"} onChange={(v) => v && edit({ unit: v })} allowDeselect={false} aria-label={t("Unit")} />
                      </>
                    ) : f.op !== "empty" && f.op !== "not_empty" && (
                      <TextInput w={170} value={f.value} onChange={(e) => edit({ value: e.currentTarget.value })} placeholder={kind === "time" ? "2026-01-31" : ""} aria-label={t("Value")} />
                    )}
                    <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this condition")} onClick={() => set({ filters: spec.filters.filter((_, j) => j !== i) })}><IconTrash size={16} /></ActionIcon>
                  </Group>
                );
              })}
              <Anchor size="sm" component="button" type="button" className="self-start" onClick={() => set({ filters: [...spec.filters, { column: "", op: "eq", value: "", unit: "" }] })}>{t("Add a condition")}</Anchor>
            </Stack>
          </Section>
          <Section icon={<IconSum size={18} />} title={t("5. Add rows up")}
            hint={grouped
              ? picks.length > 0 ? t("One row for each different {columns}, with these totals.", { columns: picks.join(" + ") }) : t("One row with these totals for the whole table.")
              : t("Optional. For totals instead of single rows: orders per customer, or the amount each customer spent.")}>
            <Stack gap="xs">
              {spec.measures.map((m, i) => {
                const edit = (p: Partial<Measure>) => set({ measures: spec.measures.map((x, j) => j === i ? { ...x, ...p } : x) });
                const numeric = m.fn === "sum" || m.fn === "avg";
                const cols = measureCols.filter((c) => !numeric || c.kind === "number");
                return (
                  <Group key={i} gap="xs" wrap="wrap">
                    <Select w={170} data={fns} value={m.fn} onChange={(v) => v && edit({ fn: v, column: v === "count" ? "" : m.column })} allowDeselect={false} aria-label={t("How to add up")} />
                    {m.fn !== "count" && (
                      <Select w={150} data={cols} value={m.column ? (m.joined ? `j.${m.column}` : m.column) : null} searchable placeholder={t("Column")} aria-label={t("Column")}
                        onChange={(v) => v && edit({ column: v.startsWith("j.") ? v.slice(2) : v, joined: v.startsWith("j.") })} />
                    )}
                    <Text size="sm" c="dimmed">{t("as")}</Text>
                    <TextInput w={130} value={m.name} placeholder={measureName(m)} aria-label={t("Name of the total")}
                      onChange={(e) => {
                        const name = e.currentTarget.value;
                        const was = m.name.trim() || measureName(m);
                        set({ measures: spec.measures.map((x, j) => j === i ? { ...x, name } : x), ...(spec.orderBy === was ? { orderBy: name.trim() || measureName(m) } : {}) });
                      }} />
                    <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this total")} onClick={() => set({ measures: spec.measures.filter((_, j) => j !== i), orderBy: "" })}><IconTrash size={16} /></ActionIcon>
                  </Group>
                );
              })}
              <Anchor size="sm" component="button" type="button" className="self-start"
                onClick={() => set({ measures: [...spec.measures, { fn: spec.measures.length === 0 ? "count" : "sum", column: "", joined: false, name: "" }], orderBy: grouped ? spec.orderBy : "" })}>
                {grouped ? t("Add another total") : t("Add a total")}
              </Anchor>
            </Stack>
          </Section>
          <Section icon={<IconSortDescending size={18} />} title={t("6. Order and how many")} hint={t("Fewer rows is faster. You can always read more later.")}>
            <Group gap="xs" wrap="wrap">
              <Select w={170} data={[...new Set(orderChoices)]} value={spec.orderBy || null} onChange={(v) => set({ orderBy: v ?? "" })} placeholder={t("Any order")} clearable aria-label={t("Sort by")} />
              {spec.orderBy && <Switch label={t("Newest or largest first")} checked={spec.desc} onChange={(e) => set({ desc: e.currentTarget.checked })} />}
              <Text size="sm">{t("at most")}</Text>
              <NumberInput w={130} hideControls min={1} thousandSeparator="," value={spec.limit} onChange={(v) => set({ limit: typeof v === "number" ? v : "" })} placeholder={t("all")} aria-label={t("At most this many rows")} />
              <Text size="sm">{t("rows")}</Text>
            </Group>
          </Section>
        </>
      )}
    </Stack>
  );
}

function tableLabel(x: DbTable) {
  const n = Number(x.rows);
  if (n < 0) return x.name;
  if (n === 1) return t("{name} · 1 row", { name: x.name });
  return t("{name} · about {rows} rows", { name: x.name, rows: n.toLocaleString() });
}

const stepText: Record<string, (s: { table: string; columns: string }) => string> = {
  scan: (s) => t("Reads every row of {table}", { table: s.table }),
  index: (s) => s.columns ? t("Finds rows of {table} by an index on {columns}", s) : t("Finds rows of {table} by an index", s),
  join: (s) => s.columns ? t("Links rows by {columns}", s) : t("Links rows from two tables"),
  sort: (s) => s.columns ? t("Sorts by {columns}", s) : t("Sorts the rows"),
  group: () => t("Groups the rows"),
};

// Speed plans the query without running it and lists ways to make it
// faster.
function Speed({ connectionId, query, target, keepLearning, onQuery }: { connectionId: string; query: string; target: string; keepLearning: boolean; onQuery: (q: string) => void }) {
  const check = useMutation(ConnectionService.method.checkQuery);
  const [checked, setChecked] = useState<{ q: string; res: CheckQueryResponse }>();
  const q = query.trim();
  // Check again a moment after the query stops changing.
  useEffect(() => {
    if (!q || !/^\s*(select|with)\b/i.test(q)) return;
    const id = setTimeout(() => check.mutate({ connectionId, query: q, target, keepLearning }, { onSuccess: (res) => setChecked({ q, res }) }), 900);
    return () => clearTimeout(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [q, connectionId, target, keepLearning]);
  const res = checked?.q === q ? checked.res : undefined;
  const tips = useMemo(() => res?.tips ?? [], [res]);
  return (
    <Stack gap="sm">
      <Paper withBorder radius="md" p="md">
        <Group gap="xs" mb="xs" justify="space-between">
          <Group gap="xs"><IconGauge size={18} /><Text fw={700}>{t("How fast it is")}</Text></Group>
          {check.isPending && <Loader size="xs" />}
        </Group>
        {!q ? <Text size="sm" c="dimmed">{t("Pick or write a query to see how much it reads.")}</Text>
          : check.error && !res ? <Text size="sm" c="red">{message(check.error)}</Text>
          : !res ? <Text size="sm" c="dimmed">{t("Checking…")}</Text>
          : (
            <Stack gap={4}>
              <Group justify="space-between"><Text size="sm" c="dimmed">{t("Rows it reads, about")}</Text><Text size="sm" fw={650}>{rowsText(res.rowsRead)}</Text></Group>
              <Group justify="space-between"><Text size="sm" c="dimmed">{t("Rows it returns, about")}</Text><Text size="sm" fw={650}>{rowsText(res.rowsOut)}</Text></Group>
              {res.steps.length > 0 && <Text size="xs" fw={700} mt={6}>{t("What the database does")}</Text>}
              {res.steps.map((s, i) => (
                <Text key={i} size="xs" c={s.kind === "scan" && Number(s.rows) >= 10000 ? "yellow.8" : "dimmed"}>
                  {(stepText[s.kind] ?? (() => t("Other work")))({ table: s.table, columns: s.columns.join(", ") })}
                  {Number(s.rows) > 0 && <> · {t("about {rows} rows", { rows: Number(s.rows).toLocaleString() })}</>}
                </Text>
              ))}
            </Stack>
          )}
      </Paper>
      {tips.length > 0 && <Text fw={700}>{t("Make it faster")}</Text>}
      {tips.map((tip, i) => <TipCard key={i} tip={tip} onQuery={onQuery} />)}
      {res && <Text size="xs" c="dimmed">{t("mimir only reads. It never changes your database, so an admin adds indexes.")}</Text>}
    </Stack>
  );
}

function TipCard({ tip, onQuery }: { tip: QueryTip; onQuery: (q: string) => void }) {
  const color = tip.level === "big" ? "yellow" : tip.level === "small" ? "blue" : "teal";
  return (
    <Paper withBorder radius="md" p="sm">
      <Group gap="xs" wrap="nowrap" align="flex-start">
        <ThemeIcon size={26} radius="xl" variant="light" color={color}>
          {tip.level === "ok" ? <IconCheck size={15} /> : tip.level === "big" ? <IconBolt size={15} /> : <IconSparkles size={15} />}
        </ThemeIcon>
        <div className="min-w-0 flex-1">
          <Group gap={6}><Text size="sm" fw={700}>{tip.title}</Text>{tip.level === "big" && <Badge size="xs" color="yellow" variant="light">{t("Big win")}</Badge>}</Group>
          <Text size="xs" c="dimmed">{tip.why}</Text>
          {tip.sql && (
            <>
              <Code block mt={6} fz={11} className="whitespace-pre-wrap">{tip.sql}</Code>
              <CopyButton value={tip.sql}>
                {({ copied, copy }) => (
                  <Button size="compact-xs" variant="light" mt={6} leftSection={copied ? <IconCheck size={12} /> : <IconCopy size={12} />} onClick={copy}>
                    {copied ? t("Copied") : t("Copy for your database admin")}
                  </Button>
                )}
              </CopyButton>
            </>
          )}
          {tip.query && <Button size="compact-xs" variant="light" mt={6} ml={tip.sql ? 6 : 0} leftSection={<IconWand size={12} />} onClick={() => onQuery(tip.query)}>{t("Change the query for me")}</Button>}
        </div>
      </Group>
    </Paper>
  );
}
