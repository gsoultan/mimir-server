import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Autocomplete, Badge, Button, Checkbox, Code, CopyButton, Group, Loader, NumberInput, Paper, ScrollArea, Select, Stack, Switch,
  Table, Text, TextInput, ThemeIcon, UnstyledButton,
} from "@mantine/core";
import {
  IconAlertCircle, IconBolt, IconCheck, IconChevronDown, IconCircleCheck, IconCode, IconCopy, IconKey, IconLink, IconPlus,
  IconSearch, IconSparkles, IconTable, IconTrash, IconWand, IconX,
} from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useState, type ReactNode } from "react";

import { message } from "../api/client";
import { ConnectionService, type CheckQueryResponse, type DbColumn, type DbTable, type PreviewQueryResponse, type QueryTip } from "../api/gen/mimir/v1/connection_pb";
import { listConnections, listTables } from "../api/queries";
import { t } from "../i18n";
import { count } from "../lib/templates";
import { problemsOf } from "./SqlEditor";
import { QueryCard, QueryWorkspace, type Mode } from "./QueryWorkspace";

type Filter = { column: string; op: string; value: string; unit: string };
type Join = { table: string; column: string; ref: string; columns: string[] };
type Measure = { fn: string; column: string; joined: boolean; name: string };
// renames are keyed by column, or "j." and the column for the linked table.
export type Spec = {
  table: string; columns: string[]; join?: Join; filters: Filter[]; orderBy: string; desc: boolean; limit: number | "";
  renames: Record<string, string>; measures: Measure[];
};

export const noSpec: Spec = { table: "", columns: [], filters: [], orderBy: "", desc: true, limit: "", renames: {}, measures: [] };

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

// QueryEditor is a database connection's query on a form. The query is
// made in the full-screen workspace, by picking a table and its columns
// or by writing SQL; here it shows as a card with its first lines, how
// fast it is and how to make it faster.
// target is the answer column when known; keepLearning says the rows are
// read again on a schedule; names are the column names this query should
// give, so the builder can offer them when renaming.
export function QueryEditor({ connectionId, query, onQuery, target = "", keepLearning = false, label, description, placeholder, compact, names, startSql = "", onTry, trying = false }: {
  connectionId: string; query: string; onQuery: (q: string) => void; target?: string; keepLearning?: boolean;
  label?: string; description?: string; placeholder?: string;
  // startSql is what writing SQL starts from while there is no query yet,
  // such as the query being replaced.
  startSql?: string;
  // minRows is kept for callers; the query shows as a card now.
  minRows?: number;
  // stacked is kept for callers; the query always takes the full width now.
  stacked?: boolean;
  // compact is for an optional query: the editor and the builder's button,
  // without the speed check.
  compact?: boolean;
  names?: string[];
  // onTry is for a page that tries the query itself: it gets a query as soon
  // as it is taken over, and again with "Try it". trying says it is at work.
  onTry?: (q: string) => void; trying?: boolean;
}) {
  // open is how the workspace opened: picking, or writing SQL.
  const [open, setOpen] = useState<Mode>();
  const [tries, setTries] = useState(0);
  // The picks stay while the page is open, so the builder opens where it
  // was left. They belong to one connection.
  const [picked, setPicked] = useState<{ connectionId: string; spec: Spec; query: string }>();
  const last = picked?.connectionId === connectionId ? picked : undefined;
  const tables = useQuery(listTables(connectionId));
  const conns = useQuery(listConnections);
  const kind = conns.data?.connections.find((c) => c.id === connectionId)?.kind;
  const all = tables.data?.tables ?? [];
  const problems = useMemo(() => problemsOf(query, all), [query, all]);
  const empty = !query.trim();
  const fromPicks = last && last.query === query.trim() ? last.spec : undefined;
  const name = label ?? t("Query");
  return (
    <Stack gap="xs">
      <div className="min-w-0">
        <Text size="sm" fw={650}>{name}</Text>
        {description && <Text size="xs" c="dimmed">{description}</Text>}
      </div>
      {empty && compact ? (
        <Group gap="xs">
          <Button variant="light" leftSection={<IconWand size={16} />} onClick={() => setOpen("pick")}>{t("Build the query")}</Button>
          <Button variant="white" color="dark" leftSection={<IconCode size={16} />} onClick={() => setOpen("sql")}>{t("Write it myself")}</Button>
        </Group>
      ) : empty ? (
        <div className="q-start">
          <Stack gap="sm" align="flex-start">
            <Badge leftSection={<IconSparkles size={12} />} variant="filled">{t("Easiest")}</Badge>
            <Text fw={700} fz="lg" ff="var(--font-display)" lh={1.25}>{t("Pick them, and the query is written for you")}</Text>
            <Stack gap={6}>
              {[t("Choose a table and the columns you need"), t("See the real rows as you go"), t("No SQL needed")].map((x) => (
                <Group key={x} gap={8} wrap="nowrap"><IconCheck size={16} color="var(--mantine-primary-color-filled)" className="shrink-0" /><Text size="sm" c="dimmed">{x}</Text></Group>
              ))}
            </Stack>
            <Button size="md" leftSection={<IconWand size={18} />} onClick={() => setOpen("pick")} mt={4}>{t("Build the query")}</Button>
          </Stack>
          <Stack gap="sm" align="flex-start">
            <Text fw={700} fz="lg" ff="var(--font-display)">{t("Or write SQL")}</Text>
            <div className="q-ghost w-full">{placeholder ?? "SELECT …"}</div>
            <Button variant="white" color="dark" leftSection={<IconCode size={16} />} onClick={() => setOpen("sql")}>{t("Write it myself")}</Button>
          </Stack>
        </div>
      ) : (
        <QueryCard query={query} kind={kind} picks={fromPicks && chipsOf(fromPicks)}
          onOpen={() => setOpen(fromPicks ? "pick" : "sql")} trying={trying} onTry={onTry ? () => onTry(query) : compact ? undefined : () => setTries((n) => n + 1)}>
          <div className="q-bar">
            {problems.length > 0
              ? <Group gap={6} c="red" fw={650} wrap="nowrap"><IconAlertCircle size={16} />{problems.length === 1 ? t("1 thing to fix") : t("{n} things to fix", { n: problems.length })}</Group>
              : all.length > 0 ? <Group gap={6} c="teal" fw={650} wrap="nowrap"><IconCircleCheck size={16} />{t("Looks right")}</Group> : null}
            {!compact && problems.length === 0 && <SpeedLine connectionId={connectionId} query={query} target={target} keepLearning={keepLearning} onQuery={onQuery} />}
          </div>
          {!compact && tries > 0 && <div className="px-1 pb-2"><Preview connectionId={connectionId} query={query} trigger={tries} /></div>}
        </QueryCard>
      )}
      {open && (
        <QueryWorkspace connectionId={connectionId} title={label} names={names} current={empty ? startSql : query} start={fromPicks} mode={open}
          onClose={() => setOpen(undefined)}
          onUse={(q, spec) => { onQuery(q); onTry?.(q); setPicked(spec ? { connectionId, spec, query: q.trim() } : undefined); setOpen(undefined); }} />
      )}
    </Stack>
  );
}

// chipsOf names the picks in a few short words.
function chipsOf(spec: Spec) {
  const n = spec.columns.length + (spec.join?.columns.length ?? 0);
  const out = [spec.table];
  if (n > 0) out.push(n === 1 ? t("1 column") : t("{n} columns", { n }));
  if (spec.join) out.push(t("+ {table}", { table: spec.join.table }));
  const f = spec.filters.filter((x) => x.column && x.op).length;
  if (f > 0) out.push(f === 1 ? t("1 condition") : t("{n} conditions", { n: f }));
  if (spec.measures.length > 0) out.push(t("added up"));
  if (spec.limit) out.push(t("at most {n} rows", { n: Number(spec.limit).toLocaleString() }));
  return out;
}

// Step is one numbered step of the builder, down a line.
function Step({ n, state, title, aside, hint, children }: { n: number; state: "done" | "now" | "open" | "off"; title: string; aside?: ReactNode; hint?: string; children?: ReactNode }) {
  return (
    <div className="qb-step" data-state={state}>
      <div className="qb-dot">{state === "done" ? <IconCheck size={15} /> : n}</div>
      <div className="qb-card">
        <Group justify="space-between" wrap="nowrap" gap="xs">
          <Text fw={700} size="sm">{title}</Text>
          {aside}
        </Group>
        {hint && <Text size="xs" c="dimmed" mt={2}>{hint}</Text>}
        {children && <Stack gap="xs" mt="sm">{children}</Stack>}
      </div>
    </div>
  );
}

function ColumnBadge({ c }: { c: DbColumn }) {
  if (c.key) return <Badge variant="default" className="border-0" leftSection={<IconKey size={11} />}>{t("ID")}</Badge>;
  if (c.refTable) return <Badge variant="default" className="border-0" leftSection={<IconLink size={11} />}>{c.refTable}</Badge>;
  if (c.large) return <Badge variant="light" color="yellow">{t("Large")}</Badge>;
  return <Text size="xs" c="dimmed">{kindLabel[c.kind] ?? c.type}</Text>;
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

// Preview runs the query, read-only, each time trigger goes up, and shows
// its first rows, what each column holds and how many rows it gives. tall
// lets the rows take most of the screen, as in the builder.
export function Preview({ connectionId, query, trigger, tall, fill }: { connectionId: string; query: string; trigger: number; tall?: boolean; fill?: boolean }) {
  const run = useMutation(ConnectionService.method.previewQuery);
  const [ran, setRan] = useState<{ q: string; res: PreviewQueryResponse }>();
  const q = query.trim();
  useEffect(() => {
    if (trigger > 0 && q) run.mutate({ connectionId, query: q }, { onSuccess: (r) => setRan({ q, res: r }) });
    // Only a new try runs it again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [trigger]);
  const res = ran?.res;
  const stale = !!ran && ran.q !== q;
  const total = Number(res?.rows ?? -1);
  if (run.isPending) return <Group gap="xs" p="sm"><Loader size="xs" /><Text size="sm" c="dimmed">{t("Reading the first rows…")}</Text></Group>;
  if (run.error) return <Alert color="red" icon={<IconAlertCircle />}>{message(run.error)}</Alert>;
  if (!res) return null;
  return (
    <Stack gap="xs" className={fill ? "min-h-0 flex-1" : undefined}>
      <Group gap="xs" wrap="wrap">
        {stale ? <Badge color="yellow" variant="light">{t("The query changed since")}</Badge> : <Badge color="teal" variant="light" className="status-pill">{t("Up to date")}</Badge>}
        <Text size="sm" c="dimmed">
          {total < 0
            ? t("At least {rows} rows. Counting them all took too long.", { rows: res.sample.length })
            : total === 1 ? t("1 row, {columns}.", { columns: count(res.columns.length, "column") }) : t("{rows} rows, {columns}.", { rows: total.toLocaleString(), columns: count(res.columns.length, "column") })}
          {total > res.sample.length && <> {t("Here are the first {rows}.", { rows: res.sample.length })}</>}
        </Text>
      </Group>
      <ScrollArea.Autosize mah={fill ? "100%" : tall ? "max(320px, calc(100dvh - 440px))" : "min(70dvh, 640px)"} type="auto" offsetScrollbars className={`rounded-[14px] bg-[var(--mimir-surface)] ${fill ? "min-h-0 flex-1" : ""}`}>
        <Table fz="xs" className="whitespace-nowrap" verticalSpacing={8} horizontalSpacing="md">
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
      </ScrollArea.Autosize>
    </Stack>
  );
}

// useBuilt asks the server for the SQL of the picks, a moment after the
// last change.
export function useBuilt(connectionId: string, spec: Spec) {
  const build = useMutation(ConnectionService.method.buildQuery);
  const ready = !!spec.table && (spec.columns.length > 0 || (spec.join?.columns.length ?? 0) > 0 || spec.measures.length > 0);
  useEffect(() => {
    if (!ready) return;
    const id = setTimeout(() => build.mutate({ connectionId, spec: specOf(spec) }), 300);
    return () => clearTimeout(id);
    // build is stable enough; only the picks matter.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [spec, connectionId]);
  return { sql: ready ? build.data?.query ?? "" : "", error: ready ? build.error : null };
}

// BuiltSql shows the SQL the picks wrote.
export function BuiltSql({ sql, error }: { sql: string; error: unknown }) {
  if (error) return <Alert color="red" m="sm" icon={<IconAlertCircle />}>{message(error)}</Alert>;
  if (!sql) return <Text size="sm" c="dimmed" p="md">{t("Pick a table and its columns. The SQL shows here as you go.")}</Text>;
  return <Code block className="whitespace-pre-wrap" fz={13} style={{ background: "transparent", padding: "4px 16px 12px" }}>{sql}</Code>;
}

// Builder picks a table, its columns and what they're called, a linked
// table, conditions, totals and an order, as numbered steps.
export function Builder({ connectionId, spec, setSpec, names }: { connectionId: string; spec: Spec; setSpec: (f: (s: Spec) => Spec) => void; names?: string[] }) {
  const tables = useQuery(listTables(connectionId));
  const [find, setFind] = useState("");
  const [allTables, setAllTables] = useState(false);
  const [allCols, setAllCols] = useState(false);
  const [choosing, setChoosing] = useState(false);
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
    setChoosing(false);
  };
  const toggle = (name: string, on: boolean) => set({ columns: on ? [...spec.columns, name] : spec.columns.filter((c) => c !== name) });
  const rename = (key: string, name: string) => set({ renames: { ...spec.renames, [key]: name } });
  // A table whose columns hold most of what the models read is a good match.
  const wanted = new Set((names ?? []).map((n) => n.toLowerCase()));
  const matchOf = (x: DbTable) => wanted.size === 0 ? 0 : x.columns.filter((c) => wanted.has(c.name.toLowerCase())).length / wanted.size;
  const best = all.reduce<DbTable | undefined>((b, x) => (matchOf(x) >= 0.5 && (!b || matchOf(x) > matchOf(b)) ? x : b), undefined);
  const q = find.trim().toLowerCase();
  const found = all.filter((x) => !q || x.name.toLowerCase().includes(q)).sort((a, b) => (b === best ? 1 : 0) - (a === best ? 1 : 0));
  const shown = allTables || q ? found : found.slice(0, 6);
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
    ? <Autocomplete size="xs" data={names} value={spec.renames[key] ?? ""} onChange={(v) => rename(key, v)} placeholder={column} aria-label={t("Call {column}", { column })} />
    : <TextInput size="xs" value={spec.renames[key] ?? ""} onChange={(e) => rename(key, e.currentTarget.value)} placeholder={column} aria-label={t("Call {column}", { column })} />;
  const later = [t("Columns"), t("Add details from another table"), t("Only rows where"), t("Add rows up"), t("Order and how many")];

  if (!table || choosing) {
    return (
      <div>
        <Step n={1} state="now" title={t("Table")} hint={t("Each row of this table becomes one row of data.")}
          aside={table && <Anchor size="xs" component="button" type="button" onClick={() => setChoosing(false)}>{t("Keep {table}", { table: table.name })}</Anchor>}>
          <TextInput leftSection={<IconSearch size={16} />} placeholder={t("Find a table")} value={find} onChange={(e) => setFind(e.currentTarget.value)} aria-label={t("Find a table")} />
          {shown.map((x) => (
            <UnstyledButton key={x.name} className="qb-table" data-match={x === best || undefined} onClick={() => pickTable(x.name)}>
              <IconTable size={18} className="shrink-0 opacity-70" />
              <div className="min-w-0 flex-1">
                <Text size="sm" fw={650} truncate>{x.name}</Text>
                <Text size="xs" c="dimmed">{tableFacts(x)}</Text>
              </div>
              {x === best && <Badge variant="light" className="status-pill">{t("Good match")}</Badge>}
            </UnstyledButton>
          ))}
          {found.length === 0 && <Text size="sm" c="dimmed">{t("No table is called that.")}</Text>}
          {!allTables && !q && found.length > 6 && (
            <Anchor size="xs" component="button" type="button" className="self-start" onClick={() => setAllTables(true)}>
              {found.length - 6 === 1 ? t("Show 1 more table") : t("Show {n} more tables", { n: found.length - 6 })}
            </Anchor>
          )}
        </Step>
        {!table && later.map((title, i) => <Step key={title} n={i + 2} state="off" title={title} aside={i > 0 && i < 4 ? <Text size="xs" c="dimmed">{t("Optional")}</Text> : undefined} />)}
      </div>
    );
  }

  const cols = allCols || table.columns.length <= 10 ? table.columns : table.columns.slice(0, 8);
  const joinedCols = joined?.columns.filter((c) => c.name !== spec.join!.ref) ?? [];
  const optional = <Text size="xs" c="dimmed">{t("Optional")}</Text>;
  return (
    <div>
      <Step n={1} state="done" title={t("Table")} aside={<Anchor size="xs" component="button" type="button" onClick={() => setChoosing(true)}>{t("Change")}</Anchor>}>
        <div className="qb-table">
          <IconTable size={18} className="shrink-0 opacity-70" />
          <div className="min-w-0 flex-1"><Text size="sm" fw={650} truncate>{table.name}</Text><Text size="xs" c="dimmed">{tableFacts(table)}</Text></div>
        </div>
      </Step>
      <Step n={2} state={picks.length > 0 || grouped ? "done" : "now"} title={t("Columns")}
        aside={<Text size="xs" c="dimmed">{t("{n} of {m} picked", { n: spec.columns.length, m: table.columns.length })}</Text>}
        hint={names && names.length > 0
          ? t("Tick what to read. Give a column the name mimir looks for when yours is called something else: {names}.", { names: names.join(", ") })
          : t("Tick what to read, and give a column a new name if you like. Leaving out large columns makes it faster.")}>
        <Stack gap={2}>
          {cols.map((c) => {
            const on = spec.columns.includes(c.name);
            return (
              <div key={c.name} className="qb-col" data-on={on || undefined}>
                <Checkbox checked={on} onChange={(e) => toggle(c.name, e.currentTarget.checked)} aria-label={c.name} />
                <Text size="sm" ff="monospace" truncate c={on ? undefined : "dimmed"}>{c.name}</Text>
                <ColumnBadge c={c} />
                {on && nameInput(c.name, c.name)}
              </div>
            );
          })}
        </Stack>
        {cols.length < table.columns.length && (
          <Anchor size="xs" component="button" type="button" className="self-start" onClick={() => setAllCols(true)}>
            {table.columns.length - cols.length === 1 ? t("Show 1 more column") : t("Show {n} more columns", { n: table.columns.length - cols.length })}
          </Anchor>
        )}
      </Step>
      <Step n={3} state={spec.join ? "done" : "open"} title={t("Add details from another table")} aside={optional}
        hint={links.length === 0 ? t("This table doesn't link to another one.") : spec.join ? undefined : t("These are the tables this one links to.")}>
        {spec.join && joined ? (
          <>
            <div className="qb-table">
              <IconLink size={18} className="shrink-0 opacity-70" />
              <div className="min-w-0 flex-1">
                <Text size="sm" fw={650} truncate>{joined.name}</Text>
                <Text size="xs" c="dimmed" ff="monospace" truncate>{`${table.name}.${spec.join.column} = ${joined.name}.${spec.join.ref}`}</Text>
              </div>
              <ActionIcon variant="subtle" color="gray" aria-label={t("Remove the linked table")}
                onClick={() => set({ join: undefined, measures: spec.measures.filter((m) => !m.joined) })}><IconX size={16} /></ActionIcon>
            </div>
            <Stack gap={2}>
              {joinedCols.map((c) => {
                const on = spec.join!.columns.includes(c.name);
                return (
                  <div key={c.name} className="qb-col" data-on={on || undefined}>
                    <Checkbox checked={on} aria-label={c.name}
                      onChange={(e) => set({ join: { ...spec.join!, columns: e.currentTarget.checked ? [...spec.join!.columns, c.name] : spec.join!.columns.filter((x) => x !== c.name) } })} />
                    <Text size="sm" ff="monospace" truncate c={on ? undefined : "dimmed"}>{c.name}</Text>
                    <ColumnBadge c={c} />
                    {on && nameInput(`j.${c.name}`, c.name)}
                  </div>
                );
              })}
            </Stack>
          </>
        ) : links.length > 0 && (
          <Group gap="xs">
            {links.map((c) => (
              <Button key={c.name} size="compact-sm" variant="default" leftSection={<IconPlus size={14} />}
                onClick={() => set({ join: { table: c.refTable, column: c.name, ref: c.refColumn, columns: [] } })}>
                {t("Add {table} by {column}", { table: c.refTable, column: c.name })}
              </Button>
            ))}
          </Group>
        )}
      </Step>
      <Step n={4} state={spec.filters.some((f) => f.column) ? "done" : "open"} title={t("Only rows where")} aside={optional}>
        {spec.filters.map((f, i) => {
          const kind = colOf(f.column)?.kind ?? "text";
          const edit = (p: Partial<Filter>) => set({ filters: spec.filters.map((x, j) => j === i ? { ...x, ...p } : x) });
          return (
            <Group key={i} gap={6} wrap="wrap">
              <Select size="xs" w={150} data={filterCols.map((c) => c.name)} value={f.column || null} onChange={(v) => v && edit({ column: v, op: "eq", value: "" })} placeholder={t("Column")} aria-label={t("Column")} searchable />
              <Select size="xs" w={130} data={opsFor(kind)} value={f.op} onChange={(v) => v && edit({ op: v, unit: v === "last" ? "months" : "" })} allowDeselect={false} aria-label={t("Condition")} />
              {f.op === "last" ? (
                <>
                  <NumberInput size="xs" w={64} hideControls min={1} value={f.value} onChange={(v) => edit({ value: String(v) })} aria-label={t("How many")} />
                  <Select size="xs" w={96} data={units} value={f.unit || "months"} onChange={(v) => v && edit({ unit: v })} allowDeselect={false} aria-label={t("Unit")} />
                </>
              ) : f.op !== "empty" && f.op !== "not_empty" && (
                <TextInput size="xs" w={130} value={f.value} onChange={(e) => edit({ value: e.currentTarget.value })} placeholder={kind === "time" ? "2026-01-31" : ""} aria-label={t("Value")} />
              )}
              <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this condition")} onClick={() => set({ filters: spec.filters.filter((_, j) => j !== i) })}><IconTrash size={16} /></ActionIcon>
            </Group>
          );
        })}
        <Anchor size="xs" component="button" type="button" className="self-start" onClick={() => set({ filters: [...spec.filters, { column: "", op: "eq", value: "", unit: "" }] })}>
          <Group gap={4}><IconPlus size={14} />{t("Add a condition")}</Group>
        </Anchor>
      </Step>
      <Step n={5} state={grouped ? "done" : "open"} title={t("Add rows up")} aside={optional}
        hint={grouped
          ? picks.length > 0 ? t("One row for each different {columns}, with these totals.", { columns: picks.join(" + ") }) : t("One row with these totals for the whole table.")
          : t("For totals instead of single rows: orders per customer, or the amount each customer spent.")}>
        {spec.measures.map((m, i) => {
          const edit = (p: Partial<Measure>) => set({ measures: spec.measures.map((x, j) => j === i ? { ...x, ...p } : x) });
          const numeric = m.fn === "sum" || m.fn === "avg";
          const mc = measureCols.filter((c) => !numeric || c.kind === "number");
          return (
            <Group key={i} gap={6} wrap="wrap">
              <Select size="xs" w={160} data={fns} value={m.fn} onChange={(v) => v && edit({ fn: v, column: v === "count" ? "" : m.column })} allowDeselect={false} aria-label={t("How to add up")} />
              {m.fn !== "count" && (
                <Select size="xs" w={140} data={mc} value={m.column ? (m.joined ? `j.${m.column}` : m.column) : null} searchable placeholder={t("Column")} aria-label={t("Column")}
                  onChange={(v) => v && edit({ column: v.startsWith("j.") ? v.slice(2) : v, joined: v.startsWith("j.") })} />
              )}
              <Text size="sm" c="dimmed">{t("as")}</Text>
              <TextInput size="xs" w={120} value={m.name} placeholder={measureName(m)} aria-label={t("Name of the total")}
                onChange={(e) => {
                  const name = e.currentTarget.value;
                  const was = m.name.trim() || measureName(m);
                  set({ measures: spec.measures.map((x, j) => j === i ? { ...x, name } : x), ...(spec.orderBy === was ? { orderBy: name.trim() || measureName(m) } : {}) });
                }} />
              <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this total")} onClick={() => set({ measures: spec.measures.filter((_, j) => j !== i), orderBy: "" })}><IconTrash size={16} /></ActionIcon>
            </Group>
          );
        })}
        <Anchor size="xs" component="button" type="button" className="self-start"
          onClick={() => set({ measures: [...spec.measures, { fn: spec.measures.length === 0 ? "count" : "sum", column: "", joined: false, name: "" }], orderBy: grouped ? spec.orderBy : "" })}>
          <Group gap={4}><IconPlus size={14} />{grouped ? t("Add another total") : t("Add a total")}</Group>
        </Anchor>
      </Step>
      <Step n={6} state={spec.orderBy || spec.limit ? "done" : "open"} title={t("Order and how many")} hint={t("Fewer rows is faster. You can always read more later.")}>
        <Group gap={6} wrap="wrap">
          <Select size="xs" w={160} data={[...new Set(orderChoices)]} value={spec.orderBy || null} onChange={(v) => set({ orderBy: v ?? "" })} placeholder={t("Any order")} clearable aria-label={t("Sort by")} />
          {spec.orderBy && <Switch size="xs" label={t("Newest or largest first")} checked={spec.desc} onChange={(e) => set({ desc: e.currentTarget.checked })} />}
        </Group>
        <Group gap={6} wrap="nowrap">
          <Text size="sm">{t("at most")}</Text>
          <NumberInput size="xs" w={110} hideControls min={1} thousandSeparator="," value={spec.limit} onChange={(v) => set({ limit: typeof v === "number" ? v : "" })} placeholder={t("all")} aria-label={t("At most this many rows")} />
          <Text size="sm">{t("rows")}</Text>
        </Group>
      </Step>
    </div>
  );
}

// tableFacts says how big a table is.
function tableFacts(x: DbTable) {
  const n = Number(x.rows);
  const cols = count(x.columns.length, "column");
  if (n < 0) return cols;
  if (n === 1) return t("1 row · {columns}", { columns: cols });
  return t("about {rows} rows · {columns}", { rows: n.toLocaleString(), columns: cols });
}

const stepText: Record<string, (s: { table: string; columns: string }) => string> = {
  scan: (s) => t("Reads every row of {table}", { table: s.table }),
  index: (s) => s.columns ? t("Finds rows of {table} by an index on {columns}", s) : t("Finds rows of {table} by an index", s),
  join: (s) => s.columns ? t("Links rows by {columns}", s) : t("Links rows from two tables"),
  sort: (s) => s.columns ? t("Sorts by {columns}", s) : t("Sorts the rows"),
  group: () => t("Groups the rows"),
};

// SpeedLine plans the query without running it and says in one line how
// fast it is. Its details, and ways to make it faster, fold out under it.
function SpeedLine({ connectionId, query, target, keepLearning, onQuery }: { connectionId: string; query: string; target: string; keepLearning: boolean; onQuery: (q: string) => void }) {
  const check = useMutation(ConnectionService.method.checkQuery);
  const [checked, setChecked] = useState<{ q: string; res: CheckQueryResponse }>();
  const [open, setOpen] = useState(false);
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
  if (!res) return check.isPending ? <Group gap={6} wrap="nowrap"><Loader size={12} /><Text size="xs" c="dimmed">{t("Checking how fast it is…")}</Text></Group>
    : check.error ? <Text size="xs" c="red">{message(check.error)}</Text> : null;
  const scan = Math.max(0, ...res.steps.filter((s) => s.kind === "scan").map((s) => Number(s.rows)));
  const level = tips.some((x) => x.level === "big") || scan >= 100000 ? 1 : tips.some((x) => x.level === "small") || scan >= 10000 ? 2 : 3;
  const color = level === 1 ? "orange" : level === 2 ? "yellow.8" : "teal";
  return (
    <>
      <Group gap={6} wrap="nowrap" c={color}>
        <span className="gauge">{[1, 2, 3].map((i) => <i key={i} data-on={i <= level || undefined} />)}</span>
        <Text size="sm" fw={650}>{level === 1 ? t("Slow") : level === 2 ? t("Could be faster") : t("Fast")}</Text>
      </Group>
      <Text size="sm" c="dimmed">{t("Reads about {rows} rows", { rows: rowsText(res.rowsRead) })}</Text>
      <Text size="sm" c="dimmed">{t("Gives about {rows}", { rows: rowsText(res.rowsOut) })}</Text>
      <Anchor size="sm" component="button" type="button" fw={600} onClick={() => setOpen((o) => !o)}>
        <Group gap={4} wrap="nowrap">{tips.length > 0 ? t("Make it faster") : t("How it reads")}<IconChevronDown size={14} style={{ transform: open ? "rotate(180deg)" : undefined }} /></Group>
      </Anchor>
      {open && (
        <Stack gap="xs" className="basis-full pt-1">
          {res.steps.length > 0 && <Text size="xs" fw={700} c="var(--mantine-color-text)">{t("What the database does")}</Text>}
          {res.steps.map((s, i) => (
            <Text key={i} size="xs" c={s.kind === "scan" && Number(s.rows) >= 10000 ? "yellow.8" : "dimmed"}>
              {(stepText[s.kind] ?? (() => t("Other work")))({ table: s.table, columns: s.columns.join(", ") })}
              {Number(s.rows) > 0 && <> · {t("about {rows} rows", { rows: Number(s.rows).toLocaleString() })}</>}
            </Text>
          ))}
          {tips.map((tip, i) => <TipCard key={i} tip={tip} onQuery={onQuery} />)}
          <Text size="xs" c="dimmed">{t("mimir only reads. It never changes your database, so an admin adds indexes.")}</Text>
        </Stack>
      )}
    </>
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
