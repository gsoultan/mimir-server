import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Badge, Button, Checkbox, Code, CopyButton, Group, Loader, NumberInput, Paper, Select, Stack, Switch, Tabs, Text,
  Textarea, ThemeIcon,
} from "@mantine/core";
import {
  IconAlertCircle, IconBolt, IconCheck, IconCode, IconColumns, IconCopy, IconFilter, IconGauge, IconKey, IconLink, IconSortDescending,
  IconSparkles, IconTable, IconTrash, IconWand,
} from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { message } from "../api/client";
import { ConnectionService, type CheckQueryResponse, type DbColumn, type DbTable, type QueryTip } from "../api/gen/mimir/v1/connection_pb";
import { listTables } from "../api/queries";
import { t } from "../i18n";

type Filter = { column: string; op: string; value: string; unit: string };
type Join = { table: string; column: string; ref: string; columns: string[] };
type Spec = { table: string; columns: string[]; join?: Join; filters: Filter[]; orderBy: string; desc: boolean; limit: number | "" };

const noSpec: Spec = { table: "", columns: [], filters: [], orderBy: "", desc: true, limit: "" };

const kindLabel: Record<string, string> = { number: t("number"), text: t("text"), time: t("date and time"), bool: t("yes or no"), other: t("other") };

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

function rowsText(n: bigint | number) {
  const v = Number(n);
  if (v < 0) return t("Unknown");
  return v.toLocaleString();
}

// QueryEditor writes the query for a database connection: picked from the
// tables, or typed. Beside it, how fast the query is and how to make it
// faster. target is the answer column when known; keepLearning says the
// rows are read again on a schedule.
export function QueryEditor({ connectionId, query, onQuery, target = "", keepLearning = false, label, description, minRows = 3, placeholder, stacked }: {
  connectionId: string; query: string; onQuery: (q: string) => void; target?: string; keepLearning?: boolean;
  label?: string; description?: string; minRows?: number; placeholder?: string;
  // stacked puts the speed panel under the query, for narrow places such as a pop-up.
  stacked?: boolean;
}) {
  const [mode, setMode] = useState<"build" | "sql">(query.trim() ? "sql" : "build");
  return (
    <Stack gap="xs">
      {/* A named query shows its name above both ways of writing it, so it
          reads as its own field while a table is still being picked. */}
      {label && (
        <div>
          <Text size="sm" fw={500}>{label}</Text>
          {description && <Text size="xs" c="dimmed">{description}</Text>}
        </div>
      )}
      <Tabs value={mode} onChange={(v) => setMode(v as "build" | "sql")} variant="pills" radius="md">
        <Tabs.List>
          <Tabs.Tab value="build" leftSection={<IconWand size={16} />}>{t("Pick it")}</Tabs.Tab>
          <Tabs.Tab value="sql" leftSection={<IconCode size={16} />}>{t("Write SQL")}</Tabs.Tab>
        </Tabs.List>
      </Tabs>
      <div className={stacked ? "grid gap-4" : "grid gap-4 lg:grid-cols-[minmax(0,1fr)_300px]"}>
        <div className="min-w-0">
          {mode === "build"
            ? <Builder connectionId={connectionId} onQuery={onQuery} />
            : <Textarea label={label ? undefined : t("Query")} aria-label={label} description={label ? undefined : description} placeholder={placeholder} autosize minRows={minRows} value={query}
                onChange={(e) => onQuery(e.currentTarget.value)} classNames={{ input: "font-mono" }} />}
        </div>
        <Speed connectionId={connectionId} query={query} target={target} keepLearning={keepLearning} onQuery={(q) => { onQuery(q); setMode("sql"); }} />
      </div>
    </Stack>
  );
}

function Section({ icon, title, hint, children }: { icon: ReactNode; title: string; hint?: string; children: ReactNode }) {
  return (
    <Paper withBorder radius="md" p="md">
      <Group gap="xs" mb={hint ? 0 : "xs"}>{icon}<Text fw={700}>{title}</Text></Group>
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

// Builder picks a table, its columns, a linked table and conditions, and
// has the server write the SQL.
function Builder({ connectionId, onQuery }: { connectionId: string; onQuery: (q: string) => void }) {
  const tables = useQuery(listTables(connectionId));
  const [spec, setSpec] = useState<Spec>(noSpec);
  const build = useMutation(ConnectionService.method.buildQuery, { onSuccess: (res) => onQuery(res.query) });
  const all = tables.data?.tables ?? [];
  const table = all.find((x) => x.name === spec.table);
  const joined = all.find((x) => x.name === spec.join?.table);
  const set = (p: Partial<Spec>) => setSpec((s) => ({ ...s, ...p }));

  // The SQL follows the picks, a moment after the last change.
  const first = useRef(true);
  useEffect(() => {
    if (first.current) { first.current = false; return; }
    if (!spec.table || spec.columns.length === 0) return;
    const id = setTimeout(() => build.mutate({
      connectionId,
      spec: {
        table: spec.table, columns: spec.columns, join: spec.join, orderBy: spec.orderBy, desc: spec.desc, limit: BigInt(spec.limit || 0),
        filters: spec.filters.filter((f) => f.column && f.op),
      },
    }), 300);
    return () => clearTimeout(id);
    // build is stable enough; only the picks matter.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [spec, connectionId]);

  if (tables.isPending) return <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the tables…")}</Text></Group>;
  if (tables.error) return <Alert color="red" icon={<IconAlertCircle />}>{message(tables.error)}</Alert>;
  if (all.length === 0) return <Alert color="gray" icon={<IconTable />}>{t("This connection can't read any tables. Check the user's rights, or write the SQL instead.")}</Alert>;

  const pickTable = (name: string) => {
    const tb = all.find((x) => x.name === name);
    const cols = (tb?.columns ?? []).filter((c) => !c.large && !c.key && !c.refTable).map((c) => c.name);
    setSpec({ ...noSpec, table: name, columns: cols });
  };
  const toggle = (name: string, on: boolean) => set({ columns: on ? [...spec.columns, name] : spec.columns.filter((c) => c !== name) });
  // Links the table has to others, by its foreign keys.
  const links = (table?.columns ?? []).filter((c) => c.refTable && all.some((x) => x.name === c.refTable));
  const filterCols = [...(table?.columns ?? [])];
  const colOf = (name: string) => filterCols.find((c) => c.name === name);

  return (
    <Stack gap="sm">
      <Section icon={<IconTable size={18} />} title={t("1. Table")} hint={t("Each row of this table becomes one row of data.")}>
        <Select searchable data={all.map((x) => ({ value: x.name, label: tableLabel(x) }))} value={spec.table || null} onChange={(v) => v && pickTable(v)}
          placeholder={t("Pick a table")} allowDeselect={false} aria-label={t("Table")} />
      </Section>
      {table && (
        <>
          <Section icon={<IconColumns size={18} />} title={t("2. Columns")} hint={t("Tick what to read. Leaving out large columns makes it faster.")}>
            <Stack gap={6}>
              {table.columns.map((c) => (
                <Group key={c.name} wrap="nowrap" gap="sm">
                  <Checkbox checked={spec.columns.includes(c.name)} onChange={(e) => toggle(c.name, e.currentTarget.checked)} aria-label={c.name} />
                  <Text size="sm" ff="monospace" className="min-w-0 flex-1" truncate>{c.name}</Text>
                  <Text size="xs" c="dimmed" w={110}>{kindLabel[c.kind] ?? c.type}</Text>
                  <div className="w-[96px]"><ColumnBadge c={c} /></div>
                </Group>
              ))}
            </Stack>
          </Section>
          <Section icon={<IconLink size={18} />} title={t("3. Add details from another table")} hint={links.length === 0 ? t("This table doesn't link to another one.") : t("Optional. These are the tables this one links to.")}>
            {spec.join && joined ? (
              <Stack gap="xs">
                <Group gap="xs">
                  <Badge variant="light" size="lg" radius="sm">{joined.name}</Badge>
                  <Text size="sm" c="dimmed">{t("linked by")}</Text>
                  <Code>{`${table.name}.${spec.join.column} = ${joined.name}.${spec.join.ref}`}</Code>
                  <ActionIcon variant="subtle" color="gray" ml="auto" aria-label={t("Remove the linked table")} onClick={() => set({ join: undefined })}><IconTrash size={16} /></ActionIcon>
                </Group>
                <Group gap="md">
                  {joined.columns.filter((c) => c.name !== spec.join!.ref).map((c) => (
                    <Checkbox key={c.name} size="xs" label={<Text size="sm" ff="monospace">{c.name}</Text>} checked={spec.join!.columns.includes(c.name)}
                      onChange={(e) => set({ join: { ...spec.join!, columns: e.currentTarget.checked ? [...spec.join!.columns, c.name] : spec.join!.columns.filter((x) => x !== c.name) } })} />
                  ))}
                </Group>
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
                      <Textarea w={170} autosize minRows={1} maxRows={1} value={f.value} onChange={(e) => edit({ value: e.currentTarget.value })} placeholder={kind === "time" ? "2026-01-31" : ""} aria-label={t("Value")} />
                    )}
                    <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this condition")} onClick={() => set({ filters: spec.filters.filter((_, j) => j !== i) })}><IconTrash size={16} /></ActionIcon>
                  </Group>
                );
              })}
              <Anchor size="sm" component="button" type="button" className="self-start" onClick={() => set({ filters: [...spec.filters, { column: "", op: "eq", value: "", unit: "" }] })}>{t("Add a condition")}</Anchor>
            </Stack>
          </Section>
          <Section icon={<IconSortDescending size={18} />} title={t("5. How many")} hint={t("Fewer rows is faster. You can always read more later.")}>
            <Group gap="xs" wrap="wrap">
              <Select w={170} data={table.columns.map((c) => c.name)} value={spec.orderBy || null} onChange={(v) => set({ orderBy: v ?? "" })} placeholder={t("Any order")} clearable aria-label={t("Sort by")} />
              {spec.orderBy && <Switch label={t("Newest or largest first")} checked={spec.desc} onChange={(e) => set({ desc: e.currentTarget.checked })} />}
              <Text size="sm">{t("at most")}</Text>
              <NumberInput w={130} hideControls min={1} thousandSeparator="," value={spec.limit} onChange={(v) => set({ limit: typeof v === "number" ? v : "" })} placeholder={t("all")} aria-label={t("At most this many rows")} />
              <Text size="sm">{t("rows")}</Text>
            </Group>
          </Section>
          {build.error && <Alert color="red" icon={<IconAlertCircle />}>{message(build.error)}</Alert>}
          {build.data && <Code block className="whitespace-pre-wrap" fz={12}>{build.data.query}</Code>}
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
